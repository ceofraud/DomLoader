# Changelog

## Unreleased

### Added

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
- Settings > Appearance: System, Light or Dark. Dark uses JetBrains'
  Darcula colours (text nudged to stay readable); System follows the OS,
  live. The native title bar follows the choice too.
