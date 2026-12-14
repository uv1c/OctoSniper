//! `octosniper` command-line entry point. See `cli` for the commands.

mod cli;

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::main()
}
