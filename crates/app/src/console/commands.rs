//! The `/commands`: what the menu under the prompt offers, and what each
//! one does.

use std::path::PathBuf;

use super::picker::Picker;
use super::style::{self, bold, dim, paint, Tone};
use super::{store, view, Console, Mode};
use crate::engine::Status;
use crate::irc::Account;
use crate::ui::{Kind, SortBy};

pub struct Command {
    pub name: &'static str,
    pub args: &'static str,
    pub about: &'static str,
    /// Other names it answers to, not shown in the menu.
    pub aliases: &'static [&'static str],
}

impl Command {
    pub fn usage(&self) -> String {
        if self.args.is_empty() {
            format!("/{}", self.name)
        } else {
            format!("/{} {}", self.name, self.args)
        }
    }
}

const fn cmd(
    name: &'static str,
    args: &'static str,
    about: &'static str,
    aliases: &'static [&'static str],
) -> Command {
    Command {
        name,
        args,
        about,
        aliases,
    }
}

pub const COMMANDS: &[Command] = &[
    cmd(
        "search",
        "<words>",
        "Search every engine (or just type the words)",
        &["s"],
    ),
    cmd(
        "get",
        "<n…>",
        "Download results by number: 1 3 5-7",
        &["g", "download"],
    ),
    cmd(
        "pick",
        "",
        "Choose results to download with the arrow keys",
        &["browse", "p"],
    ),
    cmd(
        "results",
        "",
        "List the results again, from the top",
        &["r", "ls"],
    ),
    cmd("more", "", "List the next page of results", &["m", "next"]),
    cmd(
        "info",
        "<n>",
        "Show the bots and networks that have a result",
        &["i", "sources"],
    ),
    cmd(
        "filter",
        "[words]",
        "Narrow the results to names with these words",
        &["f", "refine"],
    ),
    cmd(
        "kind",
        "<kind|all>",
        "Only video, audio, archive, disc, book, program…",
        &["k"],
    ),
    cmd(
        "sort",
        "<gets|size|age|name> [asc|desc]",
        "Order the results",
        &[],
    ),
    cmd("downloads", "", "List the downloads (Ctrl+J)", &["dl", "d"]),
    cmd(
        "cancel",
        "<d…|all>",
        "Stop downloads (or their unpacking)",
        &["stop"],
    ),
    cmd(
        "retry",
        "<d>",
        "Start a finished or failed download over",
        &[],
    ),
    cmd("extract", "<d>", "Unpack a downloaded archive", &["unpack"]),
    cmd(
        "log",
        "<d>",
        "What happened to a download, line by line",
        &[],
    ),
    cmd(
        "open",
        "[d]",
        "Show a download, or the download folder, in the file manager",
        &["reveal"],
    ),
    cmd(
        "prune",
        "",
        "Take finished downloads off the list",
        &["tidy"],
    ),
    cmd(
        "settings",
        "",
        "Show the settings (shared with the window)",
        &["config"],
    ),
    cmd(
        "set",
        "<key> <value>",
        "Change a setting: dir, nick, extract, …",
        &[],
    ),
    cmd(
        "register",
        "<network> <email>",
        "Register your nick with a network's NickServ",
        &[],
    ),
    cmd(
        "identify",
        "<network> <nick> <password>",
        "Use a registered nick on a network",
        &[],
    ),
    cmd(
        "confirm",
        "<network> <code>",
        "The code NickServ emailed",
        &[],
    ),
    cmd(
        "wait",
        "[seconds]",
        "In a script: wait for the downloads, or a while",
        &[],
    ),
    cmd("clear", "", "Clear the screen (Ctrl+L)", &["cls"]),
    cmd("help", "", "What there is to type", &["h", "?"]),
    cmd("exit", "", "Quit", &["quit", "q"]),
];

fn find(name: &str) -> Option<&'static Command> {
    let name = name.to_ascii_lowercase();
    COMMANDS
        .iter()
        .find(|c| c.name == name || c.aliases.contains(&name.as_str()))
}

/// Download numbers as typed: `d2`, `#2` or `2`.
fn download_number(arg: &str) -> Option<usize> {
    arg.trim_start_matches(['d', 'D', '#']).parse().ok()
}

