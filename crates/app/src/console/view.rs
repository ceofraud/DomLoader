//! How things read in the console: the welcome, the results table, the
//! downloads, progress bars, the help.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::commands::{plural, COMMANDS};
use super::style::{self, bold, dim, paint, Tone};
use super::Console;
use crate::engine::{Extraction, Status, Transfer};
use crate::format::{format_age, format_eta, format_size, unix_now};
use crate::search::File;
use crate::ui::{Settings, SortBy};

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// `path` with the home folder as `~`.
pub fn home_path(path: &Path) -> String {
    if let Some(home) = home() {
        if let Ok(rest) = path.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display())
            };
        }
    }
    path.display().to_string()
}

/// A typed path, `~` for the home folder.
pub fn expand_home(typed: &str) -> PathBuf {
    let typed = typed.trim().trim_matches('"');
    match (typed.strip_prefix('~'), home()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(typed),
    }
}

/// `1234` → `1.2k`.
fn count(n: u32) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", f64::from(n) / 1e6),
        n if n >= 10_000 => format!("{}k", n / 1000),
        n if n >= 1000 => format!("{:.1}k", f64::from(n) / 1e3),
        n => n.to_string(),
    }
}

/// A box drawn in the accent color around `rows`, `width` wide in all.
fn boxed(rows: &[String], width: usize) -> Vec<String> {
    let inner = width.saturating_sub(4);
    let mut out = vec![paint(Tone::Accent, format!("╭{}╮", "─".repeat(inner + 2)))];
    for row in rows {
        out.push(format!(
            "{} {} {}",
            paint(Tone::Accent, "│"),
            style::pad(row, inner),
            paint(Tone::Accent, "│")
        ));
    }
    out.push(paint(Tone::Accent, format!("╰{}╯", "─".repeat(inner + 2))));
    out
}

pub fn welcome(settings: &Settings, width: usize) -> Vec<String> {
    let w = width.saturating_sub(1).min(60);
    let mut lines = boxed(
        &[
            format!(
                "{} {}",
                paint(Tone::Accent, "✻"),
                bold(Tone::Strong, "Welcome to DomLoader!")
            ),
            String::new(),
            dim("  /help for help, /pick to browse results"),
            String::new(),
            dim(format!(
                "  downloads: {}",
                home_path(&settings.download_dir)
            )),
            dim(format!(
                "  nick: {} · v{}",
                settings.nick,
                env!("CARGO_PKG_VERSION")
            )),
        ],
        w,
    );
    lines.extend([
        String::new(),
        " Tips for getting started:".into(),
        String::new(),
        format!(
            " 1. Type what you're looking for and press Enter, e.g. {}",
            bold(Tone::Strong, "ubuntu 24.04")
        ),
        format!(
            " 2. {} downloads the first result; {} lets you choose with ↑ ↓",
            paint(Tone::Info, "/get 1"),
            paint(Tone::Info, "/pick")
        ),
        format!(
            " 3. Downloads carry on while you search on: {} shows them",
            paint(Tone::Info, "/downloads")
        ),
        String::new(),
    ]);
    lines
}

pub fn help() -> Vec<String> {
    let groups: [(&str, &[&str]); 5] = [
        (
            "Search",
            &[
                "search", "get", "pick", "results", "more", "info", "filter", "kind", "sort",
            ],
        ),
        (
            "Downloads",
            &[
                "downloads",
                "cancel",
                "retry",
                "extract",
                "log",
                "open",
                "prune",
            ],
        ),
        ("Settings", &["settings", "set"]),
        ("NickServ", &["register", "identify", "confirm"]),
        ("Console", &["clear", "help", "wait", "exit"]),
    ];
    let usage_w = COMMANDS.iter().map(|c| c.usage().len()).max().unwrap_or(0) + 2;
    let mut lines = vec![
        format!(
            "{} {} {}",
            paint(Tone::Accent, "⏺"),
            bold(Tone::Strong, "DomLoader console"),
            dim(format!("v{}", env!("CARGO_PKG_VERSION")))
        ),
        dim("  Type a few words to search xdcc.eu, skullxdcc.com and xdcc.ceofraud.io at once,"),
        dim("  then /get the results you want by their numbers. Or a /command:"),
        String::new(),
    ];
    for (group, names) in groups {
        lines.push(format!("  {}", bold(Tone::Strong, group)));
        for name in names {
            if let Some(c) = COMMANDS.iter().find(|c| c.name == *name) {
                lines.push(format!(
                    "    {}{}",
                    paint(Tone::Info, style::pad(&c.usage(), usage_w)),
                    dim(c.about)
                ));
            }
        }
        lines.push(String::new());
    }
    lines.push(format!("  {}", bold(Tone::Strong, "Keys")));
    for row in SHORTCUTS.chunks(2) {
        let cells: Vec<String> = row
            .iter()
            .map(|(k, what)| {
                format!(
                    "{} {}",
                    paint(Tone::Info, style::pad(k, 10)),
                    dim(style::pad(what, 26))
                )
            })
            .collect();
        lines.push(format!("    {}", cells.join("")));
    }
    lines.push(String::new());
    lines
}

