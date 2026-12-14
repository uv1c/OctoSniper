//! The guided terminal menu.

use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use chrono::TimeDelta;
use octosniper::{
    RunStatus, accounts,
    api::Minecraft,
    benchmark,
    drops::{self, DropWindow},
    format::{plan_lines, utc, window_lines},
    http, network, proxies,
    report::Session,
    snipe::{
        self, LiveAccount, ScheduledRun, setup,
        watch::{self, DropWatch, WatchOptions, WatchTarget, WindowSource},
    },
    timing::{Clock, NAMEMC_GUARD, Plan, Timing, sync},
};

use super::{
    Scenario, Terminal, availability, check_account, clock_check, ctrl_c, default_list_path,
    lookup, parse_name, parse_time, print_lines, read_token,
};

const TITLE: &str = r"  ___    ____  _____   ___   ____   _   _  ___  ____   _____  ____
 / _ \  / ___||_   _| / _ \ / ___| | \ | ||_ _||  _ \ | ____||  _ \
| | | || |      | |  | | | |\___ \ |  \| | | | | |_) ||  _|  | |_) |
| |_| || |___   | |  | |_| | ___) || |\  | | | |  __/ | |___ |  _ <
 \___/  \____|  |_|   \___/ |____/ |_| \_||___||_|    |_____||_| \_\";

const RED: &str = "\x1b[91;40m";
const MAGENTA: &str = "\x1b[95;40m";
const LIME: &str = "\x1b[92;40m";
const RESET: &str = "\x1b[0m";
const COLUMN_WIDTH: usize = 26;

macro_rules! menu_line {
    ($($args:tt)*) => {
        anstream::println!("{LIME}{}{RESET}", format_args!($($args)*))
    };
}

pub async fn run() -> Result<RunStatus> {
    let mut page = 1;
    loop {
        if io::stdout().is_terminal() {
            anstream::print!("\x1b[2J\x1b[H");
        }
        print_banner();
        match page {
            1 => print_tools_page(),
            _ => print_info_page(),
        }
        print_footer(page);

        let Some(choice) = shell_prompt()? else {
            return Ok(RunStatus::Success);
        };
        if choice.is_empty() {
            continue;
        }
        match choice.to_ascii_lowercase().as_str() {
            "e" => return Ok(RunStatus::Success),
            "n" if page == 1 => {
                page = 2;
                continue;
            }
            "b" if page == 2 => {
                page = 1;
                continue;
            }
            _ => {}
        }
        let Ok(number) = choice.parse::<u8>() else {
            invalid_choice();
            continue;
        };
        let result = match (page, number) {
            (_, 0) => return Ok(RunStatus::Success),
            (1, 1) => schedule_name().await,
            (1, 2) => account_check().await,
            (1, 3) => snipe::simulate(Scenario::Success.outcome(), &Terminal)
                .await
                .map(|_| ()),
            (1, 4) => clock_check().await.map(|_| ()),
            (1, 5) => benchmark::run(40, &Terminal).await.map(|_| ()),
            (1, 6) => network_ping().await,
            (1, 7) => check_token_list().await,
            (1, 8) => test_proxies().await,
            (1, 9) => watch_name().await,
            (2, 10) => {
                timing_guide();
                Ok(())
            }
            (2, 11) => file_locations(),
            (2, 12) => {
                about();
                Ok(())
            }
            (2, 13) => name_availability().await,
            (2, 14) => name_lookup().await,
            (2, 15) => {
                methods_guide();
                Ok(())
            }
            _ => {
                invalid_choice();
                continue;
            }
        };
        if let Err(error) = result {
            eprintln!("Error: {error:#}");
        }
    }
}

fn print_banner() {
    let width = TITLE
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    let border = format!("/* ++{}++ */", "-".repeat(width + 2));
    gradient_print(&border);
    for line in TITLE.lines() {
        gradient_print(&format!("/* || {line:<width$} || */"));
    }
    gradient_print(&border);
    let frame_width = width + 12;
    gradient_print(&format!("{:^frame_width$}", "O C T O S N I P E R"));
    gradient_print(&format!("{:^frame_width$}", "Minecraft Java name sniper"));
    anstream::println!();
}

