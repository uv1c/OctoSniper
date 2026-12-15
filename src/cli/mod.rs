//! Command-line interface: argument parsing and thin handlers over the library.

mod menu;
mod output;

use std::{
    io::{self, BufRead, IsTerminal, Read},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use clap::{ArgGroup, Args, CommandFactory, Parser, Subcommand, ValueEnum};
use octosniper::{
    RunStatus,
    accounts::{self, MAX_TOKEN_ENTRIES},
    api::{self, Availability, ClaimOutcome, Minecraft, ProfileState},
    benchmark,
    drops::{self, DropWindow},
    error_status,
    format::{describe_clock, plan_lines, window_lines},
    http, network, proxies,
    report::{Reporter, Session},
    snipe::{
        self, LiveAccount, ScheduledRun, setup,
        watch::{self, DropWatch, WatchOptions, WatchTarget, WindowSource},
    },
    timing::{NAMEMC_GUARD, Plan, Timing, sync},
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use output::Terminal;

const TOKEN_ENV: &str = "OCTOSNIPER_TOKEN";

#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "Open without arguments for the guided menu. Docs: docs/README.md"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the guided terminal menu
    Menu,
    /// Show a 3NAME estimate or normalize a manually supplied time
    Drop {
        #[arg(value_parser = parse_name)]
        name: String,
        #[command(flatten)]
        times: Times,
    },
    /// Preview a schedule offline, or claim a name at a scheduled time with --live
    #[command(
        alias = "snipe-at",
        group(ArgGroup::new("live_source").args(["account", "tokens_file", "new_profile"]).multiple(true))
    )]
    Snipe {
        #[arg(value_parser = parse_name)]
        name: String,
        #[command(flatten)]
        times: Times,
        /// Maximum requests to send during a manual run. 3NAME estimates use the retry guard
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=3))]
        attempts: u8,
        /// Minimum seconds between request starts, including retry-guard retries
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u8).range(10..=30))]
        interval: u8,
        /// Send each request this many milliseconds early to offset network latency (see `ping`)
        #[arg(long, default_value_t = 0, value_name = "MS", value_parser = clap::value_parser!(u16).range(0..=1000))]
        lead: u16,
        /// Authorize real claim requests
        #[arg(long, requires = "live_source")]
        live: bool,
        #[command(flatten)]
        source: AccountSource,
    },
    /// Poll a name and report or claim it as soon as it becomes available.
    /// With --at or --three-name, track it through its drop window
    Watch {
        #[arg(value_parser = parse_name)]
        name: String,
        /// Drop window start, as RFC 3339 with an offset or Unix milliseconds
        #[arg(long, value_parser = parse_time, value_name = "TIME", conflicts_with = "three_name")]
        at: Option<DateTime<Utc>>,
        /// Drop window end. Requires --at
        #[arg(long, requires = "at", value_parser = parse_time, value_name = "TIME")]
        until: Option<DateTime<Utc>>,
        /// Track the 3NAME drop window estimate (three-character names)
        #[arg(long = "three-name")]
        three_name: bool,
        /// Seconds of polling before a drop window opens and after it closes
        #[arg(long, default_value_t = 180, value_name = "SECONDS", value_parser = clap::value_parser!(u16).range(0..=1800))]
        guard: u16,
        /// Minimum seconds between checks (default 30, or 10 in a drop window). Checks are
        /// spread further apart to stay under about 40 a day
        #[arg(long, value_parser = clap::value_parser!(u16).range(10..=3600))]
        every: Option<u16>,
        /// Give up after this many minutes (up to 7 days, default 1440). Not with a drop window
        #[arg(long, value_name = "MINUTES", conflicts_with_all = ["at", "three_name"], value_parser = clap::value_parser!(u32).range(1..=10080))]
        minutes: Option<u32>,
        /// Claim the name when it frees up. Without it, watch only reports
        #[arg(long)]
        live: bool,
        #[command(flatten)]
        source: AccountSource,
    },
    /// Ask Minecraft whether a name can be claimed right now (needs a token)
    Available {
        #[arg(value_parser = parse_name)]
        name: String,
        /// Read a Minecraft Services bearer token from stdin
        #[arg(long)]
        token_stdin: bool,
    },
    /// Show which profile currently holds a name (no token needed)
    Lookup {
        #[arg(value_parser = parse_name)]
        name: String,
    },
    /// Check one account's Java profile and name-change eligibility
    #[command(alias = "check-accounts")]
    Check {
        /// Read a Minecraft Services bearer token from stdin
        #[arg(long)]
        token_stdin: bool,
    },
    /// Validate bearer tokens and report each account's eligibility
    #[command(alias = "test-tokens")]
    CheckTokens {
        /// Token list file (defaults to tokens.txt in the working or executable folder)
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
    },
    /// Test HTTP(S) proxies for connectivity to Minecraft Services
    TestProxies {
        /// Text file with one proxy per line
        #[arg(value_name = "FILE", default_value = "proxies.txt")]
        file: PathBuf,
        /// Save the working entries to a new file
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Compare the system clock with public UTC time sources
    ClockCheck,
    /// Measure the round trip to Minecraft Services and suggest a --lead
    Ping {
        #[arg(long, default_value_t = network::DEFAULT_PROBES, value_parser = clap::value_parser!(u8).range(1..=i64::from(network::MAX_PROBES)))]
        probes: u8,
    },
    /// Measure dispatch timing locally with simulated requests
    Benchmark {
        /// Number of scheduled samples
        #[arg(long, default_value_t = 40, value_parser = clap::value_parser!(u16).range(1..=i64::from(benchmark::MAX_SAMPLES)))]
        samples: u16,
    },
    /// Run the attempt logic against a scripted outcome, entirely offline
    Simulate {
        #[arg(long, value_enum, default_value_t = Scenario::Success)]
        scenario: Scenario,
    },
}

