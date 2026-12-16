# Claim methods

A claim combines **how the name is taken** (per account) with **when the request is sent** (per run).

## How: rename or profile creation

| Account state | Method | Request |
| --- | --- | --- |
| Has a Java profile | Rename | `PUT /minecraft/profile/name/{name}` |
| Owns Java Edition but never picked a name (for example a newly bought or redeemed account) | Profile creation | `POST /minecraft/profile` with `{"profileName": "{name}"}` |

OctoSniper picks the method for you:

- **Token list:** every token is checked in batches of four. Accounts without a profile are reported as `no Java profile yet  can claim by profile creation` and join the run alongside renaming accounts; ineligible profiles, duplicates and accounts that already hold the target name are excluded. Enabling `--account UUID` (repeatable) selects only those profiles from the checked list; at most 64 unique profiles can be selected.
- **One pasted token (menu, desktop app):** the account is checked and the right method is used. If it already holds the target name, the claim is rejected before dispatch.
- **CLI with one token:** use `--account UUID` to rename that profile, or `--new-profile` to create one. Without a token file, `--account` still needs a token through `--token-stdin`, `OCTOSNIPER_TOKEN`, or the hidden terminal prompt. Selecting all accounts from a token list or multiple profiles uses one scheduled attempt per profile (`--attempts 1`).

Before each burst, every account is checked again (its *preflight*). A renaming account must still own the expected profile, not already hold the name, and be off Minecraft's 30-day rename cooldown. A creating account must still have no profile. In a group, an account that fails these checks is skipped; a single account stops the run.

A claim only counts as successful when Minecraft returns the profile with the target name, and, for a rename, with the expected UUID. If a request's outcome is unclear (timeout, 5xx, 408, redirect or 200 without the expected profile), OctoSniper reads the profile back to find out, unless the batch included a 429. In a group, the batch outcome is the most significant result: any success, then uncertainty, then the longest rate limit, then rejection, then unavailable. See the [API reference](api.md#claim-reconciliation-and-group-aggregation) for the exact status mapping.

## When: timing sources

### Exact time

One attempt at a known instant. Add `--attempts 2..3` (one account only) to retry 10–30 seconds apart (`--interval`) if Minecraft says the name is still taken. Only an `Unavailable` (`DUPLICATE`) reply continues to the next slot; success, rejection, a rate limit or an uncertain result ends the run. A missed slot (more than one second late, or unable to keep the minimum spacing) is skipped.

```sh
octosniper snipe TargetName --live --account UUID --at 2030-06-01T18:00:00.250Z
```

### Short range

`--at` and `--until` up to 30 seconds apart spread requests evenly from `--at` to `--until`. `--attempts` caps the number of slots, and the spacing between slots can never be shorter than `--interval`; if only one slot fits in the range, that request is sent at `--until` (the latest time), not at `--at`.

### Drop window (guarded)

When a name drops sometime between two bounds, which NameMC shows as a *Drop Window* and 3NAME estimates for three-character names, OctoSniper guards **both** bounds: it retries every 10 seconds from 3 minutes before to 3 minutes after each one. Guards closer than 6 minutes merge into one continuous run, and a window that has already opened is retried immediately. Each guard burst gets its own preflight, and a burst may have at most 80 slots (use a larger `--interval` if a merged burst would exceed that). Retries stop as soon as Minecraft returns anything other than `Unavailable`.

- **NameMC:** paste the Drop Window lines in the menu or desktop app, with the time zone NameMC showed them in (`local`/empty, `UTC`/`Z`, or `±HH:MM`).
- **3NAME:** `octosniper snipe Ab9 --live --tokens-file tokens.txt` without `--at` looks the name up and guards its window. The CLI uses `--interval` for these guard retries (default 10 s); the menu and desktop app use the 10-second minimum.

### Watch mode

No known drop time? `watch` checks Minecraft's availability endpoint and claims as soon as the name turns `AVAILABLE`. Checks are spread to fit the [check budget](#check-budget): a 24-hour watch checks about every 40 minutes.

```sh
octosniper watch TargetName --tokens-file tokens.txt                 # report only
octosniper watch TargetName --live --tokens-file tokens.txt          # claim
octosniper watch TargetName --live --new-profile --every 15 --minutes 720
```

Accounts are verified and the claim requests built a minute before polling starts (or immediately if polling starts sooner), then re-verified every 15 minutes after a poll, so a claim goes out the moment the name frees up without the periodic checks delaying the poll schedule. After a rate-limited claim, accounts are re-verified again before the next check. A blocked name (`NOT_ALLOWED`) stops the watch. Five failed checks in a row stop the run.