fn gradient_print(line: &str) {
    let characters: Vec<char> = line.chars().collect();
    let steps = characters.len().saturating_sub(1).max(1) as f64;
    let mut output = String::with_capacity(line.len() * 20);
    for (index, character) in characters.iter().enumerate() {
        let progress = index as f64 / steps;
        let red = (255.0 + (102.0 - 255.0) * progress).round() as u8;
        let green = (11.0 * progress).round() as u8;
        let blue = (193.0 * progress).round() as u8;
        output.push_str(&format!("\x1b[38;2;{red};{green};{blue};40m{character}"));
    }
    output.push_str(RESET);
    anstream::println!("{output}");
}

fn print_tools_page() {
    print_section_headers("SNIPER", "TIMING", "LISTS");
    menu_row(
        &cell("01", "Schedule a name"),
        &cell("04", "UTC clock check"),
        &cell("07", "Test tokens"),
    );
    menu_row(
        &cell("02", "Check account"),
        &cell("05", "Measure dispatch"),
        &cell("08", "Test proxies"),
    );
    menu_row(
        &cell("03", "Offline preview"),
        &cell("06", "Network ping"),
        &cell("09", "Watch a name"),
    );
    anstream::println!();
}

fn print_info_page() {
    print_section_headers("GUIDE", "ABOUT", "NAMES");
    menu_row(
        &cell("10", "Timing guide"),
        &cell("12", "About OctoSniper"),
        &cell("14", "Look up owner"),
    );
    menu_row(
        &cell("11", "File locations"),
        &cell("13", "Availability"),
        &cell("15", "Claim methods"),
    );
    anstream::println!();
}

fn print_section_headers(left: &str, middle: &str, right: &str) {
    anstream::println!("{}{}{}", box_top(), box_top(), box_top());
    anstream::println!(
        "{}{}{}",
        box_title(left),
        box_title(middle),
        box_title(right)
    );
    anstream::println!("{}{}{}", box_bottom(), box_bottom(), box_bottom());
}

fn box_top() -> String {
    format!("{MAGENTA}╓{}╖{RESET}", "─".repeat(COLUMN_WIDTH - 2))
}

fn box_title(title: &str) -> String {
    format!("{MAGENTA}{title:^COLUMN_WIDTH$}{RESET}")
}

fn box_bottom() -> String {
    format!("{MAGENTA}╙{}╜{RESET}", "─".repeat(COLUMN_WIDTH - 2))
}

fn menu_row(left: &str, middle: &str, right: &str) {
    anstream::println!("{left}{middle}{right}");
}

fn cell(number: &str, label: &str) -> String {
    let plain = format!("├─ [{number}] {label}");
    let padding = " ".repeat(COLUMN_WIDTH.saturating_sub(plain.chars().count()));
    format!("{RED}├─ [{MAGENTA}{number}{RED}] {label}{padding}{RESET}")
}

fn print_footer(page: u8) {
    let keys = if page == 1 {
        "[N] Next | [E] Exit"
    } else {
        "[B] Back | [E] Exit"
    };
    anstream::println!("{RED}{keys:>width$}{RESET}", width = COLUMN_WIDTH * 3);
}

fn shell_prompt() -> Result<Option<String>> {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "user".to_owned());
    anstream::print!("{LIME}┌──({user}@OctoSniper)─[~/main]\n └─$ {RESET}");
    io::stdout().flush()?;
    let mut input = String::new();
    if io::stdin().read_line(&mut input)? == 0 {
        return Ok(None);
    }
    Ok(Some(input.trim().to_owned()))
}

fn invalid_choice() {
    anstream::println!("{RED}[!] Invalid choice. Pick a listed number, N, B, or E.{RESET}");
}

fn timing_guide() {
    section("NAMEMC TIMING GUIDE");
    println!(
        "  Each NameMC bound is guarded for {} seconds before and after, so a drop near either",
        NAMEMC_GUARD.num_seconds()
    );
    println!("  end of the window is contested. Overlapping guards merge into one continuous run.");
    println!(
        "  If the earliest bound has passed, retrying starts now and the latest bound is still"
    );
    println!("  guarded. Keep the app running with tokens that remain valid at the later time.");
}

