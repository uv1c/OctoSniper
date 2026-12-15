# Command reference

Run `octosniper` with no arguments in a terminal for the guided menu. `octosniper <command> --help` shows every flag.

## Commands

| Command | Network | What it does |
| --- | --- | --- |
| `menu` | as needed | Guided terminal menu |
| `snipe NAME` | `--live` only | Preview a plan, or claim at the planned slots with `--live` |
| `watch NAME` | yes | Poll availability; report, or claim with `--live` |
| `available NAME` | yes, token | Whether Minecraft accepts the name now |
| `lookup NAME` | yes | Current owner of a name |
| `drop NAME` | 3NAME | Show a 3NAME estimate, or normalize `--at/--until` |
| `check` | yes, token | One account's profile and rename eligibility |
| `check-tokens [FILE]` | yes | Validate a token list |
| `test-proxies [FILE] [--output FILE]` | yes | Health-check HTTP(S) proxies |
| `clock-check` | NTP | Compare the system clock with UTC |
| `ping [--probes N]` | yes | Round trip to Minecraft Services, with a suggested `--lead` |
| `benchmark [--samples N]` | no | Local dispatch precision |
| `simulate [--scenario S]` | no | Outcome handling against a scripted reply |

## `snipe`

```
octosniper snipe NAME [--at TIME [--until TIME]] [--attempts 1-3] [--interval 10-30]
                      [--lead 0-1000] [--live ACCOUNTS]
```

- `--at`, `--until`: RFC 3339 with an explicit offset (`2030-06-01T14:00:00.250-04:00`) or Unix milliseconds. Without `--at`, a live run of a three-character name uses the guarded 3NAME window.
- `--lead MS`: send every request this many milliseconds before its slot. See [Timing](timing.md#lead).
- `--live`: authorize real requests. Requires one of the account options below.

## Account options (`snipe`, `watch`)

| Flag | Meaning |
| --- | --- |
| `--account UUID` | Rename this profile. Repeat it to pick profiles from `--tokens-file`. |
| `--tokens-file FILE` | Use every eligible account in the list (renames and profile creations), or only the `--account` ones. |
| `--new-profile` | The single token belongs to an account without a profile; claim by creating it. |
| `--token-stdin` | Read the single token from stdin instead of `OCTOSNIPER_TOKEN` or a hidden prompt. |

## `watch`

```
octosniper watch NAME [--every 10-3600] [--minutes 1-10080] [--live] [ACCOUNTS]
octosniper watch NAME (--at TIME [--until TIME] | --three-name) [--guard 0-1800] [--every 10-3600] [--live] [ACCOUNTS]
```

| Flag | Meaning |
|---|---|
| `--at`, `--until` | Track this drop window. Times are RFC 3339 with an offset, or Unix milliseconds. |
| `--three-name` | Track the 3NAME drop window estimate (three-character names). |
| `--guard` | Seconds of polling before the window opens and after it closes (default 180). |
| `--every` | Minimum seconds between checks: default 30, or 10 inside a drop window. Checks are spread further to fit the [check budget](methods.md#check-budget). |
| `--minutes` | Without a window: give up after this long (default 1440). Not allowed with a window. |

See [Tracking a drop window](methods.md#tracking-a-drop-window) and [Rate limits in watch mode](methods.md#rate-limits-in-watch-mode).

Without `--live`, `watch` reports when the name becomes available and exits 0. It reads availability with `--tokens-file`'s first working token, `OCTOSNIPER_TOKEN`, `--token-stdin` or a prompt.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Claimed, available (report-only watch), or the command finished normally |
| 1 | Not claimed, a check failed, or invalid input |
| 2 | Invalid command-line arguments |
| 3 | Minecraft Services rate limited a request (HTTP 429) |
| 4 | A claim was sent but its outcome is uncertain: check the account |
| 130 | Cancelled with Ctrl+C |

## Files

| File | Location |
| --- | --- |
| `tokens.txt`, `proxies.txt` | Working folder first, then next to the executable |
| Run logs | Windows `%LOCALAPPDATA%\OctoSniper\logs`, macOS `~/Library/Logs/OctoSniper`, Linux `$XDG_STATE_HOME/octosniper/logs` (default `~/.local/state/octosniper/logs`) |

Logs never contain bearer tokens or proxy credentials.
