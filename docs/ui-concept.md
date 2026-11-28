# UI concept: one box, one list, one tray

A proposal for reworking DomLoader's window so that the path from "I want
X" to "X is on my disk" has as few decisions in it as possible. The last
section splits it into steps that can land one at a time.

**Status:** implemented on the `ui-concept` branch, one commit per step.
Where the build differs from the sketches below:

- The *Downloads* column stays, as a plain number (no bar): it is what
  the list is sorted by by default, so it should be visible.
- A file's sources open as rows of the table under it (bot, network,
  channel and pack in the name column; size, downloads and age in
  theirs), each with a download and a copy-command button.
- A finished file's cell says *Show* (reveals it in its folder) rather
  than *Open*, since opening an ISO or an archive with its default app is
  rarely what's wanted.
- **The tray was dropped again** in favour of a Downloads view of its
  own, reached by a *Downloads* button beside the search box (with a
  badge of how many are under way) or Cmd/Ctrl+J. Starting a download
  still doesn't switch to it. The view is the old transfer list made
  lean: one card per download (file, slim progress bar coloured by
  state, one status line with speed and time left, the source in small
  print), in-progress cards above finished ones, the log behind a *Details*
  button, *Remove* (a bin) beside it.
- **No gear.** The top bar is the search box, then *Search*, *Results*,
  *Downloads* and *Settings* as full buttons of the same height. The
  view on screen is lit in a faint tint of the selection colour.
  *Results* is greyed out until there has been a search. The Downloads
  view has no "← Results" link of its own any more. Settings is a larger
  window than before.
- **One layout for both views.** Each view is a column at most 1100 px
  wide, centred. At the top is a heading ("Results", "Downloads") with
  its summary in weak text beside it and its controls at the right
  (*Refine*; *Open folder*, *Clear finished*). Below are the kind chips
  or the section labels. The results table sits in the same rounded,
  bordered frame as a download card, with the same padding, so the two
  views line up when you switch.
- On the start screen, *Search* sits centred under the box rather than
  beside it, and *Downloads* and *Settings* are in the corner.
- No system notifications yet.

## What the current UI does well

- The home screen is a search box and nothing else of weight. Keep that.
- Enter / double-click downloads; the arrow keys move the selection.
- Kind badges (ISO, MKV, ZIP …) make a long list scannable.
- Channel rules, NickServ, resume, TLS fallback all happen without the
  user knowing. The UI should hide IRC just as thoroughly.

## Problems, in order of how much they cost the user

1. **Downloading takes you away from your results.** Starting a download
   switches to the Transfers tab. To get a second file the user has to
   click back to Results. The Results/Transfers tabs exist only because
   the two can't be seen at once.
2. **The same file appears many times.** `ubuntu-25.04-desktop-amd64.iso`
   is listed once per bot that has it (the merge keys on bot + pack). The
   user is asked to choose between identical rows by bot names they can't
   judge.
3. **IRC details are front and centre.** Bot / network column, network
   chips (9 of them plus "+1 more"), pack number, "found by …", the
   per-engine lamp bar at the bottom. None of it helps decide *what* to
   download; it is only useful when something goes wrong.
4. **Two text boxes.** The big search box and the small *Filter these
   results* box look like they do the same thing. Which one to type in
   is a guess.
5. **Three Download buttons for one selection.** The row's hover button,
   the button in the panel under the table, and the context menu; plus
   Enter and double-click. The bottom panel repeats the selected row's
   name, size and download count.
6. **Low-value columns.** *Downloads* is a bar *and* a number, and is 0
   for most rows. *Age* is "–" for every xdcc.eu hit.
7. **Chrome competes with content.** Logo and name repeated in the top
   bar; Settings and About as two full buttons beside the tabs; on the
   home screen Settings and About are the same size as Search.
8. **The Transfers view is mostly empty.** One download is one card at the
   top of a full-height page.

## The concept

Three parts, always in the same place, no tabs:

```
┌─────────────────────────────────────────────────────────────────────┐
│ [≡] [ ubuntu                                            ] [Search] ⚙ │  ← one box
├─────────────────────────────────────────────────────────────────────┤
│ 412 files   All · Disc 38 · Video 210 · Archive 97 · Other 67        │
│                                         [ refine: iso            ✕ ] │
├─────────────────────────────────────────────────────────────────────┤
│ ISO  ubuntu-26.04.1-desktop-amd64.iso      6.0 GB   2h    [⬇]        │
│ ISO  ubuntu-25.04-desktop-amd64.iso        5.8 GB   ·4    [⬇]        │  ← one list
│ ISO  ubuntu-24.04.2-desktop-amd64.iso      5.9 GB   ·3    ▓▓▓░ 61%   │
│ ISO  ubuntu-24.04.3-desktop-amd64.iso      5.9 GB         ✓ Open     │
│ ▸ ISO  ubuntu-mate-16.04.4-desktop-…       1.6 GB   ·2    [⬇]        │
│ …                                                                    │
├─────────────────────────────────────────────────────────────────────┤
│ ⬇ 2 downloading · 1 done        14.2 MB/s · 9 min left        [ ▴ ]  │  ← one tray
└─────────────────────────────────────────────────────────────────────┘
```

### 1. One box

- The top bar is the search box, a Search button and a single gear icon.
  The logo shrinks to a small home button (back to the start screen);
  the "DomLoader" text goes, the window title already says it.
- About moves into Settings (a line at the bottom: version, build).
- While a search runs, the box shows it: a thin progress line under it
  and "Searching 2 of 3 sites…" as the results count. When a site fails,
  one quiet line above the list: *skullxdcc.com didn't answer — results
  may be incomplete* with *Retry*. The permanent lamp bar goes away.

### 2. One list

**One row per file, not per bot.** Hits with the same normalised name and
(near enough) the same size merge into one row. The row shows how many
sources have it (`·4`), and DomLoader picks the source when the user
clicks Download:

1. a bot on a network the user already has a connection or a saved nick
   for,
2. then the most downloaded pack (proof the bot works),
3. then the most recently seen.

If that source fails (bot gone, kicked, passive DCC only), the download
moves on to the next source by itself; the tray item says
*Trying another source (2 of 4)*. Only when all have failed does it show
as failed.

**Columns:** kind badge, name, size, age-or-sources, action. That's it.
Downloads count stays as a sort key and in the expanded row, not as a
column. Sort by clicking headers as today; default is "best match"
(downloads, then age).

**The action cell is the row's state**, so there is exactly one place to
look:

| state            | action cell                     |
|------------------|---------------------------------|
| not downloaded   | `⬇` button (always visible)     |
| waiting / queued | spinner + "queued #3"           |
| downloading      | mini progress bar + percent     |
| done             | `✓ Open` (opens / reveals file) |
| failed           | `↻ Retry` in the error colour   |

Enter, double-click and the `⬇` button all do the same thing: start the
download *and stay on the list*. The bottom selection panel goes.

**Details on demand.** Clicking the row's `▸` (or Space / → on the
selected row) expands it in place:

```
▾ ISO  ubuntu-25.04-desktop-amd64.iso      5.8 GB   ·4    [⬇]
       Sources                         downloads   network
       ○ VoLtAgE|SoFT-LiNUX|01                 12   williamgattone.it   [⬇]
       ○ VoLtAgE|SoFT-LiNUX|02                  3   williamgattone.it   [⬇]
       ○ Zombie-Blood                           2   abandoned-irc.net   [⬇]
       ○ linux-bot                              0   rizon.net           [⬇]
       [Copy XDCC command]
```

That is where power users get bot, network, pack and the XDCC command,
and can force a particular source. Everyone else never opens it.

**Narrowing the list.** The network chips become *kind* chips — All,
Video, Disc, Archive, Audio, Book, Program, Other — built from the
existing `Kind`, with counts, and only for kinds present. "I want the ISO,
not the torrent of MKVs" is a question users actually have; "only
rizon.net" is not. The text filter stays (it's fast and the focus fix just
landed), but is labelled **Refine** and sits on the chip row, visually
subordinate to the search box, with its ✕. A network filter, for those who
want it, lives in the expanded row's network column (click a network →
"only show this network", shown as a removable chip).

