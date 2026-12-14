//! Keeping a run's notion of UTC verified.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};

use super::{
    CalibratedClock, Clock,
    ntp::{self, ClockCheckError, ClockSample},
};
use crate::{format::describe_clock, report::Session};

/// The time base of a run.
#[derive(Clone, Copy)]
pub enum Timing {
    /// Absolute UTC, verified against NTP. `None` until the first check.
    Absolute(Option<CalibratedClock>),
    /// Elapsed time from a moment on this machine, e.g. "two minutes from now".
    Relative(Clock),
}

impl Timing {
    pub fn current(self) -> Result<Clock> {
        match self {
            Self::Relative(clock) => Ok(clock),
            Self::Absolute(Some(calibration)) => Ok(calibration.current()?.clock),
            Self::Absolute(None) => bail!("UTC has not been verified."),
        }
    }

    /// The best available reading of now, falling back to the system clock.
    pub fn now_or_system(self) -> DateTime<Utc> {
        self.current().map_or_else(|_| Utc::now(), Clock::now)
    }

    /// The earliest the current time could be. With an unverified clock that is
    /// the system time minus the largest correction the app accepts.
    pub fn earliest_now(self) -> DateTime<Utc> {
        self.current()
            .map_or_else(|_| Utc::now() - ntp::MAX_OFFSET, Clock::now)
    }
}

/// Chooses between a fresh NTP result and the previous calibration.
///
/// With `holdover_allowed`, a failed refresh keeps the previous correction as
/// long as it is still within its age and uncertainty limits.
pub fn select_calibration(
    previous: Option<CalibratedClock>,
    result: std::result::Result<ClockSample, ClockCheckError>,
    holdover_allowed: bool,
) -> Result<(CalibratedClock, Option<String>)> {
    let fresh = match result {
        Err(error @ ClockCheckError::OffsetTooLarge(_)) => {
            bail!("{error} Sync the system clock before scheduling an absolute time.")
        }
        Err(error) => Err(anyhow!("{error}")),
        Ok(sample) => {
            let calibration = CalibratedClock::new(sample);
            if !holdover_allowed
                && previous.is_some_and(|old| sample.checked_at <= old.sample().checked_at)
            {
                Err(anyhow!(
                    "A new UTC calibration is required after an interrupted wait."
                ))
            } else {
                calibration
                    .current()
                    .map(|_| calibration)
                    .map_err(Into::into)
            }
        }
    };
    match fresh {
        Ok(calibration) => Ok((calibration, None)),
        Err(error) if holdover_allowed => {
            let Some(calibration) = previous else {
                return Err(error);
            };
            calibration
                .current()
                .with_context(|| format!("UTC refresh failed. {error}"))?;
            Ok((
                calibration,
                Some(format!("{error} Keeping the last verified correction.")),
            ))
        }
        Err(error) => Err(error),
    }
}

/// A one-off UTC check, e.g. for the `clock-check` command.
pub async fn check() -> Result<CalibratedClock> {
    select_calibration(None, ntp::synchronize().await, false).map(|(calibration, _)| calibration)
}

/// Re-verifies an absolute timing. Relative timings pass through unchanged.
pub async fn refresh(
    timing: Timing,
    holdover_allowed: bool,
    session: &Session<'_>,
) -> Result<Timing> {
    let Timing::Absolute(previous) = timing else {
        return Ok(timing);
    };
    session.show(
        crate::report::Level::Info,
        "Checking UTC against public time sources...",
    );
    let (calibration, notice) =
        select_calibration(previous, ntp::synchronize().await, holdover_allowed)
            .context("Absolute schedule paused because UTC could not be verified.")?;
    if let Some(notice) = notice {
        session.warn(notice);
    }
    session.info(describe_clock(calibration)?);
    Ok(Timing::Absolute(Some(calibration)))
}

/// Timing for previews: verified UTC when possible, otherwise the system clock.
pub async fn preview(session: &Session<'_>) -> Timing {
    match check().await {
        Ok(calibration) => Timing::Absolute(Some(calibration)),
        Err(error) => {
            session.warn(format_args!(
                "{error} Showing the estimate using the system clock."
            ));
            Timing::Absolute(None)
        }
    }
}

/// How old a calibration may be before the last check before a slot.
pub const RECHECK_AGE: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use chrono::TimeDelta;

    use super::*;

    fn previous() -> CalibratedClock {
        let tick = Instant::now();
        let wall = Utc::now();
        let offset = TimeDelta::seconds(50);
        CalibratedClock::new(ClockSample {
            offset,
            round_trip: Duration::from_millis(20),
            sources: 2,
            checked_at: tick,
            observed_at: tick,
            reference: wall + offset,
            disagreement: TimeDelta::milliseconds(3),
            uncertainty: Duration::from_millis(25),
        })
    }

    #[test]
    fn a_transient_refresh_failure_keeps_the_same_calibration() {
        let calibration = previous();
        let (retained, notice) = select_calibration(
            Some(calibration),
            Err(ClockCheckError::NoAgreement(0)),
            true,
        )
        .unwrap();
        assert_eq!(
            retained.sample().checked_at,
            calibration.sample().checked_at
        );
        assert!(retained.current().unwrap().clock.now() > Utc::now() + TimeDelta::seconds(49));
        assert!(notice.is_some());
    }

    #[test]
    fn an_absolute_schedule_needs_calibration_and_rechecks_after_interruptions() {
        assert!(select_calibration(None, Err(ClockCheckError::NoAgreement(0)), true).is_err());
        let calibration = previous();
        assert!(select_calibration(Some(calibration), Ok(calibration.sample()), false).is_err());
    }
}