fn methods_guide() {
    section("CLAIM METHODS");
    println!("  Rename          Accounts with a Java profile change their name (PUT).");
    println!("  Profile create  Accounts without a profile yet create it with the name (POST).");
    println!("                  Token lists detect this automatically for each account.");
    println!("  Scheduled       Claim at an exact time, a short range, or a guarded drop window.");
    println!("  Watch           Poll availability and claim the moment the name frees up.");
    println!("  Details in docs/methods.md.");
}

fn file_locations() -> Result<()> {
    section("FILE LOCATIONS");
    println!("  Tokens   {}", default_list_path("tokens.txt")?.display());
    println!("  Proxies  {}", default_list_path("proxies.txt")?.display());
    println!("  Logs     shown at the start of each live run");
    Ok(())
}

fn about() {
    section("ABOUT");
    println!("  OctoSniper {}", env!("CARGO_PKG_VERSION"));
    println!("  {}", env!("CARGO_PKG_REPOSITORY"));
    println!("  {}", env!("CARGO_PKG_LICENSE"));
}

async fn test_proxies() -> Result<()> {
    section("TEST PROXIES");
    println!("Use one proxy per line: host:port, host:port@username:password, or an HTTP(S) URL.");
    let Some(path) = list_path("proxies.txt")? else {
        return Ok(());
    };
    let working = path.with_file_name("proxies_working.txt");
    println!("Exports retain any proxy credentials.");
    menu_line!("  1  Export to {}", working.display());
    menu_line!("  0  Test only");
    let output = match prompt("Export choice or custom file path (Enter to skip) > ")?.as_deref() {
        None | Some("" | "0") => None,
        Some("1") => Some(working),
        Some(path) => Some(file_path(path)),
    };
    proxies::check_file(&path, output.as_deref(), &Terminal).await?;
    Ok(())
}

fn list_path(filename: &str) -> Result<Option<PathBuf>> {
    let default = default_list_path(filename)?;
    println!("Default list  {}", default.display());
    let path = match prompt("List path (Enter for default, 0 to go back) > ")?.as_deref() {
        None | Some("0") => return Ok(None),
        Some("") => default,
        Some(path) => file_path(path),
    };
    if path
        .metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        bail!(
            "List file missing at {}\nCopy {filename}.example to that path, then add your entries.",
            std::path::absolute(&path)?.display()
        );
    }
    Ok(Some(path))
}

fn file_path(path: &str) -> PathBuf {
    PathBuf::from(
        path.strip_prefix('"')
            .and_then(|path| path.strip_suffix('"'))
            .unwrap_or(path),
    )
}

async fn account_check() -> Result<()> {
    require_terminal()?;
    check_account(false).await?;
    Ok(())
}

async fn check_token_list() -> Result<()> {
    require_terminal()?;
    section("TEST BEARER TOKENS");
    println!("Save one Minecraft Services bearer token per line in tokens.txt.");
    if let Some(path) = list_path("tokens.txt")? {
        accounts::check_file(&path, http::client()?, &Terminal).await?;
    }
    Ok(())
}

async fn choose_live_accounts(target: &str) -> Result<Option<Vec<LiveAccount>>> {
    section("CHOOSE ACCOUNTS");
    loop {
        menu_line!("  1  Paste one token");
        menu_line!("  2  Use all eligible accounts from tokens.txt");
        menu_line!("  0  Back to main menu");
        match prompt("Choose 0–2 > ")?.as_deref() {
            None | Some("" | "0") => return Ok(None),
            Some("1") => {
                let minecraft = Minecraft::new(http::client()?, read_token(false)?)?;
                let account = setup::single_account(minecraft, target).await?;
                return Ok(Some(vec![account]));
            }
            Some("2") => {
                let Some(path) = list_path("tokens.txt")? else {
                    continue;
                };
                return Ok(Some(
                    setup::accounts_from_file(&path, target, &Terminal).await?,
                ));
            }
            _ => println!("Choose one of the numbers above."),
        }
    }
}

