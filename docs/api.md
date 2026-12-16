# Minecraft Services API reference

OctoSniper talks to Mojang's Minecraft Services API over HTTPS at
`https://api.minecraftservices.com`. This page lists every request OctoSniper
makes, how responses and errors are interpreted, and the limits and caveats that
apply. It also covers the other network services OctoSniper uses (3NAME, NTP,
latency probes and proxy probes).

All interactive behavior built on these calls is described in
[Claim methods](methods.md), [Timing and speed](timing.md) and the
[Command reference](cli.md).

## HTTP client and request rules

All Minecraft Services requests use one shared `reqwest` client configured in
`src/http.rs`:

| Setting | Value |
| --- | --- |
| Origin | `https://api.minecraftservices.com` (HTTPS only) |
| TLS | rustls, TLS 1.2 minimum |
| Proxies | None. The client ignores proxy environment variables and never uses a proxy; live claims always connect directly |
| Redirects | Not followed |
| Automatic retries | None. OctoSniper decides what to retry |
| User-Agent | `OctoSniper/<crate version>` (for example `OctoSniper/1.1.0`); no Referer |
| Connect timeout | 3 seconds |
| Request timeout | 5 seconds per request, including connection setup |
| Connection reuse | Keep-alive pool idle timeout 15 minutes; connections shared within a run/operation |
| TCP_NODELAY | Enabled, so small requests are not delayed by Nagle buffering |
| HTTP/2 | Negotiated through ALPN when offered. Idle connections are kept open with a PING every 20 seconds (3 second timeout). An account group multiplexes its simultaneous claims over the warm preflight connection |
| JSON body limit | 256 KiB (`MAX_JSON_BYTES`). Larger, non-UTF-8 or unparseable JSON bodies are rejected |

`http::client()` builds the shared client. Each CLI operation gets one client
(and the GUI each job gets its own). Within an operation, cloned client handles
share the same connection pool, which is what keeps the connection opened by
preflight warm for dispatch.

### Headers

Every authenticated request carries:

```http
Authorization: Bearer <token>
Accept: application/json
```

Claim writes also carry `Content-Type: application/json`. The public owner
lookup sends `Accept: application/json` and **no** `Authorization` header.
The `Authorization` header value is marked sensitive in the HTTP client so it
is not included in debug output.

### Bearer token rules

A token is accepted after the following processing (`src/api.rs`):

1. Leading whitespace is removed. An optional case-insensitive `Bearer `
   prefix (exactly one space after `Bearer`) is stripped, then surrounding
   whitespace is removed. Without that prefix only leading and trailing
   whitespace is trimmed.
2. For validation, trailing `=` padding is removed. The remaining token must be
   non-empty, all characters must be ASCII letters, digits or `- . _ ~ + /`,
   and the token (including any `=` padding) must be at most 8192 bytes
   (`MAX_TOKEN_BYTES`).
3. Control characters and newlines are rejected. An empty value fails with
   `Expected a Minecraft Services bearer token`.

Tokens are held in zeroizing buffers. Error messages never include the token.

A token list file (`tokens.txt`) adds these rules (`src/accounts.rs`):

| Rule | Value |
| --- | --- |
| File size | At most 128 KiB, regular file, valid UTF-8 (a leading BOM is ignored) |
| Lines | One token per line. A leading `#` (after leading whitespace) comments out the line; blank lines are skipped |
| Entry limit | At most 64 non-comment lines, including duplicates and invalid entries |
| Duplicate tokens | Compared after the `Bearer ` prefix is stripped. Later duplicates are reported against the first line and are not sent |
| Duplicate accounts | Two different tokens that resolve to the same Java profile UUID are detected by UUID; the later line is reported as a duplicate profile and skipped before the eligibility check |
| Batch size | Four entries checked concurrently. Profile reads run first; eligibility reads run only for unique existing profiles |
| Empty list | A list with no entries is an error |

