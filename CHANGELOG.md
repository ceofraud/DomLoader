# Changelog

## Unreleased

### Added

- Console mode: `DomLoader --console [words]` searches and downloads
  from a terminal, with a prompt box, a `/` command menu with
  completion, a spinner while searching, live progress bars, an
  arrow-key picker for the results (`/pick`), a history of entered lines
  and the window's settings. Piped input runs as a script (`/wait` waits
  for the downloads). Linux without a display, or a window that fails to
  open, falls back to it from a terminal. `--help` and `--version` too.
  On Windows, `DomLoader.com` beside `DomLoader.exe` starts it from cmd
  or PowerShell and makes the shell wait, so the two don't share the
  keyboard and the exit code comes back; redirected and piped input and
  output reach the console there too.
- Passive (reverse) DCC: when a bot asks to connect to you, DomLoader
  opens a port, has the router forward it over UPnP while the bot
  connects, and tells the bot the router's address (or the one the IRC
  server sees). *Settings > IRC* has the UPnP switch and a fixed port for
  routers forwarded by hand. Resumes work for passive transfers too.
- Archives inside a downloaded archive are unpacked too (Settings >
  *Extract nested archives*, on by default), up to four layers deep: a
  .tar of .zips that each hold a part of a split .rar comes out as the
  .rar's contents. Each inner archive is unpacked in the folder it lies
  in and deleted once it came out intact; one that won't unpack is kept.
- *Settings > About* names DomLoader's license and the third-party
  software in the app (7-Zip and the main Rust libraries), each with its
  license and a link; the README lists the same under *Third-party
  software*.
- Linux releases also come as a `.deb` (amd64, arm64) and an AppImage
  (x86_64, aarch64), with a desktop entry and icons, made in the builder
  container by `tools/package-linux.sh`. The window now has the app id
  `domloader`, so the desktop shows it with that entry's name and icon.
- Every package ships `THIRD-PARTY-LICENSES.txt`, the license texts of
  all Rust crates in the app (made by `tools/third-party-licenses.sh` with
  cargo-about), and `7zip-src.tar.xz`, the source of the built-in 7-Zip,
  which `tools/fetch-7zip.sh` now fetches and checks with the binaries.
- DomLoader, an XDCC downloader for macOS, Windows and Linux. The window
  opens on a single search box. A search queries xdcc.eu,
  skullxdcc.com and xdcc.ceofraud.io and lists the merged results (name, size, downloads,
  age), one row per file however many bots offer it, narrowed by kind of
  file and by words. *Download* picks the bot most likely to send it,
  connects to its network in the background, joins its channel and any
  channel the topic, services, bot or a kick reason say is also
  required, and requests the pack; when a bot fails it moves on to the
  file's next source. The row shows the progress, and the Downloads
  view shows a card per download. *Results*, *Downloads* and *Settings*
  buttons beside the search box switch between the two views, which
  share one layout. A file's row opens to list its sources,
  to pick one or copy its XDCC command. Interrupted downloads resume.
- When a channel only admits registered nicks, the download waits and the
  app offers to register a nick with NickServ, with a random password
  (and a *Randomize* button) and an email field. It handles NickServ's
  emailed confirmation codes, then identifies and carries on. Saved nicks
  are identified to automatically on later connections.
- Downloaded archives are unpacked with the 7-Zip (26.06) built into the
  app: .zip, .rar, .7z, .tar and tarballs, split archives once all their
  parts are in. The Downloads card (and the result's row) shows the
  progress and where the files went, with Cancel, and Extract to do it by
  hand. Settings > Downloads turns it off, and can delete archives once
  they were unpacked intact.
- Settings > Appearance: System, Light or Dark. Dark uses JetBrains'
  Darcula colours (text nudged to stay readable); System follows the OS,
  live. The native title bar follows the choice too.