async fn schedule_name() -> Result<()> {
    section("SCHEDULE A NAME CHANGE");
    let name = loop {
        let Some(value) = prompt("Target Java username (Enter to go back) > ")? else {
            return Ok(());
        };
        if value.is_empty() {
            return Ok(());
        }
        match parse_name(&value) {
            Ok(name) => break name,
            Err(error) => println!("{error}"),
        }
    };

    let mut timing = Timing::Absolute(None);
    let estimate = if name.len() == 3 {
        println!("Looking up {name} on 3NAME...");
        timing = sync::preview(&Session::unlogged(&Terminal)).await;
        let clock = timing.current().unwrap_or_default();
        match drops::lookup(&http::client()?, &name, || clock.now()).await {
            Ok(window) => {
                print_lines(window_lines(&name, &window, "3NAME estimate"));
                if window.end - window.start > TimeDelta::seconds(30) {
                    println!(
                        "This window spans over 30 seconds. Use the retry guard or choose a specific time below."
                    );
                }
                Some(window)
            }
            Err(error) => {
                println!("3NAME estimate unavailable. {error:#}");
                None
            }
        }
    } else {
        println!("3NAME tracks three-character names. Choose a time below.");
        None
    };
    let Some((plan, timing)) = choose_time(estimate, timing)? else {
        return Ok(());
    };

    let first = plan.slots[0];
    section("Offline preview");
    println!("  Target     {name}");
    if matches!(timing, Timing::Relative(_)) {
        println!("  Timing     Two minutes from selection");
    } else {
        print_lines(plan_lines(&plan));
        if plan.slots.len() > 1 {
            println!(
                "  If Minecraft reports the name unavailable, OctoSniper keeps retrying instead of waiting idly for the next bound."
            );
            println!(
                "  NameMC bounds are guarded for {} seconds before and after, and overlapping guards merge so a name taken near either bound is still contested.",
                NAMEMC_GUARD.num_seconds()
            );
        }
    }
    loop {
        menu_line!("  1  Continue to live setup");
        menu_line!("  0  Back to main menu");
        match prompt("Choose 0 or 1 > ")?.as_deref() {
            None | Some("" | "0") => return Ok(()),
            Some("1") => break,
            _ => println!("Choose 0 or 1."),
        }
    }

    require_terminal()?;
    ensure!(
        plan.can_start(timing.earliest_now()),
        "That time has already passed."
    );
    let Some(accounts) = choose_live_accounts(&name).await? else {
        return Ok(());
    };
    ensure!(
        plan.can_start(timing.earliest_now()),
        "That time has already passed."
    );

    section("CONFIRM LIVE CLAIM");
    for account in &accounts {
        println!("  Account  {}  ({})", account.label, account.method.label());
    }
    if accounts.len() > 1 {
        println!(
            "  Requests Up to {} per attempt, one per eligible profile",
            accounts.len()
        );
    }
    println!("  Target   {name}");
    if let Timing::Relative(clock) = timing {
        println!(
            "  Time     In about {} seconds",
            (first - clock.now()).num_seconds().max(0)
        );
    } else if plan.slots.len() > 1 {
        print_lines(plan_lines(&plan));
    } else {
        println!("  Time     {}", utc(first));
    }
    if !confirmed()? {
        return Ok(());
    }
    let run = ScheduledRun {
        accounts,
        name: &name,
        plan: &plan,
        interval: Duration::from_secs(10),
        timing,
    };
    snipe::run_scheduled(run, &Terminal, ctrl_c()).await?;
    Ok(())
}

fn confirmed() -> Result<bool> {
    if prompt("Type RENAME to confirm, or press Enter to cancel > ")?.as_deref() == Some("RENAME") {
        return Ok(true);
    }
    println!("Live claim cancelled.");
    Ok(false)
}