Tokens are checked with `GET /minecraft/profile` and, for accounts that have a
unique existing profile, `GET /minecraft/profile/namechange`. Accounts with no
profile (HTTP 404 on the profile read) are kept as eligible for **profile
creation**. The report lists each line with one of: eligible rename, rename
unavailable, no Java profile yet (creation), duplicate token/profile, failed, or
skipped after a rate limit, followed by a summary count. An HTTP 429 stops
checking further entries; already unresolved lines are reported as skipped.

## Endpoints used

| Method and path | Auth | Purpose | Used by |
| --- | --- | --- | --- |
| `GET /minecraft/profile` | Yes | Read the account's Java profile (`name`, `id`) | Account checks, token list validation, preflight, watch arming, claim reconciliation |
| `GET /minecraft/profile/namechange` | Yes | Read whether the account may change its name (`nameChangeAllowed`) | Token list validation, preflight, `check` |
| `GET /minecraft/profile/name/{name}/available` | Yes | Ask whether a name is `AVAILABLE`, `DUPLICATE` or `NOT_ALLOWED` | `available`, watch polling |
| `PUT /minecraft/profile/name/{name}` | Yes | Rename an existing Java profile | Claims by rename |
| `POST /minecraft/profile` | Yes | Create the account's first Java profile with the given name | Claims by profile creation |
| `GET /minecraft/profile/lookup/name/{name}` | No | Public lookup of the profile currently holding a name | `lookup` |

Usernames are validated locally before any request: 3–16 bytes, ASCII letters,
digits or underscores only (`valid_username`). Names are otherwise used exactly
as supplied in the URL path (the case is not normalized). The body of a 3NAME
lookup is the exception: 3NAME URLs use the lowercased three-character name.

### `GET /minecraft/profile`

Reads the authenticated account's Java profile.

Successful `200 OK` response body:

```json
{"id":"853c80ef-3c37-49fd-aa49-938b674adae6","name":"Test_Name"}
```

The response must contain a non-empty `name` with no control characters and an
`id` that parses as a UUID; otherwise the read fails with
`Minecraft Services returned an invalid Java profile`.

| Status / result | Meaning |
| --- | --- |
| `200 OK` with a valid profile | `ProfileState::Existing(profile)` |
| `404 Not Found` | The account has no Java profile yet (`ProfileState::NoProfile` in account discovery; an error in commands that require an existing profile) |
| `401 Unauthorized` | Bearer token rejected; supply a fresh token |
| `429 Too Many Requests` | Rate limited; carries parsed `Retry-After` if present |
| Other HTTP status | Error including the status code |
| Timeout / network failure | `Timed out trying to read the Java profile` or `Could not reach Minecraft Services to read the Java profile` |

### `GET /minecraft/profile/namechange`

Reads rename eligibility for the authenticated account.

Successful `200 OK` response body:

```json
{"nameChangeAllowed":true}
```

