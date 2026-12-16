# OctoSniper

OctoSniper claims Minecraft Java Edition usernames for your own accounts at precisely the right moment. It runs on Windows, macOS and Linux as a terminal app with a guided menu, or as a small Qt desktop app.

- **Methods:** rename existing profiles, or claim by creating the profile on accounts that never picked a name. Time claims to an exact moment, a short range, a guarded NameMC/3NAME drop window, or watch a name and claim it the moment it frees up.
- **Speed:** requests are prebuilt and sent within tens of microseconds of their slot, the account group shares one warm HTTP/2 connection, `--lead` offsets network latency, and NTP-verified UTC keeps the schedule honest.
- **Safety:** no claim request is sent without `--live` or a typed `RENAME` confirmation. Accounts are re-verified before every burst, requests from a run stay at least 10 seconds apart, account checks and scheduled claims stop on HTTP 429 (watch waits out rate limits within its budget), and logs never contain tokens.

## Quick start

```sh
cargo build --locked --release                  # CLI and menu
cargo build --locked --release --features gui   # also the Qt app (needs Qt 5.15)

octosniper                                      # guided menu
octosniper snipe TargetName --at 2030-06-01T18:00:00Z           # offline preview
octosniper ping                                                  # suggests a --lead
octosniper snipe TargetName --at 2030-06-01T18:00:00Z --lead 14 --live --tokens-file tokens.txt
octosniper watch TargetName --live --tokens-file tokens.txt
```

## Documentation

- [Getting started](docs/getting-started.md): install, build, get a token
- [Claim methods](docs/methods.md): rename vs. profile creation, exact time, drop windows, watch mode
- [API and network reference](docs/api.md): Minecraft Services endpoints, auth, response/error mapping, rate limits, 3NAME/NTP/proxy behavior
- [Desktop app](docs/gui.md)
- [Command reference](docs/cli.md): commands, flags, environment variables, exit codes, file locations
- [Timing and speed](docs/timing.md)
- [Architecture](docs/architecture.md): for contributors

## Recommended Proxies

Here is a list of recommended proxy providers for Name Sniper. These are independent recommendations based on their features and suitability. This list is non-promotional; no providers have paid for placement or endorsement.

1. [Maskify](https://maskify.su/) - Anonymous proxy service with a no-logs policy and cryptocurrency-only payments.
2. [Webshare](https://www.webshare.io/) - Offers residential, datacenter, and static residential proxies with flexible plans.
3. [IPRoyal](https://iproyal.com/) - Provides residential, datacenter, and ISP proxies with flexible bandwidth options.
4. [Proxy6](https://proxy6.net/) - Offers IPv4 and IPv6 datacenter proxies with flexible cheap rental periods with no-logs policy.
5. [SOAX](https://soax.com/) - Provides residential and mobile proxies with location-based targeting.

Disclaimer: These recommendations are not sponsored or affiliated with Name Sniper. Provider features, pricing, performance, and privacy policies may change, so do your own research before choosing a service.

Proxies are used only by `test-proxies`. Live claims always connect directly.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

GitHub Actions runs these on Linux, Windows and macOS, and builds the Qt app on Linux. To publish a release, push a tag matching the version in `Cargo.toml`, such as `v1.1.0`. [Release workflow](.github/workflows/release.yml) · [MIT license](LICENSE)

## Disclaimer
OctoSniper is an independent, third-party software project developed and distributed without any affiliation, association, authorization, endorsement, or sponsorship from Mojang Studios, Microsoft Corporation, or their respective subsidiaries and affiliates.

Minecraft and all related names, trademarks, logos, and intellectual property are the exclusive property of their respective owners. Their use in connection with this project is solely for identification purposes and does not imply any official relationship, partnership, or approval.

OctoSniper is distributed under the MIT License. The software is provided without warranty of any kind, express or implied, subject to the terms and conditions of the MIT License. Users are responsible for ensuring their use of the software complies with applicable laws and third-party terms of service.