fn choose_time(estimate: Option<DropWindow>, timing: Timing) -> Result<Option<(Plan, Timing)>> {
    loop {
        let now = timing.now_or_system();
        let latest = estimate.map(|window| window.end).filter(|end| *end > now);
        let earliest = estimate
            .filter(|window| !window.in_progress && window.start < window.end)
            .map(|window| window.start)
            .filter(|start| *start > now);

        section("CHOOSE A TIME");
        menu_line!("  1  Two minutes from now");
        menu_line!("  2  Paste a NameMC drop window or enter a time");
        if latest.is_some() {
            let window = estimate.expect("latest implies an estimate");
            menu_line!(
                "  3  Use 3NAME window with retries   {} through {}",
                utc(window.start),
                utc(window.end)
            );
        }
        if let Some(time) = earliest {
            menu_line!("  4  Use 3NAME Earliest {}", utc(time));
        }
        if let Some(time) = latest {
            menu_line!("  5  Use 3NAME Latest   {}", utc(time));
        }
        menu_line!("  0  Back to main menu");
        let plan = match prompt("Timing choice > ")?.as_deref() {
            None | Some("0") => return Ok(None),
            Some("1") => {
                let clock = Clock::anchored(TimeDelta::zero());
                return Ok(Some((
                    Plan::at(clock.now() + TimeDelta::minutes(2)),
                    Timing::Relative(clock),
                )));
            }
            Some("2") => {
                let Some(plan) = choose_manual_time(timing)? else {
                    continue;
                };
                plan
            }
            Some("3") if latest.is_some() => {
                let window = estimate.expect("latest implies an estimate");
                match Plan::from_namemc(window, now) {
                    Ok(plan) => plan,
                    Err(error) => {
                        println!("{error}");
                        continue;
                    }
                }
            }
            Some("4") if earliest.is_some() => Plan::at(earliest.unwrap()),
            Some("5") if latest.is_some() => Plan::at(latest.unwrap()),
            _ => {
                println!("Choose one of the numbers above.");
                continue;
            }
        };
        if plan
            .slots
            .last()
            .is_some_and(|time| *time > timing.earliest_now())
        {
            return Ok(Some((plan, timing)));
        }
        println!("That time has already passed. Choose another time.");
    }
}

fn choose_manual_time(timing: Timing) -> Result<Option<Plan>> {
    println!("Paste one NameMC timestamp or both lines from its Drop Window.");
    println!("Example  11/9/2026 • 2:38:39 PM");
    println!("Exact times also accept RFC 3339 with an offset or Unix milliseconds.");
    let Some(mut first) = prompt("Time or first window line (Enter to go back) > ")? else {
        return Ok(None);
    };
    if first
        .trim_end_matches(':')
        .eq_ignore_ascii_case("Drop Window")
    {
        let Some(value) = prompt("First window line > ")? else {
            return Ok(None);
        };
        first = value;
    }
    if first.is_empty() {
        return Ok(None);
    }
    if let Ok(time) = parse_time(&first) {
        return Ok(Some(Plan::at(time)));
    }
    let first = match drops::parse_namemc_time(&first) {
        Ok(time) => time,
        Err(error) => {
            println!("{error}");
            return Ok(None);
        }
    };
    let Some(last) = prompt("Last window line (Enter for one time) > ")? else {
        return Ok(None);
    };
    let last = if last.is_empty() {
        None
    } else {
        match drops::parse_namemc_time(&last) {
            Ok(time) => Some(time),
            Err(error) => {
                println!("{error}");
                return Ok(None);
            }
        }
    };
    let Some(zone) = prompt("NameMC time zone (Enter for this computer, or UTC / ±HH:MM) > ")?
    else {
        return Ok(None);
    };
    let window = match drops::namemc_window(first, last, &zone) {
        Ok(window) => window,
        Err(error) => {
            println!("{error}");
            return Ok(None);
        }
    };
    if window.start == window.end {
        return Ok(Some(Plan::at(window.start)));
    }

    println!("NameMC drop window (UTC)");
    println!("  Earliest  {}", utc(window.start));
    println!("  Latest    {}", utc(window.end));
    let now = timing.now_or_system();
    match Plan::from_namemc(window, now) {
        Ok(plan) => {
            if window.start <= now {
                println!(
                    "The earliest bound has passed. Retrying now, then guarding the latest bound."
                );
            } else if window.end - window.start <= NAMEMC_GUARD * 2 {
                println!(
                    "The bounds are within {} minutes, so retries cover the whole interval.",
                    NAMEMC_GUARD.num_minutes() * 2
                );
            }
            Ok(Some(plan))
        }
        Err(error) => {
            println!("{error}");
            Ok(None)
        }
    }
}

fn section(title: &str) {
    println!();
    anstream::println!("{MAGENTA}  {title}{RESET}");
}

fn prompt(label: &str) -> Result<Option<String>> {
    anstream::print!("{LIME}  {label}{RESET}");
    io::stdout().flush()?;
    let mut input = String::new();
    if io::stdin().read_line(&mut input)? == 0 {
        return Ok(None);
    }
    Ok(Some(input.trim().to_owned()))
}

