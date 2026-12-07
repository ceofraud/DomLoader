//! The console mode, `DomLoader --console`: the same searches and
//! downloads as the window, from a terminal. It is drawn like a chat-style
//! CLI: what happened scrolls by as it happens, and a prompt box at the
//! bottom takes words to search for or `/commands`, with a menu of them as
//! one types, a spinner while the engines answer and a live progress bar
//! for every download.
//!
//! When input or output is not a terminal (a pipe, a script) the same
//! commands are read line by line, each search waited for before the next
//! line, and it exits once the downloads are done:
//!
//! ```text
//! printf 'ubuntu 24.04 iso\n/get 1\n' | DomLoader --console
//! ```

mod commands;
mod input;
mod picker;
pub(crate) mod store;
mod style;
mod term;
mod view;

use std::collections::HashMap;
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::engine::{AccountUpdate, Engine, Event, Extraction, Status};
use crate::search::{self, File, Hit, Source};
use crate::ui::{Kind, Settings, SortBy};
use input::Editor;
use picker::Picker;
use style::{bold, dim, paint, Tone};
use term::Term;

/// How often the live region is redrawn while nothing is typed.
const TICK: Duration = Duration::from_millis(80);
/// How long a hint under the prompt ("Press Ctrl-C again to exit") stays.
const HINT: Duration = Duration::from_millis(1500);

/// The spinner's frames, back and forth.
const SPINNER: [&str; 10] = ["·", "✢", "✳", "∗", "✻", "✽", "✻", "∗", "✳", "✢"];

/// What the spinner says while the engines are asked.
const VERBS: [&str; 12] = [
    "Rummaging",
    "Scouring the channels",
    "Asking around",
    "Sifting packs",
    "Combing the bots",
    "Trawling",
    "Foraging",
    "Snooping",
    "Hunting",
    "Digging",
    "Prospecting",
    "Pinging bots",
];

/// The prompt box's placeholder, one picked per run.
const TRY: [&str; 5] = [
    "Try \"ubuntu 24.04\"",
    "Try \"debian netinst\"",
    "Try \"big buck bunny\"",
    "Type /help for commands",
    "Try \"archlinux iso\"",
];

/// Start the console; the process's exit code once it is left.
pub fn run(initial: Option<String>, notice: Option<String>) -> i32 {
    let live = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    style::init(std::io::stdout().is_terminal());
    let term = match Term::new(live) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("DomLoader: can't use this terminal: {e}");
            return 1;
        }
    };
    let mut console = Console::new(term);
    if let Some(notice) = notice {
        console.say(vec![
            paint(Tone::Warn, format!("⚠ {notice}")),
            String::new(),
        ]);
    }
    if live {
        console.welcome();
        if let Some(q) = initial {
            console.echo(&q);
            console.submit(&q);
        }
        console.interactive()
    } else {
        if let Some(q) = initial {
            console.echo(&q);
            console.submit(&q);
        }
        console.scripted()
    }
}

/// What the prompt area shows.
enum Mode {
    Prompt,
    Picker(Picker),
}

/// A transfer's state as last reported, to tell what changed.
#[derive(Clone, PartialEq)]
struct Seen {
    status: Status,
    /// The extraction, with its progress left out.
    extraction: Option<Extraction>,
    since: Instant,
    /// What it had when it started receiving: a resume starts part way.
    from: u64,
}

pub struct Console {
    engine: Engine,
    settings: Settings,
    term: Term,
    editor: Editor,
    mode: Mode,

    /// The search: its generation (results of older ones are dropped),
    /// query, what came back and from which engines.
    generation: u64,
    query: Option<String>,
    hits: Vec<Hit>,
    files: Vec<File>,
    pending: Vec<Source>,
    answered: Vec<(Source, Result<usize, String>)>,
    started: Instant,
    verb: &'static str,

    /// How the results are narrowed and ordered, and which of `files`
    /// that leaves, in order: what the result numbers count.
    filter: String,
    kind: Option<Kind>,
    sort: SortBy,
    ascending: bool,
    shown: Vec<usize>,
    /// How many of `shown` have been listed, for /more.
    listed: usize,

