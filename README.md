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
- Unpacks downloaded archives (.zip, .rar, .7z, .tar, .tar.gz, …) with
  the 7-Zip built into the app, split ones once all their parts are in.
- TLS on 6697, falling back to plain 6667.
- Light, Dark (Darcula) or System theme.

Keyboard: ↑ ↓ select, Enter downloads, → / ← show and hide a file's
sources, Cmd/Ctrl+L search, Cmd/Ctrl+F refine, Cmd/Ctrl+J switch to
Downloads and back.

## Console mode

`DomLoader --console` (or `-c`) runs the same searches and downloads in
the terminal instead of the window, in the style of a chat-like CLI: a
prompt box at the bottom, results and events scrolling above it, a
spinner while the engines answer and a live progress bar per download.

```text
DomLoader --console                 # start at the prompt
DomLoader --console ubuntu 24.04    # and search right away
```

- Type words and Enter to search; `/get 1 3 5-7` downloads results by
  number; `/pick` opens the results as a list to move through with ↑ ↓,
  mark with Space and download with Enter (typing narrows it, → shows a
  file's sources).
- `/` opens a menu of the commands (Tab or Enter completes one):
  `/filter`, `/kind`, `/sort`, `/info`, `/more`, `/downloads` (Ctrl+J),
  `/cancel`, `/retry`, `/extract`, `/log`, `/open`, `/settings`, `/set`,
  `/register`/`/identify`/`/confirm` for NickServ, `/help` for all of them.
- `?` shows the keys; Esc stops a search; ↑ ↓ go through earlier lines
  (kept between runs); Ctrl+C twice or `/exit` quits, warning first if
  downloads are running (they resume next time).
- Settings are the window's own: `/set dir ~/Downloads/xdcc` changes the
  folder for both.
- Piped input is read as a script, a line at a time, each search waited
  for; `/wait` waits for the downloads (or `/wait 30` for 30 s) and the
  exit code is 1 if a download failed:
  `printf 'ubuntu 24.04\n/filter desktop\n/get 1\n/wait\n' | DomLoader --console`.
- On Linux with no display (`DISPLAY`/`WAYLAND_DISPLAY` unset), or when
  the window can't open, running it from a terminal falls back to the
  console by itself.
- On Windows, type `DomLoader --console` in cmd, PowerShell or Windows
  Terminal: that runs `DomLoader.com`, a small launcher beside
  `DomLoader.exe` that the shell waits for, so the console has the
  keyboard to itself and a script's exit code reaches `%ERRORLEVEL%` /
  `$LASTEXITCODE`. Pipe a script with
  `type script.txt | DomLoader --console`. Typed as
  `DomLoader.exe --console`, the console opens in a window of its own.

## Extracting archives

With *Settings > Downloads > Extract archives* on (the default), a
finished download that is an archive is unpacked into the download
folder, and its card in Downloads shows the progress, then where it went.
*Show in folder* then shows the extracted files.

- **Formats:** `.zip`, `.rar`, `.7z`, `.tar`, and tarballs (`.tar.gz`,
  `.tgz`, `.tar.bz2`, `.tar.xz`, `.tar.zst`, …), unpacked in one go;
  also a single `.gz`, `.bz2`, `.xz` or `.zst` file. Disc images, comic
  books and installers stay as they are.
- **Where to:** an archive holding a single file or folder unpacks to
  that, beside the archive; one holding more goes into a folder named
  after the archive. Names already taken get a number (`Show (1)`).
  Files go to a hidden `.<name>.extracting` folder until 7-Zip is done,
  so a failed or cancelled extraction leaves nothing behind.
- **Split archives** (`.part1.rar`, `.rar` + `.r00`, `.7z.001`, …): each
  part's card waits while other parts are still downloading; the set is
  unpacked once the last one is in, and every part's card then shows it
  as extracted. A part that arrives later starts it again.
- **Delete archives afterwards** (off by default) deletes the archive, all
  of its parts, once every file came out of it intact.
- Password-protected archives are not unpacked: the card says so. *Extract*
  on a finished archive's card unpacks it by hand (with the setting off,
  or again after a failure); *Cancel* stops one under way.
- Archives are unpacked one at a time. The card's *Details* has 7-Zip's
  own words when something went wrong.

The 7-Zip binaries (version in `vendor/7zip/VERSION`) are written to the
cache folder on first use (`~/Library/Caches/DomLoader` on macOS,
`~/.cache/DomLoader` on Linux, `%LOCALAPPDATA%\DomLoader` on Windows)
and run from there.

### Passive DCC

Some bots can't take connections and ask to connect to you instead
(passive or reverse DCC). For those, DomLoader opens a port and asks the
router to forward it over UPnP while the bot connects (*Settings >
Router port forwarding*). Where the router has no UPnP, or it is off,
set *Port for passive transfers* and forward that port and the 9 after
it to this computer by hand. The address the bot is given is the
router's, or else the one the IRC server sees. Behind the provider's NAT
(CGNAT) no forwarding reaches you: a passive transfer then fails after a
minute and the download moves on to the file's next source.