fn require_terminal() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "Open OctoSniper in a terminal to use a Minecraft account."
    );
    Ok(())
}

async fn network_ping() -> Result<()> {
    section("NETWORK PING");
    network::probe(&http::client()?, network::DEFAULT_PROBES, &Terminal).await?;
    println!("  Pass the suggested value to `snipe --lead` to send each request that much early.");
    Ok(())
}

fn name_prompt() -> Result<Option<String>> {
    loop {
        let Some(value) = prompt("Java username (Enter to go back) > ")? else {
            return Ok(None);
        };
        if value.is_empty() {
            return Ok(None);
        }
        match parse_name(&value) {
            Ok(name) => return Ok(Some(name)),
            Err(error) => println!("{error}"),
        }
    }
}

async fn name_availability() -> Result<()> {
    section("NAME AVAILABILITY");
    require_terminal()?;
    if let Some(name) = name_prompt()? {
        availability(&name, false).await?;
    }
    Ok(())
}

async fn name_lookup() -> Result<()> {
    section("LOOK UP OWNER");
    if let Some(name) = name_prompt()? {
        lookup(&name).await?;
    }
    Ok(())
}

async fn watch_name() -> Result<()> {
    section("WATCH A NAME");
    let Some(name) = name_prompt()? else {
        return Ok(());
    };
    let Some(tracking) = choose_watch_window(&name).await? else {
        return Ok(());
    };
    require_terminal()?;
    menu_line!("  1  Report only, using one pasted token");
    menu_line!("  2  Claim it as soon as it frees up");
    menu_line!("  0  Back to main menu");
    let options = WatchOptions::default();
    let start = async |target: WatchTarget<'_>| match &tracking {
        Some(tracking) => watch::run_window(&name, target, tracking, &Terminal, ctrl_c()).await,
        None => watch::run(&name, target, &options, &Terminal, ctrl_c()).await,
    };
    match prompt("Choose 0–2 > ")?.as_deref() {
        Some("1") => {
            let checker = Minecraft::new(http::client()?, read_token(false)?)?;
            start(WatchTarget::Notify { checker: &checker }).await?;
        }
        Some("2") => {
            let Some(accounts) = choose_live_accounts(&name).await? else {
                return Ok(());
            };
            section("CONFIRM LIVE WATCH");
            for account in &accounts {
                println!("  Account  {}  ({})", account.label, account.method.label());
            }
            println!("  Target   {name}");
            if !confirmed()? {
                return Ok(());
            }
            start(WatchTarget::Claim {
                accounts: &accounts,
            })
            .await?;
        }
        _ => {}
    }
    Ok(())
}

/// Asks when the name drops. `Some(None)` means no known window: watch for 24 hours.
async fn choose_watch_window(name: &str) -> Result<Option<Option<DropWatch>>> {
    menu_line!("  1  No known drop time (check every 30 s for 24 h)");
    menu_line!("  2  NameMC drop window (check every 10 s through the window)");
    menu_line!("  3  3NAME estimate (three-character names)");
    menu_line!("  0  Back to main menu");
    let source = match prompt("Choose 0–3 > ")?.as_deref() {
        Some("1") => return Ok(Some(None)),
        Some("2") => {
            println!("Paste the lines from NameMC's Drop Window. Example  11/9/2026 • 2:38:39 PM");
            let Some(first) = prompt("First window line > ")?.filter(|line| !line.is_empty())
            else {
                return Ok(None);
            };
            let Some(last) = prompt("Last window line (Enter for one time) > ")? else {
                return Ok(None);
            };
            let Some(zone) =
                prompt("NameMC time zone (Enter for this computer, or UTC / ±HH:MM) > ")?
            else {
                return Ok(None);
            };
            WindowSource::NameMc { first, last, zone }
        }
        Some("3") => WindowSource::ThreeName,
        _ => return Ok(None),
    };
    let tracking = match watch::resolve_window(name, source, &Terminal).await {
        Ok(window) => DropWatch::new(window),
        Err(error) => {
            println!("{error:#}");
            return Ok(None);
        }
    };
    if let Err(error) = tracking.validate(chrono::Utc::now()) {
        println!("{error:#}");
        return Ok(None);
    }
    Ok(Some(Some(tracking)))
}
