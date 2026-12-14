//! Watch mode: poll a name's availability and claim it the moment it frees up.
//!
//! Useful when no drop time is known. Accounts are verified before the first
//! poll and again every 15 minutes, so the claim requests are already built
//! and the connection is warm when the name turns available. Polling is a
//! read on the first account's token, spaced at least 10 seconds apart, and
//! an HTTP 429 pauses for the time Minecraft asks for.

use std::{cell::Cell, future::Future, time::Duration};

use anyhow::{Result, ensure};
use tokio::time::{Instant, sleep};

use super::{LiveAccount, finish, group, level_of, open_session, status_of};
use crate::{
    RunStatus,
    api::{Availability, Minecraft, ReadRateLimit},
    format::outcome_message,
    report::{Level, Reporter, Session},
    timing::plan::MIN_INTERVAL,
};

pub const DEFAULT_EVERY: Duration = Duration::from_secs(30);
pub const MAX_WATCH: Duration = Duration::from_secs(7 * 24 * 3600);
const REVERIFY_EVERY: Duration = Duration::from_secs(15 * 60);
const MAX_CONSECUTIVE_ERRORS: u32 = 5;

pub struct WatchOptions {
    /// Time between availability checks. At least 10 seconds.
    pub every: Duration,
    /// Give up after this long.
    pub limit: Duration,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            every: DEFAULT_EVERY,
            limit: Duration::from_secs(24 * 3600),
        }
    }
}

impl WatchOptions {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.every >= MIN_INTERVAL,
            "Check at most once every {} seconds.",
            MIN_INTERVAL.as_secs()
        );
        ensure!(
            !self.limit.is_zero() && self.limit <= MAX_WATCH,
            "Watch for at most 7 days."
        );
        Ok(())
    }
}

/// What a watch run does when the name frees up.
pub enum WatchTarget<'a> {
    /// Only report it. `checker` is the token used for availability reads.
    Notify { checker: &'a Minecraft },
    /// Claim it with these accounts. The first account's token reads availability.
    Claim { accounts: &'a [LiveAccount] },
}

pub async fn run(
    name: &str,
    target: WatchTarget<'_>,
    options: &WatchOptions,
    reporter: &dyn Reporter,
    cancel: impl Future<Output = ()>,
) -> Result<RunStatus> {
    options.validate()?;
    let session = match target {
        WatchTarget::Claim { .. } => open_session(reporter),
        WatchTarget::Notify { .. } => Session::unlogged(reporter),
    };
    session.record(format_args!("Watching {name}."));
    let in_flight = Cell::new(false);
    let result = tokio::select! {
        biased;
        () = cancel => Ok(RunStatus::Cancelled),
        result = watch(name, &target, options, &in_flight, &session) => result,
    };
    finish(&session, &result, in_flight.get());
    result
}

async fn watch(
    name: &str,
    target: &WatchTarget<'_>,
    options: &WatchOptions,
    in_flight: &Cell<bool>,
    session: &Session<'_>,
) -> Result<RunStatus> {
    let (checker, accounts) = match target {
        WatchTarget::Notify { checker } => (*checker, None),
        WatchTarget::Claim { accounts } => {
            ensure!(!accounts.is_empty(), "Choose at least one account.");
            (&accounts[0].minecraft, Some(*accounts))
        }
    };

    let mut armed = Vec::new();
    let mut verified_at = Instant::now();
    if let Some(accounts) = accounts {
        armed = verify(accounts, name, session).await?;
        verified_at = Instant::now();
    }

    let started = Instant::now();
    let mut errors = 0;
    let mut checks: u64 = 0;
    session.info(format_args!(
        "Checking {name} every {} seconds for up to {}.",
        options.every.as_secs(),
        human(options.limit)
    ));
    loop {
        let poll = Instant::now();
        match checker.availability(name).await {
            Ok(Availability::Available) => {
                let Some(accounts) = accounts else {
                    session.say(Level::Success, format_args!("{name} is available now."));
                    return Ok(RunStatus::Success);
                };
                session.say(
                    Level::Success,
                    format_args!("{name} is available. Claiming."),
                );
                if armed.is_empty() {
                    armed = verify(accounts, name, session).await?;
                }
                in_flight.set(true);
                let batch = group::dispatch(&mut armed, name).await;
                in_flight.set(false);
                for result in &batch.details {
                    session.say(
                        level_of(&result.outcome),
                        format_args!(
                            "{}  {}",
                            result.label,
                            outcome_message(&result.outcome, false)
                        ),
                    );
                }
                return Ok(status_of(&batch.outcome));
            }
            Ok(Availability::NotAllowed) => {
                session.say(
                    Level::Error,
                    format_args!("Minecraft blocks the name {name}. It cannot be claimed."),
                );
                return Ok(RunStatus::Failed);
            }
            Ok(Availability::Taken) => {
                errors = 0;
                checks += 1;
                if checks == 1 || checks.is_multiple_of(20) {
                    session.show(
                        Level::Info,
                        format_args!("{name} is still taken after {checks} check(s)."),
                    );
                }
            }
            Err(error) => {
                if let Some(limit) = error.downcast_ref::<ReadRateLimit>() {
                    let pause = limit
                        .0
                        .unwrap_or(Duration::from_secs(60))
                        .max(options.every);
                    session.warn(format_args!(
                        "{limit}. Pausing checks for {} seconds.",
                        pause.as_secs()
                    ));
                    sleep(pause).await;
                    continue;
                }
                errors += 1;
                session.warn(format_args!("Availability check failed. {error:#}"));
                ensure!(
                    errors < MAX_CONSECUTIVE_ERRORS,
                    "Stopping after {MAX_CONSECUTIVE_ERRORS} failed checks in a row."
                );
            }
        }

        if started.elapsed() >= options.limit {
            session.say(
                Level::Warn,
                format_args!(
                    "{name} did not become available within {}.",
                    human(options.limit)
                ),
            );
            return Ok(RunStatus::Failed);
        }
        if let Some(accounts) = accounts
            && verified_at.elapsed() >= REVERIFY_EVERY
        {
            armed = verify(accounts, name, session).await?;
            verified_at = Instant::now();
        }
        let next = poll + options.every;
        session.countdown(next.saturating_duration_since(Instant::now()));
        tokio::time::sleep_until(next).await;
    }
}

async fn verify<'a>(
    accounts: &'a [LiveAccount],
    name: &'a str,
    session: &Session<'_>,
) -> Result<Vec<group::ArmedAccount<'a>>> {
    let prepared = group::prepare(accounts, name, 1)?;
    let (armed, skipped) = group::preflight(prepared, name).await?;
    for note in skipped {
        session.warn(note);
    }
    session.show(
        Level::Info,
        format_args!("{} account(s) verified and armed.", armed.len()),
    );
    Ok(armed)
}