/// Where live accounts come from.
#[derive(Args)]
struct AccountSource {
    /// Java profile UUID to rename. Repeat to select specific profiles from --tokens-file
    #[arg(long)]
    account: Vec<Uuid>,
    /// Use every eligible account in a private token list unless --account is given
    #[arg(long, conflicts_with = "token_stdin", value_name = "FILE")]
    tokens_file: Option<PathBuf>,
    /// The single token belongs to an account without a Java profile: claim by creating it
    #[arg(long, conflicts_with_all = ["account", "tokens_file"])]
    new_profile: bool,
    /// Read a Minecraft Services bearer token from stdin
    #[arg(long)]
    token_stdin: bool,
}

impl AccountSource {
    fn is_empty(&self) -> bool {
        self.account.is_empty() && self.tokens_file.is_none() && !self.new_profile
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Scenario {
    Success,
    Unavailable,
    RateLimited,
    Uncertain,
    Rejected,
}

impl Scenario {
    fn outcome(self) -> ClaimOutcome {
        match self {
            Self::Success => ClaimOutcome::Claimed,
            Self::Unavailable => ClaimOutcome::Unavailable,
            Self::RateLimited => ClaimOutcome::RateLimited(Some(Duration::from_secs(30))),
            Self::Uncertain => ClaimOutcome::Uncertain("Simulated timeout.".to_owned()),
            Self::Rejected => ClaimOutcome::Rejected("Simulated account cooldown.".to_owned()),
        }
    }
}

#[derive(Args)]
struct Times {
    /// Target time as RFC 3339 with an offset, or Unix milliseconds
    #[arg(long, value_parser = parse_time, value_name = "TIME")]
    at: Option<DateTime<Utc>>,
    /// Latest planned time, with up to 1s of timer grace. Requires --at
    #[arg(long, requires = "at", value_parser = parse_time, value_name = "TIME")]
    until: Option<DateTime<Utc>>,
}

pub(crate) fn parse_name(name: &str) -> Result<String> {
    setup::check_name(name)?;
    Ok(name.to_owned())
}

pub(crate) fn parse_time(value: &str) -> Result<DateTime<Utc>> {
    setup::parse_exact_time(value)
}

pub(crate) fn read_token(token_stdin: bool) -> Result<String> {
    if token_stdin {
        let mut token = Zeroizing::new(String::new());
        io::stdin()
            .lock()
            .take(api::MAX_TOKEN_BYTES as u64 + 1)
            .read_line(&mut token)?;
        ensure!(
            token.len() <= api::MAX_TOKEN_BYTES,
            "The bearer token is too long."
        );
        return Ok(std::mem::take(&mut *token));
    }
    match std::env::var(TOKEN_ENV) {
        Ok(token) => return Ok(token),
        Err(std::env::VarError::NotPresent) => {}
        Err(_) => bail!("{TOKEN_ENV} must be valid text."),
    }
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "Supply a Minecraft Services bearer token through {TOKEN_ENV} or --token-stdin."
    );
    rpassword::prompt_password("Minecraft Services bearer token (hidden): ")
        .context("Could not read the bearer token.")
}

/// `tokens.txt` in the working folder if present, else beside the executable.
pub(crate) fn default_list_path(filename: &str) -> Result<PathBuf> {
    let local = Path::new(filename);
    if local.is_file() {
        return Ok(local.to_path_buf());
    }
    Ok(std::env::current_exe()
        .context("Could not find the application folder.")?
        .with_file_name(filename))
}

pub(crate) fn print_lines(lines: impl IntoIterator<Item = String>) {
    for line in lines {
        println!("{line}");
    }
}

/// Resolves when the user presses Ctrl+C.
async fn ctrl_c() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub(crate) async fn clock_check() -> Result<RunStatus> {
    println!("Checking UTC against public time sources...");
    match sync::check().await {
        Ok(calibration) => {
            println!("{}", describe_clock(calibration)?);
            Ok(RunStatus::Success)
        }
        Err(error) => {
            eprintln!("{error}");
            Ok(RunStatus::Failed)
        }
    }
}

pub(crate) async fn check_account(token_stdin: bool) -> Result<RunStatus> {
    let mc = Minecraft::new(http::client()?, read_token(token_stdin)?)?;
    match mc.profile_state().await? {
        ProfileState::Existing(profile) => {
            let account = profile.uuid()?;
            let eligibility = if mc.eligible().await? {
                "eligible"
            } else {
                "unavailable"
            };
            println!(
                "Java profile  {}\nProfile UUID  {account}\nName change   {eligibility}",
                profile.name
            );
        }
        ProfileState::NoProfile => {
            println!(
                "Java profile  none yet\nName change   claim by profile creation (--new-profile)"
            );
        }
    }
    Ok(RunStatus::Success)
}

pub(crate) async fn availability(name: &str, token_stdin: bool) -> Result<RunStatus> {
    let mc = Minecraft::new(http::client()?, read_token(token_stdin)?)?;
    Ok(match mc.availability(name).await? {
        Availability::Available => {
            println!("{name} is available to claim now.");
            RunStatus::Success
        }
        Availability::Taken => {
            println!("{name} is taken or still on hold.");
            RunStatus::Failed
        }
        Availability::NotAllowed => {
            println!("Minecraft blocks the name {name}.");
            RunStatus::Failed
        }
    })
}

pub(crate) async fn lookup(name: &str) -> Result<RunStatus> {
    Ok(match api::lookup_owner(&http::client()?, name).await? {
        Some(profile) => {
            println!("{name} is held by {} ({}).", profile.name, profile.uuid()?);
            RunStatus::Failed
        }
        None => {
            println!(
                "No profile holds {name}. It may still be on hold or blocked; `available` gives the authoritative answer."
            );
            RunStatus::Success
        }
    })
}

async fn check_tokens(file: Option<PathBuf>) -> Result<RunStatus> {
    let path = match file {
        Some(path) => path,
        None => default_list_path("tokens.txt")?,
    };
    let batch = accounts::check_file(&path, http::client()?, &Terminal).await?;
    Ok(if batch.rate_limit.is_some() {
        RunStatus::RateLimited
    } else if batch.failures != 0 {
        RunStatus::Failed
    } else {
        RunStatus::Success
    })
}

fn validate_live_selection(source: &AccountSource, attempts: u8) -> Result<()> {
    let ids = &source.account;
    ensure!(
        ids.len() <= MAX_TOKEN_ENTRIES,
        "Select at most {MAX_TOKEN_ENTRIES} Java profiles with --account."
    );
    ensure!(
        !ids.iter()
            .enumerate()
            .any(|(index, id)| ids[..index].contains(id)),
        "Specify each Java profile only once."
    );
    if ids.len() != 1 && !source.new_profile {
        ensure!(
            source.tokens_file.is_some(),
            "Use --tokens-file when selecting multiple profiles."
        );
        ensure!(
            attempts == 1,
            "Group mode uses one scheduled attempt per selected profile. Omit --attempts."
        );
    }
    Ok(())
}

/// Loads and validates the accounts a live run will use.
async fn load_live_accounts(
    source: &AccountSource,
    target: &str,
    reporter: &dyn Reporter,
) -> Result<Vec<LiveAccount>> {
    let client = http::client()?;
    if source.new_profile {
        let minecraft = Minecraft::new(client, read_token(source.token_stdin)?)?;
        return Ok(vec![LiveAccount::create(
            "account without a profile",
            minecraft,
        )]);
    }
    let Some(file) = source.tokens_file.as_deref() else {
        return Ok(vec![LiveAccount::rename(
            source.account[0],
            Minecraft::new(client, read_token(source.token_stdin)?)?,
        )]);
    };
    let mut batch = accounts::check_file(file, client, reporter).await?;
    if source.account.is_empty() {
        return Ok(batch
            .into_eligible_accounts(target)?
            .into_iter()
            .map(LiveAccount::from)
            .collect());
    }
    if let Some(rate_limit) = batch.rate_limit {
        return Err(rate_limit.into());
    }
    source
        .account
        .iter()
        .map(|id| {
            let index = batch
                .accounts
                .iter()
                .position(|account| account.id == Some(*id))
                .with_context(|| format!("No validated token found for profile {id}."))?;
            let account = batch.accounts.swap_remove(index);
            ensure!(
                account.eligible,
                "Minecraft reports that {} cannot change its name yet.",
                account.label()
            );
            Ok(LiveAccount::from(account))
        })
        .collect()
}

/// The token for availability reads in notify-only watch mode.
async fn watch_checker(source: &AccountSource) -> Result<Minecraft> {
    let client = http::client()?;
    if let Some(file) = source.tokens_file.as_deref() {
        let batch = accounts::check_file(file, client, &Terminal).await?;
        if let Some(rate_limit) = batch.rate_limit {
            return Err(rate_limit.into());
        }
        return batch
            .accounts
            .into_iter()
            .next()
            .map(|account| account.minecraft)
            .context("The token list has no working tokens.");
    }
    Minecraft::new(client, read_token(source.token_stdin)?)
}

async fn snipe_command(
    name: String,
    times: Times,
    attempts: u8,
    interval: u8,
    lead: u16,
    live: bool,
    source: AccountSource,
) -> Result<RunStatus> {
    if live {
        validate_live_selection(&source, attempts)?;
    } else {
        ensure!(
            source.is_empty() && !source.token_stdin,
            "Account options authorize real requests. Add --live to use them."
        );
    }
    let session = Session::unlogged(&Terminal);
    let bounded = times.until.is_some() || (live && times.at.is_none());
    let mut timing = Timing::Absolute(None);
    let (window, source_label) = match times.at {
        Some(start) => (DropWindow::manual(start, times.until)?, "manual"),
        None if live => {
            ensure!(
                name.len() == 3,
                "3NAME only tracks three-character usernames. Pass --at to choose a time."
            );
            timing = sync::refresh(timing, false, &session).await?;
            let clock = timing.current()?;
            let window = drops::lookup(&http::client()?, &name, || clock.now())
                .await
                .context("Could not schedule from 3NAME. Pass --at to choose a time manually.")?;
            (window, "3NAME estimate")
        }
        None => (
            DropWindow::manual(Utc::now() + TimeDelta::seconds(2), None)?,
            "example schedule",
        ),
    };
    print_lines(window_lines(&name, &window, source_label));
    let plan = if source_label == "3NAME estimate" {
        Plan::from_namemc_guarded(
            window,
            timing.now_or_system(),
            TimeDelta::seconds(i64::from(interval)),
            NAMEMC_GUARD,
        )?
    } else {
        Plan::new(&window, bounded, attempts, interval)?
    }
    .lead_by(Duration::from_millis(u64::from(lead)))?;
    if lead > 0 {
        println!("Requests leave {lead} ms before each planned time.");
    }
    print_lines(plan_lines(&plan));
    if !live {
        println!("Offline preview. Run simulate to try the outcome handling.");
        return Ok(RunStatus::Success);
    }
    ensure!(
        plan.can_start(timing.earliest_now()),
        "The scheduled slots have already passed."
    );
    let accounts = load_live_accounts(&source, &name, &Terminal).await?;
    for account in &accounts {
        println!(
            "Live {} authorized for {}.",
            account.method.label(),
            account.label
        );
    }
    let run = ScheduledRun {
        accounts,
        name: &name,
        plan: &plan,
        interval: Duration::from_secs(u64::from(interval)),
        timing,
    };
    snipe::run_scheduled(run, &Terminal, ctrl_c()).await
}

struct WatchArgs {
    window: Option<WindowSource>,
    guard: u16,
    every: Option<u16>,
    minutes: Option<u32>,
}

async fn watch_command(
    name: String,
    args: WatchArgs,
    live: bool,
    source: AccountSource,
) -> Result<RunStatus> {
    let seconds = |value: u16| Duration::from_secs(u64::from(value));
    let options = WatchOptions {
        every: args.every.map_or(watch::DEFAULT_EVERY, seconds),
        limit: Duration::from_secs(u64::from(args.minutes.unwrap_or(1440)) * 60),
    };
    options.validate()?;
    let tracking = match args.window {
        Some(window) => {
            let tracking = DropWatch {
                window: watch::resolve_window(&name, window, &Terminal).await?,
                every: args.every.map_or(watch::WINDOW_EVERY, seconds),
                guard: seconds(args.guard),
            };
            tracking.validate(Utc::now())?;
            Some(tracking)
        }
        None => None,
    };
    let start = async |target: WatchTarget<'_>| match &tracking {
        Some(tracking) => watch::run_window(&name, target, tracking, &Terminal, ctrl_c()).await,
        None => watch::run(&name, target, &options, &Terminal, ctrl_c()).await,
    };
    if live {
        ensure!(
            !source.is_empty(),
            "Choose accounts with --tokens-file, --account, or --new-profile."
        );
        validate_live_selection(&source, 1)?;
        let accounts = load_live_accounts(&source, &name, &Terminal).await?;
        start(WatchTarget::Claim {
            accounts: &accounts,
        })
        .await
    } else {
        let checker = watch_checker(&source).await?;
        println!("Report-only watch. Add --live to claim the name when it frees up.");
        start(WatchTarget::Notify { checker: &checker }).await
    }
}