const SHORTCUTS: [(&str, &str); 12] = [
    ("/", "commands"),
    ("tab", "complete a command"),
    ("↑ ↓", "earlier lines"),
    ("esc", "stop a search · clear"),
    ("ctrl+j", "downloads"),
    ("ctrl+l", "clear the screen"),
    ("ctrl+w", "delete a word"),
    ("ctrl+u", "delete to the start"),
    ("ctrl+a/e", "start / end of line"),
    ("alt+← →", "word by word"),
    ("ctrl+c ×2", "quit"),
    ("ctrl+d", "quit on an empty line"),
];

/// Under the prompt after `?`: the keys, in columns.
pub fn shortcuts(width: usize) -> Vec<String> {
    let cell = 34;
    let columns = (width.saturating_sub(2) / cell).clamp(1, 3);
    let rows = SHORTCUTS.len().div_ceil(columns);
    (0..rows)
        .map(|r| {
            let cells: Vec<String> = (0..columns)
                .filter_map(|c| SHORTCUTS.get(c * rows + r))
                .map(|(k, what)| {
                    style::pad(&format!("{} {}", paint(Tone::Info, *k), dim(*what)), cell)
                })
                .collect();
            format!("  {}", cells.join(""))
        })
        .collect()
}

/// How a transfer stands, as a mark for the results.
fn mark(t: Option<&Transfer>) -> String {
    match t {
        None => " ".into(),
        Some(t) => match &t.status {
            Status::Done => paint(Tone::Ok, "✓"),
            Status::Failed(_) => paint(Tone::Error, "✗"),
            Status::Cancelled => dim("–"),
            _ => paint(Tone::Accent, "↓"),
        },
    }
}

/// A row of the results table, `width` wide.
pub fn file_row(
    n: usize,
    file: &File,
    transfer: Option<&Transfer>,
    width: usize,
    now: u64,
) -> String {
    let fixed = 4 + 2 + 2 + 9 + 7 + 6 + 5;
    let name_w = width.saturating_sub(fixed).max(12);
    let age = file
        .posted()
        .map_or_else(|| "–".into(), |p| format_age(now.saturating_sub(p)));
    format!(
        "{} {} {}  {}{}{}{}",
        dim(style::pad_left(&n.to_string(), 4)),
        mark(transfer),
        style::pad(&style::middle(file.name(), name_w), name_w),
        paint(Tone::Info, style::pad_left(file.size_text(), 9)),
        dim(style::pad_left(&count(file.gets()), 7)),
        dim(style::pad_left(&age, 6)),
        dim(style::pad_left(&format!("{}×", file.sources.len()), 5)),
    )
}

