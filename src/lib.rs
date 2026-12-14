//! OctoSniper core library.
//!
//! The library holds everything that talks to Minecraft Services, keeps time,
//! and runs a claim. Front ends (the terminal CLI in `src/main.rs` and the Qt
//! GUI in `src/bin/octosniper-gui`) only gather input and display the
//! [`report::Event`]s the engine emits.
//!
//! Module map:
//!
//! - [`api`]: the Minecraft Services client (profile reads, availability,
//!   rename and profile-creation requests).
//! - [`accounts`]: token list parsing and account validation.
//! - [`drops`]: drop-window sources (3NAME lookup, NameMC paste parsing).
//! - [`timing`]: NTP calibration, slot plans and precise dispatch.
//! - [`snipe`]: live runs: scheduled claims and watch mode.
//! - [`proxies`], [`benchmark`], [`network`]: diagnostics.

pub mod accounts;
pub mod api;
pub mod benchmark;
pub mod drops;
pub mod format;
pub mod http;
pub mod network;
pub mod proxies;
pub mod report;
pub mod run_log;
pub mod snipe;
pub mod timing;

/// Process exit status of a run. The numeric values are part of the CLI contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStatus {
    /// The name was claimed, or an offline command finished normally.
    Success,
    /// The run finished without claiming the name, or a check failed.
    Failed,
    /// Minecraft Services returned HTTP 429.
    RateLimited,
    /// A request was sent but its outcome could not be confirmed.
    Uncertain,
    /// The user cancelled the run.
    Cancelled,
}

impl RunStatus {
    pub fn code(self) -> u8 {
        match self {
            Self::Success => 0,
            Self::Failed => 1,
            Self::RateLimited => 3,
            Self::Uncertain => 4,
            Self::Cancelled => 130,
        }
    }
}

/// Exit status for an error that ended a command early.
pub fn error_status(error: &anyhow::Error) -> RunStatus {
    if error.is::<api::ReadRateLimit>() {
        RunStatus::RateLimited
    } else {
        RunStatus::Failed
    }
}