    seen: HashMap<u64, Seen>,
    /// A line under the prompt for a moment, and since when.
    hint: Option<(String, Instant)>,
    /// When Ctrl+C was last pressed on an empty prompt.
    ctrl_c: Option<Instant>,
    /// When Esc was last pressed with text in the prompt.
    escape: Option<Instant>,
    /// The keyboard shortcuts under the prompt (`?`).
    shortcuts: bool,
    /// The selected line of the command menu.
    menu: usize,
    /// /exit was asked while downloads were under way: the next one goes.
    exit_warned: bool,
    /// A download failed that the list no longer shows as failed: taken
    /// off by /prune, or cancelled here because its channel needs an
    /// account and nobody is at a terminal to give one. Counts for the
    /// exit code of a script.
    pub(super) lost_failure: bool,
    /// `/wait` in a script: until the downloads are done (None) or a
    /// moment (Some), before the next line is read.
    pub(super) waiting: Option<Option<Instant>>,
    quit: bool,
    tick: usize,
    placeholder: &'static str,
}

impl Console {
    fn new(term: Term) -> Self {
        let seed = crate::nick::random() as usize;
        Self {
            engine: Engine::new(Arc::new(|_| {})),
            settings: store::load(),
            editor: Editor::new(if term.is_live() {
                store::history_file()
            } else {
                None
            }),
            term,
            mode: Mode::Prompt,
            generation: 0,
            query: None,
            hits: Vec::new(),
            files: Vec::new(),
            pending: Vec::new(),
            answered: Vec::new(),
            started: Instant::now(),
            verb: VERBS[seed % VERBS.len()],
            filter: String::new(),
            kind: None,
            sort: SortBy::Gets,
            ascending: false,
            shown: Vec::new(),
            listed: 0,
            seen: HashMap::new(),
            hint: None,
            ctrl_c: None,
            escape: None,
            shortcuts: false,
            menu: 0,
            exit_warned: false,
            lost_failure: false,
            waiting: None,
            quit: false,
            tick: 0,
            placeholder: TRY[seed % TRY.len()],
        }
    }

    /// Print `lines` for good, above the prompt.
    fn say(&mut self, lines: Vec<String>) {
        self.term.commit(&lines);
    }

    /// A result: `⏺ head`, then `⎿ body` lines under it.
    fn report(&mut self, tone: Tone, head: impl AsRef<str>, body: Vec<String>) {
        let mut lines = vec![format!("{} {}", paint(tone, "⏺"), head.as_ref())];
        for (i, line) in body.into_iter().enumerate() {
            let lead = if i == 0 { "  ⎿  " } else { "     " };
            lines.push(format!("{}{line}", dim(lead)));
        }
        lines.push(String::new());
        self.say(lines);
    }

    fn error(&mut self, text: impl AsRef<str>) {
        self.report(Tone::Error, paint(Tone::Error, text), Vec::new());
    }

    /// The line the user entered, as it was, on a shaded bar.
    fn echo(&mut self, line: &str) {
        let (width, _) = self.term.size();
        let line = masked(line);
        let text = format!(" > {line} ");
        let bar = if self.term.is_live() {
            let pad = width.saturating_sub(style::width(&text) + 1);
            paint(Tone::Echo, format!("{text}{}", " ".repeat(pad)))
        } else {
            dim(format!(">{}", &text[2..]))
        };
        self.say(vec![bar, String::new()]);
    }

    fn set_hint(&mut self, text: impl Into<String>) {
        self.hint = Some((text.into(), Instant::now()));
    }