/// The page of results from `console.listed` on.
pub fn results(c: &Console, query: &str, width: usize, page: usize) -> (Tone, String, Vec<String>) {
    let engines: Vec<String> = c
        .answered
        .iter()
        .map(|(s, r)| match r {
            Ok(n) => dim(format!("{} {n}", s.label())),
            Err(_) => paint(Tone::Error, format!("{} failed", s.label())),
        })
        .collect();
    let networks: std::collections::HashSet<&str> =
        c.hits.iter().map(|h| h.network.as_str()).collect();
    let mut head = format!(
        "{} for \"{query}\" {}",
        bold(
            Tone::Strong,
            format!("{} file{}", c.files.len(), plural(c.files.len()))
        ),
        dim(format!(
            "on {} network{}",
            networks.len(),
            plural(networks.len())
        ))
    );
    if !engines.is_empty() {
        head.push_str(&format!("  {}", engines.join(&dim(" · "))));
    }
    let mut body = Vec::new();
    for (s, r) in &c.answered {
        if let Err(e) = r {
            body.push(paint(
                Tone::Error,
                format!("{}: {}", s.label(), style::truncate(e, 90)),
            ));
        }
    }
    let mut narrowed = Vec::new();
    if !c.filter.is_empty() {
        narrowed.push(format!("words \"{}\"", c.filter));
    }
    if let Some(k) = c.kind {
        narrowed.push(k.label().to_lowercase());
    }
    if !narrowed.is_empty() {
        body.push(dim(format!(
            "narrowed to {}: {} of {} · /filter and /kind all to widen",
            narrowed.join(", "),
            c.shown.len(),
            c.files.len()
        )));
    }
    if c.shown.is_empty() {
        body.push(dim(if c.files.is_empty() {
            "Nothing found. Fewer or other words may find more."
        } else {
            "None of them match."
        }));
        return (Tone::Dim, head, body);
    }
    let w = width.saturating_sub(6);
    let sort = match c.sort {
        SortBy::Gets => "gets",
        SortBy::Size => "size",
        SortBy::Age => "age",
        SortBy::Name => "name",
    };
    let arrow = |key: &str, label: &str| {
        if key == sort {
            format!("{label}{}", if c.ascending { "↑" } else { "↓" })
        } else {
            label.to_string()
        }
    };
    let name_w = w.saturating_sub(4 + 2 + 2 + 9 + 7 + 6 + 5).max(12);
    body.push(dim(format!(
        "{}   {}  {}{}{}{}",
        style::pad_left("#", 4),
        style::pad(&arrow("name", "Name"), name_w),
        style::pad_left(&arrow("size", "Size"), 9),
        style::pad_left(&arrow("gets", "Gets"), 7),
        style::pad_left(&arrow("age", "Age"), 6),
        style::pad_left("Src", 5)
    )));
    let now = unix_now();
    let end = (c.listed + page).min(c.shown.len());
    for (n, &i) in c.shown.iter().enumerate().take(end).skip(c.listed) {
        let file = &c.files[i];
        let t = c.engine.transfers.iter().rev().find(|t| t.is_of(file));
        body.push(file_row(n + 1, file, t, w, now));
    }
    let mut foot = format!("{}–{} of {}", c.listed + 1, end, c.shown.len());
    if end < c.shown.len() {
        foot.push_str(" · /more for the next");
    }
    foot.push_str(" · /get 1 3 to download · /pick to choose · /info 1 for sources");
    body.push(dim(foot));
    (Tone::Accent, head, body)
}

/// The sources of `file`, the one tried first first.
pub fn sources(file: &File, width: usize) -> Vec<String> {
    let now = unix_now();
    let ranked = file.ranked(|_| false);
    let mut lines = vec![dim(format!(
        "{} source{}, in the order they'd be tried:",
        ranked.len(),
        plural(ranked.len())
    ))];
    for (i, h) in ranked.iter().enumerate() {
        let age = h
            .posted
            .map_or_else(|| "–".into(), |p| format_age(now.saturating_sub(p)));
        let line = format!(
            "{} {} {} {} {} {}",
            dim(style::pad_left(&format!("{}.", i + 1), 3)),
            paint(Tone::Info, &h.bot),
            dim("on"),
            h.network,
            dim(format!("{} · pack #{}", h.channel, h.pack)),
            dim(format!(
                "· {} gets · {age} · {}",
                count(h.gets),
                h.source.label()
            )),
        );
        lines.push(style::truncate(&line, width.saturating_sub(6)));
    }
    lines
}

fn bar(fraction: f32, cells: usize) -> String {
    let done = ((fraction.clamp(0.0, 1.0) * cells as f32).round() as usize).min(cells);
    if !style::colored() {
        return format!("[{}{}]", "#".repeat(done), "-".repeat(cells - done));
    }
    format!(
        "{}{}",
        paint(Tone::Accent, "━".repeat(done)),
        dim("━".repeat(cells - done))
    )
}

/// What a transfer is doing, in words.
fn doing(t: &Transfer) -> String {
    match &t.status {
        Status::Connecting => format!("connecting to {}", t.hit.network),
        Status::Joining => format!("joining {}", t.hit.channel),
        Status::Requested => format!("asking {} for pack #{}", t.hit.bot, t.hit.pack),
        Status::Queued(m) => format!("in {}'s queue: {m}", t.hit.bot),
        Status::NeedsAccount(c) => format!("{c} needs a registered nick"),
        Status::Downloading => "receiving".into(),
        Status::Done => "done".into(),
        Status::Failed(e) => format!("failed: {e}"),
        Status::Cancelled => "cancelled".into(),
    }
}

