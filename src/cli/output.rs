use octosniper::report::{Event, Level, Reporter, countdown_text};

const GREEN: &str = "\x1b[92m";
const YELLOW: &str = "\x1b[93m";
const RED: &str = "\x1b[91m";
const RESET: &str = "\x1b[0m";

/// Prints engine events. Colors are stripped automatically when the output is
/// not a terminal, so scripts and tests see plain text.
pub struct Terminal;

impl Reporter for Terminal {
    fn event(&self, event: Event) {
        match event {
            Event::Line(Level::Info, line) => anstream::println!("{line}"),
            Event::Line(Level::Success, line) => anstream::println!("{GREEN}{line}{RESET}"),
            Event::Line(Level::Warn, line) => anstream::println!("{YELLOW}{line}{RESET}"),
            Event::Line(Level::Error, line) => anstream::eprintln!("{RED}{line}{RESET}"),
            Event::Countdown(remaining) => anstream::println!("{}", countdown_text(remaining)),
        }
    }
}
