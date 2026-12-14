//! Output abstraction shared by the CLI and the GUI.
//!
//! The engine never prints. It sends [`Event`]s to a [`Reporter`], and a
//! [`Session`] additionally mirrors them into the run log of a live run.

use std::{cell::RefCell, fmt::Display, time::Duration};

use crate::run_log::RunLog;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// A line of progress or results.
    Line(Level, String),
    /// Time left until the next scheduled attempt.
    Countdown(Duration),
}

/// Receives engine output. Implementations must be cheap: they are called from
/// the dispatch path.
pub trait Reporter: Send + Sync {
    fn event(&self, event: Event);

    fn info(&self, message: &str) {
        self.event(Event::Line(Level::Info, message.to_owned()));
    }

    fn success(&self, message: &str) {
        self.event(Event::Line(Level::Success, message.to_owned()));
    }

    fn warn(&self, message: &str) {
        self.event(Event::Line(Level::Warn, message.to_owned()));
    }

    fn error(&self, message: &str) {
        self.event(Event::Line(Level::Error, message.to_owned()));
    }
}

/// A reporter that discards everything. Useful in tests.
pub struct Silent;

impl Reporter for Silent {
    fn event(&self, _: Event) {}
}

/// Formats a countdown the same way in every front end.
pub fn countdown_text(remaining: Duration) -> String {
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!("Next attempt in {hours:02}:{minutes:02}:{seconds:02}")
}

/// Output for one live run: forwards to a reporter and keeps the run log.
pub struct Session<'a> {
    reporter: &'a dyn Reporter,
    log: RefCell<Option<RunLog>>,
}

impl<'a> Session<'a> {
    pub fn new(reporter: &'a dyn Reporter, log: Option<RunLog>) -> Self {
        Self {
            reporter,
            log: RefCell::new(log),
        }
    }

    /// A session that shows output but keeps no log.
    pub fn unlogged(reporter: &'a dyn Reporter) -> Self {
        Self::new(reporter, None)
    }

    pub fn reporter(&self) -> &'a dyn Reporter {
        self.reporter
    }

    /// Show a line and record it in the run log.
    pub fn say(&self, level: Level, message: impl Display) {
        let message = message.to_string();
        self.record(&message);
        self.reporter.event(Event::Line(level, message));
    }

    pub fn info(&self, message: impl Display) {
        self.say(Level::Info, message);
    }

    pub fn warn(&self, message: impl Display) {
        self.say(Level::Warn, message);
    }

    /// Show a line without logging it.
    pub fn show(&self, level: Level, message: impl Display) {
        self.reporter.event(Event::Line(level, message.to_string()));
    }

    /// Record a line in the run log without showing it.
    pub fn record(&self, message: impl Display) {
        let mut log = self.log.borrow_mut();
        if let Some(file) = log.as_mut()
            && let Err(error) = file.event(message)
        {
            *log = None;
            drop(log);
            self.reporter
                .warn(&format!("Could not write the run log. {error}"));
        }
    }

    pub fn countdown(&self, remaining: Duration) {
        self.reporter.event(Event::Countdown(remaining));
    }
}
