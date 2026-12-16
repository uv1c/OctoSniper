# Command reference

Run `octosniper` with no arguments in a terminal for the guided menu. With no
arguments and non-interactive stdin or stdout, it prints help and exits 0.
`octosniper <command> --help` shows the exact flags for a command. The API
behind each command is documented in the [API and network reference](api.md).

## Commands

| Command | Aliases | Network | What it does |
| --- | --- | --- | --- |
| `menu` | | as needed | Guided terminal menu |
| `snipe NAME` | `snipe-at` | `--live` only | Preview a plan, or claim at the planned slots with `--live` |
| `watch NAME` | | yes | Poll availability; report, or claim with `--live` |
| `drop NAME` | | 3NAME if no `--at` | Show a 3NAME estimate or normalize `--at`/`--until` |
| `available NAME` | | yes, token | Whether Minecraft accepts the name now |
| `lookup NAME` | | yes | Current owner of a name (no token) |
| `check` | `check-accounts` | yes, token | One account's profile and rename eligibility |
| `check-tokens [FILE]` | `test-tokens` | yes | Validate a token list and report eligibility |
| `test-proxies [FILE]` | | yes | Health-check HTTP(S) proxies |
| `clock-check` | | NTP | Compare the system clock with UTC |
| `ping` | | yes | Round trip to Minecraft Services, with a suggested `--lead` |
| `benchmark` | | no | Local dispatch precision |
| `simulate` | | no | Outcome handling against a scripted reply |

## `snipe`

```
octosniper snipe NAME [--at TIME [--until TIME]] [--attempts 1-3] [--interval 10-30]
                      [--lead 0-1000] [--live ACCOUNTS]
```

- `--at`, `--until`: RFC 3339 with an explicit offset
  (`2030-06-01T14:00:00.250-04:00`) or Unix milliseconds. `--until` requires
  `--at` and may be at most 30 seconds after it. Times without an explicit
  offset are rejected.
- `--attempts 1-3` (default 1): maximum requests in a manual/retry plan. Only an
  `Unavailable` reply advances to the next slot.
- `--interval 10-30` (default 10): minimum seconds between request starts from
  this run, including retry and guard slots.