Without `--live`, watch uses the first working token from `--tokens-file` if given, otherwise the single-token source (`--token-stdin`, `OCTOSNIPER_TOKEN`, or a hidden prompt). It exits 0 when the name becomes available, 1 on timeout, a blocked name, or failure, and 3 if rate limits block checks for 24 hours past the end of the period. A live watch must name its accounts (`--tokens-file`, `--account` with a token source, or `--new-profile`) and writes a run log.

### Tracking a drop window

A dropping name is released at an unpredictable moment inside its drop window. Instead of firing at planned times, `watch` can track the name through the window and claim it the moment a check comes back `AVAILABLE`:

```sh
octosniper watch TargetName --live --tokens-file tokens.txt \
  --at 2030-06-01T18:00:00Z --until 2030-06-01T18:20:00Z      # manual window
octosniper watch Ab9 --live --tokens-file tokens.txt --three-name   # 3NAME estimate
```

In the menu (09) and the desktop app, pick a NameMC or 3NAME window instead.

- Nothing is sent before the window's guard opens. Accounts are verified a
  minute before polling starts (or immediately if that time has already
  passed).
- Polling runs from `--guard` seconds (default 180) before the window opens to
  `--guard` seconds after it closes. The checks are spread evenly over that
  period (see below), never closer than `--every` (default 10 s in a drop
  window).
- The end of the window plus its guard can be at most 7 days ahead. The CLI
  accepts `--guard` 0–1800 seconds and the library caps it at 30 minutes. If
  the window has already opened but its guarded end is still ahead, polling
  starts at once.
- If the whole guarded window is in the past, the command rejects it.
- Poll times are compared with this computer's clock; the guard covers ordinary
  drift. The desktop app fixes the guard at 180 seconds; the CLI exposes
  `--guard`.

### Check budget

Observed Minecraft limits on availability checks (approximate, and Mojang does not publish them):

| Period | Limit |
|---|---|
| 30 seconds | ~2–3 checks |
| 5 minutes (per account) | ~20 requests |
| 24 hours (per IP) | ~40 checks |

A watch run never sends more than 2 checks per 30 s, 18 per 5 min, or 40 per 24 h. The daily cap is the one that matters, so a run plans 36 checks per day of tracking and spreads them evenly, keeping 4 for re-checks after a rate-limited claim. Even spacing gets to a drop at a random moment in the window soonest on average.

| Tracking period | Spacing |
|---|---|
| 5 min or less | 10 s (the minimum) |
| 20 min window + 3 min guards | ~43 s |
| 1 h | 100 s |
| 24 h or more | 40 min |

The count is kept per run. Checks from other runs, other tools, or other computers on the same IP are not seen, so leave room for them. If a run uses its checks early, it waits until the budget has room again rather than stopping.

Narrow windows are worth more than wide ones: the shorter the tracking period, the closer together the checks.

### Rate limits in watch mode

A rate limit never ends a watch. It is waited out, never worked around (no proxy or token rotation):

- An HTTP 429 on a check pauses checks for the Retry-After time, never shorter than the normal poll spacing. Without a header, the pause doubles from 30 seconds up to 5 minutes and resets after a normal answer.
- An HTTP 429 on the claim waits the same way, re-verifies the accounts, checks the name again, and claims again while it is still free, as many times as it takes.
- If a pause or the check budget runs past the end of the tracking period, the run waits it out and checks once more, since a name that dropped during the block is often still free. It keeps claiming while the name is available and stops at the first check that finds it taken (exit code 1).
- It gives up only if rate limits block every check for 24 hours past the end of the period (exit code 3).

### Name lookups

| Command | Needs a token | Answers |
| --- | --- | --- |
| `octosniper lookup NAME` | no | Which profile holds the name right now. "No owner" can still mean the name is on hold or blocked. Exits 1 when an owner is found and 0 when no profile holds it. |
| `octosniper available NAME` | yes | Whether Minecraft would accept a claim right now. This is the authoritative check. Exits 0 for `AVAILABLE`, 1 for `DUPLICATE` or `NOT_ALLOWED`. |

Invalid names are rejected locally before a request is sent (CLI invalid arguments exit 2).

## Rate limits and safety rails

- Requests from one run start at least 10 seconds apart.
- An HTTP 429 during account checks stops the run before anything is sent. A 429 on a claim ends the run, and OctoSniper skips the follow-up profile reads.
- Live claims always connect directly. Proxies are only health-checked (`test-proxies`).
- Ctrl+C (or **Cancel** in the desktop app) stops a run. If a request was in flight, check the account before trying again.

For every endpoint, header, response shape, error mapping and limit, see the
[API and network reference](api.md).