While it waits, only the bot's addresses (the public one it offers, its
IRC host) may connect; others are refused and logged. A bot that offers a
LAN address from a hidden host can't be told apart from anyone else, so
there the first connection is taken as the bot's, and the log says so.

**Limits:** on Linux under X11 the app needs `libxkbcommon-x11`
(`libxkbcommon-x11-0` on Debian/Ubuntu).

## Build and run

```bash
./run.sh [--release]       # macOS / Linux
.\run.ps1 [-Release]       # Windows
cargo run -p domloader     # with a local Rust toolchain
```

The scripts build in the Podman/Docker image from `Containerfile`, so no
Rust install is needed. The 7-Zip that gets embedded comes from
`vendor/7zip/` (official release binaries; `tools/fetch-7zip.sh`
downloads and verifies them again, or a newer version). Build output, packages included, goes to `build/`
(`build/dist/` for the packages), or to `DOMLOADER_BUILD_DIR` if set.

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

Packages land in `build/dist/`: a `.zip` for macOS and Windows and, for
each Linux arch, three of them:

| Package | Install / run |
|---|---|
| `DomLoader-<version>-linux-<arch>.tar.gz` | Unpack, run `DomLoader` |
| `domloader_<version>_<amd64\|arm64>.deb` | `sudo apt install ./domloader_….deb` (Debian, Ubuntu, Mint, …) |
| `DomLoader-<version>-<x86_64\|aarch64>.AppImage` | `chmod +x` it and run it, on any distro with FUSE |

The `.deb` and the AppImage are made in the builder container by
[tools/package-linux.sh](tools/package-linux.sh). Both install the app as
`domloader` with a desktop entry and icons from
[assets/linux/](assets/linux/). They need glibc 2.35 or newer (Ubuntu 22.04,
Debian 12 and later); the `.deb` states the exact minimum it was built
with. The AppImage
starts with the [AppImage runtime](https://github.com/AppImage/type2-runtime)
(MIT, linking libfuse under the LGPL-2.1, squashfuse and zstd), pinned in
that script and cached in `build/appimage-runtime/`.

## License

GPL-3.0-or-later; see [LICENSE](LICENSE).

### Third-party software

DomLoader is built on the software below. The app lists it too, under
*Settings > About*.

**7-Zip** (<https://www.7-zip.org>), Copyright (C) Igor Pavlov, is built
into the app to unpack archives. It ships unchanged from the official
releases (see [vendor/7zip/](vendor/7zip/README.md)) and runs as a
separate program. Its license is the GNU LGPL 2.1 or later, with parts
under the BSD 2- and 3-clause licenses and the RAR decoder under the
unRAR restriction (it may not be used to make a RAR compressor). See
[vendor/7zip/License.txt](vendor/7zip/License.txt), which ships in every
package as `LICENSE-7zip.txt`. The source of the exact release built in
ships beside it as `7zip-src.tar.xz`; it is also at
<https://github.com/ip7z/7zip/releases> and <https://www.7-zip.org>.

The main Rust libraries compiled into the app:

| Library | Used for | License |
|---|---|---|
| [egui / eframe](https://github.com/emilk/egui) | The window and everything in it | MIT or Apache-2.0 |
| [egui's fonts](https://github.com/emilk/egui/tree/main/crates/epaint_default_fonts) | Ubuntu, Hack, Noto Emoji and icon fonts | Ubuntu Font Licence 1.0, MIT, OFL-1.1 |
| [winit](https://github.com/rust-windowing/winit) | Windows and input on each OS | Apache-2.0 |
| [rfd](https://github.com/PolyMeilex/rfd) | The folder picker | MIT |
| [rustls](https://github.com/rustls/rustls) | TLS for IRC and the searches | Apache-2.0, ISC or MIT |
| [ring](https://github.com/briansmith/ring) | rustls's cryptography | Apache-2.0 and ISC |
| [webpki-roots](https://github.com/rustls/webpki-roots) | Mozilla's CA certificates, as a fallback | CDLA-Permissive-2.0 |
| [ureq](https://github.com/algesten/ureq) | HTTP for the search engines | MIT or Apache-2.0 |
| [serde](https://serde.rs) | Settings and search results as JSON | MIT or Apache-2.0 |
| [igd-next](https://github.com/dariusc93/rust-igd) | Router port forwarding (UPnP) for passive DCC | MIT |

These depend on many smaller crates, all under licenses compatible with
the GPL. [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt), shipped in
every package, holds the license text of every crate compiled into the
app. When you change this table, also change `CREDITS` in
[crates/app/src/ui/settings.rs](crates/app/src/ui/settings.rs).

After adding, removing or updating a dependency, regenerate that file:

```bash
cargo install cargo-about --locked --features cli   # once
tools/third-party-licenses.sh           # rewrite it
tools/third-party-licenses.sh --check   # only check it is up to date
```

A crate under a license not yet listed in [tools/about.toml](tools/about.toml)
stops the script: check that the license is compatible with the GPL, then
add it there. `deploy.sh` runs the check when cargo-about is installed and
warns about an outdated file.