Both fields are required: a missing or non-boolean `nameChangeAllowed` is an
invalid response. `false` means the profile cannot currently rename (for
example it is in Minecraft's 30-day name-change cooldown). Status handling is
the same as `GET /minecraft/profile`: `404` is reported as missing profile,
`401` as rejected token, `429` as a read rate limit, other statuses as errors.

### `GET /minecraft/profile/name/{name}/available`

Asks whether Minecraft would accept `{name}` right now for this account.

Successful `200 OK` response body:

```json
{"status":"AVAILABLE"}
```

| `status` | Mapped result | Meaning |
| --- | --- | --- |
| `AVAILABLE` | `Availability::Available` | Name can be claimed now |
| `DUPLICATE` | `Availability::Taken` | Someone holds the name, or it is still inside the post-change hold period |
| `NOT_ALLOWED` | `Availability::NotAllowed` | Minecraft blocks the name; OctoSniper stops a watch when it sees this |
| Anything else / missing | Error | `Minecraft Services returned an unknown availability status` or invalid response |

HTTP status handling is the same as the profile read. A `200` with a missing or
malformed body is an invalid response, not `Taken`.

### `PUT /minecraft/profile/name/{name}` — rename

Renames the Java profile belonging to the token.

- Path: `/minecraft/profile/name/{name}`
- Headers: `Authorization`, `Accept: application/json`,
  `Content-Type: application/json`
- Body: none. No transfer encoding is sent; request length is zero or absent.

The request is built ahead of dispatch (`PreparedClaim`) and is authorized by
the UUID of the profile that was checked before the burst. It is sent in
parallel with the other accounts in a group.

### `POST /minecraft/profile` — create profile

Creates the first Java profile for an account that owns Java Edition but has
never picked a name.

- Path: `/minecraft/profile`
- Headers: `Authorization`, `Accept: application/json`,
  `Content-Type: application/json`
- Body: compact JSON `{"profileName":"{name}"}`

Because `{name}` is restricted to ASCII letters, digits and underscores, no
JSON escaping is needed. As with rename, the request is prepared before its
slot and dispatched concurrently with a group.

### Claim response handling

Both claim requests use the same outcome mapping in `Minecraft::claim`:

| Result | Outcome | Notes |
| --- | --- | --- |
| `200 OK` with JSON profile whose `name` equals the target case-insensitively and whose `id` parses as the expected UUID (rename) or any UUID (profile creation) | `Claimed` | Matching is strict: wrong name, missing/invalid UUID or wrong UUID makes the outcome `Uncertain` |
| `200 OK` with unmatched, malformed or oversized body | `Uncertain` | `Minecraft Services returned HTTP 200 without a matching Java profile` |
| `429 Too Many Requests` | `RateLimited(Option<Duration>)` | Parses `Retry-After` |
| `401 Unauthorized` | `Rejected` | Token rejected; supply a fresh one |
| `404 Not Found` | `Rejected` | No existing Java profile (expected on a rename for an account without one) |
| `400 Bad Request`, `403 Forbidden`, `409 Conflict` | `Unavailable` if JSON `details.status` is `"DUPLICATE"` | Body may be up to 256 KiB; missing/unparseable body falls back to generic rejection |
| Same statuses with `details.status` `"NOT_ALLOWED"` | `Rejected` | `Minecraft Services disallowed the name (HTTP <code>)` |
| Same statuses with any other/missing `details.status` | `Rejected` | `Minecraft Services refused the <method> (HTTP <code>)` |
| Any other 4xx except `408 Request Timeout` | `Rejected` | Generic refusal with status |
| `5xx`, other non-success statuses, `408`, redirects (not followed) | `Uncertain` | The request may have taken effect or not |
| Connection timeout | `Uncertain` | `The claim request timed out` |
| Other network failure before a response | `Uncertain` | `Could not complete the claim request` |

`Retry-After` parsing (`retry_after`): an all-digit value is treated as seconds
(`429` with `Retry-After: 41` → 41 seconds). Otherwise the value is parsed as an
HTTP-date; a date in the past yields `Duration::ZERO`. A missing or unparseable
value yields `None`, which watch mode replaces with exponential backoff.

### Claim reconciliation and group aggregation

After a group dispatch, if **any** account in the batch was `RateLimited`,
OctoSniper skips all follow-up reconciliation reads. Otherwise, every account
whose outcome was `Uncertain` is re-checked with `GET /minecraft/profile`, at
most four reads in flight. The claim is upgraded to `Claimed` only if the read
succeeds and:

- the profile name equals the target case-insensitively, and
- for rename, the profile UUID still matches the expected UUID (for creation
  any valid profile counts).

A read error or rate limit leaves the outcome `Uncertain`; reconciliation reads
stop being queued on the first `429`. For a group, the reported batch outcome is
the most significant of: `Claimed`, then `Uncertain`, then the longest
`RateLimited` delay, then `Rejected`, then `Unavailable`. Individual account
results are always reported too.

### `GET /minecraft/profile/lookup/name/{name}` — public owner lookup

Needs no token; the request sends `Accept: application/json` only.

| Response | Result |
| --- | --- |
| `200 OK` with valid `Profile` JSON | `Some(profile)` (held by that profile) |
| `404 Not Found` or `204 No Content` | `None` (no profile holds the name) |
| `429 Too Many Requests` | Read rate limit with parsed `Retry-After` |
| `401`, other statuses | Error with the HTTP status |
| `200` with invalid/incomplete profile | Error: `Minecraft Services returned an invalid profile` |

**Caveat:** “no owner” is not the same as “claimable”. A recently changed name
can be on hold, and blocked names have no owner. Use the authenticated
availability endpoint (`octosniper available NAME`, or watch mode) for the
authoritative answer.

## Read error and rate-limit handling

All authenticated reads share one helper (`Minecraft::get`):

- `200 OK` parses a JSON body with the 256 KiB limit. Invalid JSON or an
  oversized body becomes `Minecraft Services returned an invalid response while
  trying to <operation>`.
- `401 Unauthorized` becomes a token rejection message.
- `404 Not Found` becomes the missing-profile error (for the profile read this
  is converted to “no profile yet” by `profile_state`).
- `429 Too Many Requests` becomes a `ReadRateLimit` error carrying the parsed
  `Retry-After`. The CLI maps this error to exit code **3**.
- Any other status becomes `Minecraft Services returned HTTP <code> while
  trying to <operation>` (exit code 1).
- Timeouts and connection failures are reported as timed out / could not reach
  Minecraft Services (exit code 1).

During token-list validation and preflight, any `ReadRateLimit` stops new reads
from being scheduled. Live runs stop before sending claims, and the menu/CLI/GUI
show the `Retry-After` when present. Observed rate limits are never bypassed
with proxies or token rotation.

## Observed rate limits

Minecraft does not publish these limits; OctoSniper's pacing is based on
observed behavior (see `CHECK_LIMITS` in `src/snipe/watch.rs`):

| Window | Observed limit | What OctoSniper allows |
| --- | --- | --- |
| 30 seconds | About 2–3 availability checks | At most 2 checks per rolling 30 s |
| 5 minutes per account | About 20 requests | At most 18 checks per rolling 5 min |
| 24 hours per IP | About 40 availability checks | At most 40 checks per rolling 24 h |

A run plans 36 checks per day of tracking (leaving 4 for re-checks after a
rate-limited claim) and spreads them evenly over the tracking period, never
faster than `--every`. The budget counts only checks this run sends; other runs,
tools or machines on the same IP are invisible to it. See
[Tracking a drop window](methods.md#tracking-a-drop-window) and
[Check budget](methods.md#check-budget).

In watch mode, HTTP 429 on a check pauses until `Retry-After` (or doubles from
30 seconds up to 5 minutes with no header), never shorter than the poll
spacing, then continues. A 429 on a claim waits the same way, re-checks the
name and claims again while it is still available, up to 24 hours past the
tracking period. See [Rate limits in watch mode](methods.md#rate-limits-in-watch-mode).

## Other network and data services

### 3NAME drop-window lookup

`drops::lookup` fetches `GET https://3name.xyz/name/{lowercase}` using the same
hardened HTTP client with a **10 second** per-request timeout (connect timeout
stays 3 seconds), no proxy, no redirects and no retries.

- Name must be exactly three bytes, ASCII letters/digits/underscore; the URL
  uses the lowercased name.
- Non-2xx status is an error including the HTTP code.
- A `Content-Length` above 512 KiB is rejected; streaming stops if the page
  exceeds 512 KiB. The page must be UTF-8.
- The HTML is parsed with selectors:
  - `#upper-bound-update` with integer attribute `data-upper-bound` (Unix
    milliseconds) is required. The resulting time must be in the future
    relative to the supplied `now` clock (NTP-verified when available, otherwise
    the system clock), or the lookup fails with “drop interval has already
    ended”.
  - `#lower-bound-update` with `data-lower-bound` is optional. When present it
    is the window start and must not be after the upper bound.
  - When the lower bound is absent, the page must have an `<h1>` whose trimmed
    text is exactly `Dropping Now`; the window then starts at `now` with
    `in_progress = true` and keeps the upper bound as its end.
  - Missing bounds, non-integer/out-of-range timestamps, a missing attribute or
    a page without either a start bound or “Dropping Now” produce an error.
- These timestamps are 3NAME's estimates, not Mojang data. The page markup is
  third-party and can change; 3NAME is only used for three-character names.
- `octosniper snipe NAME --live` without `--at` requires a verified UTC check
  before the lookup and stops if NTP cannot verify UTC. `octosniper drop`,
  `watch --three-name`, the menu and the desktop app check NTP first
  (`sync::preview`) and warn, falling back to the system clock for the lookup's
  `now`, if NTP fails. Any live absolute scheduled run still requires a
  verified UTC calibration before preflight and dispatch; watch windows use
  the computer's clock and rely on their guard margin.

### NameMC timestamps (local parsing)

NameMC bounds are pasted from the site; OctoSniper does not fetch NameMC. A
timestamp such as `11/9/2026 • 2:38:39 PM` is parsed locally:

- Separator is `•` or `·`; a Unicode ratio `∶` in the time is accepted as `:`.
- Date format is `M/D/YYYY` with a required four-digit, non-zero year; time is
  `h:mm:ss AM/PM` (12-hour clock). Invalid calendar dates, hours, minutes or
  leap seconds are rejected.
- Time zone may be empty or `local` (case-insensitive) to use the computer's
  local zone, `UTC` or `Z`, or an explicit `±HH:MM` offset. Local times that
  are ambiguous or nonexistent because of daylight saving are rejected with a
  message asking for an explicit UTC offset.
- If the last line is blank, the window is the single instant on the first
  line. A window whose start is after its end is rejected.
- A pasted window of more than 30 seconds is not spread as a single range; for
  scheduled claims use the guarded drop-window plan, and for tracking use
  watch mode.

`DropWindow` stores UTC start/end plus `in_progress`; display lines show
`Earliest`/`Latest` or `Observed` for an active 3NAME interval, and the width.

### NTP time sources

`src/timing/ntp.rs` queries UDP port 123 on three servers in parallel:

- `time.cloudflare.com`
- `time.windows.com`
- `time.nist.gov`

Each host is resolved and an IPv4 address is preferred when available. Queries
use SNTP client mode (version 4 request), a 2 second batch timeout, and require a
valid 48-byte response: leap indicator not 3, version 3 or 4, server mode (4),
stratum 1–15, matching originate timestamp, valid transmit/receive timestamps
across the 2036 NTP era rollover, non-negative processing time, round trip at
most 500 ms, and upstream uncertainty (root delay / 2 + root dispersion) at
most 2 seconds. A response whose local receive time differs from the local
clock by more than 100 ms is discarded.

Acceptance and trust rules:

- At least two sources must agree within 50 ms. If all three agree, all three
  are used (middle offset). Otherwise the closest agreeing pair is averaged.
  The resulting offset must be at most 5 minutes (`MAX_OFFSET`); larger offsets
  are rejected with instructions to sync the system clock.
- A global cache enforces at least **6 seconds** between real NTP batches
  (reserving NIST's minimum query interval). Within those 6 seconds a recent
  accepted sample is reused if the local clock has remained continuous;
  otherwise the check reports `Wait six seconds between NTP checks`.
- Up to four recent samples per source are kept for 5 minutes. When fresh
  samples agree, the lowest-round-trip recent agreeing sample per source is
  preferred if it keeps agreement and does not increase uncertainty. History is
  discarded when the wall and monotonic clocks diverge by more than 5 ms.
- A calibration is trusted for less than 10 minutes from its oldest
  observation, while wall/monotonic divergence stays within 100 ms, and while
  estimated uncertainty stays at or below 350 ms. Uncertainty starts from path
  latency and source disagreement, adds a 15 ppm clock tolerance over the
  check interval, and grows with 100 ppm holdover drift (about 6 ms per
  minute).
- The calibrated clock advances using the monotonic clock, so a system wall
  clock step cannot move a scheduled dispatch.
- During scheduled waits the calibration is refreshed before preflight and at
  least every 2 minutes; once more before the first slot if the calibration is
  already at least 60 seconds old and more than 13 seconds remain. A transient
  refresh failure may keep the previous calibration only when a wait completed
  and the calibration is still within its age/uncertainty limits; after an
  interrupted wait a new calibration is required. An absolute schedule that
  cannot verify UTC stops rather than dispatching on an unverified clock.
- `octosniper clock-check` runs one check and reports offset direction,
  agreement spread, round trip, sample age and estimated uncertainty.

See [Timing and speed](timing.md) for how this combines with dispatch timing.

### Latency probe (`ping`)

`network::probe` sends unauthenticated `GET
https://api.minecraftservices.com/minecraft/profile` requests and expects HTTP
**401** (which proves reachability without using an account). It sends one cold
request (including DNS/TCP/TLS setup), then `--probes` warm requests (1–20,
default 5), spaced 250 ms apart and repeated over the pooled connection. Each
response must be 401 or the probe fails; the body is drained so the connection
returns to the pool. It reports the HTTP protocol version, cold time, warm
min/median/max, and suggests `--lead` as **half the fastest warm round trip**.
No token is read or sent.

### Proxy testing (`test-proxies`)

`src/proxies.rs` health-checks a proxy list; it never uses a proxy for live
claims. See [Command reference](cli.md#test-proxies) for flags and export
behavior. Implementation details:

- File rules: regular UTF-8 file, at most 64 KiB, leading BOM ignored, trimmed
  lines, blank lines and `#` comments skipped, at most 256 entries, at least one
  entry required.
- Accepted entries (control characters and backslashes are rejected anywhere):
  1. An `http://` or `https://` URL (scheme case-insensitive) with a host,
     optional embedded credentials, optional port (if given, non-zero), path
     empty or `/`, and no query or fragment.
  2. Bare `host:port` (HTTP assumed), where the host may be a bracketed IPv6
     address and the port must be numeric and non-empty, optionally followed
     by `@username:password` (username non-empty). Percent-encode reserved
     characters in credentials.
- Any parsed URL must have a host, no query/fragment, root path and a non-zero
  port if specified, and must parse as an HTTP URI (otherwise the connector
  could silently ignore it).
- Probes run in order with at most 8 concurrent. Each probe builds a client
  from the shared hardened builder, adding that proxy, and sends `GET
  https://api.minecraftservices.com/minecraft/profile` with no Authorization
  header. Because the target is HTTPS, the proxy receives an HTTP `CONNECT
  api.minecraftservices.com:443` tunnel; proxy credentials are sent to the proxy
  as `Proxy-Authorization: Basic ...`, separate from Minecraft's auth.
- A proxy is healthy only if the request returns HTTP **401**. Other outcomes:
  `unexpected HTTP <code>`, `timed out` (5 s request timeout), `could not
  establish HTTPS tunnel` (connect/tunnel failure, including proxy 407 or TLS
  failure), `invalid proxy configuration`, `could not initialize proxy client`,
  or `request failed`.
- Reports list 1-based line number, endpoint label (scheme/host/port only;
  credentials are never printed), status and elapsed milliseconds. The command
  exits 1 if any entry is invalid or unhealthy.
- `--output FILE` writes only the working entries, preserving their original
  trimmed line text (including credentials). The file is created exclusively
  (fails rather than overwriting an existing file) and with mode `0600` on
  Unix; it is fsynced, and a partial write is removed if possible. Exported
  proxy entries retain any credentials.

## Consolidated network limits

| Item | Limit |
| --- | --- |
| Minecraft Services request timeout | 5 s total; 3 s connect |
| Minecraft JSON response body | 256 KiB |
| Bearer token | 8192 bytes max after prefix stripping; allowed characters `A–Z a–z 0–9 - . _ ~ + /` plus trailing `=` |
| Token list file | 128 KiB, 64 entries, checked 4 at a time |
| 3NAME request | 10 s request timeout, 512 KiB page, three-character names |
| NTP batch | 2 s timeout; at least 2 of 3 servers within 50 ms; 6 s minimum between batch queries; 5 min max offset |
| Proxy list file | 64 KiB, 256 entries, 8 concurrent probes |
| Latency probe | 1–20 warm probes (default 5), 250 ms spacing |
