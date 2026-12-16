# Desktop app (Qt)

`octosniper-gui` is a single window built with Qt Quick Controls 2. It uses the
same engine library as the CLI, so plans, safety checks, rate limits, run logs
and `RunStatus` values are identical. The API calls behind each control are in
the [API and network reference](api.md).

Build instructions are in [Getting started](getting-started.md#desktop-app). The
app selects the Fusion style unless `QT_QUICK_CONTROLS_STYLE` is already set
(for example `Material` or `macOS`).

## Layout and job model

- **Accounts** (top, shared by every tab): a **Token list** path and an
  **Or one token** field.
  - The token list path is prefilled with the default `tokens.txt` location: an
    absolute path in the working folder if `tokens.txt` exists there, otherwise
    `tokens.txt` beside the executable. The path is trimmed and surrounding
    double quotes are removed; an empty path is rejected.
  - The token field is masked (password echo). When it contains non-whitespace
    text it takes precedence over the token list for every action that needs an
    account.
  - The app never reads `OCTOSNIPER_TOKEN` and never prompts for a token on the
    terminal; supply credentials through these two fields.
- **Snipe**, **Names** and **Tools** tabs, described below.
- **Log** (bottom): colored output from the running task. The header shows the
  countdown to the next scheduled attempt when one is active, otherwise
  `Working...` or `Idle`, plus a busy indicator. **Clear log** empties the view.

Each action runs as one job on a worker thread with its own single-threaded
Tokio runtime, so the window does not block. Engine events come back to the Qt
thread and are appended to the log; countdowns update the header. Only one job
runs at a time. While busy, the action buttons are disabled and an attempted
second job logs `Another task is running. Cancel it first.` **Cancel** is
enabled while busy and resolves the job's cancel future, which a live scheduled
or watch run treats like Ctrl+C. Errors are logged as `{error:#}` and end the
job with the mapped `RunStatus`. When the job ends, the status label shows
`Finished: ` followed by the `RunStatus` debug name, such as `Finished: Success`,
`Finished: Failed`, `Finished: RateLimited`, `Finished: Uncertain` or
`Finished: Cancelled`.

## Snipe tab

Fields:

- **Target name** (QML limits input to at most 16 ASCII letters, digits or
  underscores). **Start live…** is enabled once the field has at least 3
  characters and no job is running; the engine validates the full 3–16 length
  when the job starts.
- **Timing**:

  | Choice | Meaning and fields |
  | --- | --- |
  | **Exact time** | RFC 3339 with an explicit offset, or Unix milliseconds. |
  | **NameMC drop window (guarded)** | First line, optional Last line and Time zone as shown on NameMC. Builds the guarded retry plan around both bounds. |
  | **3NAME estimate (3-character names)** | Looks up the 3NAME estimate for a three-character name and builds its guarded retry plan. |
  | **Track NameMC drop window until it drops** | Polls the NameMC window plus 3 minutes either side, within the check budget, and claims the moment the name is available. Uses the NameMC fields. |
  | **Track 3NAME drop window until it drops** | Resolves the 3NAME window for a three-character name, then tracks it the same way. |
  | **Watch until available (no known time)** | Polls from now until available. Shows **Give up after (min)** (1–10080, default 1440). |
  | **Two minutes from now (test)** | A relative 120-second end-to-end test. |

- **Check at most every (s)** (10–3600) is shown for the three watch choices.
  Switching the timing resets it to 30 seconds for **Watch until available** and
  to 10 seconds for window tracking; the backend also enforces the 10-second
  minimum. Window tracking's guard is 3 minutes and, like the CLI, is bounded
  by the 7-day tracking limit.
- **Lead (ms)** (0–1000) is shown and sent only for the four scheduled timing
  choices; watch choices hide it.
- **Preview** is shown for scheduled choices. It runs the same planning and
  validation with `live = false`: no claim requests are sent (NameMC/3NAME
  sources may still do an NTP check, and 3NAME does its estimate lookup) and the
  log ends with `Preview only. Use Start live to claim.`
- For watch choices the **Preview** button is replaced by **Watch (report
  only)**. This is not an offline preview: it performs a real availability
  watch without sending claims, using the pasted token or the first working
  account from the token list. Window-tracking choices resolve their drop
  window first.
- **Start live…** opens the confirmation dialog. A live watch claims with the
  pasted account (checked and assigned rename or profile creation automatically)
  or with every eligible account from the token list that does not already hold
  the target. A live scheduled run re-checks UTC and preflights accounts before
  dispatching.

## Names tab

Both buttons use the trimmed name in the left field; invalid usernames are
rejected before any request.

- **Look up owner** calls the public lookup endpoint with no token. Finding an
  owner logs the profile name and UUID and ends with `Failed`; finding no owner
  logs a success message and ends with `Success`. As the on-screen note says,
  no owner does not prove the name is claimable: a held or blocked name can have
  no owner.
- **Check availability** asks Minecraft with the pasted token if one is given.
  Otherwise it validates the token list (printing the full token check report)
  and uses the first checked account in file order; it fails if the list has a
  rate limit or no working tokens. `AVAILABLE` ends with `Success`; taken/on
  hold and blocked (`NOT_ALLOWED`) end with `Failed`.

## Tools tab

- **Check tokens**: with a pasted token, validates that one account and reports
  it as ready for rename or profile creation. Otherwise validates the token
  list and prints the per-entry report and summary. The job ends with
  `RateLimited` on HTTP 429, `Failed` if any entry failed, and `Success`
  otherwise (duplicates, ineligible accounts and skipped entries alone do not
  fail it).
- **UTC clock check**: runs one NTP check and prints the calibration summary.
- **Ping Minecraft**: sends one cold and five warm unauthenticated profile
  requests (HTTP 401 expected) and prints the cold/warm times and a suggested
  `--lead`.
- **Dispatch benchmark**: runs the offline scheduler benchmark with 40 samples.
- **Test proxies**: the path field defaults to `proxies.txt` in the working
  folder (trimmed only). It runs the same proxy health check as the CLI, with no
  automatic executable-folder fallback and **no export option**; healthy
  entries are only printed in the log.

## Running a claim

1. Choose a timing source and click **Preview** (scheduled modes) or **Watch
   (report only)** (watch modes). Account claims are not sent.
2. Click **Start live…**, read the summary and type `RENAME` to confirm. Any
   other text logs `Live claim cancelled: type RENAME to confirm.` The dialog
   states whether the pasted token or every eligible account in the token list
   will be used.
3. Keep the window open and the computer awake until the run finishes. **Cancel**
   stops it. A live run writes its own run log and prints the path in the log
   panel; logs never contain bearer tokens or proxy credentials.