/// `1 3 5-7` / `1,2` → 1, 3, 5, 6, 7.
pub fn numbers(args: &[&str]) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for part in args
        .iter()
        .flat_map(|a| a.split(','))
        .filter(|p| !p.is_empty())
    {
        let part = part.trim_start_matches('#');
        let bad = || format!("\"{part}\" is not a number or a range like 3-5");
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b): (usize, usize) =
                    (a.parse().map_err(|_| bad())?, b.parse().map_err(|_| bad())?);
                if a == 0 || b < a || b - a > 200 {
                    return Err(bad());
                }
                out.extend(a..=b);
            }
            None => out.push(part.parse().map_err(|_| bad())?),
        }
    }
    out.dedup();
    Ok(out)
}

fn on_off(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "on" | "yes" | "true" | "1" => Some(true),
        "off" | "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

impl Console {
    /// The commands the menu offers for what is typed.
    pub(super) fn menu_items(&self) -> Vec<&'static Command> {
        if !matches!(self.mode, Mode::Prompt) {
            return Vec::new();
        }
        let text = self.editor.text();
        let Some(typed) = text.strip_prefix('/') else {
            return Vec::new();
        };
        if typed.contains(char::is_whitespace) {
            return Vec::new();
        }
        let typed = typed.to_ascii_lowercase();
        let mut items: Vec<&Command> = COMMANDS
            .iter()
            .filter(|c| c.name.starts_with(&typed))
            .collect();
        if items.is_empty() {
            // a word inside the name or what it does
            items = COMMANDS
                .iter()
                .filter(|c| c.name.contains(&typed) || c.about.to_lowercase().contains(&typed))
                .collect();
        }
        // a command typed in full, or by an alias, comes first: Enter runs
        // `/set` itself rather than `/settings`, `/download` is `/get`
        if let Some(exact) = find(&typed) {
            items.retain(|c| c.name != exact.name);
            items.insert(0, exact);
        }
        items.truncate(8);
        items
    }

    pub(super) fn command(&mut self, line: &str) {
        let mut words = line[1..].split_whitespace();
        let name = words.next().unwrap_or("");
        let args: Vec<&str> = words.collect();
        let rest = line[1..].trim_start()[name.len()..].trim();
        let Some(cmd) = find(name) else {
            // the first two characters, not bytes: `/aé` must not panic
            let start: String = name.to_ascii_lowercase().chars().take(2).collect();
            let close: Vec<String> = COMMANDS
                .iter()
                .filter(|c| c.name.starts_with(start.as_str()))
                .map(|c| format!("/{}", c.name))
                .collect();
            let mut body = Vec::new();
            if !close.is_empty() {
                body.push(dim(format!("Did you mean {}?", close.join(", "))));
            }
            body.push(dim("/help lists them all."));
            self.report(
                Tone::Error,
                paint(Tone::Error, format!("No command /{name}")),
                body,
            );
            return;
        };
        match cmd.name {
            "search" => {
                if rest.is_empty() {
                    self.error("What to search for? /search <words>");
                } else {
                    self.search(rest);
                }
            }
            "get" => self.get(&args),
            "pick" => self.pick(),
            "results" => {
                self.listed = 0;
                self.results_report(true);
            }
            "more" => self.results_report(true),
            "info" => self.info(&args),
            "filter" => {
                self.filter = rest.to_string();
                self.narrowed();
            }
            "kind" => self.kind_cmd(rest),
            "sort" => self.sort_cmd(&args),
            "downloads" => self.downloads(),
            "cancel" => self.cancel(&args),
            "retry" => self.with_download(&args, "retry", Self::retry),
            "extract" => self.with_download(&args, "extract", Self::extract),
            "log" => self.with_download(&args, "log", Self::log),
            "open" => self.open(&args),
            "prune" => {
                let before = self.engine.transfers.len();
                // a failure taken off the list still fails the script
                self.lost_failure |= self
                    .engine
                    .transfers
                    .iter()
                    .any(|t| !t.is_active() && matches!(t.status, Status::Failed(_)));
                self.engine.clear_finished();
                let gone = before - self.engine.transfers.len();
                self.report(
                    Tone::Ok,
                    format!("Took {gone} finished download{} off the list", plural(gone)),
                    Vec::new(),
                );
            }
            "settings" => {
                let lines = view::settings(&self.settings);
                self.report(Tone::Accent, bold(Tone::Strong, "Settings"), lines);
            }
            "set" => self.set(&args, rest),
            "register" => self.register(&args),
            "identify" => self.identify(&args),
            "confirm" => self.confirm(&args),
            "clear" => self.term.clear_screen(),
            "help" => {
                let lines = view::help();
                self.say(lines);
            }
            "wait" => self.wait(&args),
            "exit" => self.exit(),
            _ => unreachable!("every command is handled"),
        }
    }

    fn wait(&mut self, args: &[&str]) {
        if self.term.is_live() {
            self.report(
                Tone::Dim,
                "/wait is for scripts",
                vec![dim("Here the downloads carry on while you type.")],
            );
            return;
        }
        match args.first().map(|a| a.parse::<f64>()) {
            None => self.waiting = Some(None),
            Some(Ok(secs)) if (0.0..1e7).contains(&secs) => {
                self.waiting = Some(Some(
                    std::time::Instant::now() + std::time::Duration::from_secs_f64(secs),
                ));
            }
            Some(_) => self.error("/wait, or /wait <seconds>"),
        }
    }

    fn need_results(&mut self) -> bool {
        if self.query.is_none() {
            self.error("Search for something first: type a few words and press Enter");
            return false;
        }
        if self.searching() {
            self.error("Still searching: wait for it, or Esc to stop");
            return false;
        }
        if self.shown.is_empty() {
            self.error("No results to pick from");
            return false;
        }
        true
    }

    fn get(&mut self, args: &[&str]) {
        if !self.need_results() {
            return;
        }
        let picked = match numbers(args) {
            Ok(n) if n.is_empty() => {
                self.error("Which ones? /get 1 or /get 2 4-6");
                return;
            }
            Ok(n) => n,
            Err(e) => {
                self.error(e);
                return;
            }
        };
        let mut files = Vec::new();
        for n in picked {
            match self.result(n) {
                Some(f) => files.push(f.clone()),
                None => {
                    let len = self.shown.len();
                    self.error(format!("There is no result {n} (1–{len})"));
                    return;
                }
            }
        }
        for file in files {
            let (tone, head, body) = self.download(&file);
            self.report(tone, head, body);
        }
    }

    fn pick(&mut self) {
        if self.need_results() {
            self.mode = Mode::Picker(Picker::default());
        }
    }

    fn info(&mut self, args: &[&str]) {
        if !self.need_results() {
            return;
        }
        let Some(n) = args
            .first()
            .and_then(|a| a.trim_start_matches('#').parse::<usize>().ok())
        else {
            self.error("Which result? /info 3");
            return;
        };
        let Some(file) = self.result(n).cloned() else {
            self.error(format!("There is no result {n}"));
            return;
        };
        let (width, _) = self.term.size();
        let lines = view::sources(&file, width);
        self.report(
            Tone::Accent,
            format!(
                "{} {}",
                bold(Tone::Strong, file.name()),
                paint(Tone::Info, file.size_text())
            ),
            lines,
        );
    }

    fn narrowed(&mut self) {
        if self.query.is_none() {
            self.error("Search for something first");
            return;
        }
        self.refresh();
        self.listed = 0;
        self.results_report(true);
    }

    fn kind_cmd(&mut self, rest: &str) {
        let rest = rest.to_ascii_lowercase();
        if rest.is_empty() || rest == "all" || rest == "any" {
            self.kind = None;
        } else {
            match Kind::ALL
                .iter()
                .find(|k| k.label().to_ascii_lowercase().starts_with(&rest))
            {
                Some(k) => self.kind = Some(*k),
                None => {
                    let all: Vec<String> =
                        Kind::ALL.iter().map(|k| k.label().to_lowercase()).collect();
                    self.error(format!("No kind \"{rest}\": {} or all", all.join(", ")));
                    return;
                }
            }
        }
        self.narrowed();
    }

    fn sort_cmd(&mut self, args: &[&str]) {
        let key = match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
            Some("gets" | "downloads" | "popular") => SortBy::Gets,
            Some("size") => SortBy::Size,
            Some("age" | "new" | "date") => SortBy::Age,
            Some("name") => SortBy::Name,
            _ => {
                self.error("Sort by what? /sort gets, size, age or name, then asc or desc");
                return;
            }
        };
        self.sort = key;
        self.ascending = match args.get(1).map(|a| a.to_ascii_lowercase()).as_deref() {
            Some("asc" | "up") => true,
            Some("desc" | "down") => false,
            // names A to Z, ages newest first, the rest biggest first
            // (as the window does: for ages ascending is youngest first)
            _ => matches!(key, SortBy::Name | SortBy::Age),
        };
        self.narrowed();
    }

    /// The results from where the listing got to, a page at a time; from
    /// the top again if `again`, or once the end was reached.
    pub(super) fn results_report(&mut self, asked: bool) {
        let Some(query) = self.query.clone() else {
            if asked {
                self.error("Search for something first");
            }
            return;
        };
        if self.listed >= self.shown.len() {
            self.listed = 0;
        }
        let (width, height) = self.term.size();
        let page = height.saturating_sub(14).clamp(8, 25);
        let report = view::results(self, &query, width, page);
        self.listed = (self.listed + page).min(self.shown.len());
        let (tone, head, body) = report;
        self.report(tone, head, body);
    }

    /// A download by its number on the downloads list.
    fn download_index(&mut self, args: &[&str], what: &str) -> Option<usize> {
        let Some(arg) = args.first() else {
            self.error(format!(
                "Which download? /{what} d1 (numbers from /downloads)"
            ));
            return None;
        };
        let n = download_number(arg).filter(|&n| n >= 1 && n <= self.engine.transfers.len());
        if n.is_none() {
            self.error(format!(
                "There is no download {arg} · /downloads lists them"
            ));
        }
        n.map(|n| n - 1)
    }

    fn with_download(&mut self, args: &[&str], what: &str, f: fn(&mut Self, usize)) {
        if let Some(i) = self.download_index(args, what) {
            f(self, i);
        }
    }

    fn downloads(&mut self) {
        if self.engine.transfers.is_empty() {
            self.report(
                Tone::Dim,
                "No downloads yet",
                vec![dim("/get <n> after a search starts one")],
            );
            return;
        }
        let (width, _) = self.term.size();
        let lines = view::downloads(&self.engine.transfers, width);
        let active = self.engine.active_count();
        self.report(
            Tone::Accent,
            format!(
                "{} {}",
                bold(Tone::Strong, "Downloads"),
                dim(format!("{} · {active} active", self.engine.transfers.len()))
            ),
            lines,
        );
    }

    fn cancel(&mut self, args: &[&str]) {
        let ids: Vec<(u64, String, bool)> =
            if args.first().is_some_and(|a| a.eq_ignore_ascii_case("all")) {
                self.engine
                    .transfers
                    .iter()
                    .filter(|t| t.is_active())
                    .map(|t| (t.id, t.file_name(), t.status.is_finished()))
                    .collect()
            } else {
                let mut v = Vec::new();
                if args.is_empty() {
                    self.error("Which download? /cancel d1, or /cancel all");
                    return;
                }
                for a in args {
                    match download_number(a)
                        .and_then(|n| self.engine.transfers.get(n.wrapping_sub(1)))
                    {
                        Some(t) if t.is_active() => {
                            v.push((t.id, t.file_name(), t.status.is_finished()));
                        }
                        Some(t) => {
                            let name = t.file_name();
                            self.error(format!("{name} isn't under way: nothing to cancel"));
                            return;
                        }
                        None => {
                            self.error(format!("There is no download {a}"));
                            return;
                        }
                    }
                }
                v
            };
        if ids.is_empty() {
            self.report(Tone::Dim, "Nothing under way to cancel", Vec::new());
        }
        for (id, name, finished) in ids {
            if finished {
                self.engine.cancel_extract(id);
            } else {
                self.engine.cancel(id);
            }
            self.say(vec![format!(
                "{} {} {}",
                paint(Tone::Dim, "⏺"),
                name,
                dim("· cancelling")
            )]);
        }
    }

    fn retry(&mut self, i: usize) {
        let t = &self.engine.transfers[i];
        if t.is_active() {
            // also while it is being unpacked: starting over would lose
            // the extraction, and 7-Zip would carry on unwatched
            let what = if t.status.is_finished() {
                "is still being unpacked"
            } else {
                "is still under way"
            };
            self.error(format!("{} {what}", t.file_name()));
            return;
        }
        let (id, name, network) = (t.id, t.file_name(), t.sources[0].network.clone());
        let profile = self.settings.profile(&network);
        self.engine.retry(id, profile);
        self.report(
            Tone::Accent,
            format!("{} {}", bold(Tone::Strong, name), dim("· starting over")),
            Vec::new(),
        );
    }

    fn extract(&mut self, i: usize) {
        let t = &self.engine.transfers[i];
        if !t.can_extract() {
            let why = if !crate::extract::available() {
                "7-Zip isn't available in this build"
            } else if t.status != Status::Done {
                "it isn't downloaded (yet)"
            } else if t.archive().is_none() {
                "it isn't an archive"
            } else {
                "it is being unpacked, or was already"
            };
            self.error(format!("Can't unpack {}: {why}", t.file_name()));
            return;
        }
        let id = t.id;
        self.engine.extract(
            id,
            self.settings.delete_archives,
            self.settings.extract_nested,
        );
    }

    fn log(&mut self, i: usize) {
        let t = &self.engine.transfers[i];
        let lines: Vec<String> = t.log.iter().rev().take(40).rev().map(dim).collect();
        let head = format!(
            "{} {}",
            bold(Tone::Strong, t.file_name()),
            dim(format!("· {} lines", t.log.len()))
        );
        let lines = if lines.is_empty() {
            vec![dim("(nothing yet)")]
        } else {
            lines
        };
        self.report(Tone::Accent, head, lines);
    }

    fn open(&mut self, args: &[&str]) {
        if args.is_empty() {
            let dir = self.settings.download_dir.clone();
            crate::ui::open_folder(&dir);
            self.report(
                Tone::Ok,
                format!("Opened {}", view::home_path(&dir)),
                Vec::new(),
            );
            return;
        }
        let Some(i) = self.download_index(args, "open") else {
            return;
        };
        match self.engine.transfers[i].shown_path().map(PathBuf::from) {
            Some(p) => {
                crate::ui::reveal(&p);
                self.report(
                    Tone::Ok,
                    format!("Showing {}", view::home_path(&p)),
                    Vec::new(),
                );
            }
            None => self.error("It has no file yet"),
        }
    }

    fn set(&mut self, args: &[&str], rest: &str) {
        let (Some(key), Some(_)) = (args.first(), args.get(1)) else {
            self.report(
                Tone::Accent,
                "Settings you can change",
                [
                    ("/set dir <folder>", "where downloads go"),
                    ("/set nick <nick>", "the IRC nick, or \"random\""),
                    ("/set extract on|off", "unpack downloaded archives"),
                    ("/set delete-archives on|off", "delete them once unpacked"),
                    ("/set nested on|off", "unpack archives inside archives"),
                    ("/set upnp on|off", "router port forwarding"),
                    ("/set port <0-65535>", "passive DCC port, 0 for any"),
                ]
                .iter()
                .map(|(usage, what)| {
                    format!("{}{}", paint(Tone::Info, style::pad(usage, 30)), dim(*what))
                })
                .collect(),
            );
            return;
        };
        let value = rest[key.len()..].trim();
        let s = &mut self.settings;
        let result: Result<String, String> = match key.to_ascii_lowercase().as_str() {
            "dir" | "folder" | "download-dir" => {
                let path = view::expand_home(value);
                // the window reads it too, from wherever it was started:
                // never a path relative to this shell's folder
                let path = std::path::absolute(&path).unwrap_or(path);
                match std::fs::create_dir_all(&path) {
                    Ok(()) => {
                        s.download_dir = path;
                        Ok(format!(
                            "Downloads go to {}",
                            view::home_path(&s.download_dir)
                        ))
                    }
                    Err(e) => Err(format!("Can't use {value}: {e}")),
                }
            }
            "nick" => {
                let mut nick = if value.eq_ignore_ascii_case("random") {
                    crate::nick::generate()
                } else {
                    value.to_string()
                };
                crate::nick::clean(&mut nick);
                if crate::nick::is_valid(&nick) {
                    s.nick = nick;
                    Ok(format!("Nick is {} (from the next connection on)", s.nick))
                } else {
                    Err(format!("\"{value}\" is not a valid IRC nick"))
                }
            }
            k @ ("extract" | "delete-archives" | "nested" | "upnp") => match on_off(value) {
                Some(on) => {
                    let field = match k {
                        "extract" => &mut s.extract,
                        "delete-archives" => &mut s.delete_archives,
                        "nested" => &mut s.extract_nested,
                        _ => &mut s.upnp,
                    };
                    *field = on;
                    Ok(format!("{k} is {}", if on { "on" } else { "off" }))
                }
                None => Err(format!("{k} is on or off")),
            },
            "port" | "passive-port" => match value.parse::<u16>() {
                Ok(p) => {
                    s.passive_port = p;
                    Ok(if p == 0 {
                        "Passive transfers take any free port".into()
                    } else {
                        format!("Passive transfers listen on {p}–{}", p.saturating_add(9))
                    })
                }
                Err(_) => Err("The port is a number from 0 to 65535".into()),
            },
            other => Err(format!("No setting \"{other}\" · /set lists them")),
        };
        match result {
            Ok(done) => {
                let saved = match store::save(&self.settings) {
                    Ok(p) => dim(format!("saved to {}", view::home_path(&p))),
                    Err(e) => paint(Tone::Warn, format!("not saved: {e}")),
                };
                self.report(Tone::Ok, done, vec![saved]);
            }
            Err(e) => self.error(e),
        }
    }

    /// The networks the downloads are on, for picking one by a prefix.
    fn network(&mut self, arg: Option<&&str>) -> Option<String> {
        let Some(arg) = arg else {
            self.error("Which network? e.g. irc.rizon.net");
            return None;
        };
        let arg = arg.to_ascii_lowercase();
        let known: Vec<String> = self
            .engine
            .transfers
            .iter()
            .map(|t| t.hit.network.clone())
            .chain(self.settings.accounts.keys().cloned())
            .collect();
        Some(
            known
                .into_iter()
                .find(|n| *n == arg || n.contains(&arg))
                .unwrap_or(arg),
        )
    }

    fn register(&mut self, args: &[&str]) {
        let Some(network) = self.network(args.first()) else {
            return;
        };
        let Some(email) = args.get(1).filter(|e| e.contains('@')) else {
            self.error("NickServ needs an email address: /register <network> <email>");
            return;
        };
        let account = Account {
            nick: self.settings.nick.clone(),
            password: crate::ui::random_password(),
        };
        let shown = account.clone();
        if self
            .engine
            .register(&network, account, email.to_string(), true)
        {
            self.report(
                Tone::Accent,
                format!(
                    "Registering {} on {network}",
                    bold(Tone::Strong, &shown.nick)
                ),
                vec![
                    format!("{} {}", dim("password"), paint(Tone::Info, &shown.password)),
                    dim("Saved once NickServ accepts it; it may email a code (/confirm)."),
                ],
            );
        } else {
            self.error(format!(
                "Not connected to {network}: start a download from it first"
            ));
        }
    }

    fn identify(&mut self, args: &[&str]) {
        let Some(network) = self.network(args.first()) else {
            return;
        };
        let (nick, password) = match (args.get(1), args.get(2)) {
            (Some(n), Some(p)) => (n.to_string(), p.to_string()),
            (Some(p), None) => match self.settings.accounts.get(&network) {
                Some(a) => (a.nick.clone(), p.to_string()),
                None => (self.settings.nick.clone(), p.to_string()),
            },
            _ => {
                self.error("/identify <network> <nick> <password>");
                return;
            }
        };
        let account = Account {
            nick: nick.clone(),
            password,
        };
        if self
            .engine
            .register(&network, account, String::new(), false)
        {
            self.report(
                Tone::Accent,
                format!("Identifying as {} on {network}", bold(Tone::Strong, nick)),
                Vec::new(),
            );
        } else {
            self.error(format!(
                "Not connected to {network}: start a download from it first"
            ));
        }
    }

    fn confirm(&mut self, args: &[&str]) {
        let Some(network) = self.network(args.first()) else {
            return;
        };
        let Some(code) = args.get(1) else {
            self.error("/confirm <network> <code>");
            return;
        };
        if self.engine.confirm(&network, code.to_string()) {
            self.report(
                Tone::Accent,
                format!("Sent the code to NickServ on {network}"),
                Vec::new(),
            );
        } else {
            self.error(format!("Not connected to {network}"));
        }
    }
}

pub fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_take_lists_and_ranges() {
        assert_eq!(numbers(&["1", "3", "5-7"]), Ok(vec![1, 3, 5, 6, 7]));
        assert_eq!(numbers(&["2,4"]), Ok(vec![2, 4]));
        assert_eq!(numbers(&["#3"]), Ok(vec![3]));
        assert!(numbers(&["x"]).is_err());
        assert!(numbers(&["5-2"]).is_err());
    }

    #[test]
    fn commands_are_found_by_name_and_alias() {
        assert_eq!(find("get").map(|c| c.name), Some("get"));
        assert_eq!(find("DL").map(|c| c.name), Some("downloads"));
        assert_eq!(find("quit").map(|c| c.name), Some("exit"));
        assert!(find("nope").is_none());
        assert_eq!(download_number("d3"), Some(3));
        assert_eq!(download_number("#2"), Some(2));
    }
}
