# Architecture

OctoSniper is one Cargo package: a library with all the logic, and two thin front ends.

```
src/
├── lib.rs            RunStatus and exit codes
├── api.rs            Minecraft Services client: reads, availability, rename/create claims
├── accounts.rs       token lists: parsing, de-duplication, validation
├── drops.rs          3NAME lookup and NameMC timestamp parsing
├── http.rs           the shared HTTPS client (rustls, HTTP/2, keep-alive)
├── network.rs        latency probe behind `ping`
├── proxies.rs        proxy health checks
├── benchmark.rs      offline dispatch benchmark
├── report.rs         Reporter trait, Event, Session (output + run log)
├── format.rs         text shared by every front end
├── run_log.rs        per-run log files
├── timing/
│   ├── ntp.rs        SNTP queries and agreement
│   ├── calibrated.rs how long a correction can be trusted
│   ├── sync.rs       Timing (absolute or relative) and refreshes
│   ├── clock.rs      monotonic-anchored UTC clock
│   ├── plan.rs       attempt slots: exact, range, guarded window, lead
│   └── dispatch.rs   precise waiting and the attempt loop
├── snipe/
│   ├── mod.rs        scheduled runs: preflight waits, bursts, results
│   ├── group.rs      prepare / preflight / dispatch for an account group
│   ├── watch.rs      watch mode
│   └── setup.rs      user input → Schedule and LiveAccounts
├── main.rs, cli/     `octosniper`: clap commands, terminal menu, colored output
└── bin/octosniper-gui/
    ├── main.rs       Qt entry point
    ├── backend.rs    QObject: jobs on worker threads, events back to Qt
    └── main.qml      the UI
```

## Principles

- **The engine never prints.** Everything goes through a `Reporter`. The CLI's `Terminal` prints it; the GUI's bridge posts it to the Qt thread. A `Session` also mirrors lines into the run log.
- **Cancellation is a future.** `run_scheduled` and `watch::run` take `cancel: impl Future<Output = ()>`. The CLI passes Ctrl+C; the GUI passes a oneshot receiver behind its Cancel button.
- **Claims are prepared, then dispatched.** `group::prepare` builds every request, `group::preflight` verifies the accounts, and `group::dispatch` sends one request per account concurrently, then reconciles uncertain results.
- **Exit statuses are typed.** `RunStatus` maps to the process exit codes in [cli.md](cli.md#exit-codes).

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo clippy --locked --all-targets --features gui -- -D warnings   # needs Qt
```

Network tests run against local fixture servers (`Minecraft::with_test_origin`). No test contacts Minecraft. CI runs the suite on Linux, Windows and macOS, and builds the GUI on Linux.
