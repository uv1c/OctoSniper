//! Timekeeping and scheduling.
//!
//! - [`ntp`] measures the system clock against public NTP servers.
//! - [`calibrated`] decides how long a measurement can be trusted.
//! - [`sync`] keeps a run's [`Timing`] verified while it waits.
//! - [`plan`] turns a drop window or an exact time into attempt slots.
//! - [`dispatch`] waits for each slot with sub-millisecond precision.

pub mod calibrated;
pub mod clock;
pub mod dispatch;
pub mod ntp;
pub mod plan;
pub mod sync;

pub use calibrated::{CalibratedClock, CalibrationError};
pub use clock::Clock;
pub use dispatch::{Attempt, LiveSlots, countdown_until, execute};
pub use plan::{MAX_GUARD_SLOTS, NAMEMC_GUARD, Plan, slot_is_open};
pub use sync::Timing;
