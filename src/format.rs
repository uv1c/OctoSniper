//! Human-readable formatting shared by every front end.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};

use crate::{
    api::ClaimOutcome,
    drops::DropWindow,
    timing::{Attempt, CalibratedClock, CalibrationError, Plan},
};

/// RFC 3339 in UTC with only as many fractional digits as needed.
pub fn utc(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Rounds up so a "Retry-After" is never shown shorter than it is.
pub fn whole_seconds(duration: Duration) -> u64 {
    duration
        .as_secs()
        .saturating_add(u64::from(duration.subsec_nanos() != 0))
}

pub fn window_lines(name: &str, window: &DropWindow, source: &str) -> Vec<String> {
    let mut lines = vec![format!("{name}  ({source})")];
    let start = if window.in_progress {
        "Observed"
    } else {
        "Earliest"
    };
    lines.push(format!("  {start:8} {}", utc(window.start)));
    if window.start != window.end {
        lines.push(format!("  Latest   {}", utc(window.end)));
        let width = (window.end - window.start).num_milliseconds();
        let hours = width / 3_600_000;
        let minutes = width / 60_000 % 60;
        let seconds = width / 1_000 % 60;
        let millis = width % 1_000;
        lines.push(format!(
            "  Width    {hours}h {minutes:02}m {seconds:02}.{millis:03}s"
        ));
    }
    lines
}

/// One line per attempt, or a range line for long retry bursts.
pub fn plan_lines(plan: &Plan) -> Vec<String> {
    let mut lines = Vec::new();
    let mut attempt = 1;
    for batch in plan.preflight_batches() {
        if batch.len() <= 3 {
            for time in batch {
                lines.push(format!("  Attempt {attempt}  {}", utc(*time)));
                attempt += 1;
            }
        } else {
            let last = attempt + batch.len() - 1;
            lines.push(format!(
                "  Attempts {attempt}-{last}  {} through {}",
                utc(batch[0]),
                utc(*batch.last().expect("nonempty batch"))
            ));
            attempt = last + 1;
        }
    }
    lines
}

pub fn outcome_message(outcome: &ClaimOutcome, simulated: bool) -> String {
    match outcome {
        ClaimOutcome::Claimed => "Name claimed.".to_owned(),
        ClaimOutcome::Unavailable => "Name unavailable.".to_owned(),
        ClaimOutcome::RateLimited(retry_after) => {
            let wait = retry_after
                .map(|duration| format!(" Retry-After is {} seconds.", whole_seconds(duration)))
                .unwrap_or_default();
            format!("Minecraft rate limited the request. Stopping.{wait}")
        }
        ClaimOutcome::Rejected(reason) => format!("Minecraft rejected the request. {reason}"),
        ClaimOutcome::Uncertain(reason) => {
            let follow_up = if simulated {
                ""
            } else {
                " Check the account before attempting another change."
            };
            format!("Claim outcome is uncertain. {reason}{follow_up}")
        }
    }
}

pub fn attempt_line(attempt: &Attempt, simulated: bool) -> String {
    let label = if simulated { "[simulated] " } else { "" };
    let offset = (attempt.sent - attempt.slot)
        .num_microseconds()
        .unwrap_or_default() as f64
        / 1000.0;
    format!(
        "{}  {offset:+.3} ms  {} ms  {label}{}",
        utc(attempt.sent),
        attempt.elapsed.as_millis(),
        outcome_message(&attempt.outcome, simulated)
    )
}

pub fn describe_clock(calibration: CalibratedClock) -> Result<String, CalibrationError> {
    let sample = calibration.sample();
    let quality = calibration.current()?;
    let offset = sample.offset.num_microseconds().unwrap_or_default() as f64 / 1000.0;
    let direction = if offset < 0.0 { "ahead of" } else { "behind" };
    let difference = if offset.abs() >= 1000.0 {
        format!("{:.2} seconds", offset.abs() / 1000.0)
    } else {
        format!("{:.3} ms", offset.abs())
    };
    let round_trip = sample.round_trip.as_secs_f64() * 1000.0;
    let disagreement = sample.disagreement.num_microseconds().unwrap_or_default() as f64 / 1000.0;
    let uncertainty = quality.uncertainty.as_secs_f64() * 1000.0;
    Ok(format!(
        "System clock is {difference} {direction} UTC. {} NTP sources agree within {disagreement:.1} ms. Round trip {round_trip:.1} ms. Sample age {} s. Estimated uncertainty {uncertainty:.0} ms.",
        sample.sources,
        quality.age.as_secs()
    ))
}

/// A bearer token suitable for display: never more than a short prefix.
pub fn redact(token: &str) -> String {
    let visible: String = token.chars().take(6).collect();
    format!("{visible}…")
}
