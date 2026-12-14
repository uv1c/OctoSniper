//! Live runs.
//!
//! - [`run_scheduled`] claims at the slots of a [`Plan`]: an exact time, a short
//!   range, or a guarded drop window.
//! - [`watch::run`] polls availability and claims the moment a name frees up.
//!
//! Both write a run log and emit progress through a [`Reporter`]. Both take a
//! `cancel` future: the CLI passes Ctrl+C, the GUI its Cancel button.

pub mod group;
pub mod setup;
pub mod watch;

use std::{cell::Cell, future::Future, time::Duration};

use anyhow::{Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use tokio::time::Instant;

pub use group::LiveAccount;

use crate::{
    RunStatus,
    api::ClaimOutcome,
    format::{attempt_line, outcome_message, utc},
    http::REQUEST_TIMEOUT,
    report::{Level, Reporter, Session},
    run_log::RunLog,
    timing::{self, Attempt, Clock, LiveSlots, Plan, Timing, sync},
};

const MIN_PREFLIGHT_LEAD: Duration = Duration::from_secs(20);
const PREFLIGHT_MARGIN: Duration = Duration::from_secs(5);
const CLOCK_CHECK_HEADROOM: TimeDelta = TimeDelta::seconds(13);
const CLOCK_REFRESH_INTERVAL: Duration = Duration::from_secs(120);

/// Everything a scheduled live run needs.
pub struct ScheduledRun<'a> {
    pub accounts: Vec<LiveAccount>,
    pub name: &'a str,
    pub plan: &'a Plan,
    /// Minimum spacing between request starts.
    pub interval: Duration,
    pub timing: Timing,
}

/// Opens a run log and announces it. A missing log is a warning, not an error.
pub(crate) fn open_session(reporter: &dyn Reporter) -> Session<'_> {
    let log = match RunLog::open() {
        Ok(file) => {
            reporter.info(&format!("Run log  {}", file.path().display()));
            Some(file)
        }
        Err(error) => {
            reporter.warn(&format!("Could not open a run log. {error:#}"));
            None
        }
    };
    Session::new(reporter, log)
}

/// Runs a scheduled claim until it succeeds, the plan ends, or `cancel` fires.
pub async fn run_scheduled(
    run: ScheduledRun<'_>,
    reporter: &dyn Reporter,
    cancel: impl Future<Output = ()>,
) -> Result<RunStatus> {
    let session = open_session(reporter);
    session.record(format_args!("Live run for {}.", run.name));
    for account in &run.accounts {
        session.record(format_args!(
            "Authorized {} for {}",
            account.label,
            account.method.label()
        ));
    }
    if matches!(run.timing, Timing::Relative(_)) {
        session.record(
            "Relative schedule based on elapsed time. Displayed UTC times use the system clock at selection.",
        );
    }
    for &slot in &run.plan.slots {
        session.record(format_args!("Planned attempt  {}", utc(slot)));
    }

    let in_flight = Cell::new(false);
    let result = tokio::select! {
        biased;
        () = cancel => Ok(RunStatus::Cancelled),
        result = execute_plan(&run, &in_flight, &session) => result,
    };
    finish(&session, &result, in_flight.get());
    result
}

pub(crate) fn finish(session: &Session<'_>, result: &Result<RunStatus>, in_flight: bool) {
    match result {
        Ok(RunStatus::Cancelled) if in_flight => session.warn(
            "Cancelled during a claim request. Check the selected accounts before attempting another change.",
        ),
        Ok(RunStatus::Cancelled) => session.warn("Cancelled."),
        Ok(status) => session.record(format_args!("Finished with exit code {}.", status.code())),
        Err(error) => session.record(format_args!("Stopped. {error:#}")),
    }
}

/// How long before the first slot the final account checks start. Large groups
/// need two read phases of `READ_CONCURRENCY`-sized batches.
pub fn preflight_lead(account_count: usize) -> TimeDelta {
    let batches = account_count.div_ceil(group::READ_CONCURRENCY) as u32;
    let read_budget = REQUEST_TIMEOUT * (2 * batches);
    TimeDelta::from_std(MIN_PREFLIGHT_LEAD.max(read_budget + PREFLIGHT_MARGIN))
        .expect("preflight budget fits in TimeDelta")
}

