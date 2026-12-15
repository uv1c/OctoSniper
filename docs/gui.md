# Desktop app (Qt)

`octosniper-gui` is a single window built with Qt Quick Controls 2. It uses the same engine as the CLI, so plans, safety checks, run logs and exit statuses are identical.

Build instructions are in [Getting started](getting-started.md#desktop-app). The app uses the Fusion style; set `QT_QUICK_CONTROLS_STYLE` (for example `Material` or `macOS`) to change it.

## Layout

- **Accounts** (top, shared by every tab): a token list path, prefilled with the default `tokens.txt` location, or a single pasted token. A pasted token takes precedence.
- **Snipe:** target name, timing source, and send-ahead lead.
  - *Exact time*: RFC 3339 with an offset, or Unix milliseconds.
  - *NameMC drop window*: paste the first and (optionally) last lines, plus the time zone.
  - *3NAME estimate*: three-character names only.
  - *Track NameMC / 3NAME drop window*: spreads checks through the window (plus 3 minutes either side) within the [check budget](methods.md#check-budget) and claims the moment the name is available. Uses the NameMC fields for NameMC windows.
  - *Watch until available*: the check interval and how long to keep watching.
  - *Two minutes from now*: a quick end-to-end test.
- **Names:** look up a name's owner (no token needed) or ask Minecraft whether it is available.
- **Tools:** check tokens, UTC clock check, ping (suggests a lead), dispatch benchmark, proxy test.
- **Log** (bottom): colored output from the running task. The header shows the countdown to the next attempt.

## Running a claim

1. Click **Preview** to see the plan. Nothing is sent.
2. Click **Start live…**, read the summary and type `RENAME` to confirm.
3. Keep the window open and the computer awake until the run finishes. **Cancel** stops it.

Only one task runs at a time. Each live run writes a log file and prints its path in the log panel.