fn human(duration: Duration) -> String {
    let minutes = duration.as_secs() / 60;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;
    use crate::report::Silent;

    fn serve(
        replies: Vec<(&'static str, &'static str)>,
    ) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    request.push_str(&line);
                }
                let length = request
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length:")
                            .map(|n| n.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                std::io::Read::read_exact(&mut reader, &mut vec![0; length]).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                requests.push(request.lines().next().unwrap().to_owned());
            }
            requests
        });
        (origin, server)
    }

    fn minecraft(origin: &str) -> Minecraft {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        Minecraft::with_test_origin(client, "fixture-token".into(), origin.into()).unwrap()
    }

    #[test]
    fn rejects_fast_polling_and_long_watches() {
        let fast = WatchOptions {
            every: Duration::from_secs(5),
            ..WatchOptions::default()
        };
        assert!(fast.validate().is_err());
        let long = WatchOptions {
            limit: MAX_WATCH + Duration::from_secs(1),
            ..WatchOptions::default()
        };
        assert!(long.validate().is_err());
        assert!(WatchOptions::default().validate().is_ok());
    }

    #[tokio::test]
    async fn notifies_once_the_name_turns_available() {
        let (origin, server) = serve(vec![
            ("200 OK", r#"{"status":"DUPLICATE"}"#),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
        ]);
        let checker = minecraft(&origin);
        // Call the loop directly: `run` would enforce the 10-second minimum.
        let options = WatchOptions {
            every: Duration::from_millis(20),
            ..WatchOptions::default()
        };
        let status = watch(
            "Test_Name",
            &WatchTarget::Notify { checker: &checker },
            &options,
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Success);
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn claims_with_a_new_profile_when_available() {
        let (origin, server) = serve(vec![
            ("404 Not Found", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
            (
                "200 OK",
                r#"{"id":"853c80ef3c3749fdaa49938b674adae6","name":"Test_Name"}"#,
            ),
        ]);
        let accounts = [LiveAccount::create("fresh account", minecraft(&origin))];
        let status = watch(
            "Test_Name",
            &WatchTarget::Claim {
                accounts: &accounts,
            },
            &WatchOptions::default(),
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Success);
        let requests = server.join().unwrap();
        assert_eq!(
            requests,
            [
                "GET /minecraft/profile HTTP/1.1",
                "GET /minecraft/profile/name/Test_Name/available HTTP/1.1",
                "POST /minecraft/profile HTTP/1.1",
            ]
        );
    }

    #[tokio::test]
    async fn stops_on_a_blocked_name() {
        let (origin, server) = serve(vec![("200 OK", r#"{"status":"NOT_ALLOWED"}"#)]);
        let checker = minecraft(&origin);
        let status = run(
            "Test_Name",
            WatchTarget::Notify { checker: &checker },
            &WatchOptions::default(),
            &Silent,
            std::future::pending(),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Failed);
        server.join().unwrap();
    }
}