/// Waits until the preflight time of the batch starting at `first`, keeping an
/// absolute timing verified along the way.
pub(crate) async fn wait_for_preflight(
    first: DateTime<Utc>,
    account_count: usize,
    timing: Timing,
    session: &Session<'_>,
) -> Result<Timing> {
    let mut timing = sync::refresh(timing, true, session).await?;
    let mut refresh_at = Instant::now() + CLOCK_REFRESH_INTERVAL;
    let preflight = first - preflight_lead(account_count);
    if preflight > timing.current()?.now() {
        session.info(format_args!(
            "Waiting to check {account_count} account(s) at {}.",
            utc(preflight)
        ));
    }
    loop {
        let clock = match timing.current() {
            Ok(clock) => clock,
            Err(_) => {
                timing = sync::refresh(timing, false, session).await?;
                refresh_at = Instant::now() + CLOCK_REFRESH_INTERVAL;
                timing.current()?
            }
        };
        let now = clock.now();
        if now >= preflight {
            break;
        }
        let until = match timing {
            Timing::Relative(_) => preflight,
            Timing::Absolute(_) => {
                let until_refresh = refresh_at.saturating_duration_since(Instant::now());
                preflight.min(now + TimeDelta::from_std(until_refresh)?)
            }
        };
        let completed =
            timing::countdown_until(clock, first, until, session, || timing.current().is_ok())
                .await;
        if !completed || (Instant::now() >= refresh_at && clock.now() < preflight) {
            timing = sync::refresh(timing, completed, session).await?;
            refresh_at = Instant::now() + CLOCK_REFRESH_INTERVAL;
        }
    }
    if let Timing::Absolute(Some(calibration)) = timing
        && calibration.sample().checked_at.elapsed() >= sync::RECHECK_AGE
        && first - timing.current()?.now() > CLOCK_CHECK_HEADROOM
    {
        timing = sync::refresh(timing, true, session).await?;
    }
    Ok(timing)
}

/// Counts down to one second before `slot` and returns the clock to dispatch on.
async fn lock_slot_clock(
    timing: &mut Timing,
    slot: DateTime<Utc>,
    session: &Session<'_>,
) -> Result<Clock> {
    let countdown_end = slot - TimeDelta::seconds(1);
    loop {
        if let Ok(clock) = timing.current()
            && timing::countdown_until(clock, slot, countdown_end, session, || {
                timing.current().is_ok()
            })
            .await
        {
            return Ok(clock);
        }
        *timing = sync::refresh(*timing, false, session).await?;
    }
}

pub(crate) async fn execute_plan(
    run: &ScheduledRun<'_>,
    in_flight: &Cell<bool>,
    session: &Session<'_>,
) -> Result<RunStatus> {
    let ScheduledRun {
        accounts,
        name,
        plan,
        interval,
        timing,
    } = run;
    let name = *name;
    let group = accounts.len() > 1;
    ensure!(
        plan.can_start(timing.earliest_now()),
        "The scheduled slots have already passed."
    );
    let mut timing = *timing;
    let mut slots = LiveSlots::new(*interval, Clock::default());
    let mut attempted = false;
    for (index, batch_slots) in plan.preflight_batches().enumerate() {
        let first = batch_slots[0];
        if index > 0 {
            session.info(format_args!("Next attempt scheduled for {}.", utc(first)));
        }
        let prepared = group::prepare(accounts, name, batch_slots.len())?;
        timing = wait_for_preflight(first, prepared.len(), timing, session).await?;
        let now = timing.current()?.now();
        ensure!(
            attempted || plan.can_start(now),
            "The scheduled slots have already passed."
        );
        if !timing::slot_is_open(*batch_slots.last().expect("nonempty batch"), now) {
            session.warn(format_args!("Missed scheduled slot {}.", utc(first)));
            continue;
        }
        let (mut armed, skipped) = group::preflight(prepared, name).await?;
        for note in skipped {
            session.warn(note);
        }
        if timing
            .current()
            .is_ok_and(|clock| clock.now() < first - TimeDelta::seconds(1))
        {
            session.show(
                Level::Info,
                format_args!(
                    "Ready to claim {name} with {} verified account(s).",
                    armed.len()
                ),
            );
        }
        let mut clock_error = None;
        let mut details = Vec::new();
        let attempts = timing::execute(
            batch_slots,
            async |slot| {
                if clock_error.is_some() {
                    return None;
                }
                let clock = match lock_slot_clock(&mut timing, slot, session).await {
                    Ok(clock) => clock,
                    Err(error) => {
                        clock_error = Some(error);
                        return None;
                    }
                };
                slots.use_clock(clock);
                let stamp = slots.wait(slot).await?;
                if let Err(error) = timing.current() {
                    clock_error = Some(error);
                    return None;
                }
                Some(stamp)
            },
            async || {
                in_flight.set(true);
                let batch = group::dispatch(&mut armed, name).await;
                in_flight.set(false);
                if group {
                    details = batch.details;
                }
                batch.outcome
            },
        )
        .await;
        for result in details {
            session.say(
                level_of(&result.outcome),
                format_args!(
                    "{}  {}",
                    result.label,
                    outcome_message(&result.outcome, false)
                ),
            );
        }
        let status = if attempts.is_empty() {
            RunStatus::Failed
        } else {
            summarize(&attempts, false, session)
        };
        if let Some(error) = clock_error {
            return Err(error.context("Absolute schedule paused before dispatch."));
        }
        if let Some(last) = attempts.last() {
            attempted = true;
            if !matches!(last.outcome, ClaimOutcome::Unavailable) {
                return Ok(status);
            }
        } else if plan.slots.len() > batch_slots.len() {
            session.warn(format_args!("Missed scheduled slot {}.", utc(first)));
        }
    }
    Ok(if attempted {
        RunStatus::Failed
    } else {
        summarize(&[], false, session)
    })
}

