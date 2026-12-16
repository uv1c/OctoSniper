//! Precise dispatch.
//!
//! Long waits sleep on the async runtime and wake at least every 30 seconds to
//! notice suspend/resume. The last 25 ms run on a blocking thread. OS sleeps
//! overshoot by an amount that grows with their length (on macOS a 20 ms sleep
//! often returns 7–10 ms late), so that thread sleeps in shrinking chunks of a
//! third of the remaining time and spins through the final millisecond. A
//! claim leaves within microseconds of its slot without burning a core for the
//! whole wait.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tokio::time::{Instant, sleep, sleep_until};

use super::{Clock, plan::SLOT_GRACE};
use crate::{api::ClaimOutcome, report::Session};

const WALL_CLOCK_POLL: Duration = Duration::from_secs(30);
const WAKE_TOLERANCE: Duration = Duration::from_secs(2);
const PRECISE_WAIT: Duration = Duration::from_millis(25);
const SPIN_TAIL: Duration = Duration::from_millis(1);

/// One claim request that was sent.
pub struct Attempt {
    pub slot: DateTime<Utc>,
    pub sent: DateTime<Utc>,
    pub elapsed: Duration,
    pub outcome: ClaimOutcome,
}

/// Runs `claim` at each slot that `wait_slot` reaches. Only an unavailable
/// name continues to the next slot; any other outcome ends the run.
pub async fn execute(
    slots: &[DateTime<Utc>],
    mut wait_slot: impl AsyncFnMut(DateTime<Utc>) -> Option<DateTime<Utc>>,
    mut claim: impl AsyncFnMut() -> ClaimOutcome,
) -> Vec<Attempt> {
    let mut attempts = Vec::with_capacity(slots.len());
    for &slot in slots {
        let Some(sent) = wait_slot(slot).await else {
            continue;
        };
        let started = Instant::now();
        let outcome = claim().await;
        let may_continue = matches!(outcome, ClaimOutcome::Unavailable);
        attempts.push(Attempt {
            slot,
            sent,
            elapsed: started.elapsed(),
            outcome,
        });
        if !may_continue {
            break;
        }
    }
    attempts
}

/// Waits until `until` on `clock`, reporting the time left before `target`.
/// Returns `false` if the clock became invalid or the machine slept.
pub async fn countdown_until(
    clock: Clock,
    target: DateTime<Utc>,
    until: DateTime<Utc>,
    session: &Session<'_>,
    mut clock_is_valid: impl FnMut() -> bool,
) -> bool {
    let mut next_update = Instant::now();
    loop {
        if !clock_is_valid() {
            return false;
        }
        let now = clock.now();
        let Ok(wait) = (until - now).to_std() else {
            return true;
        };
        if wait.is_zero() {
            return true;
        }
        let tick = Instant::now();
        if tick >= next_update {
            let remaining = (target - now).to_std().unwrap_or_default();
            session.countdown(remaining);
            next_update = tick + countdown_interval(remaining);
        }
        let wake = tick + wait.min(next_update - tick).min(WALL_CLOCK_POLL);
        sleep_until(wake).await;
        if wake.elapsed() > WAKE_TOLERANCE {
            return false;
        }
    }
}

fn countdown_interval(remaining: Duration) -> Duration {
    let hour = Duration::from_secs(3600);
    let minute = Duration::from_secs(60);
    if remaining > hour {
        (remaining - hour)
            .min(Duration::from_secs(300))
            .max(Duration::from_secs(1))
    } else if remaining > minute {
        (remaining - minute).min(minute).max(Duration::from_secs(1))
    } else {
        Duration::from_secs(1)
    }
}

/// Dispatches slots on a clock while enforcing a minimum spacing between sends.
pub struct LiveSlots {
    clock: Clock,
    min_spacing: Duration,
    next_send: Option<Instant>,
}

impl LiveSlots {
    pub fn new(min_spacing: Duration, clock: Clock) -> Self {
        Self {
            clock,
            min_spacing,
            next_send: None,
        }
    }

    pub fn use_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    /// Waits for `slot`. Returns the send time, or `None` if the slot (plus
    /// grace) cannot be met without breaking the spacing.
    pub async fn wait(&mut self, slot: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let deadline = self.clock.deadline(slot);
        loop {
            let tick = Instant::now();
            let now = self.clock.at(tick);
            let spacing = self
                .next_send
                .map(|next_send| next_send.saturating_duration_since(tick))
                .unwrap_or_default();
            let delay = dispatch_delay(slot - now, spacing)?;
            if delay.is_zero() {
                self.next_send = Some(tick + self.min_spacing);
                return Some(now);
            }
            if delay > PRECISE_WAIT {
                sleep((delay - PRECISE_WAIT).min(WALL_CLOCK_POLL)).await;
            } else {
                let deadline = deadline.map_or(tick + delay, |slot| slot.max(tick + spacing));
                // The final wait stays off the async thread so cancellation can
                // still interrupt a live run.
                tokio::task::spawn_blocking(move || finish_at(deadline))
                    .await
                    .ok()?;
            }
        }
    }
}

