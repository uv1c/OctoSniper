use chrono::{DateTime, TimeDelta, Utc};
use tokio::time::Instant;

/// A UTC clock anchored to the monotonic clock.
///
/// Once anchored to a verified reference, the reading advances with the
/// monotonic clock only, so a wall-clock step on this machine cannot move a
/// scheduled dispatch. The default clock reads the system time.
#[derive(Clone, Copy, Default)]
pub struct Clock {
    anchor: Option<(DateTime<Utc>, Instant)>,
}

impl Clock {
    /// Anchors to the system time plus `offset`.
    pub fn anchored(offset: TimeDelta) -> Self {
        Self::from_reference(Utc::now() + offset, std::time::Instant::now())
    }

    pub fn from_reference(reference: DateTime<Utc>, observed: std::time::Instant) -> Self {
        Self {
            anchor: Some((reference, Instant::from_std(observed))),
        }
    }

    pub fn now(self) -> DateTime<Utc> {
        self.at(Instant::now())
    }

    pub(crate) fn at(self, now: Instant) -> DateTime<Utc> {
        match self.anchor {
            Some((utc, tick)) => {
                utc + TimeDelta::from_std(now.saturating_duration_since(tick))
                    .expect("elapsed time fits in TimeDelta")
            }
            None => Utc::now(),
        }
    }

    /// The monotonic instant at which this clock reads `slot`.
    pub(crate) fn deadline(self, slot: DateTime<Utc>) -> Option<Instant> {
        let (reference, tick) = self.anchor?;
        let offset = slot - reference;
        if let Ok(after) = offset.to_std() {
            tick.checked_add(after)
        } else {
            tick.checked_sub((-offset).to_std().ok()?)
        }
    }
}
