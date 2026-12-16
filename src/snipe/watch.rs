//! Watch mode: track a name's availability and claim it the moment it frees up.
//!
//! - [`run`] polls from now for a fixed time. Use it when no drop time is known.
//! - [`run_window`] tracks a name through its drop window. Minecraft releases a
//!   dropping name at an unpredictable moment inside the window, so polling
//!   starts a guard margin before the window opens and stops a guard margin
//!   after it closes. Nothing is read before that.
//!
//! Accounts are verified a minute before polling starts and again every 15
//! minutes, so the claim requests are already built and the connection is warm
//! when the name turns available. Polls read availability with the first
//! account's token and are spaced at least 10 seconds apart.
//!
//! Checks are paced to stay under Minecraft's observed limits (see
//! [`CHECK_LIMITS`]): about 2 checks per 30 seconds, 20 requests per 5 minutes
//! per account and 40 checks per 24 hours per IP. The daily cap dominates, so
//! the checks a run plans are spread evenly over its tracking period: a drop at
//! a random moment in a window is then caught soonest on average. The count
//! is kept per run; checks from other runs or tools on the same IP are not seen.
//!
//! A rate limit never ends a run. It is waited out, never worked around:
//! - An HTTP 429 on a check pauses checks for the Retry-After time, or, when
//!   Minecraft sends none, for a backoff that doubles from 30 seconds to 5 minutes.
//! - An HTTP 429 on the claim itself waits the same way, checks the name again
//!   and claims again while it is still available, as often as it takes.
//! - When a pause or the check budget runs past the end of the tracking
//!   period, the run waits it out and checks once more: a name that dropped
//!   during the block is often still free. It keeps claiming while the name is
//!   available, and stops at the first check that finds it taken, or
//!   [`MAX_OVERTIME`] after the period ends.

use std::{cell::Cell, collections::VecDeque, future::Future, time::Duration};