    /// Whether a search is still waiting on an engine.
    fn searching(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether anything is still going on: searches, downloads, unpacking.
    fn busy(&self) -> bool {
        self.searching() || self.engine.active_count() > 0
    }

    // ---- the loops -------------------------------------------------------

    fn interactive(&mut self) -> i32 {
        while !self.quit {
            self.pump();
            if self.quit {
                break;
            }
            self.render();
            match event::poll(TICK) {
                Ok(true) => {
                    // take everything that is waiting before drawing again,
                    // so a paste or fast typing doesn't redraw per key
                    while let Ok(true) = event::poll(Duration::ZERO) {
                        match event::read() {
                            Ok(e) => self.terminal_event(e),
                            Err(_) => break,
                        }
                        if self.quit {
                            break;
                        }
                    }
                }
                Ok(false) => {}
                Err(_) => break,
            }
            self.tick += 1;
        }
        self.goodbye();
        0
    }

    /// Lines from stdin, each search waited for before the next line.
    fn scripted(&mut self) -> i32 {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut last_progress = Instant::now();
        loop {
            self.pump();
            if self.quit {
                break;
            }
            if self.engine.active_count() > 0 && last_progress.elapsed() > Duration::from_secs(5) {
                last_progress = Instant::now();
                let lines = self.progress_lines(100);
                self.say(lines);
            }
            let waited = match self.waiting {
                Some(Some(until)) => Instant::now() >= until,
                Some(None) => !self.busy(),
                None => true,
            };
            if waited {
                self.waiting = None;
            }
            if self.searching() || !waited {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    if line.trim().is_empty() || line.trim_start().starts_with('#') {
                        continue;
                    }
                    self.echo(&line);
                    self.submit(&line);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    if !self.busy() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        // whichever way the script ended (its end, or /exit)
        let failed = self.lost_failure
            || self
                .engine
                .transfers
                .iter()
                .any(|t| matches!(t.status, Status::Failed(_)));
        self.goodbye();
        i32::from(failed)
    }

    fn goodbye(&mut self) {
        let active = self.engine.active_count();
        if active > 0 {
            self.say(vec![dim(format!(
                "  {active} download{} stopped; started again, it resumes where it left off.",
                if active == 1 { "" } else { "s" }
            ))]);
        }
        self.term.finish();
    }

    // ---- what the engine says ---------------------------------------------

    /// Take what the engine, searches and workers reported, and say what
    /// changed.
    fn pump(&mut self) {
        for event in self.engine.poll() {
            match event {
                Event::Search {
                    generation,
                    source,
                    result,
                } => self.search_result(generation, source, result),
                Event::Account { network, update } => self.account(&network, update),
                Event::Fallback { id } => self.fall_back(id),
                Event::Downloaded { id }
                    if self.settings.extract && crate::extract::available() =>
                {
                    self.engine.extract(
                        id,
                        self.settings.delete_archives,
                        self.settings.extract_nested,
                    );
                }
                _ => {}
            }
        }
        self.changes();
    }

    fn fall_back(&mut self, id: u64) {
        let Some(t) = self.engine.transfer(id) else {
            return;
        };
        // the engine doesn't mark it failed when another source can take
        // over: why the source failed is the last line of its log
        let reason = t.log.iter().next_back().cloned().unwrap_or_default();
        let name = t.file_name();
        let Some(next) = t.next_source().cloned() else {
            return;
        };
        let (n, of) = (t.source + 2, t.sources.len());
        let profile = self.settings.profile(&next.network);
        self.engine.fall_back(id, profile);
        self.report(
            Tone::Warn,
            format!(
                "{} {}",
                bold(Tone::Strong, &name),
                dim("— trying another source")
            ),
            vec![
                dim(reason),
                format!(
                    "{} {} on {} {}",
                    dim("now"),
                    paint(Tone::Info, &next.bot),
                    next.network,
                    dim(format!("(source {n} of {of})"))
                ),
            ],
        );
    }

    /// Say what happened to the downloads since the last look.
    fn changes(&mut self) {
        let now = Instant::now();
        let mut said = Vec::new();
        let mut alive = std::collections::HashSet::new();
        for t in &self.engine.transfers {
            alive.insert(t.id);
            let extraction = t.extraction.clone().map(|e| match e {
                Extraction::Running(_) => Extraction::Running(0.0),
                e => e,
            });
            let Some(before) = self.seen.get(&t.id).cloned() else {
                // a new attempt (a retry, the next source): said already
                self.seen.insert(
                    t.id,
                    Seen {
                        status: t.status.clone(),
                        extraction,
                        since: now,
                        from: t.received,
                    },
                );
                continue;
            };
            if before.status != t.status {
                if let Some(lines) =
                    view::status_change(t, &before.status, before.since.elapsed(), before.from)
                {
                    said.push(lines);
                }
            }
            if before.extraction != extraction {
                if let Some(lines) = view::extraction_change(t) {
                    said.push(lines);
                }
            }
            // timed from when it starts receiving, not from the request:
            // the average speed must not count time spent in a queue
            let (since, from) =
                if t.status == Status::Downloading && before.status != Status::Downloading {
                    (now, t.received)
                } else {
                    (before.since, before.from)
                };
            self.seen.insert(
                t.id,
                Seen {
                    status: t.status.clone(),
                    extraction,
                    since,
                    from,
                },
            );
        }
        self.seen.retain(|id, _| alive.contains(id));
        for (tone, head, body) in said {
            self.report(tone, head, body);
        }
    }

    fn account(&mut self, network: &str, update: AccountUpdate) {
        match update {
            AccountUpdate::Needed { channel } => {
                let saved = self.settings.accounts.get(network).cloned();
                let mut body = vec![dim(
                    "Its downloads wait until a registered nick is identified.",
                )];
                match saved {
                    Some(a) => body.push(format!(
                        "{}  {}",
                        paint(
                            Tone::Info,
                            format!("/identify {network} {} <password>", a.nick)
                        ),
                        dim("the saved one did not work; try it again or another")
                    )),
                    None => {
                        body.push(format!(
                            "{}  {}",
                            paint(Tone::Info, format!("/register {network} <email>")),
                            dim(format!(
                                "registers \"{}\" with NickServ",
                                self.settings.nick
                            ))
                        ));
                        body.push(format!(
                            "{}  {}",
                            paint(Tone::Info, format!("/identify {network} <nick> <password>")),
                            dim("uses one you have")
                        ));
                    }
                }
                self.report(
                    Tone::Warn,
                    format!(
                        "{} on {} only admits registered nicks",
                        bold(Tone::Strong, &channel),
                        network
                    ),
                    body,
                );
                if !self.term.is_live() {
                    // nobody to type the command: don't wait forever
                    self.say(vec![dim(
                        "  (no terminal to answer from: cancelling its downloads)",
                    )]);
                    let ids: Vec<u64> = self
                        .engine
                        .transfers
                        .iter()
                        .filter(|t| t.hit.network == network && !t.status.is_finished())
                        .map(|t| t.id)
                        .collect();
                    // they didn't get what was asked: the script fails
                    self.lost_failure |= !ids.is_empty();
                    for id in ids {
                        self.engine.cancel(id);
                    }
                }
            }
            AccountUpdate::Message(m) => {
                self.say(vec![format!(
                    "  {} {}",
                    paint(Tone::Info, "NickServ"),
                    dim(m)
                )]);
            }
            AccountUpdate::Registered => {
                self.report(Tone::Ok, format!("Registered on {network}"), Vec::new());
            }
            AccountUpdate::NeedsCode => self.report(
                Tone::Warn,
                format!("NickServ on {network} emailed a code"),
                vec![paint(Tone::Info, format!("/confirm {network} <code>"))],
            ),
            AccountUpdate::Identified(account) => {
                self.settings
                    .accounts
                    .insert(network.to_string(), account.clone());
                let saved = store::save(&self.settings).is_ok();
                self.report(
                    Tone::Ok,
                    format!(
                        "Identified as {} on {network}",
                        bold(Tone::Strong, &account.nick)
                    ),
                    vec![dim(if saved {
                        "Saved; the waiting downloads carry on."
                    } else {
                        "The waiting downloads carry on (could not save it)."
                    })],
                );
            }
            AccountUpdate::Failed(e) => {
                self.report(
                    Tone::Error,
                    format!("NickServ on {network}"),
                    vec![paint(Tone::Error, e)],
                );
            }
        }
    }

    // ---- searching ------------------------------------------------------------

    fn search(&mut self, query: &str) {
        let query = query.trim().to_string();
        if query.is_empty() {
            return;
        }
        self.generation += 1;
        self.hits.clear();
        self.files.clear();
        self.shown.clear();
        self.listed = 0;
        self.answered.clear();
        self.filter.clear();
        self.kind = None;
        self.pending = Source::ALL.to_vec();
        self.started = Instant::now();
        self.verb = VERBS[(crate::nick::random() as usize) % VERBS.len()];
        search::spawn(&query, self.generation, self.engine.sink());
        self.query = Some(query);
        self.mode = Mode::Prompt;
    }

    fn search_result(&mut self, generation: u64, source: Source, result: Result<Vec<Hit>, String>) {
        if generation != self.generation {
            return;
        }
        self.pending.retain(|s| *s != source);
        match result {
            Ok(hits) => {
                self.answered.push((source, Ok(hits.len())));
                search::merge(&mut self.hits, hits);
                self.files = search::group(&self.hits);
            }
            Err(e) => self.answered.push((source, Err(e))),
        }
        if self.pending.is_empty() {
            self.refresh();
            self.listed = 0;
            self.results_report(false);
        }
    }

    /// Esc while searching: stop waiting, show what came.
    fn interrupt(&mut self) {
        self.generation += 1;
        let missing: Vec<&str> = self.pending.drain(..).map(Source::label).collect();
        self.refresh();
        self.listed = 0;
        self.say(vec![
            format!(
                "{}{}",
                dim("  ⎿  "),
                paint(
                    Tone::Error,
                    format!("Interrupted · not waiting for {}", missing.join(", "))
                )
            ),
            String::new(),
        ]);
        if !self.files.is_empty() {
            self.results_report(false);
        }
    }

    /// Sort and narrow the results again.
    fn refresh(&mut self) {
        crate::ui::sort_files(&mut self.files, self.sort, self.ascending);
        let terms: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        self.shown = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.matches(&terms))
            .filter(|(_, f)| {
                self.kind
                    .is_none_or(|k| crate::ui::file_kind(f.name()) == k)
            })
            .map(|(i, _)| i)
            .collect();
    }

    /// The `n`th result as listed (from 1).
    fn result(&self, n: usize) -> Option<&File> {
        let i = *self.shown.get(n.checked_sub(1)?)?;
        self.files.get(i)
    }

    /// Download a result from the source most likely to send it, as the
    /// window does; the message for it.
    fn download(&mut self, file: &File) -> (Tone, String, Vec<String>) {
        let busy = self
            .engine
            .transfers
            .iter()
            .any(|t| !t.status.is_finished() && t.is_of(file));
        if busy {
            return (
                Tone::Dim,
                format!("{} {}", file.name(), dim("is on its way already")),
                Vec::new(),
            );
        }
        let engine = &self.engine;
        let accounts = &self.settings.accounts;
        let ranked = file.ranked(|n| engine.is_connected(n) || accounts.contains_key(n));
        let first = ranked[0].clone();
        let more = ranked.len() - 1;
        let profile = self.settings.profile(&first.network);
        let id = self.engine.download_any(ranked, profile);
        self.seen.insert(
            id,
            Seen {
                status: Status::Connecting,
                extraction: None,
                since: Instant::now(),
                from: 0,
            },
        );
        let mut from = format!(
            "{} {} {} {} {}",
            dim("from"),
            paint(Tone::Info, &first.bot),
            dim("on"),
            first.network,
            dim(format!("({} · pack #{})", first.channel, first.pack)),
        );
        if more > 0 {
            from.push_str(&dim(format!(
                " · {more} more source{} to fall back on",
                if more == 1 { "" } else { "s" }
            )));
        }
        let d = self.engine.transfers.len();
        (
            Tone::Accent,
            format!(
                "{} {} {}",
                bold(Tone::Strong, file.name()),
                paint(Tone::Info, crate::format::format_size(file.size())),
                dim(format!("· download d{d}"))
            ),
            vec![from],
        )
    }

    // ---- the keyboard --------------------------------------------------------

    fn terminal_event(&mut self, event: TermEvent) {
        match event {
            TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                if matches!(self.mode, Mode::Picker(_)) {
                    self.picker_key(key);
                } else {
                    self.key(key);
                }
            }
            TermEvent::Paste(text) => {
                if let Mode::Picker(p) = &mut self.mode {
                    p.type_text(&text);
                } else {
                    self.editor.paste(&text);
                }
            }
            TermEvent::Resize(..) => self.term.resized(),
            _ => {}
        }
    }

    fn key(&mut self, key: KeyEvent) {
        // AltGr arrives as Ctrl+Alt on Windows: what it types (`@`, `\`,
        // `{` on many layouts) is a character, not a shortcut
        let altgr = key
            .modifiers
            .contains(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL) && !altgr;
        let alt = key.modifiers.contains(KeyModifiers::ALT) && !altgr;
        let menu = self.menu_items();
        if !matches!(key.code, KeyCode::Char('c') if ctrl) {
            self.ctrl_c = None;
        }
        if key.code != KeyCode::Esc {
            self.escape = None;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => self.ctrl_c(),
            KeyCode::Char('d') if ctrl => {
                if self.editor.is_empty() {
                    self.exit();
                } else {
                    self.editor.delete();
                }
            }
            KeyCode::Char('l') if ctrl => self.term.clear_screen(),
            KeyCode::Char('a') if ctrl => self.editor.home(),
            KeyCode::Char('e') if ctrl => self.editor.end(),
            KeyCode::Char('w') if ctrl => self.editor.delete_word(),
            KeyCode::Char('u') if ctrl => self.editor.kill_to_start(),
            KeyCode::Char('k') if ctrl => self.editor.kill_to_end(),
            KeyCode::Char('b') if alt => self.editor.word_left(),
            KeyCode::Char('f') if alt => self.editor.word_right(),
            KeyCode::Char('j') if ctrl => self.run_line("/downloads"),
            KeyCode::Char('?') if self.editor.is_empty() => self.shortcuts = !self.shortcuts,
            KeyCode::Char(c) if !ctrl => {
                self.shortcuts = false;
                self.editor.insert(c);
                self.menu = 0;
            }
            KeyCode::Backspace if alt || ctrl => self.editor.delete_word(),
            KeyCode::Backspace => {
                self.editor.backspace();
                self.menu = 0;
            }
            KeyCode::Delete => self.editor.delete(),
            KeyCode::Left if alt || ctrl => self.editor.word_left(),
            KeyCode::Right if alt || ctrl => self.editor.word_right(),
            KeyCode::Left => self.editor.left(),
            KeyCode::Right => self.editor.right(),
            KeyCode::Home => self.editor.home(),
            KeyCode::End => self.editor.end(),
            // not while going through the history: an entry like
            // `/downloads` opens the menu, which must not stop ↑ ↓ there
            KeyCode::Up if !menu.is_empty() && !self.editor.is_browsing() => {
                self.menu = (self.menu + menu.len() - 1) % menu.len();
            }
            KeyCode::Down if !menu.is_empty() && !self.editor.is_browsing() => {
                self.menu = (self.menu + 1) % menu.len();
            }
            KeyCode::Up => {
                self.editor.history_prev();
            }
            KeyCode::Down => {
                self.editor.history_next();
            }
            KeyCode::Tab if !menu.is_empty() => {
                let cmd = menu[self.menu.min(menu.len() - 1)];
                self.editor.set(&format!("/{} ", cmd.name));
                self.menu = 0;
            }
            KeyCode::Enter => {
                // a command picked in the menu: complete it, or run it if
                // it takes nothing
                if !menu.is_empty() {
                    let cmd = menu[self.menu.min(menu.len() - 1)];
                    let typed = self.editor.text();
                    if typed.trim() != format!("/{}", cmd.name) && !cmd.args.is_empty() {
                        self.editor.set(&format!("/{} ", cmd.name));
                        self.menu = 0;
                        return;
                    }
                    self.editor.set(&format!("/{}", cmd.name));
                }
                let line = self.editor.take();
                self.menu = 0;
                if !line.trim().is_empty() {
                    self.echo(&line);
                    self.submit(&line);
                }
            }
            KeyCode::Esc => self.escape(),
            _ => {}
        }
    }

    fn ctrl_c(&mut self) {
        if !self.editor.is_empty() {
            self.editor.clear();
            return;
        }
        if self.ctrl_c.is_some_and(|t| t.elapsed() < HINT) {
            self.quit = true;
            return;
        }
        self.ctrl_c = Some(Instant::now());
        self.set_hint("Press Ctrl-C again to exit");
    }

    /// Esc: stop a search, else close the help, else clear the prompt on
    /// a second press.
    fn escape(&mut self) {
        if self.searching() {
            self.interrupt();
        } else if self.shortcuts {
            self.shortcuts = false;
        } else if !self.menu_items().is_empty() {
            self.editor.clear();
        } else if !self.editor.is_empty() {
            if self.escape.is_some_and(|t| t.elapsed() < HINT) {
                self.editor.clear();
                self.escape = None;
            } else {
                self.escape = Some(Instant::now());
                self.set_hint("Esc again to clear");
            }
        }
    }

    fn exit(&mut self) {
        let active = self.engine.active_count();
        if active > 0 && !self.exit_warned && self.term.is_live() {
            self.exit_warned = true;
            self.report(
                Tone::Warn,
                format!(
                    "{active} download{} still under way",
                    if active == 1 { " is" } else { "s are" }
                ),
                vec![dim(
                    "/exit again to stop them and quit; they resume next time.",
                )],
            );
            return;
        }
        self.quit = true;
    }

    /// A line entered: words to search for, or a command.
    fn submit(&mut self, line: &str) {
        self.shortcuts = false;
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if line != "/exit" && line != "/quit" {
            self.exit_warned = false;
        }
        if line.starts_with('/') {
            self.command(line);
        } else if line == "?" {
            self.command("/help");
        } else {
            self.search(line);
        }
    }

    /// Run `line` as if it had been typed.
    fn run_line(&mut self, line: &str) {
        self.echo(line);
        self.submit(line);
    }

    // ---- drawing --------------------------------------------------------------

    fn render(&mut self) {
        let (width, _) = self.term.size();
        if self.hint.as_ref().is_some_and(|(_, t)| t.elapsed() > HINT) {
            self.hint = None;
        }
        let mut lines = Vec::new();
        let spin = SPINNER[(self.tick / 2) % SPINNER.len()];
        if self.searching() {
            let secs = self.started.elapsed().as_secs();
            let got: usize = self
                .answered
                .iter()
                .filter_map(|(_, r)| r.as_ref().ok())
                .sum();
            let mut status = format!("{secs}s");
            if got > 0 {
                status.push_str(&format!(" · {got} packs"));
            }
            status.push_str(" · esc to interrupt");
            lines.push(format!(
                "{} {} {}",
                paint(Tone::Accent, spin),
                paint(Tone::Accent, format!("{}…", self.verb)),
                dim(format!("({status})"))
            ));
            let engines: Vec<String> = Source::ALL
                .iter()
                .map(|s| match self.answered.iter().find(|(a, _)| a == s) {
                    Some((_, Ok(n))) => format!(
                        "{} {}",
                        paint(Tone::Ok, "✓"),
                        dim(format!("{} {n}", s.label()))
                    ),
                    Some((_, Err(_))) => format!("{} {}", paint(Tone::Error, "✗"), dim(s.label())),
                    None => dim(format!("◌ {}", s.label())),
                })
                .collect();
            lines.push(format!("{}{}", dim("  ⎿  "), engines.join(&dim("  "))));
        }
        let progress = self.progress_lines(width);
        if !progress.is_empty() {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.extend(progress);
        }
        lines.push(String::new());
        let (mut body, cursor) = match &self.mode {
            Mode::Picker(p) => (p.render(self, width), None),
            Mode::Prompt => {
                let (b, c) = self.prompt_box(width);
                (b, Some(c))
            }
        };
        let top = lines.len();
        lines.append(&mut body);
        if matches!(self.mode, Mode::Prompt) {
            lines.extend(self.under_prompt(width));
        }
        self.term.draw(&lines, cursor.map(|(r, c)| (top + r, c)));
    }

    /// The prompt box, and where its cursor is in it.
    fn prompt_box(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let inner = width.saturating_sub(5);
        let edge = |l: &str, r: &str| dim(format!("{l}{}{r}", "─".repeat(inner + 2)));
        let room = inner.saturating_sub(2);
        let (text, cursor) = if self.editor.is_empty() {
            let placeholder = style::truncate(self.placeholder, room.saturating_sub(1));
            (
                format!(
                    "{}{}",
                    style::inverse(&placeholder[..1]),
                    dim(&placeholder[1..])
                ),
                0,
            )
        } else {
            self.editor.view(room)
        };
        let shown = style::width(&text);
        let line = format!(
            "{} {} {}{} {}",
            dim("│"),
            bold(Tone::Strong, ">"),
            text,
            " ".repeat(room.saturating_sub(shown)),
            dim("│")
        );
        (vec![edge("╭", "╮"), line, edge("╰", "╯")], (1, 4 + cursor))
    }

    /// Under the prompt: the command menu while typing a command, the
    /// shortcuts after `?`, else a hint or the status line.
    fn under_prompt(&self, width: usize) -> Vec<String> {
        let menu = self.menu_items();
        if !menu.is_empty() {
            let name_w = menu.iter().map(|c| c.usage().len()).max().unwrap_or(0) + 3;
            let selected = self.menu.min(menu.len() - 1);
            return menu
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let usage = style::pad(&c.usage(), name_w);
                    if i == selected {
                        format!(
                            "  {}{}",
                            paint(Tone::Accent, usage),
                            paint(Tone::Accent, c.about)
                        )
                    } else {
                        format!("  {usage}{}", dim(c.about))
                    }
                })
                .collect();
        }
        if self.shortcuts {
            return view::shortcuts(width);
        }
        let left = match &self.hint {
            Some((h, _)) => paint(Tone::Warn, format!("  {h}")),
            None => dim("  ? for shortcuts"),
        };
        let mut right = Vec::new();
        let active = self.engine.active_count();
        if active > 0 {
            right.push(paint(Tone::Accent, format!("↓ {active} active")));
        }
        if let Some(q) = &self.query {
            if !self.files.is_empty() {
                let mut r = format!("{} results for \"{q}\"", self.shown.len());
                if !self.filter.is_empty() || self.kind.is_some() {
                    r.push_str(" (narrowed)");
                }
                right.push(dim(r));
            }
        }
        right.push(dim(view::home_path(&self.settings.download_dir)));
        let right = right.join(&dim(" · "));
        let gap = width.saturating_sub(style::width(&left) + style::width(&right) + 2);
        vec![format!("{left}{}{right}", " ".repeat(gap.max(1)))]
    }

    /// A line per download under way, with a progress bar.
    fn progress_lines(&self, width: usize) -> Vec<String> {
        let spin = SPINNER[(self.tick / 2) % SPINNER.len()];
        let active: Vec<(usize, &crate::engine::Transfer)> = self
            .engine
            .transfers
            .iter()
            .enumerate()
            .filter(|(_, t)| t.is_active())
            .collect();
        const MAX: usize = 6;
        let mut lines: Vec<String> = active
            .iter()
            .take(MAX)
            .map(|(i, t)| view::progress_line(*i + 1, t, width, spin, self.term.is_live()))
            .collect();
        if active.len() > MAX {
            lines.push(dim(format!(
                "  … and {} more · /downloads",
                active.len() - MAX
            )));
        }
        lines
    }

    fn welcome(&mut self) {
        let (width, _) = self.term.size();
        let lines = view::welcome(&self.settings, width);
        self.say(lines);
    }
}

/// `line` as it may be echoed: the password of an `/identify` (its last
/// word, after the network) starred out, as it is kept out of the history.
fn masked(line: &str) -> std::borrow::Cow<'_, str> {
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.as_slice() {
        [cmd, _network, .., password]
            if cmd.eq_ignore_ascii_case("/identify") && words.len() >= 3 =>
        {
            let keep = line.trim_end().len() - password.len();
            format!("{}{}", &line[..keep], "*".repeat(8)).into()
        }
        _ => line.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::masked;

    #[test]
    fn identify_passwords_are_not_echoed() {
        assert_eq!(
            masked("/identify rizon nick hunter2"),
            "/identify rizon nick ********"
        );
        assert_eq!(
            masked("/identify rizon hunter2"),
            "/identify rizon ********"
        );
        assert_eq!(masked("/identify rizon"), "/identify rizon");
        assert_eq!(masked("ubuntu iso"), "ubuntu iso");
    }
}