- `--lead MS` (default 0, max 1000): send every request this many milliseconds
  before its slot. See [Timing](timing.md#lead).
- `--live`: authorize real requests. Requires one of the account options below.
- Offline preview needs no token and rejects account options. Without `--at`, a
  preview shows a two-second example schedule. A live run of a
  three-character name without `--at` requires a verified NTP check, looks up
  the 3NAME estimate and uses its guarded drop-window plan (failing if UTC
  cannot be verified); other names need `--at` (a past or expired plan is
  rejected).
- With `--at` and `--until`, at most `--attempts` slots are spread evenly over
  the range, never closer than `--interval`; if only one fits it fires at
  `--until`.

### Account options (`snipe`, `watch`)

| Flag | Meaning |
| --- | --- |
| `--account UUID` | Java profile UUID to rename. Without `--tokens-file`, read one token from the single-token source and verify it owns this UUID. Repeat with `--tokens-file` to select profiles from the checked list (at most 64 unique UUIDs). |
| `--tokens-file FILE` | Use every eligible account in the list, excluding accounts that already hold the target name, or only the `--account` profiles if given. Selecting all accounts or multiple profiles requires `--attempts 1`. |
| `--new-profile` | The single token belongs to an account without a Java profile; claim by creating it (preflight verifies the account still has no profile). Cannot be combined with `--account` or `--tokens-file`. |
| `--token-stdin` | Read the single token from stdin instead of the single-token source below. Conflicts with `--tokens-file`. |

Without `--tokens-file` and without `--new-profile`, `snipe --live` requires
exactly one `--account UUID`. `watch --live` accepts a single `--account` (with
a token source), `--new-profile`, or a `--tokens-file` selection. Multiple
selected profiles or a token-list group always use one scheduled attempt per
profile for `snipe`.

### Single-token source

Commands that need one token (single `snipe`/`watch` account, `available`,
`check`, menu prompts, report-only watch without a token file) resolve it in
this order:

1. `--token-stdin`: one line from stdin (token size limit applies).
2. `OCTOSNIPER_TOKEN` environment variable, if set. It must be valid text; an
   empty value fails token validation rather than prompting.
3. A hidden terminal prompt (`rpassword`) when stdin and stderr are terminals.
   Otherwise the command fails telling you to supply `OCTOSNIPER_TOKEN` or
   `--token-stdin`.

The desktop app does not use this source: it reads the token field or the token
list path instead.

## `watch`

```
octosniper watch NAME [--every 10-3600] [--minutes 1-10080] [--live] [ACCOUNTS]
octosniper watch NAME (--at TIME [--until TIME] | --three-name) [--guard 0-1800] [--every 10-3600] [--live] [ACCOUNTS]
```

| Flag | Meaning |
| --- | --- |
| `--at`, `--until` | Track this drop window. Times are RFC 3339 with an offset, or Unix milliseconds. `--until` requires `--at`; omit it for a single instant. |
| `--three-name` | Track the 3NAME drop window estimate (three-character names only). Conflicts with `--at`. |
| `--guard` | Seconds of polling before a window opens and after it closes (default 180, range 0–1800). |
| `--every` | Minimum seconds between checks (range 10–3600): default 30, or 10 inside a drop window. Checks are spread further apart to fit the [check budget](methods.md#check-budget). |
| `--minutes` | Without a window: give up after this many minutes (default 1440, range 1–10080). Not allowed with `--at` or `--three-name`. |

See [Tracking a drop window](methods.md#tracking-a-drop-window) and
[Rate limits in watch mode](methods.md#rate-limits-in-watch-mode).

Without `--live`, `watch` reports when the name becomes available and exits 0.
It reads availability with the first working token from `--tokens-file` if
given, otherwise the single-token source. With `--live`, it must be given
accounts and writes a run log. A drop window that has already closed, or ends
more than 7 days ahead including its guard, is rejected. Opening case and
repeat timings are in [Claim methods](methods.md#tracking-a-drop-window).

## `drop`

```
octosniper drop NAME [--at TIME [--until TIME]]
```

Shows a drop window without claiming anything. With `--at`, displays the
normalized UTC bounds (and width when they differ); `--until` requires `--at`.
Without `--at`, `NAME` must be three characters and OctoSniper queries 3NAME
after an NTP preview check (falling back to the system clock with a warning if
NTP fails). Exits 0 on success. A plain `drop NAME` is handy for checking what
a pasted NameMC time or 3NAME estimate converts to.

## `available`, `lookup`, `check`

| Command | Usage | Behavior |
| --- | --- | --- |
| `available NAME [--token-stdin]` | asks authenticated `GET .../name/{name}/available` | Prints available (exit 0), taken/on hold (exit 1) or blocked (exit 1). |
| `lookup NAME` | public `GET .../lookup/name/{name}` | Prints the holding profile and exits **1** when found, or "no profile holds" and exits **0** when 404/204. No token is read. “No owner” is not proof the name is claimable (hold/blocked names have no owner). |
| `check [--token-stdin]` | reads the account's profile and `namechange` | Prints the profile name, UUID and `eligible`/`unavailable`, or `no Java profile yet` with the profile-creation hint. Exits 0 when the read succeeds even if rename is unavailable; use `available` for a specific name. |

All three reject invalid usernames as CLI argument errors (exit 2). Network or
HTTP failures exit 1, or 3 when Minecraft rate limits a read.

## `check-tokens`

```
octosniper check-tokens [FILE]
```

Validates a token list and prints one line per entry plus
`N checked, E eligible, F failed, D duplicates, S skipped.` Without `FILE`,
uses `tokens.txt` in the working folder if present, otherwise beside the
executable. List limits and parsing are in the
[API reference](api.md#bearer-token-rules).

Exit status: 0 when there are no failed entries (duplicates, ineligible
accounts and skipped entries alone do not fail it), 1 on file/parse errors or
any failed entry, 3 if Minecraft rate limited the check. See
[Claim methods](methods.md#how-rename-or-profile-creation) for how profile
creation and duplicate UUIDs are recognized.

## `test-proxies`

```
octosniper test-proxies [FILE] [--output FILE]
```

`FILE` defaults to `proxies.txt` **in the current working directory** (unlike
`check-tokens`, there is no automatic fallback beside the executable for this
command; the menu does use the working-folder/executable lookup). Tests one
proxy per line with up to eight concurrent probes and prints each entry's
endpoint label without credentials, result and elapsed time.

- Exit 0 only if every entry is valid and healthy; any invalid or failed entry
  exits 1. A proxy is healthy only when an unauthenticated HTTPS request to
  Minecraft Services returns HTTP 401.
- `--output FILE` exports the healthy entries to a **new** file (it refuses to
  overwrite an existing file and uses owner-only mode `0600` on Unix). The
  original trimmed lines are preserved, including proxy credentials, so keep
  the output private. If there are no healthy entries, nothing is written and a
  warning is printed.
- Accepted proxy formats, limits (64 KiB, 256 entries), probe errors and the
  exact `CONNECT` behavior are in the
  [API reference](api.md#proxy-testing-test-proxies).

## `clock-check`

Runs one NTP check against the three public servers and prints offset direction,
agreement spread, round trip, sample age and estimated uncertainty. Exits 0 on
a trusted calibration and 1 on failure (no/rejecting servers, less than two
agreeing sources within 50 ms, offset over 5 minutes, clock moved during the
check, or a repeat check within 6 seconds when no reusable cached sample is
available). See [NTP time sources](api.md#ntp-time-sources).

## `ping`

```
octosniper ping [--probes 1-20]
```

Sends one cold unauthenticated `GET /minecraft/profile` (expects HTTP 401) and
then `--probes` warm requests (default 5) 250 ms apart over the pooled
connection. Prints the HTTP protocol, cold time, warm min/median/max and
`Suggested --lead N ms` (half the fastest warm round trip). Makes real network
requests without using or reading a token; exits 0 on success, 1 on any network
or unexpected-HTTP failure.

## `benchmark`

```
octosniper benchmark [--samples 1-200]
```

Offline; sends no network requests. Schedules `--samples` simulated slots
(default 40) 57 ms apart with the real dispatch waiter and reports
`Scheduled S  Observed O  Missed M`. If at least one slot was dispatched it
prints nearest-rank `p50`, `p95` and worst local dispatch delay in
milliseconds. Exits 0 even if some or all slots were missed (when all were
missed it prints a warning); invalid sample counts are CLI errors (exit 2).

## `simulate`

```
octosniper simulate [--scenario success|unavailable|rate-limited|uncertain|rejected]
```

Runs the scheduled attempt loop offline with a scripted claim outcome (default
`success`) and marks lines `[simulated]`. Three slots 10 seconds apart are
planned; only `unavailable` retries through all slots, other outcomes stop
after the first. Simulated runs always exit 0 after reporting, even for
rejected/uncertain outcomes, so you can see how each outcome is rendered. The
rate-limited scenario shows a simulated 30-second `Retry-After`; uncertain
simulations omit the real-world "check the account" follow-up.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Claimed, report-only watch found the name available, lookup found no owner, availability was `AVAILABLE`, a diagnostic completed, a preview/simulation finished, or the menu exited normally |
| 1 | Not claimed (unavailable, rejected, timeout), lookup found an owner, availability was taken/blocked, a check/command failed, invalid input/state discovered after argument parsing, or a log/proxy/export/file error |
| 2 | Invalid command-line arguments or flagged values (unknown command/flag, invalid username/time/UUID, out-of-range number, missing required flag/argument, conflicting flags) |
| 3 | Minecraft Services rate limited a request (HTTP 429), including token checks, preflight, a claim, or a watch that was blocked past its period for 24 hours |
| 4 | A claim was sent but its outcome is uncertain even after reconciliation; check the account |
| 130 | A live scheduled or watch run was cancelled with Ctrl+C (the warning notes if a claim was in flight) |

Menu actions that return an error print it and return to the menu; the menu
process exits 0 when you choose `E`/`0`, close stdin, or finish. The desktop
app reports the same `RunStatus` values in its Finished label rather than a
process exit code.

## Guided menu

Run `octosniper` with no arguments in a terminal or `octosniper menu`.

**Page 1 (tools grid):**

| Key | Action |
| --- | --- |
| `01` | Schedule a name: target, optional 3NAME lookup for three-character names, timing choice (two minutes from now, pasted NameMC/arbitrary time, guarded 3NAME window, 3NAME earliest/latest), offline preview, then live setup and a typed `RENAME` confirmation |
| `02` | Check one account (requires a terminal for the token prompt) |
| `03` | Offline simulation (`success` scenario) |
| `04` | UTC/NTP clock check |
| `05` | Dispatch benchmark (40 samples) |
| `06` | Network ping (default probes, suggests a lead) |
| `07` | Test a token list |
| `08` | Test a proxy list, optionally export healthy entries to `proxies_working.txt` beside the list or a custom path |
| `09` | Watch a name: no known time (24 h, `--every` default 30 s), NameMC window, or 3NAME estimate; report-only with one pasted token or live claim with chosen accounts and typed confirmation |

**Page 2 (press `N`):**

| Key | Action |
| --- | --- |
| `10` | Timing guide (NameMC guards) |
| `11` | File locations (default token/proxy list paths) |
| `12` | About: version, repository, license |
| `13` | Availability check (requires a terminal/token) |
| `14` | Look up owner (no token) |
| `15` | Claim methods guide |

Keys are case-insensitive: `N`/`B` change pages (`N` on page 1, `B` on page 2),
`E` or `0` exits, and `Enter` on an empty line redraws (`Enter` on the target
and time prompts goes back). The menu badge uses `USERNAME` (then `USER`, then
`user`). List path prompts accept a path with or without surrounding double
quotes, show the default location, and `0` goes back. Actions that touch
credentials or prompt interactively require both stdin and stderr to be
terminals (`01` live setup, `02` check account, `07` test tokens, `09` watch,
`13` availability); under a pipe they return an error asking you to open
OctoSniper in a terminal. Offline previews (`01`), simulation (`03`), clock
check (`04`), benchmark (`05`), ping (`06`), proxy tests (`08`) and lookup
(`14`) can run with piped input or output, and the menu tests exercise them
that way. ANSI colors are stripped when terminal output is redirected.

## Environment variables

| Variable | Used by | Effect |
| --- | --- | --- |
| `OCTOSNIPER_TOKEN` | CLI and menu single-token paths | Bearer token source when `--token-stdin` is not given and no token file is used; ignored by the desktop app |
| `LOCALAPPDATA` | Windows | If absolute, log folder is `%LOCALAPPDATA%\OctoSniper\logs`; otherwise `%USERPROFILE%\AppData\Local\OctoSniper\logs` |
| `XDG_STATE_HOME` | Linux/Unix (not macOS) | If absolute, log folder is `$XDG_STATE_HOME/octosniper/logs`; otherwise `~/.local/state/octosniper/logs` |
| `HOME` / `USERPROFILE` | All | Locates the user home directory for fallback log locations (via the platform home directory) |
| `USERNAME` / `USER` | Menu | Text shown in the menu's shell-style prompt; falls back to `user` |
| `QT_QUICK_CONTROLS_STYLE` | Desktop app | QML style name; when unset the app selects `Fusion` |

If the log directory cannot be determined at all, logs fall back to a relative
`logs` folder in the current working directory.

## Files

| File | Location | Rules |
| --- | --- | --- |
| `tokens.txt` (and `--tokens-file`) | Explicit path, or default: working folder if present, else next to the executable | Private; regular UTF-8 file, max 128 KiB, max 64 entries, one token per line, comments `#` and blanks ignored; optional `Bearer ` prefix. Detailed parsing in the [API reference](api.md#bearer-token-rules) |
| `proxies.txt` (and `test-proxies FILE`) | Explicit path; CLI `test-proxies` defaults to `./proxies.txt`; the menu defaults to working folder then executable folder | Private if it has credentials; regular UTF-8 file, max 64 KiB, max 256 entries, one proxy per line, comments `#` and blanks ignored |
| Proxy export (`test-proxies --output`) | Explicit path; menu default is `proxies_working.txt` beside the chosen proxy list | Must not already exist; owner-only `0600` on Unix; keeps original entries and credentials |
| Run log | Windows `%LOCALAPPDATA%\OctoSniper\logs` (or `%USERPROFILE%\AppData\Local\OctoSniper\logs`), macOS `~/Library/Logs/OctoSniper`, Linux/Unix `$XDG_STATE_HOME/octosniper/logs` (or `~/.local/state/octosniper/logs`), fallback `./logs` | Created automatically per live run; see below |

Rust's standard home-directory resolution is used for `~`; a relative
`XDG_STATE_HOME` or `LOCALAPPDATA` is ignored in favor of the home fallback.

### Run logs

Every scheduled live `snipe` and every live `watch` opens its own run log at
the start (report-only watch and offline commands do not). The path is printed
at the start of the run. Details:

- File name: `live-YYYYMMDDTHHMMSS.mmmZ-<pid>-<sequence>.log` in UTC, sequence
  0–99; files are created exclusively and an existing file is never overwritten
  (the run errors internally only if 100 collisions occur).
- On Unix the file is created with mode `0600` (owner read/write). On Windows no
  extra ACL is applied beyond the log directory's permissions.
- Each line starts with an RFC 3339 UTC timestamp with milliseconds followed by
  a space. Control characters, newlines and `U+2028`/`U+2029` in messages are
  replaced with spaces so one event stays on one line.
- If the log directory or file cannot be created, OctoSniper prints a warning
  and the run continues without a log. If a later write fails, logging is
  disabled with a warning and output continues.
- Logs include planned attempt times, authorized account labels (profile
  name/UUID for renames or the no-profile label for creation), attempt results,
  UTC calibration messages, warnings/cancellation notes and the final exit
  code/stopped reason. They never contain bearer tokens or proxy credentials.