### 3. One tray

Transfers live in a tray along the bottom of the window instead of a
separate view.

- **Collapsed** (one line): `⬇ 2 downloading · 1 done   14.2 MB/s · 9 min
  left   [▴]`. Hidden entirely until the first download.
- **Expanded** (click the line or `▴`; up to ~40 % of the window,
  resizable): one compact row per transfer.

```
├─────────────────────────────────────────────────────────────────────┤
│ Downloads                          [Open folder]  [Clear finished] ▾ │
│ ubuntu-24.04.2-desktop-amd64.iso   ▓▓▓▓▓▓░░░░ 61%  3.8 MB/s  9m   ✕  │
│ ubuntu-25.04-desktop-amd64.iso     Queued, position 3              ✕  │
│ debian-12.iso                      ⚠ Needs a registered nick [Set up]│
│ ubuntu-24.04.3-desktop-amd64.iso   ✓ Done · 5.9 GB          [Show]   │
└─────────────────────────────────────────────────────────────────────┘
```

- A transfer's log stays behind a `⋯` → *Details* per row, not as a
  default disclosure under each card.
- *Needs a registered nick* is the one state that asks something of the
  user, so it also expands the tray on its own and the row's
  *Set up* opens the existing NickServ dialog. The dialog itself is fine
  as is.
- When the window isn't focused and a download finishes or needs
  attention, a system notification (where eframe allows) or at least a
  dock/taskbar badge.

### Start screen

```
                         [logo]
                       DomLoader
             ┌──────────────────────────────┐
             │ Search for a file…           │   [Search]
             └──────────────────────────────┘
          Searches xdcc.eu, skullxdcc.com, xdcc.ceofraud.io
                                                            ⚙ (corner)
```

- Search is the only button under the box; Settings is a gear in the
  top-right corner like on every other screen, About lives in Settings.
- If there are downloads from this session, the tray is shown here too,
  so the start screen is never a dead end.

## What goes away

| today                               | becomes                                |
|-------------------------------------|----------------------------------------|
| Results / Transfers tabs            | list + tray, always both visible       |
| one row per bot/pack                | one row per file, sources inside it    |
| Bot / network column                | expanded row only                      |
| network chips                       | kind chips (+ optional network chip)   |
| *Filter these results*              | *Refine*, on the chip row              |
| selected-pack panel under the table | expanded row                           |
| engine lamp bar                     | progress while searching, error line   |
| Settings + About buttons            | one gear; About inside Settings        |
| Downloads meter column              | sort key / expanded row                |

## Keyboard

Unchanged where it exists, plus a little:

- `↑ ↓` move, `Enter` download, `Esc` clear selection (as today)
- `→` / `Space` expand the selected row, `←` collapse
- `⌘F` / `Ctrl+F` focus Refine, `⌘L` / `Ctrl+L` focus the search box
- `⌘J` / `Ctrl+J` toggle the tray

## Implementation steps

Each step is shippable on its own and keeps the app working.

1. **Stay on the list.** `download(hit, show)` stops switching view;
   inline row state in the action cell (most of it exists:
   `latest_transfers`, `transfer_progress`). Replace the Transfers tab with
   the bottom tray (`egui::Panel::bottom`, resizable), reusing
   `transfer_card` in a compact form.
2. **Declutter chrome.** One gear, About in Settings, logo as home button,
   drop the lamp bar for in-box progress + error line, single Search
   button on the start screen.
3. **Kind chips** replace network chips; rename the filter to Refine and
   move it onto the chip row.
4. **Expandable rows** replace the selection panel (bot, network, pack,
   copy command).
5. **Group by file.** New `FileKey` (normalised name + size bucket) over
   `Hit`s; rows hold `Vec<Hit>` sources; expanded row lists them.
6. **Automatic source fallback.** Engine-side: a download carries its
   ordered sources and on `Failed` retries with the next before reporting
   failure. The biggest change, and the one that turns "pick a bot" into
   "get the file".

Steps 1–3 are UI-only. Step 5 touches `search::merge`; step 6 touches
`engine.rs`.
