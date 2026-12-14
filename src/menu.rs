use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
};

use anyhow::{Result, bail, ensure};
use chrono::{TimeDelta, Utc};
use uuid::Uuid;

use crate::{
    Scenario, Timing, accounts, benchmark, can_start_before_clock_check, check_account,
    claim_group::LiveAccount,
    clock_check, default_list_path, drops,
    drops::DropWindow,
    http_client, live,
    minecraft::Minecraft,
    parse_name, parse_time, preview_timing, proxies, read_token,
    schedule::{Clock, NAMEMC_GUARD, Plan},
    show_plan, show_window, simulate, time_sync, utc,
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

pub async fn run() -> Result<u8> {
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
            return Ok(0);
        };
        if choice.is_empty() {
            continue;
        }
        match choice.to_ascii_lowercase().as_str() {
            "e" => return Ok(0),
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
            (_, 0) => return Ok(0),
            (1, 1) => schedule_name().await,
            (1, 2) => account_check().await,
            (1, 3) => simulate(Scenario::Success).await.map(|_| ()),
            (1, 4) => clock_check().await.map(|_| ()),
            (1, 5) => benchmark::run(benchmark::DEFAULT_SAMPLES).await.map(|_| ()),
            (1, 6 | 9) => {
                println!("Coming soon.");
                Ok(())
            }
            (1, 7) => check_token_list().await,
            (1, 8) => test_proxies().await,
            (2, 10) => {
                timing_guide();
                Ok(())
            }
            (2, 11) => file_locations(),
            (2, 12) => {
                about();
                Ok(())
            }
            (2, 13..=15) => {
                println!("Coming soon.");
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
        &cell("06", "Coming soon..."),
        &cell("09", "Coming soon..."),
    );
    anstream::println!();
}

fn print_info_page() {
    print_section_headers("GUIDE", "ABOUT", "SYSTEM");
    menu_row(
        &cell("10", "Timing guide"),
        &cell("12", "About OctoSniper"),
        &cell("14", "Coming soon..."),
    );
    menu_row(
        &cell("11", "File locations"),
        &cell("13", "Coming soon..."),
        &cell("15", "Coming soon..."),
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
    proxies::check_file(&path, output.as_deref()).await?;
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
        accounts::check_file(&path, http_client()?).await?;
    }
    Ok(())
}

async fn choose_live_accounts(target: &str) -> Result<Option<Vec<(LiveAccount, String)>>> {
    section("CHOOSE ACCOUNTS");
    loop {
        menu_line!("  1  Paste one token");
        menu_line!("  2  Use all eligible profiles from tokens.txt");
        menu_line!("  0  Back to main menu");
        match prompt("Choose 0–2 > ")?.as_deref() {
            None | Some("" | "0") => return Ok(None),
            Some("1") => {
                let minecraft = Minecraft::new(http_client()?, read_token(false)?)?;
                let profile = minecraft.profile().await?;
                let id = Uuid::parse_str(&profile.id)?;
                ensure!(
                    !profile.name.eq_ignore_ascii_case(target),
                    "This account already has the requested name."
                );
                return Ok(Some(vec![(LiveAccount { id, minecraft }, profile.name)]));
            }
            Some("2") => {
                let Some(path) = list_path("tokens.txt")? else {
                    continue;
                };
                let eligible = accounts::check_file(&path, http_client()?)
                    .await?
                    .into_eligible_accounts(target)?;
                return Ok(Some(
                    eligible
                        .into_iter()
                        .map(|account| {
                            (
                                LiveAccount {
                                    id: account.id,
                                    minecraft: account.minecraft,
                                },
                                account.profile.name,
                            )
                        })
                        .collect(),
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
        timing = preview_timing().await;
        let clock = timing.current().unwrap_or_default();
        match drops::lookup(&http_client()?, &name, || clock.now()).await {
            Ok(window) => {
                show_window(&name, &window, "3NAME estimate");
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
        show_plan(&plan);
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
        can_start_before_clock_check(&plan, timing),
        "That time has already passed."
    );
    let Some(accounts) = choose_live_accounts(&name).await? else {
        return Ok(());
    };
    ensure!(
        can_start_before_clock_check(&plan, timing),
        "That time has already passed."
    );

    section("CONFIRM LIVE RENAME");
    for (account, profile) in &accounts {
        println!("  Account  {profile} ({})", account.id);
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
        show_plan(&plan);
    } else {
        println!("  Time     {}", utc(first));
    }
    if prompt("Type RENAME to confirm, or press Enter to cancel > ")?.as_deref() != Some("RENAME") {
        println!("Live rename cancelled.");
        return Ok(());
    }
    let accounts = accounts.into_iter().map(|(account, _)| account).collect();
    live(accounts, &name, &plan, 10, timing).await?;
    Ok(())
}

fn choose_time(estimate: Option<DropWindow>, timing: Timing) -> Result<Option<(Plan, Timing)>> {
    loop {
        let now = timing.current().map_or_else(|_| Utc::now(), Clock::now);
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
        let earliest_now = timing
            .current()
            .map_or_else(|_| Utc::now() - time_sync::MAX_OFFSET, Clock::now);
        if plan.slots.last().is_some_and(|time| *time > earliest_now) {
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
    let now = timing.current().map_or_else(|_| Utc::now(), Clock::now);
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