fn dispatch_delay(wall_delay: TimeDelta, spacing: Duration) -> Option<Duration> {
    let until_grace_ends = (SLOT_GRACE + wall_delay).to_std().ok()?;
    if spacing > until_grace_ends {
        return None;
    }
    Some(wall_delay.to_std().unwrap_or_default().max(spacing))
}

fn finish_at(deadline: Instant) {
    // If an OS sleep overshoots badly (coarse timer resolution), spin for the
    // rest instead of asking for another short sleep that could wake past the
    // deadline.
    let mut overshoot = Duration::ZERO;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining <= SPIN_TAIL {
            break;
        }
        // Even a 50% overshoot of a third of the remaining time stays early.
        let chunk = (remaining - SPIN_TAIL) / 3;
        if chunk <= overshoot {
            break;
        }
        let started = Instant::now();
        std::thread::sleep(chunk);
        let slept = started.elapsed();
        if slept > chunk + chunk / 2 {
            overshoot = overshoot.max(slept - chunk);
        }
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{drops::DropWindow, timing::Plan};

    fn start() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }

    #[test]
    fn countdown_updates_more_often_as_the_attempt_approaches() {
        assert_eq!(
            countdown_interval(Duration::from_secs(4000)),
            Duration::from_secs(300)
        );
        assert_eq!(
            countdown_interval(Duration::from_secs(3630)),
            Duration::from_secs(30)
        );
        assert_eq!(
            countdown_interval(Duration::from_secs(63)),
            Duration::from_secs(3)
        );
        assert_eq!(
            countdown_interval(Duration::from_secs(30)),
            Duration::from_secs(1)
        );
    }

    #[tokio::test]
    async fn a_corrected_clock_is_used_for_dispatch() {
        let clock = Clock::anchored(TimeDelta::seconds(5));
        let slot = clock.now();
        let mut dispatch = LiveSlots::new(Duration::ZERO, clock);
        let stamp = dispatch.wait(slot).await.unwrap();
        assert!(stamp >= slot);
        assert!(stamp > Utc::now() + TimeDelta::seconds(3));
    }

    #[test]
    fn a_dispatch_must_satisfy_the_wall_time_spacing_and_grace() {
        assert_eq!(
            dispatch_delay(TimeDelta::milliseconds(15), Duration::from_millis(10)),
            Some(Duration::from_millis(15))
        );
        assert_eq!(
            dispatch_delay(TimeDelta::milliseconds(-15), Duration::from_millis(10)),
            Some(Duration::from_millis(10))
        );
        assert_eq!(
            dispatch_delay(-SLOT_GRACE, Duration::ZERO),
            Some(Duration::ZERO)
        );
        assert_eq!(dispatch_delay(-SLOT_GRACE, Duration::from_micros(1)), None);
        assert_eq!(
            dispatch_delay(-SLOT_GRACE - TimeDelta::milliseconds(1), Duration::ZERO),
            None
        );
    }

    #[tokio::test]
    async fn skips_missed_slots_and_stops_at_rate_limit() {
        let window = DropWindow::manual(start(), None).unwrap();
        let plan = Plan::new(&window, false, 3, 10).unwrap();
        let attempts = execute(
            &plan.slots,
            async |slot| (slot != start()).then_some(slot),
            async || ClaimOutcome::RateLimited(Some(Duration::from_secs(30))),
        )
        .await;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].slot, plan.slots[1]);
    }

    #[tokio::test]
    async fn retries_unavailable_but_stops_at_uncertain_result() {
        let window = DropWindow::manual(start(), None).unwrap();
        let plan = Plan::new(&window, false, 3, 10).unwrap();
        let mut replies = [
            ClaimOutcome::Unavailable,
            ClaimOutcome::Uncertain("lost response".into()),
        ]
        .into_iter();
        let attempts = execute(
            &plan.slots,
            async |slot| Some(slot),
            async || replies.next().expect("no third request"),
        )
        .await;
        assert_eq!(attempts.len(), 2);
    }

    #[test]
    fn the_final_wait_lands_on_its_deadline() {
        let mut worst = Duration::ZERO;
        for _ in 0..5 {
            let deadline = Instant::now() + Duration::from_millis(20);
            finish_at(deadline);
            worst = worst.max(Instant::now() - deadline);
        }
        // Generous for loaded CI machines; locally this is a few microseconds.
        assert!(worst < Duration::from_millis(2), "late by {worst:?}");
    }
}
