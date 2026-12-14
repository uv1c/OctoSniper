# Timing and speed

Whether you win a name depends on when your request **arrives** at Minecraft, relative to the drop and to other claimants. OctoSniper tries to keep its own part of that delay as small and predictable as it can.

## Where the time goes

| Stage | What OctoSniper does |
| --- | --- |
| Knowing the time | Checks three NTP servers in parallel and corrects the system clock only when at least two agree within 50 ms. Re-verifies every 2 minutes during long waits, and stops an absolute schedule rather than fire on an unverified clock. |
| Waiting | Sleeps on the async runtime until 25 ms before the slot. A dedicated thread then sleeps in shrinking chunks (OS sleeps overshoot in proportion to their length, by up to 10 ms on macOS) and spins through the last millisecond. `benchmark` measures this: on an Apple Silicon Mac, p50 is 23 µs and the worst of 100 is 37 µs. |
| Building the request | Every claim request is serialized ahead of time, before the countdown. |
| Connecting | The account checks before each burst open the TLS connection, and HTTP/2 keep-alive pings hold it open. Minecraft Services speaks HTTP/2, so **all accounts in a group share that one warm connection**: 64 accounts send 64 requests over one connection with no new handshakes at drop time. |
| Network | Covered by `--lead`, below. |

`octosniper ping` shows the difference a warm connection makes. A typical result is about 130 ms for the first request (DNS, TCP, TLS) and about 30 ms per round trip afterwards.

## Lead

A request needs roughly half a round trip to reach the server. `--lead MS` sends every request that much earlier than planned, so it arrives at the planned instant:

```sh
octosniper ping                        # "Suggested --lead 14 ms"
octosniper snipe Name --at 2030-06-01T18:00:00Z --lead 14 --live --tokens-file tokens.txt
```

Previews show the adjusted send times. Leads are capped at 1000 ms. Only use a lead with exact times you trust: arriving early on an exact drop gets a "taken" reply.

## Preflight lead

Account checks start 20 seconds before the first slot for one to four accounts, and earlier for larger groups (up to 2 min 45 s for 64), so that two slow read phases still finish in time. Use tokens that will still be valid then, and keep the machine awake.

## Release builds

Release builds use fat LTO and a single codegen unit (see `Cargo.toml`). Always use `--release` for live runs.