use anyhow::{Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use tokio::time::{Instant, sleep_until};

use super::{LiveAccount, finish, group, level_of, open_session, status_of};
use crate::{
    RunStatus,
    api::{Availability, ClaimOutcome, Minecraft, ReadRateLimit},
    drops::{self, DropWindow},
    format::{outcome_message, utc, window_lines},
    http,
    report::{Level, Reporter, Session},
    timing::{plan::MIN_INTERVAL, sync},
};

/// Poll spacing for [`run`].
pub const DEFAULT_EVERY: Duration = Duration::from_secs(30);
/// Poll spacing inside a drop window: the fastest the run allows.
pub const WINDOW_EVERY: Duration = MIN_INTERVAL;
/// Polling margin on each side of a drop window (same as the NameMC guard).
pub const DEFAULT_GUARD: Duration = Duration::from_secs(180);
pub const MAX_GUARD: Duration = Duration::from_secs(30 * 60);
pub const MAX_WATCH: Duration = Duration::from_secs(7 * 24 * 3600);
const REVERIFY_EVERY: Duration = Duration::from_secs(15 * 60);
/// How long before the first poll the accounts are verified.
const ARM_AHEAD: Duration = Duration::from_secs(60);
const MAX_CONSECUTIVE_ERRORS: u32 = 5;
/// How long past the tracking period a run keeps waiting out rate limits.
pub const MAX_OVERTIME: Duration = Duration::from_secs(24 * 3600);
const BACKOFF_START: Duration = Duration::from_secs(30);
const BACKOFF_MAX: Duration = Duration::from_secs(5 * 60);
const DAY: Duration = Duration::from_secs(24 * 3600);

/// Most availability checks one run sends per rolling period. Taken a little
/// under Minecraft's observed limits (~2–3 per 30 s, ~20 requests per 5 min
/// per account, ~40 per 24 h per IP) to leave room for account reads.
pub const CHECK_LIMITS: [(Duration, usize); 3] = [
    (Duration::from_secs(30), 2),
    (Duration::from_secs(5 * 60), 18),
    (DAY, 40),
];
/// Checks a run plans to spread over its tracking period. The rest of the
/// daily allowance is kept for re-checks after a rate-limited claim.
pub const PLANNED_CHECKS: u32 = 36;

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

/// Tracking a name through its drop window.
#[derive(Clone, Copy, Debug)]
pub struct DropWatch {
    pub window: DropWindow,
    /// Time between availability checks. At least 10 seconds.
    pub every: Duration,
    /// Extra polling before the window opens and after it closes, to cover
    /// clock differences and drops that land just outside the reported window.
    pub guard: Duration,
}

impl DropWatch {
    pub fn new(window: DropWindow) -> Self {
        Self {
            window,
            every: WINDOW_EVERY,
            guard: DEFAULT_GUARD,
        }
    }

    /// The first and last poll times: the window widened by the guard.
    pub fn bounds(&self) -> (DateTime<Utc>, DateTime<Utc>) {
        let guard =
            TimeDelta::from_std(self.guard.min(MAX_GUARD)).expect("guard fits in TimeDelta");
        (self.window.start - guard, self.window.end + guard)
    }

    pub fn validate(&self, now: DateTime<Utc>) -> Result<()> {
        ensure!(
            self.every >= MIN_INTERVAL,
            "Check at most once every {} seconds.",
            MIN_INTERVAL.as_secs()
        );
        ensure!(
            self.guard <= MAX_GUARD,
            "Use a guard of at most {} minutes.",
            MAX_GUARD.as_secs() / 60
        );
        let (_, until) = self.bounds();
        ensure!(
            until > now,
            "The drop window for this name has already closed."
        );
        ensure!(
            (until - now).to_std().is_ok_and(|ahead| ahead <= MAX_WATCH),
            "Track a drop window at most 7 days ahead."
        );
        Ok(())
    }
}

/// Where a drop window comes from.
pub enum WindowSource {
    /// Explicit bounds. Without `end` the window is a single instant.
    Manual {
        start: DateTime<Utc>,
        end: Option<DateTime<Utc>>,
    },
    /// NameMC "Drop Window" lines as shown on the site, in `zone`
    /// (`local`, `UTC`, or `±HH:MM`). `last` may be empty.
    NameMc {
        first: String,
        last: String,
        zone: String,
    },
    /// The 3NAME estimate for a three-character name.
    ThreeName,
}

/// Reads a drop window and reports it.
pub async fn resolve_window(
    name: &str,
    source: WindowSource,
    reporter: &dyn Reporter,
) -> Result<DropWindow> {
    let (window, label) = match source {
        WindowSource::Manual { start, end } => (DropWindow::manual(start, end)?, "manual"),
        WindowSource::NameMc { first, last, zone } => {
            let first = drops::parse_namemc_time(&first)?;
            let last = match last.trim() {
                "" => None,
                last => Some(drops::parse_namemc_time(last)?),
            };
            (drops::namemc_window(first, last, &zone)?, "NameMC")
        }
        WindowSource::ThreeName => {
            ensure!(
                name.len() == 3,
                "3NAME only tracks three-character usernames."
            );
            reporter.info(&format!("Looking up {name} on 3NAME..."));
            let timing = sync::preview(&Session::unlogged(reporter)).await;
            let clock = timing.current().unwrap_or_default();
            (
                drops::lookup(&http::client()?, name, || clock.now()).await?,
                "3NAME estimate",
            )
        }
    };
    for line in window_lines(name, &window, label) {
        reporter.info(&line);
    }
    Ok(window)
}

/// What a watch run does when the name frees up.
pub enum WatchTarget<'a> {
    /// Only report it. `checker` is the token used for availability reads.
    Notify { checker: &'a Minecraft },
    /// Claim it with these accounts. The first account's token reads availability.
    Claim { accounts: &'a [LiveAccount] },
}

/// Polls from now for `options.limit` and claims (or reports) the name once it
/// is available.
pub async fn run(
    name: &str,
    target: WatchTarget<'_>,
    options: &WatchOptions,
    reporter: &dyn Reporter,
    cancel: impl Future<Output = ()>,
) -> Result<RunStatus> {
    options.validate()?;
    let span = Span::from_now(options.limit, options.every);
    let intro = format!(
        "Checking {name} every {} for up to {}.{}",
        seconds(span.every),
        human(options.limit),
        paced_note(&span, options.every)
    );
    drive(name, target, &span, &intro, reporter, cancel).await
}

/// Waits for the drop window, polls through it and claims (or reports) the
/// name the moment it is available.
pub async fn run_window(
    name: &str,
    target: WatchTarget<'_>,
    watch: &DropWatch,
    reporter: &dyn Reporter,
    cancel: impl Future<Output = ()>,
) -> Result<RunStatus> {
    watch.validate(Utc::now())?;
    let (from, until) = watch.bounds();
    let span = Span::between(from, until, watch.every);
    let intro = format!(
        "Drop window for {name}: {} to {}. Checking every {} from {} to {}.{}",
        utc(watch.window.start),
        utc(watch.window.end),
        seconds(span.every),
        utc(from.max(Utc::now())),
        utc(until),
        paced_note(&span, watch.every)
    );
    drive(name, target, &span, &intro, reporter, cancel).await
}

/// When to poll: from `begin`, every `every`, while the next poll is not past
/// `end` and `limits` allow it.
struct Span {
    begin: Instant,
    end: Instant,
    every: Duration,
    limits: &'static [(Duration, usize)],
    /// Completes "{name} did not become available …".
    ended: String,
}

impl Span {
    fn from_now(limit: Duration, every: Duration) -> Self {
        let now = Instant::now();
        Self {
            begin: now,
            end: now + limit,
            every: paced(every, limit),
            limits: &CHECK_LIMITS,
            ended: format!("within {}", human(limit)),
        }
    }

    fn between(from: DateTime<Utc>, until: DateTime<Utc>, every: Duration) -> Self {
        let (now_utc, now) = (Utc::now(), Instant::now());
        let at = |time: DateTime<Utc>| now + (time - now_utc).to_std().unwrap_or_default();
        let (begin, end) = (at(from), at(until));
        Self {
            begin,
            end,
            every: paced(every, end - begin),
            limits: &CHECK_LIMITS,
            ended: "before its drop window closed".into(),
        }
    }
}

/// Spacing that spreads [`PLANNED_CHECKS`] per day evenly over `length`, but
/// never closer than `every`.
fn paced(every: Duration, length: Duration) -> Duration {
    every.max(length.min(DAY) / PLANNED_CHECKS)
}

fn paced_note(span: &Span, asked: Duration) -> String {
    if span.every > asked {
        format!(
            " Spaced out to stay under about {} checks a day.",
            CHECK_LIMITS[2].1
        )
    } else {
        String::new()
    }
}

fn seconds(duration: Duration) -> String {
    match duration.as_secs() {
        secs if secs >= 120 => format!("{} min {} s", secs / 60, secs % 60),
        secs => format!("{secs} seconds"),
    }
}

async fn drive(
    name: &str,
    target: WatchTarget<'_>,
    span: &Span,
    intro: &str,
    reporter: &dyn Reporter,
    cancel: impl Future<Output = ()>,
) -> Result<RunStatus> {
    let session = match target {
        WatchTarget::Claim { .. } => open_session(reporter),
        WatchTarget::Notify { .. } => Session::unlogged(reporter),
    };
    session.record(format_args!("Watching {name}."));
    session.info(intro);
    let in_flight = Cell::new(false);
    let result = tokio::select! {
        biased;
        () = cancel => Ok(RunStatus::Cancelled),
        result = track(name, &target, span, &in_flight, &session) => result,
    };
    finish(&session, &result, in_flight.get());
    result
}

async fn track(
    name: &str,
    target: &WatchTarget<'_>,
    span: &Span,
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

    let mut backoff = Backoff::default();
    let mut armed = Vec::new();
    let mut verified_at = Instant::now();
    let mut next = span.begin;
    // Whether `next` was pushed back by a rate limit.
    let mut limited = false;

    if let Some(accounts) = accounts {
        wait_until(
            span.begin.checked_sub(ARM_AHEAD).unwrap_or(span.begin),
            session,
        )
        .await;
        match arm(accounts, name, session).await? {
            Ok(ready) => {
                armed = ready;
                verified_at = Instant::now();
            }
            Err(retry_after) => {
                let pause = backoff.next(retry_after, span.every);
                session.warn(format_args!(
                    "Account checks were rate limited. Waiting {} seconds.",
                    pause.as_secs()
                ));
                next = next.max(Instant::now() + pause);
                limited = true;
            }
        }
    }

    let mut errors = 0;
    let mut checks: u64 = 0;
    let mut budget = Budget::new(span.limits);
    loop {
        let allowed = budget.earliest(next);
        if allowed > next {
            // Out of checks for now: like a 429, wait for room.
            limited = true;
            next = allowed;
        }
        if next > span.end {
            if !limited {
                session.say(
                    Level::Warn,
                    format_args!("{name} did not become available {}.", span.ended),
                );
                return Ok(RunStatus::Failed);
            }
            if next > span.end + MAX_OVERTIME {
                session.say(
                    Level::Warn,
                    format_args!(
                        "Rate limits kept {name} from being checked for {} past the tracking period. Stopping.",
                        human(MAX_OVERTIME)
                    ),
                );
                return Ok(RunStatus::RateLimited);
            }
            session.warn(format_args!(
                "Rate limited past the end of the tracking period. Checking {name} again in {}.",
                seconds(next.saturating_duration_since(Instant::now()))
            ));
        }
        wait_until(next, session).await;
        limited = false;

        if let Some(accounts) = accounts
            && (armed.is_empty() || verified_at.elapsed() >= REVERIFY_EVERY)
        {
            match arm(accounts, name, session).await? {
                Ok(ready) => {
                    armed = ready;
                    verified_at = Instant::now();
                }
                Err(retry_after) => {
                    let pause = backoff.next(retry_after, span.every);
                    session.warn(format_args!(
                        "Account checks were rate limited. Waiting {} seconds.",
                        pause.as_secs()
                    ));
                    next = Instant::now() + pause;
                    limited = true;
                    continue;
                }
            }
        }

        let poll = Instant::now();
        budget.record(poll);
        next = poll + span.every;
        match checker.availability(name).await {
            Ok(Availability::Available) => {
                backoff.reset();
                if accounts.is_none() {
                    session.say(Level::Success, format_args!("{name} is available now."));
                    return Ok(RunStatus::Success);
                }
                session.say(
                    Level::Success,
                    format_args!("{name} is available. Claiming."),
                );
                in_flight.set(true);
                let batch = group::dispatch(&mut armed, name).await;
                in_flight.set(false);
                // Each armed account holds one request; the next round re-arms.
                armed.clear();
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
                match batch.outcome {
                    ClaimOutcome::RateLimited(retry_after) => {
                        let pause = backoff.next(retry_after, span.every);
                        session.warn(format_args!(
                            "The claim was rate limited. Checking {name} again in {} seconds.",
                            pause.as_secs()
                        ));
                        next = Instant::now() + pause;
                        limited = true;
                    }
                    outcome => return Ok(status_of(&outcome)),
                }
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
                backoff.reset();
                checks += 1;
                if poll >= span.end {
                    // A catch-up check after a rate limit: the period is over.
                    session.say(
                        Level::Warn,
                        format_args!(
                            "{name} is still taken. It did not become available {}.",
                            span.ended
                        ),
                    );
                    return Ok(RunStatus::Failed);
                }
                if checks == 1 || checks.is_multiple_of(20) {
                    session.show(
                        Level::Info,
                        format_args!("{name} is still taken after {checks} check(s)."),
                    );
                }
            }
            Err(error) => {
                if let Some(limit) = error.downcast_ref::<ReadRateLimit>() {
                    let pause = backoff.next(limit.0, span.every);
                    session.warn(format_args!(
                        "{limit}. Pausing checks for {} seconds.",
                        pause.as_secs()
                    ));
                    next = Instant::now() + pause;
                    limited = true;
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

        // Refresh the prepared claims immediately after a poll rather than
        // delaying the next scheduled check.
        if let Some(accounts) = accounts
            && verified_at.elapsed() >= REVERIFY_EVERY
        {
            match arm(accounts, name, session).await? {
                Ok(ready) => {
                    armed = ready;
                    verified_at = Instant::now();
                }
                Err(retry_after) => {
                    let pause = backoff.next(retry_after, span.every);
                    session.warn(format_args!(
                        "Account checks were rate limited. Waiting {} seconds.",
                        pause.as_secs()
                    ));
                    next = Instant::now() + pause;
                    limited = true;
                }
            }
        }
    }
}

/// Pause lengths after HTTP 429s. Minecraft's Retry-After wins when it sends
/// one; otherwise the pause doubles from 30 seconds up to 5 minutes. A pause
/// is never shorter than the poll spacing.
#[derive(Default)]
struct Backoff {
    strikes: u32,
}

impl Backoff {
    fn next(&mut self, retry_after: Option<Duration>, every: Duration) -> Duration {
        let doubled = BACKOFF_START
            .saturating_mul(1 << self.strikes.min(8))
            .min(BACKOFF_MAX);
        self.strikes = self.strikes.saturating_add(1);
        retry_after.unwrap_or(doubled).max(every)
    }

    fn reset(&mut self) {
        self.strikes = 0;
    }
}

/// Rolling counts of the checks sent, against per-period caps.
struct Budget {
    limits: &'static [(Duration, usize)],
    sent: VecDeque<Instant>,
}

impl Budget {
    fn new(limits: &'static [(Duration, usize)]) -> Self {
        Self {
            limits,
            sent: VecDeque::new(),
        }
    }

    /// The first moment at or after `at` when one more check fits every cap.
    fn earliest(&self, at: Instant) -> Instant {
        self.limits
            .iter()
            .filter(|(_, most)| *most > 0 && self.sent.len() >= *most)
            .map(|(period, most)| self.sent[self.sent.len() - most] + *period)
            .fold(at, Instant::max)
    }

    fn record(&mut self, at: Instant) {
        self.sent.push_back(at);
        let longest = self.limits.iter().map(|(period, _)| *period).max();
        while let (Some(first), Some(longest)) = (self.sent.front(), longest) {
            if at.duration_since(*first) < longest {
                break;
            }
            self.sent.pop_front();
        }
    }
}

async fn wait_until(at: Instant, session: &Session<'_>) {
    let remaining = at.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        session.countdown(remaining);
        sleep_until(at).await;
    }
}

/// Verifies and arms the accounts. `Ok(Err(retry_after))` means the checks
/// were rate limited.
async fn arm<'a>(
    accounts: &'a [LiveAccount],
    name: &'a str,
    session: &Session<'_>,
) -> Result<Result<Vec<group::ArmedAccount<'a>>, Option<Duration>>> {
    match verify(accounts, name, session).await {
        Ok(armed) => Ok(Ok(armed)),
        Err(error) => match error.downcast_ref::<ReadRateLimit>() {
            Some(limit) => Ok(Err(limit.0)),
            None => Err(error),
        },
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

    /// Polls every 20 ms for a minute. Only `track` accepts this.
    fn fast_span() -> Span {
        span_for(Duration::from_secs(60), Duration::from_millis(20))
    }

    fn span_for(length: Duration, every: Duration) -> Span {
        let now = Instant::now();
        Span {
            begin: now,
            end: now + length,
            every,
            limits: &[],
            ended: "in the test".into(),
        }
    }

    // The fixture server writes the status line verbatim, so a header can ride along.
    const LIMITED_NOW: &str = "429 Too Many Requests\r\nRetry-After: 0";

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
        let status = track(
            "Test_Name",
            &WatchTarget::Notify { checker: &checker },
            &fast_span(),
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
        let status = track(
            "Test_Name",
            &WatchTarget::Claim {
                accounts: &accounts,
            },
            &fast_span(),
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

    #[test]
    fn drop_watch_polls_around_the_window() {
        let now = Utc::now();
        let start = now + TimeDelta::hours(1);
        let window = DropWindow::manual(start, Some(start + TimeDelta::minutes(20))).unwrap();
        let watch = DropWatch::new(window);
        assert_eq!(watch.every, MIN_INTERVAL);
        let (from, until) = watch.bounds();
        assert_eq!(from, start - TimeDelta::seconds(180));
        assert_eq!(until, start + TimeDelta::minutes(23));
        assert!(watch.validate(now).is_ok());

        let fast = DropWatch {
            every: Duration::from_secs(5),
            ..watch
        };
        assert!(fast.validate(now).is_err());
        let wide = DropWatch {
            guard: MAX_GUARD + Duration::from_secs(1),
            ..watch
        };
        assert!(wide.validate(now).is_err());
        assert!(watch.validate(until + TimeDelta::seconds(1)).is_err());
        assert!(watch.validate(now - TimeDelta::days(8)).is_err());
    }

    #[test]
    fn backoff_follows_retry_after_or_doubles() {
        let every = MIN_INTERVAL;
        let mut backoff = Backoff::default();
        let pauses: Vec<u64> = (0..7)
            .map(|_| backoff.next(None, every).as_secs())
            .collect();
        assert_eq!(pauses, [30, 60, 120, 240, 300, 300, 300]);
        backoff.reset();
        assert_eq!(backoff.next(None, every), Duration::from_secs(30));
        assert_eq!(
            backoff.next(Some(Duration::from_secs(2)), every),
            every,
            "never faster than the poll spacing"
        );
        assert_eq!(
            backoff.next(Some(Duration::from_secs(90)), every),
            Duration::from_secs(90)
        );
    }

    #[tokio::test]
    async fn waits_out_a_rate_limited_poll() {
        let (origin, server) = serve(vec![
            ("200 OK", r#"{"status":"DUPLICATE"}"#),
            (LIMITED_NOW, ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
        ]);
        let checker = minecraft(&origin);
        let status = track(
            "Test_Name",
            &WatchTarget::Notify { checker: &checker },
            &fast_span(),
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Success);
        assert_eq!(server.join().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn claims_again_after_a_rate_limited_claim() {
        let (origin, server) = serve(vec![
            ("404 Not Found", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
            (LIMITED_NOW, ""),
            ("404 Not Found", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
            (
                "200 OK",
                r#"{"id":"853c80ef3c3749fdaa49938b674adae6","name":"Test_Name"}"#,
            ),
        ]);
        let accounts = [LiveAccount::create("fresh account", minecraft(&origin))];
        let status = track(
            "Test_Name",
            &WatchTarget::Claim {
                accounts: &accounts,
            },
            &fast_span(),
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
                "GET /minecraft/profile HTTP/1.1",
                "GET /minecraft/profile/name/Test_Name/available HTTP/1.1",
                "POST /minecraft/profile HTTP/1.1",
            ]
        );
    }

    #[tokio::test]
    async fn stops_when_the_window_closes() {
        let (origin, server) = serve(vec![
            ("200 OK", r#"{"status":"DUPLICATE"}"#),
            ("200 OK", r#"{"status":"DUPLICATE"}"#),
        ]);
        let checker = minecraft(&origin);
        let status = track(
            "Test_Name",
            &WatchTarget::Notify { checker: &checker },
            &span_for(Duration::from_millis(150), Duration::from_millis(100)),
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Failed);
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn checks_again_when_a_rate_limit_outlasts_the_window() {
        let (origin, server) = serve(vec![
            ("429 Too Many Requests\r\nRetry-After: 1", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
        ]);
        let checker = minecraft(&origin);
        let started = Instant::now();
        let status = track(
            "Test_Name",
            &WatchTarget::Notify { checker: &checker },
            &span_for(Duration::from_millis(100), Duration::from_millis(20)),
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Success, "caught after the window closed");
        assert!(
            started.elapsed() >= Duration::from_secs(1),
            "Retry-After honored"
        );
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn stops_after_the_catch_up_check_finds_it_taken() {
        let (origin, server) = serve(vec![
            ("429 Too Many Requests\r\nRetry-After: 1", ""),
            ("200 OK", r#"{"status":"DUPLICATE"}"#),
        ]);
        let checker = minecraft(&origin);
        let status = track(
            "Test_Name",
            &WatchTarget::Notify { checker: &checker },
            &span_for(Duration::from_millis(100), Duration::from_millis(20)),
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Failed);
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn keeps_claiming_through_repeated_rate_limits() {
        let (origin, server) = serve(vec![
            ("404 Not Found", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
            (LIMITED_NOW, ""),
            ("404 Not Found", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
            (LIMITED_NOW, ""),
            ("404 Not Found", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
            (LIMITED_NOW, ""),
            ("404 Not Found", ""),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
            (
                "200 OK",
                r#"{"id":"853c80ef3c3749fdaa49938b674adae6","name":"Test_Name"}"#,
            ),
        ]);
        let accounts = [LiveAccount::create("fresh account", minecraft(&origin))];
        let status = track(
            "Test_Name",
            &WatchTarget::Claim {
                accounts: &accounts,
            },
            &fast_span(),
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Success, "claimed on the fourth round");
        assert_eq!(server.join().unwrap().len(), 12);
    }

    #[test]
    fn spacing_spreads_the_daily_checks_over_the_period() {
        // 20-minute window plus 3-minute guards: 26 min / 36 checks.
        let window = Duration::from_secs(26 * 60);
        assert_eq!(paced(MIN_INTERVAL, window), window / PLANNED_CHECKS);
        // A short window keeps the requested spacing.
        assert_eq!(paced(MIN_INTERVAL, Duration::from_secs(300)), MIN_INTERVAL);
        // Long watches are paced per day, not per whole period.
        assert_eq!(
            paced(MIN_INTERVAL, 3 * DAY),
            DAY / PLANNED_CHECKS,
            "40 a day, whatever the length"
        );
    }

    #[test]
    fn budget_holds_each_cap() {
        static LIMITS: [(Duration, usize); 2] =
            [(Duration::from_secs(30), 2), (Duration::from_secs(300), 3)];
        let start = Instant::now();
        let mut budget = Budget::new(&LIMITS);
        assert_eq!(budget.earliest(start), start);
        budget.record(start);
        budget.record(start + Duration::from_secs(10));
        // Two in 30 s: the third waits until the first leaves the period.
        assert_eq!(
            budget.earliest(start + Duration::from_secs(20)),
            start + Duration::from_secs(30)
        );
        budget.record(start + Duration::from_secs(30));
        // Three in 5 min: the fourth waits until the first is 5 min old.
        assert_eq!(
            budget.earliest(start + Duration::from_secs(60)),
            start + Duration::from_secs(300)
        );
    }

    #[tokio::test]
    async fn waits_for_the_check_budget_instead_of_stopping() {
        static ONE_PER_300_MS: [(Duration, usize); 1] = [(Duration::from_millis(300), 1)];
        let (origin, server) = serve(vec![
            ("200 OK", r#"{"status":"DUPLICATE"}"#),
            ("200 OK", r#"{"status":"AVAILABLE"}"#),
        ]);
        let checker = minecraft(&origin);
        let span = Span {
            limits: &ONE_PER_300_MS,
            ..span_for(Duration::from_millis(100), Duration::from_millis(20))
        };
        let status = track(
            "Test_Name",
            &WatchTarget::Notify { checker: &checker },
            &span,
            &Cell::new(false),
            &Session::unlogged(&Silent),
        )
        .await
        .unwrap();
        assert_eq!(status, RunStatus::Success);
        assert_eq!(server.join().unwrap().len(), 2);
    }
}