/// A download under way, on one line: a bar while it receives or unpacks,
/// else what it waits for.
pub fn progress_line(d: usize, t: &Transfer, width: usize, spin: &str, live: bool) -> String {
    let label = dim(format!("d{d}"));
    let unpacking = match &t.extraction {
        Some(Extraction::Running(f)) => Some(Some(*f)),
        Some(Extraction::Queued) => Some(None),
        _ => None,
    };
    let (icon, right, fraction) = if let Some(f) = unpacking {
        let right = match f {
            Some(f) => format!("{:>3.0}% unpacking", f * 100.0),
            None => "waiting to unpack".into(),
        };
        (paint(Tone::Info, "⧉"), right, f)
    } else if t.status == Status::Downloading {
        let mut right = format!("{:>3.0}%", t.fraction() * 100.0);
        if t.rate > 0.0 {
            right.push_str(&format!(" {:>9}/s", format_size(t.rate as u64)));
            let eta = format_eta(t.size.saturating_sub(t.received), t.rate);
            if !eta.is_empty() {
                right.push_str(&format!(" {eta:>7}"));
            }
        }
        (paint(Tone::Accent, "↓"), right, Some(t.fraction()))
    } else {
        let icon = if live {
            paint(Tone::Accent, spin)
        } else {
            dim("◌")
        };
        (icon, doing(t), None)
    };
    let avail = width.saturating_sub(4);
    match fraction {
        Some(f) => {
            let cells = (avail / 5).clamp(10, 30);
            let name_w = avail
                .saturating_sub(cells + style::width(&right) + 8)
                .max(10);
            format!(
                "  {icon} {label} {} {} {}",
                style::pad(&style::middle(&t.file_name(), name_w), name_w),
                bar(f, cells),
                dim(right)
            )
        }
        None => {
            let name = style::middle(&t.file_name(), avail.saturating_sub(10).min(50));
            style::truncate(
                &format!("  {icon} {label} {name} {}", dim(format!("· {right}"))),
                avail + 2,
            )
        }
    }
}

/// Every download, one line each.
pub fn downloads(transfers: &[Transfer], width: usize) -> Vec<String> {
    let w = width.saturating_sub(6);
    transfers
        .iter()
        .enumerate()
        .flat_map(|(i, t)| {
            let state = match (&t.status, &t.extraction) {
                (Status::Done, Some(Extraction::Done(p))) => {
                    paint(Tone::Ok, format!("extracted → {}", home_path(p)))
                }
                (Status::Done, Some(Extraction::Failed(e))) => {
                    paint(Tone::Error, format!("unpacking failed: {e}"))
                }
                (Status::Done, Some(Extraction::Running(f))) => {
                    paint(Tone::Info, format!("unpacking {:.0}%", f * 100.0))
                }
                (Status::Done, Some(Extraction::WaitingForParts)) => {
                    dim("waiting for its other parts")
                }
                (Status::Done, _) => paint(
                    Tone::Ok,
                    t.path
                        .as_deref()
                        .map_or_else(|| "done".into(), |p| format!("→ {}", home_path(p))),
                ),
                (Status::Failed(e), _) => paint(Tone::Error, e),
                (Status::Downloading, _) => paint(
                    Tone::Accent,
                    format!(
                        "{:.0}% · {}/s · {}",
                        t.fraction() * 100.0,
                        format_size(t.rate as u64),
                        format_eta(t.size.saturating_sub(t.received), t.rate)
                    ),
                ),
                _ => dim(doing(t)),
            };
            let mark = match &t.status {
                Status::Done => paint(Tone::Ok, "✓"),
                Status::Failed(_) => paint(Tone::Error, "✗"),
                Status::Cancelled => dim("–"),
                Status::Downloading => paint(Tone::Accent, "↓"),
                _ => paint(Tone::Accent, "◌"),
            };
            let name_w = (w / 2).max(16);
            let line = format!(
                "{} {} {} {} {}",
                dim(style::pad_left(&format!("d{}", i + 1), 4)),
                mark,
                style::pad(&style::middle(&t.file_name(), name_w), name_w),
                paint(Tone::Info, style::pad_left(&format_size(t.size), 10)),
                state
            );
            let mut lines = vec![style::truncate(&line, w)];
            if t.sources.len() > 1 && !t.status.is_finished() {
                lines.push(dim(format!(
                    "            from {} on {} (source {} of {})",
                    t.hit.bot,
                    t.hit.network,
                    t.source + 1,
                    t.sources.len()
                )));
            }
            lines
        })
        .chain(std::iter::once(dim(
            "/cancel d1 · /retry d1 · /log d1 · /open d1 · /prune",
        )))
        .collect()
}

