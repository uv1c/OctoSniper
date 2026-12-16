# Architecture

OctoSniper is one Cargo package: a library with all the logic, and two thin
front ends. See the [API reference](api.md) for the network contract and
[Timing](timing.md) for the scheduling rules summarized here.

```
src/
├── lib.rs            RunStatus, exit codes and error_status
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
tests/
└── cli.rs            integration tests that spawn the built CLI
```

The `gui` Cargo feature enables only `octosniper-gui` (it pulls in `qmetaobject`
and `cstr`); `octosniper` never needs Qt.

## Modules and responsibilities

- **`api`** is the only module that builds Minecraft Services requests and
  interprets claim/availability/profile responses. It validates bearer tokens,
  keeps request bodies pre-serialized in `PreparedClaim`, maps HTTP statuses and
  `Retry-After`, and supports `Minecraft::with_test_origin` so tests can point
  it at a local fixture server. `ProfileState` / `ClaimMethod` distinguish
  existing-profile renames from profile creation.
- **`accounts`** parses token files (UTF-8, BOM ignored, `#` comments, 64-entry
  and 128 KiB limits, duplicate tokens and duplicate profile UUIDs), checks
  profiles and eligibility in batches of four, and stops on the first rate
  limit. Tokens are held in zeroizing buffers and never appear in report labels.
- **`http`** holds the one hardened client builder: HTTPS only, TLS 1.2 minimum,
  no proxy, no redirects, no automatic retries, fixed User-Agent, 3 s connect,
  5 s request timeout, `TCP_NODELAY`, 15 min pool idle timeout and HTTP/2
  keep-alive PINGs every 20 s. The only exception is proxy testing, which adds a
  proxy to the same builder for a probe; live claims always connect directly.
- **`timing`** turns a source into UTC via NTP calibration, validates that a
  calibration is still trustworthy, builds `Plan` slots (exact, range, guarded
  NameMC/3NAME windows, lead), and dispatches with `LiveSlots` spacing/grace and
  the 25 ms precise waiter. `Clock` advances from a monotonic anchor once
  calibrated, so wall-clock steps cannot move a dispatch. Relative timings stay
  on a monotonic-anchored clock without NTP.
- **`snipe`** runs live claims. `setup` validates CLI/menu/GUI input into a
  `Schedule` or `LiveAccount`s (previewing 3NAME/NameMC sources with NTP when
  possible). `group` builds claim requests up front, re-verifies accounts
  before each batch, dispatches concurrently, and reconciles `Uncertain`
  outcomes with profile reads unless the batch was rate limited. `watch` polls
  availability with the check budget, arms accounts 60 s before polling,
  re-verifies every 15 minutes, backs off on 429s, and claims the moment a name
  is available; report-only watches use an unlogged session, live watches open
  a run log.
- **`drops`** implements 3NAME HTML parsing and local NameMC timestamp/window
  parsing with no API token; **`proxies`**, **`network`**, **`benchmark`** are
  diagnostics (proxy probes use `CONNECT` tunnels; latency and benchmark never
  touch accounts).
- **`report` / `run_log`** decouple output from the engine. `Reporter` receives
  `Event::Line(level, text)` and `Event::Countdown`. `Session` forwards events
  to the front end and mirrors lines into an optional `RunLog`; run-log lines
  get millisecond UTC timestamps, control characters and line separators are
  replaced by spaces, and files are created exclusively (sequence 0–99) with
  owner-only `0600` mode on Unix. A log failure warns and disables logging
  rather than stopping the run. Logs never include tokens or proxy credentials.

## Front ends

- **CLI (`src/cli`)**: `clap` parses commands and flags; `Terminal` implements
  `Reporter`. `snipe` and `watch` share account selection and confirmation
  rules. Single-token commands resolve the token from `--token-stdin`,
  `OCTOSNIPER_TOKEN`, or a hidden terminal prompt in that order. The guided
  menu is a separate state loop using the same library; credential actions
  require both stdin and stderr to be terminals. `RunStatus::code` maps to exit
  codes 0/1/3/4/130; clap argument errors exit 2. `error_status` maps a
  `ReadRateLimit` error to `RateLimited` (3) and everything else to `Failed`
  (1).
- **GUI (`src/bin/octosniper-gui`)**: `main.rs` sets `QT_QUICK_CONTROLS_STYLE`
  to `Fusion` when unset and registers the QML `Backend`. Each action is a boxed
  async job run on a new worker thread with its own current-thread Tokio
  runtime. Engine output travels through a `Bridge` implementing `Reporter`;
  `queued_callback` marshals `Event`s, countdowns and the final `RunStatus`
  back to the Qt thread, where they become log lines, header countdown/status
  and the `finished` signal. A `busy` guard allows only one job; Cancel resolves
  the job's oneshot cancel future. Errors are emitted as text and mapped with
  `error_status`. The final status signal carries the `RunStatus` debug name.
  The GUI reads only its two credential fields (pasted token or token list
  path); it ignores `OCTOSNIPER_TOKEN`.

## Principles

- **The engine never prints.** Everything goes through a `Reporter`. The CLI's
  `Terminal` prints it; the GUI's bridge posts it to the Qt thread. A `Session`
  also mirrors lines into the run log of a live scheduled run or live watch.
- **Nothing is sent without explicit intent.** Offline previews send no account
  requests (3NAME/NameMC planning may contact NTP/3NAME); live CLI runs require
  `--live` plus account options; menu and GUI live claims require typing
  `RENAME`. Tokens are never printed, and logs are sanitized.
- **Cancellation is a future.** `run_scheduled` and `watch::run` take
  `cancel: impl Future<Output = ()>`. The CLI passes Ctrl+C; the GUI passes a
  oneshot receiver behind its Cancel button. Cancelling during an in-flight
  claim warns you to check the affected accounts.
- **Claims are prepared, then dispatched.** `group::prepare` builds every
  request, `group::preflight` verifies the accounts and warms the shared HTTP
  connection, and `group::dispatch` sends one request per account concurrently,
  then reconciles uncertain results. Only an `Unavailable` outcome advances to
  the next planned slot.
- **Failures are explicit.** UTC verification failure stops an absolute
  schedule instead of dispatching on an unverified clock. Rate limits stop
  further reads/claims and are surfaced with `Retry-After`; proxies are never
  used to evade limits. `Watch` reports `Taken`/`NotAllowed` or keeps backing
  off within its budget.
- **Exit statuses are typed.** `RunStatus` maps to the process exit codes in
  [cli.md](cli.md#exit-codes).

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo clippy --locked --all-targets --features gui -- -D warnings   # needs Qt
```

Unit tests live next to their modules (token parsing, NTP packet/calibration
rules, slot planning, dispatch timing, 3NAME/NameMC parsing, proxy parsing,
watch pacing, run-log formatting, API outcomes). Network-touching tests use
local fixture servers via `Minecraft::with_test_origin`; no test contacts
Minecraft. `tests/cli.rs` spawns the built `octosniper` binary to test argument
validation, the menu over pipes, previews, errors, proxy/token validation and
confirmation rules. CI runs format, clippy and tests on Linux, Windows and
macOS, and a separate Linux job checks and builds the `gui` feature with Qt 5.
