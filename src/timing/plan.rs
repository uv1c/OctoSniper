//! Attempt plans: which instants to send a claim at.
//!
//! A [`Plan`] is a list of slots split into batches. Each batch gets its own
//! account preflight, so a plan that guards two far-apart NameMC bounds checks
//! the accounts again before the second burst.

use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use chrono::{DateTime, TimeDelta, Utc};

use crate::drops::DropWindow;

/// How late a slot may still be dispatched.
pub const SLOT_GRACE: TimeDelta = TimeDelta::seconds(1);
/// Widest `--at`/`--until` range that is spread over evenly spaced slots.
pub const MAX_RANGE: TimeDelta = TimeDelta::seconds(30);
/// Smallest spacing between two claim requests from the same run.
pub const MIN_INTERVAL: Duration = Duration::from_secs(10);
pub const NAMEMC_MIN_SPACING: TimeDelta = TimeDelta::seconds(10);
/// Keep retrying this long around each drop-window bound so a drop between the
/// bounds is not missed.
pub const NAMEMC_GUARD: TimeDelta = TimeDelta::seconds(180);
/// Maximum slots in one guard burst. Two merged 180-second guards span at most
/// 12 minutes, which is 73 slots at the default 10-second interval.
pub const MAX_GUARD_SLOTS: usize = 80;
/// Largest send-ahead offset accepted for `--lead`.
pub const MAX_LEAD: Duration = Duration::from_millis(1000);

#[derive(Clone, Debug)]
pub struct Plan {
    pub slots: Vec<DateTime<Utc>>,
    batch_ends: Vec<usize>,
}

impl Plan {
    /// One attempt at an exact time.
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

    /// A manual plan. With `bounded`, up to `budget` slots are spread across a
    /// window of at most 30 seconds; otherwise `budget` slots start at the
    /// window start, `interval` seconds apart.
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
            let count = i64::from(budget).min(1 + width_ms / spacing.num_milliseconds().max(1));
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
                        .ok_or_else(out_of_range)
                })
                .collect::<Result<_>>()?
        };
        Ok(Self::with_single_batch(slots))
    }

    pub fn from_namemc(window: DropWindow, now: DateTime<Utc>) -> Result<Self> {
        Self::from_namemc_guarded(window, now, NAMEMC_MIN_SPACING, NAMEMC_GUARD)
    }

    /// Build a drop-window plan that keeps trying around both predicted bounds.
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
        ensure!(window.end > now, "The drop window has already ended.");
        ensure!(
            interval > TimeDelta::zero(),
            "The retry interval must be positive."
        );
        let guard = guard.max(TimeDelta::zero());
        let shift = |time: DateTime<Utc>, delta: TimeDelta| {
            time.checked_add_signed(delta).ok_or_else(out_of_range)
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

        let batches = merged
            .into_iter()
            .map(|(start, end)| retry_burst(start, end, interval))
            .collect::<Result<_>>()?;
        Ok(Self::with_batches(batches))
    }

    /// Moves every slot `lead` earlier, so requests that take about `lead` to
    /// reach Minecraft arrive at the planned instant.
    pub fn lead_by(mut self, lead: Duration) -> Result<Self> {
        ensure!(
            lead <= MAX_LEAD,
            "The lead may be at most {} ms.",
            MAX_LEAD.as_millis()
        );
        let lead = TimeDelta::from_std(lead).expect("lead is at most one second");
        for slot in &mut self.slots {
            *slot = slot.checked_sub_signed(lead).ok_or_else(out_of_range)?;
        }
        Ok(self)
    }

    pub fn preflight_batches(&self) -> impl Iterator<Item = &[DateTime<Utc>]> {
        let mut start = 0;
        self.batch_ends.iter().map(move |&end| {
            let batch = &self.slots[start..end];
            start = end;
            batch
        })
    }

    pub fn first(&self) -> DateTime<Utc> {
        self.slots[0]
    }

    pub fn can_start(&self, now: DateTime<Utc>) -> bool {
        slot_is_open(*self.slots.last().expect("plan has at least one slot"), now)
    }
}

fn out_of_range() -> anyhow::Error {
    anyhow!("An attempt time is outside the supported date range.")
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
        next = next.checked_add_signed(interval).ok_or_else(out_of_range)?;
        if next >= last {
            slots.push(last);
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

/// Whether a slot can still be dispatched at `now`.
pub fn slot_is_open(slot: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now - slot <= SLOT_GRACE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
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

    #[test]
    fn lead_moves_every_slot_earlier_and_is_bounded() {
        let plan = Plan::new(&DropWindow::manual(start(), None).unwrap(), false, 2, 10)
            .unwrap()
            .lead_by(Duration::from_millis(40))
            .unwrap();
        assert_eq!(
            plan.slots,
            [
                start() - TimeDelta::milliseconds(40),
                start() + TimeDelta::milliseconds(9_960)
            ]
        );
        assert!(
            Plan::at(start())
                .lead_by(MAX_LEAD + Duration::from_millis(1))
                .is_err()
        );
    }
}