/// What to say when a download's status changed, if anything.
pub fn status_change(
    t: &Transfer,
    before: &Status,
    took: Duration,
    from: u64,
) -> Option<(Tone, String, Vec<String>)> {
    let name = bold(Tone::Strong, t.file_name());
    match &t.status {
        Status::Queued(m) if !matches!(before, Status::Queued(_)) => Some((
            Tone::Dim,
            format!("{name} {}", dim(format!("· queued by {}", t.hit.bot))),
            vec![dim(m)],
        )),
        Status::Downloading if *before != Status::Downloading => Some((
            Tone::Accent,
            format!("{name} {}", dim("· receiving")),
            vec![format!(
                "{} {} {} {}",
                paint(Tone::Info, format_size(t.size)),
                dim("from"),
                paint(Tone::Info, &t.hit.bot),
                dim(format!("on {}", t.hit.network))
            )],
        )),
        Status::Done => {
            let secs = took.as_secs_f64().max(1.0);
            let mut body = vec![dim(format!(
                "{} in {} · {}/s on average",
                format_size(t.size),
                format_eta(secs.round() as u64, 1.0),
                // only what came in this time: a resume had the rest
                format_size((t.size.saturating_sub(from) as f64 / secs) as u64)
            ))];
            if let Some(p) = &t.path {
                body.push(paint(Tone::Info, home_path(p)));
            }
            Some((Tone::Ok, format!("Downloaded {name}"), body))
        }
        Status::Failed(e) => Some((
            Tone::Error,
            format!("{name} {}", paint(Tone::Error, "failed")),
            vec![
                paint(Tone::Error, e),
                dim("/retry, or /log for what happened"),
            ],
        )),
        Status::Cancelled => Some((
            Tone::Dim,
            format!("{name} {}", dim("· cancelled")),
            Vec::new(),
        )),
        _ => None,
    }
}

/// What to say when unpacking a download moved on, if anything.
pub fn extraction_change(t: &Transfer) -> Option<(Tone, String, Vec<String>)> {
    let name = bold(Tone::Strong, t.file_name());
    match t.extraction.as_ref()? {
        Extraction::Done(p) => Some((
            Tone::Ok,
            format!("Extracted {name}"),
            vec![paint(Tone::Info, home_path(p))],
        )),
        Extraction::Failed(e) => Some((
            Tone::Error,
            format!("{name} {}", paint(Tone::Error, "could not be unpacked")),
            vec![paint(Tone::Error, e)],
        )),
        Extraction::WaitingForParts => Some((
            Tone::Dim,
            format!("{name} {}", dim("· waiting for its other parts to unpack")),
            Vec::new(),
        )),
        Extraction::Cancelled => Some((
            Tone::Dim,
            format!("{name} {}", dim("· unpacking cancelled")),
            Vec::new(),
        )),
        Extraction::Queued | Extraction::Running(_) => None,
    }
}

pub fn settings(s: &Settings) -> Vec<String> {
    let on = |b: bool| if b { paint(Tone::Ok, "on") } else { dim("off") };
    let row = |k: &str, v: String| format!("{} {v}", dim(style::pad(k, 18)));
    let mut lines = vec![
        row("dir", paint(Tone::Info, home_path(&s.download_dir))),
        row("nick", s.nick.clone()),
        row("extract", on(s.extract)),
        row("delete-archives", on(s.delete_archives)),
        row("nested", on(s.extract_nested)),
        row("upnp", on(s.upnp)),
        row(
            "port",
            if s.passive_port == 0 {
                dim("any")
            } else {
                s.passive_port.to_string()
            },
        ),
    ];
    if s.accounts.is_empty() {
        lines.push(row("accounts", dim("none")));
    }
    for (network, account) in &s.accounts {
        lines.push(row(
            "account",
            format!("{} {}", account.nick, dim(format!("on {network}"))),
        ));
    }
    lines.push(dim(
        "/set <key> <value> changes one; the window shares them.",
    ));
    lines
}
