//! Turning user input into a schedule and a set of live accounts.
//!
//! Front ends gather strings; these helpers validate them and produce what
//! [`super::run_scheduled`] and [`super::watch::run`] need.

use std::{path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};

use super::LiveAccount;
use crate::{
    accounts,
    api::{Minecraft, ProfileState, valid_username},
    drops::{self, DropWindow},
    format::{plan_lines, window_lines},
    http,
    report::{Reporter, Session},
    timing::{Clock, Plan, Timing, sync},
};

/// Where the claim time comes from.
pub enum TimeSource {
    /// One attempt at this instant.
    Exact(DateTime<Utc>),
    /// NameMC "Drop Window" lines as shown on the site, in `zone`
    /// (`local`, `UTC`, or `±HH:MM`). `last` may be empty for one timestamp.
    NameMc {
        first: String,
        last: String,
        zone: String,
    },
    /// The 3NAME estimate for a three-character name.
    ThreeName,
    /// One attempt this long from now, timed on elapsed time.
    In(Duration),
}

pub struct Schedule {
    pub plan: Plan,
    pub timing: Timing,
}

pub fn check_name(name: &str) -> Result<()> {
    ensure!(
        valid_username(name),
        "A Java username must have 3–16 letters, digits, or underscores."
    );
    Ok(())
}

/// Parses RFC 3339 with an explicit offset, or Unix milliseconds.
pub fn parse_exact_time(value: &str) -> Result<DateTime<Utc>> {
    let value = value.trim();
    if let Ok(millis) = value.parse::<i64>() {
        ensure!(
            value.trim_start_matches('-').len() >= 12,
            "Pass Unix milliseconds or a timestamp with an explicit offset, such as 2027-02-01T18:30:00-05:00."
        );
        return DateTime::from_timestamp_millis(millis)
            .context("Unix milliseconds are out of range.");
    }
    DateTime::parse_from_rfc3339(value)
        .map(|time| time.to_utc())
        .map_err(|_| anyhow::anyhow!("Use RFC 3339 with an explicit offset, such as 2027-02-01T18:30:00-05:00, or Unix milliseconds."))
}

/// Builds and announces the plan for `name`. Drop windows get the retry guard
/// around both bounds; `lead` moves every slot earlier.
pub async fn resolve_schedule(
    name: &str,
    source: TimeSource,
    lead: Duration,
    reporter: &dyn Reporter,
) -> Result<Schedule> {
    check_name(name)?;
    let session = Session::unlogged(reporter);
    let (plan, timing) = match source {
        TimeSource::In(delay) => {
            let clock = Clock::anchored(TimeDelta::zero());
            let at = clock.now() + TimeDelta::from_std(delay)?;
            (Plan::at(at), Timing::Relative(clock))
        }
        TimeSource::Exact(time) => (Plan::at(time), Timing::Absolute(None)),
        TimeSource::NameMc { first, last, zone } => {
            let first = drops::parse_namemc_time(&first)?;
            let last = match last.trim() {
                "" => None,
                last => Some(drops::parse_namemc_time(last)?),
            };
            let window = drops::namemc_window(first, last, &zone)?;
            let timing = sync::preview(&session).await;
            (
                window_plan(name, window, "NameMC", timing, reporter)?,
                timing,
            )
        }
        TimeSource::ThreeName => {
            ensure!(
                name.len() == 3,
                "3NAME only tracks three-character usernames."
            );
            reporter.info(&format!("Looking up {name} on 3NAME..."));
            let timing = sync::preview(&session).await;
            let clock = timing.current().unwrap_or_default();
            let window = drops::lookup(&http::client()?, name, || clock.now()).await?;
            (
                window_plan(name, window, "3NAME estimate", timing, reporter)?,
                timing,
            )
        }
    };
    let plan = plan.lead_by(lead)?;
    ensure!(
        plan.slots
            .last()
            .is_some_and(|time| *time > timing.earliest_now()),
        "That time has already passed."
    );
    if !lead.is_zero() {
        reporter.info(&format!(
            "Requests leave {} ms before each planned time.",
            lead.as_millis()
        ));
    }
    for line in plan_lines(&plan) {
        reporter.info(&line);
    }
    Ok(Schedule { plan, timing })
}

fn window_plan(
    name: &str,
    window: DropWindow,
    source: &str,
    timing: Timing,
    reporter: &dyn Reporter,
) -> Result<Plan> {
    for line in window_lines(name, &window, source) {
        reporter.info(&line);
    }
    if window.start == window.end {
        return Ok(Plan::at(window.start));
    }
    Plan::from_namemc(window, timing.now_or_system())
}

/// One pasted token: renames if the account has a profile, otherwise creates it.
pub async fn single_account(minecraft: Minecraft, target: &str) -> Result<LiveAccount> {
    Ok(match minecraft.profile_state().await? {
        ProfileState::Existing(profile) => {
            ensure!(
                !profile.name.eq_ignore_ascii_case(target),
                "This account already has the requested name."
            );
            let mut account = LiveAccount::rename(profile.uuid()?, minecraft);
            account.label = format!("{} ({})", profile.name, profile.id);
            account
        }
        ProfileState::NoProfile => {
            LiveAccount::create("pasted token (no Java profile yet)", minecraft)
        }
    })
}

/// Every account in a token list that can claim `target` now.
pub async fn accounts_from_file(
    path: &Path,
    target: &str,
    reporter: &dyn Reporter,
) -> Result<Vec<LiveAccount>> {
    Ok(accounts::check_file(path, http::client()?, reporter)
        .await?
        .into_eligible_accounts(target)?
        .into_iter()
        .map(LiveAccount::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Silent;

    #[test]
    fn parses_exact_times_with_offsets_or_milliseconds() {
        assert_eq!(
            parse_exact_time("2030-06-01T14:00:00.250-04:00")
                .unwrap()
                .to_rfc3339(),
            "2030-06-01T18:00:00.250+00:00"
        );
        assert_eq!(
            parse_exact_time("1906653600250")
                .unwrap()
                .timestamp_millis(),
            1_906_653_600_250
        );
        assert!(parse_exact_time("2030-06-01T14:00:00").is_err());
        assert!(parse_exact_time("12345").is_err());
    }

    #[tokio::test]
    async fn a_relative_schedule_uses_elapsed_time_and_applies_the_lead() {
        let schedule = resolve_schedule(
            "Test_Name",
            TimeSource::In(Duration::from_secs(120)),
            Duration::from_millis(30),
            &Silent,
        )
        .await
        .unwrap();
        assert!(matches!(schedule.timing, Timing::Relative(_)));
        let wait = schedule.plan.first() - schedule.timing.current().unwrap().now();
        assert!(wait < TimeDelta::seconds(120) && wait > TimeDelta::seconds(119));
        assert!(
            resolve_schedule("x", TimeSource::In(Duration::ZERO), Duration::ZERO, &Silent)
                .await
                .is_err()
        );
    }
}
