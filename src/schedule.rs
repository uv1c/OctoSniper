use std::time::Duration;

use anyhow::{Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use tokio::time::{Instant, sleep, sleep_until};

use crate::{drops::DropWindow, minecraft::ClaimOutcome};

const SLOT_GRACE: TimeDelta = TimeDelta::seconds(1);
const MAX_RANGE: TimeDelta = TimeDelta::seconds(30);
pub const NAMEMC_MIN_SPACING: TimeDelta = TimeDelta::seconds(10);
/// Keep retrying this long around each NameMC bound so a drop between bounds is not missed.
pub const NAMEMC_GUARD: TimeDelta = TimeDelta::seconds(180);
/// Maximum slots in one guard burst. Two merged 180-second guards span at most
/// 12 minutes, which is 73 slots at the default 10-second interval.
pub const MAX_GUARD_SLOTS: usize = 80;
const WALL_CLOCK_POLL: Duration = Duration::from_secs(30);
const WAKE_TOLERANCE: Duration = Duration::from_secs(2);
const PRECISE_WAIT: Duration = Duration::from_millis(25);
const SPIN_TAIL: Duration = Duration::from_micros(400);

#[derive(Clone, Copy, Default)]
pub struct Clock {
    anchor: Option<(DateTime<Utc>, Instant)>,
}

impl Clock {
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

    fn at(self, now: Instant) -> DateTime<Utc> {
        match self.anchor {
            Some((utc, tick)) => {
                utc + TimeDelta::from_std(now.saturating_duration_since(tick))
                    .expect("elapsed time fits in TimeDelta")
            }
            None => Utc::now(),
        }
    }

    fn deadline(self, slot: DateTime<Utc>) -> Option<Instant> {
        let (reference, tick) = self.anchor?;
        let offset = slot - reference;
        if let Ok(after) = offset.to_std() {
            tick.checked_add(after)
        } else {
            tick.checked_sub((-offset).to_std().ok()?)
        }
    }
}

pub struct Plan {
    pub slots: Vec<DateTime<Utc>>,
    batch_ends: Vec<usize>,
}

impl Plan {
    pub fn at(time: DateTime<Utc>) -> Self {
        Self::with_single_batch(vec![time])
    }

    fn with_single_batch(slots: Vec<DateTime<Utc>>) -> Self {
        let end = slots.len();
        Self {
            slots,
            batch_ends: vec![end],
        }
    }

    fn with_batches(batches: Vec<Vec<DateTime<Utc>>>) -> Self {
        let mut slots = Vec::new();
        let mut batch_ends = Vec::with_capacity(batches.len());
        for batch in batches {
            slots.extend(batch);
            batch_ends.push(slots.len());
        }
        Self { slots, batch_ends }
    }

    pub fn new(window: &DropWindow, bounded: bool, budget: u8, interval: u8) -> Result<Self> {
        ensure!(budget > 0, "Choose at least one attempt slot.");
        let spacing = TimeDelta::seconds(i64::from(interval));
        let slots = if bounded {
            let width = window.end - window.start;
            ensure!(
                width <= MAX_RANGE,
                "The window is wider than 30 seconds. Pick a time with --at."
            );
            let width_ms = width.num_milliseconds();
            let count = i64::from(budget).min(1 + width_ms / spacing.num_milliseconds());
            if count == 1 {
                vec![window.end]
            } else {
                let width_ns = width.num_nanoseconds().expect("range fits in 30 seconds");
                (0..count)
                    .map(|index| {
                        window.start + TimeDelta::nanoseconds(width_ns * index / (count - 1))
                    })
                    .collect()
            }
        } else {
            (0..budget)
                .map(|index| {
                    window
                        .start
                        .checked_add_signed(spacing * i32::from(index))
                        .ok_or_else(|| {
                            anyhow::anyhow!("An attempt time is outside the supported date range.")
                        })
                })
                .collect::<Result<_>>()?
        };
        Ok(Self::with_single_batch(slots))
    }

    pub fn from_namemc(window: DropWindow, now: DateTime<Utc>) -> Result<Self> {
        Self::from_namemc_guarded(window, now, NAMEMC_MIN_SPACING, NAMEMC_GUARD)
    }

    /// Build a NameMC plan that keeps trying around both predicted bounds.
    ///
    /// A drop may happen anywhere between the earliest and latest bounds. Waiting
    /// for the latest bound leaves a long gap in which another user can take the
    /// name. Each bound is guarded on both sides, overlapping guards are merged
    /// into one continuous run, and a window that is already open is contested
    /// immediately instead of waiting for the latest bound.
    pub fn from_namemc_guarded(
        window: DropWindow,
        now: DateTime<Utc>,
        interval: TimeDelta,
        guard: TimeDelta,
    ) -> Result<Self> {
        ensure!(
            window.end > now,
            "The NameMC drop window has already ended."
        );
        ensure!(
            interval > TimeDelta::zero(),
            "The retry interval must be positive."
        );
        let guard = guard.max(TimeDelta::zero());
        let shift = |time: DateTime<Utc>, delta: TimeDelta| {
            time.checked_add_signed(delta).ok_or_else(|| {
                anyhow::anyhow!("An attempt time is outside the supported date range.")
            })
        };
        let first_start = shift(window.start, -guard)?;
        let first_end = shift(window.start, guard)?;
        let last_start = shift(window.end, -guard)?;
        let last_end = shift(window.end, guard)?;

        let mut intervals = Vec::with_capacity(3);
        if window.start > now {
            intervals.push((first_start.max(now), first_end));
        } else if first_end > now {
            intervals.push((now, first_end));
        } else {
            // The earliest guard has ended. Keep the open window contested now,
            // then guard the latest bound as usual.
            intervals.push((now, shift(now, guard)?));
        }
        intervals.push((last_start.max(now), last_end));

        let mut merged: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::with_capacity(2);
        for (start, end) in intervals {
            if let Some((_, previous_end)) = merged.last_mut()
                && start <= *previous_end
            {
                *previous_end = (*previous_end).max(end);
                continue;
            }
            merged.push((start, end));
        }

        let mut batches = Vec::with_capacity(merged.len());
        for (start, end) in merged {
            batches.push(retry_burst(start, end, interval)?);
        }
        Ok(Self::with_batches(batches))
    }

    pub fn preflight_batches(&self) -> impl Iterator<Item = &[DateTime<Utc>]> {
        let mut start = 0;
        self.batch_ends.iter().map(move |&end| {
            let batch = &self.slots[start..end];
            start = end;
            batch
        })
    }

    pub fn can_start(&self, now: DateTime<Utc>) -> bool {
        slot_is_open(*self.slots.last().expect("plan has at least one slot"), now)
    }
}

fn retry_burst(
    first: DateTime<Utc>,
    last: DateTime<Utc>,
    interval: TimeDelta,
) -> Result<Vec<DateTime<Utc>>> {
    ensure!(
        last >= first,
        "A retry burst must not end before it starts."
    );
    let mut slots = vec![first];
    let mut next = first;
    while next < last && slots.len() < MAX_GUARD_SLOTS {
        next = next.checked_add_signed(interval).ok_or_else(|| {
            anyhow::anyhow!("An attempt time is outside the supported date range.")
        })?;
        if next >= last {
            if next > last {
                slots.push(last);
            } else {
                slots.push(next);
            }
            break;
        }
        slots.push(next);
    }
    ensure!(
        slots.last().is_some_and(|slot| *slot >= last),
        "The retry guard needs more than {MAX_GUARD_SLOTS} slots. Use a larger retry interval."
    );
    Ok(slots)
}

pub fn slot_is_open(slot: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now - slot <= SLOT_GRACE
}

pub struct Attempt {
    pub slot: DateTime<Utc>,
    pub sent: DateTime<Utc>,
    pub elapsed: Duration,
    pub outcome: ClaimOutcome,
}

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

pub async fn countdown_until(
    clock: Clock,
    target: DateTime<Utc>,
    until: DateTime<Utc>,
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
            let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0);
            let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
            println!("Next attempt in {hours:02}:{minutes:02}:{seconds:02}");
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
                // The final wait stays off the async thread so Ctrl+C can cancel a live run.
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
    let sleep_for = deadline
        .saturating_duration_since(Instant::now())
        .saturating_sub(SPIN_TAIL);
    if !sleep_for.is_zero() {
        std::thread::sleep(sleep_for);
    }
    while Instant::now() < deadline {
        std::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn bounded_plan_covers_both_bounds_with_minimum_spacing() {
        let end = start() + TimeDelta::milliseconds(25_321);
        let window = DropWindow::manual(start(), Some(end)).unwrap();
        let plan = Plan::new(&window, true, 3, 10).unwrap();
        assert_eq!(
            plan.slots,
            [start(), start() + TimeDelta::microseconds(12_660_500), end]
        );
        assert_eq!(Plan::new(&window, true, 1, 10).unwrap().slots, [end]);
        assert_eq!(Plan::new(&window, true, 3, 30).unwrap().slots, [end]);
    }

    #[test]
    fn an_exact_time_allows_retries_and_a_wide_range_needs_an_explicit_time() {
        let end = start() + TimeDelta::seconds(31);
        let range = DropWindow::manual(start(), Some(end)).unwrap();
        assert!(Plan::new(&range, true, 3, 10).is_err());

        let exact = DropWindow::manual(start(), None).unwrap();
        assert!(Plan::new(&exact, false, 0, 10).is_err());
        let plan = Plan::new(&exact, false, 3, 10).unwrap();
        assert_eq!(
            plan.slots,
            [
                start(),
                start() + TimeDelta::seconds(10),
                start() + TimeDelta::seconds(20)
            ]
        );
        assert!(plan.can_start(start() + TimeDelta::seconds(21)));
        assert!(!plan.can_start(start() + TimeDelta::milliseconds(21_001)));
    }

    #[test]
    fn namemc_guards_both_bounds_on_each_side() {
        let latest = start() + TimeDelta::days(2);
        let window = DropWindow::manual(start(), Some(latest)).unwrap();
        let now = start() - TimeDelta::minutes(1);
        let plan = Plan::from_namemc(window, now).unwrap();
        let batches: Vec<_> = plan.preflight_batches().collect();
        assert_eq!(batches.len(), 2);
        // The earliest guard starts immediately because only a minute remains.
        assert_eq!(batches[0][0], now);
        assert_eq!(batches[0].len(), 25);
        assert_eq!(
            *batches[0].last().unwrap(),
            start() + TimeDelta::seconds(180)
        );
        // The latest bound is guarded on both sides.
        assert_eq!(batches[1][0], latest - TimeDelta::seconds(180));
        assert_eq!(batches[1].len(), 37);
        assert_eq!(
            *batches[1].last().unwrap(),
            latest + TimeDelta::seconds(180)
        );

        // With more notice, the earliest guard starts before the first bound.
        let earlier = Plan::from_namemc(window, start() - TimeDelta::minutes(10)).unwrap();
        let batches: Vec<_> = earlier.preflight_batches().collect();
        assert_eq!(batches[0][0], start() - TimeDelta::seconds(180));
        assert_eq!(batches[0].len(), 37);
        assert_eq!(
            *batches[0].last().unwrap(),
            start() + TimeDelta::seconds(180)
        );

        // If the earliest bound has passed, retry immediately and guard the end too.
        let ended_start = Plan::from_namemc(window, start()).unwrap();
        let batches: Vec<_> = ended_start.preflight_batches().collect();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0][0], start());
        assert_eq!(
            *batches[0].last().unwrap(),
            start() + TimeDelta::seconds(180)
        );
        assert_eq!(batches[1][0], latest - TimeDelta::seconds(180));
        assert_eq!(
            *batches[1].last().unwrap(),
            latest + TimeDelta::seconds(180)
        );

        // The same applies when the window began a while ago.
        let in_progress = start() + TimeDelta::minutes(1);
        let plan = Plan::from_namemc(window, in_progress).unwrap();
        let batches: Vec<_> = plan.preflight_batches().collect();
        assert_eq!(batches[0][0], in_progress);
        assert_eq!(
            *batches[0].last().unwrap(),
            start() + TimeDelta::seconds(180)
        );
        assert_eq!(batches[1][0], latest - TimeDelta::seconds(180));
        assert!(Plan::from_namemc(window, latest).is_err());

        // A window that began recently and ends inside the guard is covered from now.
        let short_end = start() + TimeDelta::minutes(2);
        let short = DropWindow::manual(start(), Some(short_end)).unwrap();
        let plan = Plan::from_namemc(short, start() + TimeDelta::minutes(1)).unwrap();
        assert_eq!(plan.preflight_batches().count(), 1);
        assert_eq!(plan.slots[0], start() + TimeDelta::minutes(1));
        assert_eq!(
            *plan.slots.last().unwrap(),
            short_end + TimeDelta::seconds(180)
        );

        // A narrow window is covered from now through the latest bound.
        let nearby = start() + TimeDelta::seconds(9);
        let narrow = DropWindow::manual(start(), Some(nearby)).unwrap();
        let plan = Plan::from_namemc(narrow, now).unwrap();
        assert_eq!(plan.preflight_batches().count(), 1);
        assert_eq!(plan.slots[0], now);
        assert_eq!(plan.slots[1], now + TimeDelta::seconds(10));
        assert_eq!(
            *plan.slots.last().unwrap(),
            nearby + TimeDelta::seconds(180)
        );

        // A window no wider than the guard is covered end to end.
        let close = start() + TimeDelta::seconds(60);
        let plan =
            Plan::from_namemc(DropWindow::manual(start(), Some(close)).unwrap(), now).unwrap();
        assert_eq!(plan.preflight_batches().count(), 1);
        assert!(plan.slots.contains(&close));
        assert_eq!(*plan.slots.last().unwrap(), close + TimeDelta::seconds(180));

        // Guards that overlap merge into one continuous run.
        let medium = start() + TimeDelta::seconds(240);
        let plan = Plan::from_namemc(
            DropWindow::manual(start(), Some(medium)).unwrap(),
            start() - TimeDelta::minutes(10),
        )
        .unwrap();
        let batches: Vec<_> = plan.preflight_batches().collect();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0][0], start() - TimeDelta::seconds(180));
        assert_eq!(batches[0].len(), 61);
        assert_eq!(
            *batches[0].last().unwrap(),
            medium + TimeDelta::seconds(180)
        );

        // A long open window retries now and again around the latest bound.
        let open_latest = start() + TimeDelta::days(14);
        let open = DropWindow::manual(start(), Some(open_latest)).unwrap();
        let plan = Plan::from_namemc(open, start() + TimeDelta::days(7)).unwrap();
        let batches: Vec<_> = plan.preflight_batches().collect();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0][0], start() + TimeDelta::days(7));
        assert_eq!(
            *batches[1].last().unwrap(),
            open_latest + TimeDelta::seconds(180)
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
}
