# Timing and speed

Whether you win a name depends on when your request **arrives** at Minecraft,
relative to the drop and to other claimants. OctoSniper tries to keep its own
part of that delay as small and predictable as it can. Protocol-level details
are in the [API and network reference](api.md#ntp-time-sources).

## Where the time goes

| Stage | What OctoSniper does |
| --- | --- |
| Knowing the time | Queries three NTP servers in parallel and accepts a correction only when at least two agree within 50 ms. Requires the offset to be at most 5 minutes. Re-verifies every 2 minutes during long waits, and stops an absolute schedule rather than fire on an unverified clock. |
| Waiting | Sleeps on the async runtime, waking at least every 30 seconds to notice suspend/resume. The last 25 ms run on a dedicated blocking thread that sleeps in shrinking chunks (OS sleeps overshoot in proportion to their length, up to 10 ms on macOS) and spins through the final millisecond. `benchmark` measures this: on an Apple Silicon Mac, p50 is 23 µs and the worst of 100 is 37 µs. |
| Building the request | Every claim request is serialized ahead of time, before the countdown. |
| Connecting | The account checks before each burst open the TLS connection, and HTTP/2 keep-alive pings hold it open. Minecraft Services speaks HTTP/2, so **all accounts in a group share that one warm connection**: 64 accounts send 64 requests over one connection with no new handshakes at drop time. |
| Network | Covered by `--lead`, below. |

`octosniper ping` shows the difference a warm connection makes. A typical result
is about 130 ms for the first request (DNS, TCP, TLS) and about 30 ms per round
trip afterwards.

## UTC verification

Details of SNTP packet validation and cache rules are in the
[API reference](api.md#ntp-time-sources). The scheduling consequences:

- Servers are `time.cloudflare.com`, `time.windows.com` and `time.nist.gov`
  (UDP port 123). One batch times out after 2 seconds.
- At least two sources must agree within 50 ms. If all three agree, the middle
  sample is used; otherwise the closest pair is averaged. An offset above 5
  minutes is rejected with instructions to sync the system clock.
- Real batches are spaced at least 6 seconds apart. Within that window a
  recent accepted sample can be reused if the local clock has stayed
  continuous. Up to four recent low-latency samples per source are kept for
  5 minutes.
- A correction is trusted for less than 10 minutes from its oldest
  observation, while the estimated uncertainty is at most 350 ms and the wall
  and monotonic clocks diverge by no more than 100 ms. Uncertainty grows with
  a 100 ppm holdover allowance, about 6 ms per minute. A wall-clock step or
  divergence discards/rejects the calibration.
- The calibrated clock advances with the **monotonic clock**, so a system wall
  clock step cannot move a dispatch.
- During a live scheduled wait, UTC is checked before preflight and refreshed
  at least every 2 minutes during long waits, plus once more if the
  calibration is 60 seconds old or more and there is still enough headroom
  before the first slot (more than 13 seconds). A transient failure may retain
  the previous calibration only after a completed wait and only while that
  calibration is still valid. After an interrupted wait or a wake overshoot
  (more than 2 seconds, such as suspend/resume), a new calibration is
  required. If UTC cannot be verified, an absolute schedule stops before
  dispatching.
- Relative schedules (`Two minutes from now`, and the relative part of an
  open-ended watch) use a clock anchored to monotonic time plus the selected
  offset and do not depend on wall-clock changes.
- A 3NAME lookup during `drop`/watch/menu/GUI setup checks NTP first, but
  warns and falls back to the system clock for the lookup's `now` if NTP fails.
  A CLI `snipe --live` 3NAME lookup (no `--at`) instead requires a verified UTC
  check and stops if NTP fails. Any resulting absolute live schedule still has
  to pass the UTC checks above before dispatch; watch windows use the system
  clock and rely on their guard margin.

## Waiting and dispatch

- Long waits use async sleeps and update the countdown increasingly often as
  the slot approaches (at most every 5 minutes far out, tightening to at most
  a minute inside the last hour and to every second in the last minute). They
  wake at least every 30 seconds so a suspend/resume is noticed.
- The final 25 ms are handed to a blocking thread (`spawn_blocking`), which
  sleeps for a third of the remaining time until within 1 ms of the deadline
  and then spins. Cancellation can still interrupt the run during the async
  wait; once a claim is in flight, cancelling warns you to check the selected
  accounts.
- A slot remains dispatchable up to 1 second late (`SLOT_GRACE`). A slot that
  cannot be met within that grace (for example after a long suspend) is skipped
  and logged as missed rather than sent far late.
- Every request start in a run is at least `--interval` seconds after the
  previous one (default 10, range 10–30), including retry and guard slots. If
  the spacing would push a send past the slot's grace, that slot is skipped.
- In a manual or retry plan, only an `Unavailable` reply advances to the next
  slot; `Claimed`, `Rejected`, `RateLimited` and `Uncertain` end the plan.
- A guarded NameMC/3NAME plan expands each guarded interval into slots at the
  chosen interval. Overlapping guards are merged and a burst is capped at 80
  slots (`MAX_GUARD_SLOTS`); an interval too small to fit the guard within that
  cap is rejected with a message to use a larger interval. Each batch in the
  plan gets its own preflight and UTC check.

## Watch-mode timing

Watch mode is a separate loop from scheduled dispatch:

- Checks default to 30 seconds apart, or 10 seconds inside a drop window plus
  its guard. Drop windows poll from 3 minutes before the window opens to 3
  minutes after it closes (guard configurable 0–1800 seconds on the CLI,
  default 180).
- Checks are spread at least as far apart as `--every` and further if needed
  to fit the [check budget](methods.md#check-budget) (a run plans 36 checks per
  24 hours of tracking; observed limits are roughly 2–3 checks per 30 seconds,
  20 requests per 5 minutes per account and 40 checks per 24 hours per IP).
- Accounts are re-verified 60 seconds before the first poll and every 15
  minutes while watching (after a poll, so the account checks do not delay the
  next scheduled poll), and the connection is kept warm with HTTP/2 PINGs.
- An HTTP 429 on a check pauses until `Retry-After` (or doubles a backoff from
  30 seconds up to 5 minutes when no header is sent), never shorter than the
  normal poll spacing. A 429 on a claim waits, re-checks availability and
  claims again while available, up to 24 hours past the tracking period. Five
  consecutive non-rate-limit errors stop the watch.
- A watch run may span at most 7 days (`MAX_WATCH`), and a drop window ending
  more than 7 days ahead including its guard is rejected.

See [Tracking a drop window](methods.md#tracking-a-drop-window) for behavior
and [Rate limits in watch mode](methods.md#rate-limits-in-watch-mode).

## Lead

A request needs roughly half a round trip to reach the server. `--lead MS`
sends every request that much earlier than planned, so it arrives at the
planned instant. Every slot is shifted earlier by the same lead, including
guard and retry slots; the value must be 0–1000 ms.

```sh
octosniper ping                        # "Suggested --lead 14 ms"
octosniper snipe Name --at 2030-06-01T18:00:00Z --lead 14 --live --tokens-file tokens.txt
```

`ping` suggests half the fastest **warm** round trip. Use a lead only with
exact times you trust: arriving early on an exact drop or while the name is
still on hold gets a "taken" reply, while arriving late risks losing to someone
else. Previews show the adjusted send times.

## Preflight lead

Account checks start before the first slot and open the connection the burst
will reuse. The lead is:

`max(20 s, 5 s × 2 × ceil(accounts / 4) + 5 s)`

The two 5-second phases per batch of four are the profile read and the
eligibility read, plus a 5-second margin. That gives 20 seconds for one to four
accounts, 25 seconds for five to eight, and 2 minutes 45 seconds for the
maximum of 64 accounts. Each account is re-verified right before its batch:
still eligible, same profile UUID, matching rename-or-create method. In a
group, an account that fails is skipped with a note; the run continues if at
least one account remains. Large groups and wide drop windows may therefore
have several preflight batches. Use tokens that will still be valid then, and
keep the machine awake.

## Connection details that affect timing

- One HTTP client per CLI operation/run (the GUI creates one per job), with
  connect timeout 3 seconds, request timeout 5 seconds, TLS 1.2 minimum,
  redirects and retries disabled, and `TCP_NODELAY` enabled.
- Keep-alive pool idle timeout is 15 minutes. An idle HTTP/2 connection is
  pinged every 20 seconds (3-second timeout), which keeps it open across long
  waits between preflight and dispatch.
- The warm connection is shared across a group, so simultaneous claims
  multiplex over it instead of opening one TLS session per account.

## Release builds

Release builds use fat LTO and a single codegen unit (see `Cargo.toml`). Always
use `--release` for live runs.
