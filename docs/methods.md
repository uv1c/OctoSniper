# Claim methods

A claim combines **how the name is taken** (per account) with **when the request is sent** (per run).

## How: rename or profile creation

| Account state | Method | Request |
| --- | --- | --- |
| Has a Java profile | Rename | `PUT /minecraft/profile/name/{name}` |
| Owns Java Edition but never picked a name (for example a newly bought or redeemed account) | Profile creation | `POST /minecraft/profile` with `{"profileName": "{name}"}` |

OctoSniper picks the method for you:

- **Token list:** every token is checked. Accounts without a profile are reported as `no Java profile yet  can claim by profile creation` and join the run alongside renaming accounts.
- **One pasted token (menu, desktop app):** the account is checked and the right method is used.
- **CLI with one token:** use `--account UUID` to rename that profile, or `--new-profile` to create one.

Before each burst, every account is checked again (its *preflight*). A renaming account must still own the expected profile, not already hold the name, and be off Minecraft's 30-day rename cooldown. A creating account must still have no profile. In a group, an account that fails these checks is skipped; a single account stops the run.

A claim only counts as successful when Minecraft returns the profile with the target name, and, for a rename, with the expected UUID. If a request's outcome is unclear (timeout, 5xx), OctoSniper reads the profile back to find out.

## When: timing sources

### Exact time

One attempt at a known instant. Add `--attempts 2..3` (one account only) to retry 10–30 seconds apart if Minecraft says the name is still taken.

```sh
octosniper snipe TargetName --live --account UUID --at 2030-06-01T18:00:00.250Z
```

### Short range

`--at` and `--until` up to 30 seconds apart spread up to `--attempts` requests evenly across the range.

### Drop window (guarded)

When a name drops sometime between two bounds, which NameMC shows as a *Drop Window* and 3NAME estimates for three-character names, OctoSniper guards **both** bounds: it retries every 10 seconds from 3 minutes before to 3 minutes after each one. Guards closer than 6 minutes merge into one continuous run, and a window that has already opened is retried immediately. Each guard burst gets its own preflight.

- **NameMC:** paste the Drop Window lines in the menu or desktop app, with the time zone NameMC showed them in.
- **3NAME:** `octosniper snipe Ab9 --live --tokens-file tokens.txt` without `--at` looks the name up and guards its window.

### Watch mode

No known drop time? `watch` checks Minecraft's availability endpoint at a polite interval (30 s by default, 10 s minimum) and claims as soon as the name turns `AVAILABLE`.

```sh
octosniper watch TargetName --tokens-file tokens.txt                 # report only
octosniper watch TargetName --live --tokens-file tokens.txt          # claim
octosniper watch TargetName --live --new-profile --every 15 --minutes 720
```

Accounts are verified and the claim requests built before the first check, then re-verified every 15 minutes, so a claim goes out the moment the name frees up. A blocked name (`NOT_ALLOWED`) stops the watch. Five failed checks in a row stop the run.

### Tracking a drop window

A dropping name is released at an unpredictable moment inside its drop window. Instead of firing at planned times, `watch` can track the name through the window and claim it the moment a check comes back `AVAILABLE`:

```sh
octosniper watch TargetName --live --tokens-file tokens.txt \
  --at 2030-06-01T18:00:00Z --until 2030-06-01T18:20:00Z      # manual window
octosniper watch Ab9 --live --tokens-file tokens.txt --three-name   # 3NAME estimate
```

In the menu (09) and the desktop app, pick a NameMC or 3NAME window instead.

- Nothing is sent before the window. Accounts are verified a minute before polling starts.
- Polling runs from `--guard` seconds (default 180) before the window opens to `--guard` seconds after it closes, every 10 seconds unless `--every` says otherwise.
- The window can be up to 7 days ahead. If it is already open, polling starts at once.
- The window start is read against this computer's clock; the guard covers ordinary drift.

### Rate limits in watch mode

Rate limits are waited out, never worked around (no proxy or token rotation):

- An HTTP 429 on a check pauses checks for the Retry-After time. Without one, the pause doubles from 30 seconds up to 5 minutes, and resets after a normal answer.
- An HTTP 429 on the claim waits the same way, checks the name again, and claims again while it is still free: up to three claim rounds.
- If a pause would run past the end of the tracking period, the run stops with exit code 3 (rate limited) rather than 1, so you know the drop may have been missed.

### Name lookups

| Command | Needs a token | Answers |
| --- | --- | --- |
| `octosniper lookup NAME` | no | Which profile holds the name right now. "No owner" can still mean the name is on hold or blocked. |
| `octosniper available NAME` | yes | Whether Minecraft would accept a claim right now. This is the authoritative check. |

## Rate limits and safety rails

- Requests from one run start at least 10 seconds apart.
- An HTTP 429 during account checks stops the run before anything is sent. A 429 on a claim ends the run, and OctoSniper skips the follow-up profile reads.
- Live claims always connect directly. Proxies are only health-checked (`test-proxies`).
- Ctrl+C (or **Cancel** in the desktop app) stops a run. If a request was in flight, check the account before trying again.
