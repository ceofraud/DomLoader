<p align="center">
  <img src="assets/icon.png" alt="DomLoader logo" width="128">
</p>

<h1 align="center">DomLoader</h1>

A small XDCC downloader for macOS (Apple Silicon), Linux (arm64/x64) and
Windows (x64), written in Rust with [egui](https://github.com/emilk/egui).
Search, click *Download*, done: no IRC client to set up.

<p align="center">
  <img src="assets/screenshots/home.png" alt="The start screen: logo, search box and the Search button below it" width="32%">
  <img src="assets/screenshots/search.png" alt="Results for ubuntu, narrowed to disc images, one file opened to show its sources" width="32%">
  <img src="assets/screenshots/download.png" alt="The Downloads view: two Ubuntu ISOs in progress" width="32%">
</p>

## Features

- Searches [xdcc.eu](https://www.xdcc.eu), [skullxdcc.com](https://skullxdcc.com)
  and [xdcc.ceofraud.io](https://xdcc.ceofraud.io) at once and merges their
  packs into one row per file, filterable by kind and by words.
- Picks the bot most likely to send the file and moves on to the next one
  if it fails.
- Joins the channels a network requires, waits out bot queues and resumes
  interrupted downloads.
- Registers or identifies a NickServ nick when a channel requires one.
- TLS on 6697, falling back to plain 6667.
- Light, Dark (Darcula) or System theme.

Keyboard: ↑ ↓ select, Enter downloads, → / ← show and hide a file's
sources, Cmd/Ctrl+L search, Cmd/Ctrl+F refine, Cmd/Ctrl+J switch to
Downloads and back.

**Limits:** active DCC only (passive offers fail). On Linux under X11 the
app needs `libxkbcommon-x11` (`libxkbcommon-x11-0` on Debian/Ubuntu).

## Build and run

```bash
./run.sh [--release]       # macOS / Linux
.\run.ps1 [-Release]       # Windows
cargo run -p domloader     # with a local Rust toolchain
```

The scripts build in the Podman/Docker image from `Containerfile`, so no
Rust install is needed. Build output goes outside the checkout, to the OS
cache folder (`domloader-build`), or to `DOMLOADER_BUILD_DIR` if set.

## Test

```bash
cargo test --workspace
cargo test -p domloader -- --ignored --test-threads=1   # live network tests
```

## Package

```bash
./deploy.sh        # this machine's platform
./deploy_all.sh    # Linux arm64/x64 + Windows x64, plus macOS on a Mac
```

On Windows, use `deploy.ps1` and `deploy_all.ps1` instead.

## License

GPL-3.0-or-later; see [LICENSE](LICENSE).