async fn drop_command(name: String, times: Times) -> Result<RunStatus> {
    let (window, source) = match times.at {
        Some(start) => (DropWindow::manual(start, times.until)?, "manual"),
        None => {
            ensure!(
                name.len() == 3,
                "3NAME only tracks three-character usernames."
            );
            let timing = sync::preview(&Session::unlogged(&Terminal)).await;
            let clock = timing.current().unwrap_or_default();
            (
                drops::lookup(&http::client()?, &name, || clock.now()).await?,
                "3NAME estimate",
            )
        }
    };
    print_lines(window_lines(&name, &window, source));
    Ok(RunStatus::Success)
}

async fn run(cli: Cli) -> Result<RunStatus> {
    match cli.command {
        None if io::stdin().is_terminal() && io::stdout().is_terminal() => menu::run().await,
        None => {
            Cli::command().print_help()?;
            println!();
            Ok(RunStatus::Success)
        }
        Some(Command::Menu) => menu::run().await,
        Some(Command::Drop { name, times }) => drop_command(name, times).await,
        Some(Command::Snipe {
            name,
            times,
            attempts,
            interval,
            lead,
            live,
            source,
        }) => snipe_command(name, times, attempts, interval, lead, live, source).await,
        Some(Command::Watch {
            name,
            at,
            until,
            three_name,
            guard,
            every,
            minutes,
            live,
            source,
        }) => {
            let window = match (at, three_name) {
                (Some(start), _) => Some(WindowSource::Manual { start, end: until }),
                (None, true) => Some(WindowSource::ThreeName),
                (None, false) => None,
            };
            let args = WatchArgs {
                window,
                guard,
                every,
                minutes,
            };
            watch_command(name, args, live, source).await
        }
        Some(Command::Available { name, token_stdin }) => availability(&name, token_stdin).await,
        Some(Command::Lookup { name }) => lookup(&name).await,
        Some(Command::Check { token_stdin }) => check_account(token_stdin).await,
        Some(Command::CheckTokens { file }) => check_tokens(file).await,
        Some(Command::TestProxies { file, output }) => {
            proxies::check_file(&file, output.as_deref(), &Terminal).await
        }
        Some(Command::ClockCheck) => clock_check().await,
        Some(Command::Ping { probes }) => network::probe(&http::client()?, probes, &Terminal)
            .await
            .map(|_| RunStatus::Success),
        Some(Command::Benchmark { samples }) => benchmark::run(samples, &Terminal).await,
        Some(Command::Simulate { scenario }) => {
            snipe::simulate(scenario.outcome(), &Terminal).await
        }
    }
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Error: could not start the async runtime. {error}");
            return ExitCode::FAILURE;
        }
    };
    let status = match runtime.block_on(run(cli)) {
        Ok(status) => status,
        Err(error) => {
            anstream::eprintln!("Error: {error:#}");
            error_status(&error)
        }
    };
    ExitCode::from(status.code())
}
