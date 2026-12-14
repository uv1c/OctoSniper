# Getting started

OctoSniper ships two programs built from the same engine:

- `octosniper`: the command line and the guided terminal menu. No extra dependencies.
- `octosniper-gui`: a small Qt desktop app. Needs Qt 5.15 to build and run.

## Download

Release ZIPs for Windows x64, Linux x64 and macOS ARM64 contain `octosniper`, the license, the README and the starter lists. On Windows, double-click `octosniper.exe` to open the menu.

## Build from source

Install stable Rust (1.88 or newer) with [rustup](https://rust-lang.org/tools/install/). On Windows, accept rustup's offer to install the MSVC build tools. OctoSniper uses rustls for TLS, so no OpenSSL packages are needed on any platform.

```sh
cargo build --locked --release
```

The executable is `target/release/octosniper` (`octosniper.exe` on Windows). To put it on your PATH, run `cargo install --locked --path .`.

### Desktop app

Install Qt 5.15 and make sure `qmake` is on your PATH, then build with the `gui` feature:

| Platform | Install Qt |
| --- | --- |
| macOS | `brew install qt@5`, then `export PATH="$(brew --prefix qt@5)/bin:$PATH"` |
| Debian/Ubuntu | `sudo apt install qtbase5-dev qtdeclarative5-dev qml-module-qtquick2 qml-module-qtquick-controls2 qml-module-qtquick-layouts qml-module-qtquick-window2` |
| Windows | Install Qt 5.15 (MSVC 64-bit) with the Qt online installer and add its `bin` folder to PATH |

```sh
cargo build --locked --release --features gui
```

Run `target/release/octosniper-gui`. On Windows, run `windeployqt --qmldir src/bin/octosniper-gui target/release/octosniper-gui.exe` once to copy the Qt libraries next to the executable. See [Desktop app](gui.md).

## Get a bearer token

OctoSniper acts on your own Minecraft Java Edition accounts through a Minecraft Services bearer token.

1. Sign in at [minecraft.net › My Games](https://www.minecraft.net/en-us/msaprofile/mygames) and open **Change Profile Name** under Java Edition. Don't submit the form.
2. Open the browser's developer tools on the **Network** tab and find the request to `api.minecraftservices.com` (for example `GET /minecraft/profile/namechange`).
3. Copy the value after `Bearer ` in its `Authorization` header.

Tokens expire after about 24 hours. Use a token that will still be valid when the claim runs.

For several accounts, copy `tokens.txt.example` to `tokens.txt` and put one token per line, up to 64. A `Bearer ` prefix is optional; blank lines and `#` comments are ignored. OctoSniper looks for `tokens.txt` in the working folder first, then next to the executable. Keep this file private.

An account that owns Java Edition but has **never picked a name** works too: OctoSniper detects it and claims by creating the profile. See [Claim methods](methods.md).

## First run

```sh
octosniper simulate                 # offline: see how outcomes are reported
octosniper clock-check              # compare your clock with NTP
octosniper ping                     # measure latency to Minecraft Services
octosniper check-tokens tokens.txt  # validate your tokens
octosniper snipe TargetName --at 2030-06-01T18:00:00Z   # offline preview
```

Nothing is sent to your account until you add `--live` (CLI) or type `RENAME` to confirm (menu and desktop app).