pub(crate) fn level_of(outcome: &ClaimOutcome) -> Level {
    match outcome {
        ClaimOutcome::Claimed => Level::Success,
        ClaimOutcome::Unavailable => Level::Info,
        ClaimOutcome::RateLimited(_) | ClaimOutcome::Uncertain(_) => Level::Warn,
        ClaimOutcome::Rejected(_) => Level::Error,
    }
}

/// Reports every attempt and maps the last outcome to a run status.
pub fn summarize(attempts: &[Attempt], simulated: bool, session: &Session<'_>) -> RunStatus {
    for attempt in attempts {
        let line = attempt_line(attempt, simulated);
        session.record(format_args!("Slot {}  {line}", utc(attempt.slot)));
        session.show(level_of(&attempt.outcome), line);
    }
    match attempts.last().map(|attempt| &attempt.outcome) {
        None => {
            session.say(
                Level::Error,
                "No requests sent. The scheduled slots were missed.",
            );
            RunStatus::Failed
        }
        Some(_) if simulated => RunStatus::Success,
        Some(outcome) => status_of(outcome),
    }
}

pub(crate) fn status_of(outcome: &ClaimOutcome) -> RunStatus {
    match outcome {
        ClaimOutcome::Claimed => RunStatus::Success,
        ClaimOutcome::RateLimited(_) => RunStatus::RateLimited,
        ClaimOutcome::Uncertain(_) => RunStatus::Uncertain,
        ClaimOutcome::Unavailable | ClaimOutcome::Rejected(_) => RunStatus::Failed,
    }
}

/// Runs the attempt logic against a scripted outcome, entirely offline.
pub async fn simulate(outcome: ClaimOutcome, reporter: &dyn Reporter) -> Result<RunStatus> {
    let window = crate::drops::DropWindow::manual(Utc::now(), None)?;
    let plan = Plan::new(&window, false, 3, 10)?;
    reporter.info("Offline simulation");
    let attempts = timing::execute(
        &plan.slots,
        async |slot| Some(slot),
        async || outcome.clone(),
    )
    .await;
    Ok(summarize(&attempts, true, &Session::unlogged(reporter)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::MAX_TOKEN_ENTRIES;

    #[test]
    fn preflight_budget_scales_past_the_first_batch_of_accounts() {
        assert_eq!(preflight_lead(1), TimeDelta::seconds(20));
        assert_eq!(preflight_lead(4), TimeDelta::seconds(20));
        assert_eq!(preflight_lead(5), TimeDelta::seconds(25));
        assert_eq!(preflight_lead(MAX_TOKEN_ENTRIES), TimeDelta::seconds(165));
    }
}
