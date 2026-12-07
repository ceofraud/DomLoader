//! The results: one row per file, whichever bots offer it, in a sortable
//! table under a header that narrows them by kind of file and by words. A file's row opens to list its
//! sources, the bots that have it, for anyone who wants to pick one.

use eframe::egui::{self, text::LayoutJob, Align, Color32, Key, Layout, RichText};
use egui_extras::{Column, TableBuilder};

use super::icons::{button, icon_button, Icon};
use super::transfers::reveal;
use super::{error_color, App};
use crate::engine::{Extraction, Status, Transfer};
use crate::format::{format_age, unix_now};
use crate::search::{File, Hit, PackKey, Source};
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Size,
    Gets,
    Age,
}

const DAY: u64 = 24 * 60 * 60;
const ROW_HEIGHT: f32 = 28.0;

/// A line of the table: a file, or one of the sources of the file that is
/// open (indices into `files` and its `sources`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    File(usize),
    Source(usize, usize),
}

/// What the table's rows asked for, done once it is drawn.
enum Action {
    Select(PackKey),
    Toggle(PackKey),
    DownloadFile(usize),
    DownloadSource(usize, usize),
    Reveal(std::path::PathBuf),
    OnlyNetwork(String),
    Sort(SortBy),
}

impl App {
    pub(super) fn results(&mut self, ui: &mut egui::Ui) {
        // before the header, so an Enter that leaves the filter box this
        // frame isn't taken for a download as well
        let visible = self.visible();
        let scroll_to = self.results_keys(ui, &visible);
        self.results_header(ui);
        self.search_errors(ui);
        if self.files.is_empty() {
            if self.pending.is_empty() {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| ui.label(RichText::new("Nothing found.").weak()));
            }
            return;
        }
        // the header may have changed the filter
        let visible = self.visible();
        if visible.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No files match.").weak());
                ui.add_space(4.0);
                if ui.add(button(Icon::Cross, "Show all")).clicked() {
                    self.filter.clear();
                    self.kind_filter = None;
                    self.network_filter = None;
                }
            });
            return;
        }
        ui.add_space(10.0);
        // in a frame like a download card's
        super::list_frame(ui.visuals())
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                // the full width, scroll bar or not
                ui.set_min_width(ui.available_width());
                self.results_table(ui, &visible, scroll_to);
            });
    }

    /// A line per search site that failed, with the error on hover and a
    /// button that asks it again.
    fn search_errors(&mut self, ui: &mut egui::Ui) {
        let mut retry = None;
        for (source, error) in &self.errors {
            ui.horizontal(|ui| {
                let text = format!(
                    "{} didn't answer, so the results may be incomplete.",
                    source.label()
                );
                ui.add(egui::Label::new(
                    RichText::new(text).color(ui.visuals().warn_fg_color),
                ))
                .on_hover_text(error);
                if ui.add(button(Icon::Retry, "Retry").small()).clicked() {
                    retry = Some(*source);
                }
            });
        }
        if let Some(source) = retry {
            self.retry_source(source);
        }
    }

    /// The files the filter box and the chips let through, as indices
    /// into `files`, in sort order.
    fn visible(&self) -> Vec<usize> {
        let terms = self.terms();
        (0..self.files.len())
            .filter(|&i| {
                let file = &self.files[i];
                self.kind_filter.is_none_or(|k| file_kind(file.name()) == k)
                    && self.refined(file, &terms)
            })
            .collect()
    }

    /// The Refine box's words, in lowercase.
    fn terms(&self) -> Vec<String> {
        self.filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect()
    }

    /// Whether `file` has every one of `terms` in its name or a source's
    /// bot or network, and a source on the network the list is narrowed
    /// to, if it is.
    fn refined(&self, file: &File, terms: &[String]) -> bool {
        if let Some(network) = &self.network_filter {
            if !file.sources.iter().any(|h| h.network == *network) {
                return false;
            }
        }
        file.matches(terms)
    }

    /// Up and down move the selection, Enter downloads it, Right or Space
    /// opens its sources and Left closes them, Escape drops it; not while
    /// a text box or a dialog has the keyboard. The row to scroll to, when
    /// the selection moved.
    fn results_keys(&mut self, ui: &egui::Ui, visible: &[usize]) -> Option<usize> {
        let busy = self.dialog_open();
        if busy || visible.is_empty() || ui.memory(|m| m.focused().is_some()) {
            return None;
        }
        let key = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        let at = self
            .selected
            .as_ref()
            .and_then(|s| visible.iter().position(|&i| self.files[i].id == *s));
        let to = if key(Key::ArrowDown) {
            Some(at.map_or(0, |p| (p + 1).min(visible.len() - 1)))
        } else if key(Key::ArrowUp) {
            Some(at.map_or(0, |p| p.saturating_sub(1)))
        } else {
            None
        };
        if let Some(p) = at {
            let id = self.files[visible[p]].id.clone();
            let open = self.expanded.as_ref() == Some(&id);
            if key(Key::Enter) {
                let file = self.files[visible[p]].clone();
                self.download_file(&file);
            }
            // each key read once: consuming one is what reads it
            let (right, left, space) = (key(Key::ArrowRight), key(Key::ArrowLeft), key(Key::Space));
            if !open && (right || space) {
                self.expanded = Some(id);
            } else if open && (left || space) {
                self.expanded = None;
            }
        }
        if key(Key::Escape) {
            if self.expanded.is_some() {
                self.expanded = None;
            } else {
                self.selected = None;
            }
        }
        let to = to?;
        self.selected = Some(self.files[visible[to]].id.clone());
        // the row in the table, which counts the open file's sources
        let mut row = to;
        if let Some(open) = &self.expanded {
            if let Some(p) = visible.iter().position(|&i| self.files[i].id == *open) {
                if p < to {
                    row += self.files[visible[p]].sources.len();
                }
            }
        }
        Some(row)
    }

    /// The query and what it found, then a chip per kind of file, the
    /// network the list is narrowed to (if it is), and the Refine box.
    fn results_header(&mut self, ui: &mut egui::Ui) {
        // laid out as the Downloads view's header: the view's name, the
        // facts in a weak line beside it, and at the right the Refine box
        // where Downloads has its buttons
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Results").size(22.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.files.is_empty() {
                    self.refine_box(ui);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let mut facts = Vec::new();
                    if let Some(q) = &self.searched {
                        facts.push(format!("for “{q}”"));
                    }
                    if !self.files.is_empty() {
                        facts.push(summary(self.files.len(), self.hits.len(), self.networks));
                    }
                    if !self.pending.is_empty() {
                        let all = Source::ALL.len();
                        let done = all - self.pending.len();
                        facts.push(format!("searching… {done} of {all} sites answered"));
                    }
                    // the spinner first: the truncated facts take the rest
                    if !self.pending.is_empty() {
                        ui.spinner();
                    }
                    ui.add(egui::Label::new(RichText::new(facts.join("  ·  ")).weak()).truncate());
                });
            });
        });
        if self.files.is_empty() {
            return;
        }

        // what each chip would leave, given the other filters
        let terms = self.terms();
        let mut counts = [0_usize; Kind::ALL.len()];
        for file in self.files.iter().filter(|f| self.refined(f, &terms)) {
            counts[file_kind(file.name()) as usize] += 1;
        }
        let total: usize = counts.iter().sum();
        let mut pick = None;
        let mut drop_network = false;
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let all = self.kind_filter.is_none();
            if chip(ui, "All", total, None, all).clicked() {
                pick = Some(None);
            }
            for kind in Kind::ALL {
                let count = counts[kind as usize];
                let on = self.kind_filter == Some(kind);
                // the picked one stays, to be unpicked
                if count == 0 && !on {
                    continue;
                }
                let dot = kind_color(ui.visuals(), kind);
                if chip(ui, kind.label(), count, Some(dot), on).clicked() {
                    pick = Some((!on).then_some(kind));
                }
            }
            if let Some(network) = &self.network_filter {
                let dot = network_color(ui.visuals(), network);
                let label = format!("only {}", short_network(network));
                if removable_chip(ui, &label, dot)
                    .on_hover_text("Show every network again")
                    .clicked()
                {
                    drop_network = true;
                }
            }
        });
        if let Some(kind) = pick {
            self.kind_filter = kind;
        }
        if drop_network {
            self.network_filter = None;
        }
    }

    /// The Refine box, right to left: its Clear button, then the box.
    fn refine_box(&mut self, ui: &mut egui::Ui) {
        if !self.filter.is_empty()
            && ui
                .add(icon_button(Icon::Cross).frameless().small())
                .on_hover_text("Clear")
                .clicked()
        {
            self.filter.clear();
        }
        // A fixed id: an automatic one comes from the position, and the
        // Clear button that appears with the first character would take it
        // over, and the keyboard focus with it.
        let mut refine = egui::TextEdit::singleline(&mut self.filter)
            .id_salt("results_filter")
            .hint_text("Refine: words in the name")
            .desired_width(210.0)
            .show(ui);
        // with its words selected, as the search box is on Cmd/Ctrl+L
        if std::mem::take(&mut self.focus_refine) {
            refine.response.request_focus();
            super::select_all(ui.ctx(), &mut refine, &self.filter);
        }
    }

    fn results_table(&mut self, ui: &mut egui::Ui, visible: &[usize], scroll_to: Option<usize>) {
        let now = unix_now();
        let mut actions = Vec::new();
        let (sort, asc) = (self.sort, self.ascending);
        let files = &self.files;
        let transfers = &self.engine.transfers;
        let rows: Vec<Row> = visible
            .iter()
            .flat_map(|&i| {
                let open = self.expanded.as_ref() == Some(&files[i].id);
                let sources = if open { files[i].sources.len() } else { 0 };
                std::iter::once(Row::File(i)).chain((0..sources).map(move |j| Row::Source(i, j)))
            })
            .collect();
        // a wider gap between columns, so a right-aligned number doesn't
        // run into the left-aligned text of the next column
        ui.spacing_mut().item_spacing.x = 14.0;
        // a scroll bar beside the last column rather than over its text
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        // The stripes are drawn in the faint colour, which is also the
        // frame's fill, so in Darcula they vanished: tint every other row
        // with a trace of the text colour instead, which reads in both
        // themes (darker in light, lighter in dark).
        let stripe = ui.visuals().text_color().gamma_multiply(0.05);
        ui.visuals_mut().faint_bg_color = stripe;
        // too narrow for every column with room for the names: no Age,
        // and the last column's buttons are icons alone
        let compact = ui.available_width() < COMPACT_BELOW;
        let cx = Cx { now, compact };
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(
                Column::remainder()
                    .at_least(if compact { 140.0 } else { 200.0 })
                    .clip(true),
            )
            .column(Column::exact(64.0))
            .column(Column::exact(92.0));
        if !compact {
            table = table.column(Column::exact(44.0));
        }
        let mut table = table.column(Column::exact(if compact { 64.0 } else { 124.0 }));
        if let Some(row) = scroll_to {
            table = table.scroll_to_row(row, None);
        }
        table
            .header(26.0, |mut row| {
                for (label, by, right) in [
                    ("Name", SortBy::Name, false),
                    ("Size", SortBy::Size, true),
                    ("Downloads", SortBy::Gets, true),
                    ("Age", SortBy::Age, true),
                ] {
                    if compact && by == SortBy::Age {
                        continue;
                    }
                    row.col(|ui| {
                        ui.with_layout(cell_layout(right), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if header(ui, label, (sort == by).then_some(asc)) {
                                actions.push(Action::Sort(by));
                            }
                        });
                    });
                }
                row.col(|_| {});
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, rows.len(), |mut row| match rows[row.index()] {
                    Row::File(i) => {
                        let file = &files[i];
                        let open = self.expanded.as_ref() == Some(&file.id);
                        let selected = self.selected.as_ref() == Some(&file.id);
                        row.set_selected(selected);
                        let transfer = file_transfer(transfers, file);
                        let state = (open, selected);
                        file_row(&mut row, file, i, state, transfer, cx, &mut actions);
                        let resp = row.response();
                        let mut menu = None;
                        resp.context_menu(|ui| {
                            if ui.add(button(Icon::Download, "Download")).clicked() {
                                menu = Some(Action::DownloadFile(i));
                                ui.close();
                            }
                            let (icon, text) = if open {
                                (Icon::ChevronDown, "Hide sources")
                            } else {
                                (Icon::ChevronRight, "Show sources")
                            };
                            if ui.add(button(icon, text)).clicked() {
                                menu = Some(Action::Toggle(file.id.clone()));
                                ui.close();
                            }
                        });
                        if resp.clicked() || resp.secondary_clicked() {
                            actions.push(Action::Select(file.id.clone()));
                        }
                        if resp.double_clicked() {
                            actions.push(Action::DownloadFile(i));
                        }
                        actions.extend(menu);
                    }
                    Row::Source(i, j) => {
                        let hit = &files[i].sources[j];
                        let transfer = latest_transfer(transfers, hit);
                        source_row(&mut row, hit, i, j, transfer, cx, &mut actions);
                        let resp = row.response();
                        let mut menu = None;
                        resp.context_menu(|ui| {
                            if ui
                                .add(button(Icon::Download, "Download from this bot"))
                                .clicked()
                            {
                                menu = Some(Action::DownloadSource(i, j));
                                ui.close();
                            }
                            if ui.add(button(Icon::Copy, "Copy XDCC command")).clicked() {
                                ui.ctx().copy_text(xdcc_command(hit));
                                ui.close();
                            }
                            let only = format!("Only show {}", short_network(&hit.network));
                            if ui.add(button(Icon::Search, only)).clicked() {
                                menu = Some(Action::OnlyNetwork(hit.network.clone()));
                                ui.close();
                            }
                        });
                        if resp.double_clicked() {
                            actions.push(Action::DownloadSource(i, j));
                        }
                        actions.extend(menu);
                    }
                });
            });

        for action in actions {
            match action {
                Action::Select(id) => self.selected = Some(id),
                Action::Toggle(id) => {
                    self.selected = Some(id.clone());
                    self.expanded = if self.expanded.as_ref() == Some(&id) {
                        None
                    } else {
                        Some(id)
                    };
                }
                Action::DownloadFile(i) => {
                    let file = self.files[i].clone();
                    self.selected = Some(file.id.clone());
                    self.download_file(&file);
                }
                Action::DownloadSource(i, j) => {
                    let hit = self.files[i].sources[j].clone();
                    self.download(&hit);
                }
                Action::Reveal(path) => reveal(&path),
                Action::OnlyNetwork(network) => self.network_filter = Some(network),
                Action::Sort(by) => {
                    if self.sort == by {
                        self.ascending = !self.ascending;
                    } else {
                        self.sort = by;
                        // names read best A→Z, ages youngest first, sizes
                        // and downloads biggest first
                        self.ascending = matches!(by, SortBy::Name | SortBy::Age);
                    }
                    self.sort_files();
                }
            }
        }
    }

    pub(super) fn sort_files(&mut self) {
        sort_files(&mut self.files, self.sort, self.ascending);
    }
}

/// A file's row: its name (with the button that opens its sources), size,
/// downloads and age, and what can be done with it.
fn file_row(
    row: &mut egui_extras::TableRow<'_, '_>,
    file: &File,
    index: usize,
    (open, selected): (bool, bool),
    transfer: Option<&Transfer>,
    Cx { now, compact }: Cx,
    actions: &mut Vec<Action>,
) {
    row.col(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let chevron = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let hint = if open { "Hide sources" } else { "Show sources" };
        if ui
            .add(icon_button(chevron).frameless().small())
            .on_hover_text(hint)
            .clicked()
        {
            actions.push(Action::Toggle(file.id.clone()));
        }
        kind_badge(ui, file.name());
        let count = file.sources.len();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if count > 1 {
                ui.add(
                    egui::Label::new(RichText::new(format!("{count} sources")).small().weak())
                        .selectable(false),
                );
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(file.name()).selectable(false).truncate());
            });
        });
    });
    row.col(|ui| cell(ui, RichText::new(file.size_text()), true));
    row.col(|ui| cell(ui, gets_text(file.gets()), true));
    if !compact {
        row.col(|ui| {
            let ok = theme::ok_color(ui.visuals());
            cell(ui, age_text(file.posted(), now, ok), true);
        });
    }
    // the button's words, or its icon alone in a narrow table
    let labelled = |icon: Icon, text: &str| {
        if compact {
            icon_button(icon).small()
        } else {
            button(icon, text).small()
        }
    };
    row.col(|ui| {
        ui.with_layout(cell_layout(true), |ui| match transfer {
            Some(t) if t.is_active() => {
                transfer_progress(ui, t, if compact { 56.0 } else { 96.0 }, compact);
            }
            Some(t) if t.status == Status::Done => {
                let ok = theme::ok_color(ui.visuals());
                let show = labelled(Icon::Check, "Show").color(ok);
                let hint = if matches!(t.extraction, Some(Extraction::Done(_))) {
                    "Downloaded and extracted: show it in its folder"
                } else {
                    "Downloaded: show it in its folder"
                };
                if ui.add(show).on_hover_text(hint).clicked() {
                    if let Some(path) = t.shown_path() {
                        actions.push(Action::Reveal(path.to_path_buf()));
                    }
                }
            }
            Some(Transfer {
                status: Status::Failed(reason),
                ..
            }) => {
                let retry = labelled(Icon::Retry, "Retry").color(error_color(ui));
                if ui.add(retry).on_hover_text(reason).clicked() {
                    actions.push(Action::DownloadFile(index));
                }
            }
            _ => {
                // framed on the selected row only, so a page of them reads
                // as a column rather than a wall of buttons
                let mut download = labelled(Icon::Download, "Download");
                if !selected {
                    download = download.frameless();
                }
                if ui.add(download).on_hover_text("Download").clicked() {
                    actions.push(Action::DownloadFile(index));
                }
            }
        });
    });
}

/// One bot that has the open file: who and where, its pack's size,
/// downloads and age, and a button to take it from this one.
fn source_row(
    row: &mut egui_extras::TableRow<'_, '_>,
    hit: &Hit,
    file: usize,
    index: usize,
    transfer: Option<&Transfer>,
    Cx { now, compact }: Cx,
    actions: &mut Vec<Action>,
) {
    row.col(|ui| {
        // under the file's name, past its chevron and badge
        ui.add_space(30.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        dot(ui, network_color(ui.visuals(), &hit.network));
        let mut job = LayoutJob::default();
        let font = egui::TextStyle::Body.resolve(ui.style());
        let small = egui::TextStyle::Small.resolve(ui.style());
        let weak = ui.visuals().weak_text_color();
        job.append(
            &hit.bot,
            0.0,
            egui::TextFormat::simple(font.clone(), ui.visuals().text_color()),
        );
        job.append(
            short_network(&hit.network),
            8.0,
            egui::TextFormat::simple(font, weak),
        );
        job.append(
            &format!("{}  ·  pack #{}", hit.channel, hit.pack),
            8.0,
            egui::TextFormat::simple(small, weak),
        );
        ui.add(egui::Label::new(job).selectable(false).truncate())
            .on_hover_text(format!(
                "{} on {} {}, pack #{}, found by {}",
                hit.bot,
                hit.network,
                hit.channel,
                hit.pack,
                hit.source.label()
            ));
    });
    row.col(|ui| cell(ui, RichText::new(&hit.size_text).weak(), true));
    row.col(|ui| cell(ui, gets_text(hit.gets), true));
    if !compact {
        row.col(|ui| {
            let ok = theme::ok_color(ui.visuals());
            cell(ui, age_text(hit.posted, now, ok), true);
        });
    }
    row.col(|ui| {
        ui.with_layout(cell_layout(true), |ui| {
            copy_button(ui, hit);
            match transfer {
                Some(t) if !t.status.is_finished() => {
                    transfer_progress(ui, t, if compact { 32.0 } else { 64.0 }, compact);
                }
                _ => {
                    if ui
                        .add(icon_button(Icon::Download).small())
                        .on_hover_text("Download from this bot")
                        .clicked()
                    {
                        actions.push(Action::DownloadSource(file, index));
                    }
                }
            }
        });
    });
}

fn cell(ui: &mut egui::Ui, text: RichText, right: bool) {
    ui.with_layout(cell_layout(right), |ui| {
        ui.add(egui::Label::new(text).selectable(false).truncate());
    });
}

/// `1,234`, dim when none.
fn gets_text(gets: u32) -> RichText {
    let text = RichText::new(group_digits(gets));
    if gets == 0 {
        text.weak()
    } else {
        text
    }
}

/// How long ago it was announced, green within a day; a dash when the
/// engine didn't say.
fn age_text(posted: Option<u64>, now: u64, ok: Color32) -> RichText {
    match posted {
        None => RichText::new("–").weak(),
        Some(p) => {
            let age = now.saturating_sub(p);
            let text = RichText::new(format_age(age));
            if age < DAY {
                text.color(ok)
            } else {
                text
            }
        }
    }
}

/// `412 files · 627 packs on 9 networks`.
fn summary(files: usize, hits: usize, networks: usize) -> String {
    let plural = |n: usize, one: &str, many: &str| {
        format!(
            "{} {}",
            group_digits(n as u32),
            if n == 1 { one } else { many }
        )
    };
    format!(
        "{}  ·  {} on {}",
        plural(files, "file", "files"),
        plural(hits, "pack", "packs"),
        plural(networks, "network", "networks")
    )
}

/// The newest transfer of any of the file's packs.
fn file_transfer<'a>(transfers: &'a [Transfer], file: &File) -> Option<&'a Transfer> {
    transfers.iter().rev().find(|t| t.is_of(file))
}

/// The newest transfer of this very pack.
fn latest_transfer<'a>(transfers: &'a [Transfer], hit: &Hit) -> Option<&'a Transfer> {
    transfers.iter().rev().find(|t| t.hit.same_pack(hit))
}

/// A transfer still under way: how far along, or that it waits. For a
/// right-to-left layout; `compact`, without words, which show on hover.
/// After the download, unpacking it the same way.
fn transfer_progress(ui: &mut egui::Ui, t: &Transfer, width: f32, compact: bool) {
    let running = match (&t.status, &t.extraction) {
        (Status::Done, Some(Extraction::Running(f))) => Some((*f, "Extracting")),
        (Status::Downloading, _) => Some((t.fraction(), "Downloading")),
        _ => None,
    };
    if let Some((f, what)) = running {
        let percent = format!("{:.0}%", f * 100.0);
        // in the Downloads cards' color: the default fill is the
        // selection's, which vanishes into the selected row, and the
        // row clicked to download is the selected one
        let mut bar = egui::ProgressBar::new(f)
            .desired_width(width)
            .desired_height(16.0)
            .fill(ui.visuals().hyperlink_color);
        // a percentage doesn't fit in the narrowest bar: on hover
        if width >= 48.0 {
            bar = bar.text(percent.clone());
        }
        ui.add(bar).on_hover_text(format!("{what}: {percent}"));
        return;
    }
    let waiting = match &t.status {
        Status::Done => "Extracting",
        Status::NeedsAccount(_) => {
            let warn = ui.visuals().warn_fg_color;
            if compact {
                let (rect, resp) =
                    ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                super::icons::paint(ui.painter(), rect, Icon::User, warn);
                resp.on_hover_text("Needs a registered nick: see Downloads");
            } else {
                ui.label(RichText::new("Needs a nick").color(warn));
            }
            return;
        }
        Status::Queued(_) => "Queued",
        _ => "Starting",
    };
    if compact {
        ui.spinner().on_hover_text(waiting);
    } else {
        ui.label(RichText::new(waiting).weak());
        ui.spinner();
    }
}

/// What a row needs to know beyond its own: the time now, and whether the
/// table is too narrow for every column.
#[derive(Clone, Copy)]
struct Cx {
    now: u64,
    compact: bool,
}

/// The width of the table below which it drops Age and its buttons' words.
const COMPACT_BELOW: f32 = 600.0;

/// The command that asks the bot for this pack from any IRC client.
fn xdcc_command(hit: &Hit) -> String {
    format!("/msg {} xdcc send #{}", hit.bot, hit.pack)
}

/// Copies the XDCC command, and shows a check for a moment after.
fn copy_button(ui: &mut egui::Ui, hit: &Hit) {
    let id = egui::Id::unique("xdcc-copied");
    let now = ui.input(|i| i.time);
    let copied = ui
        .data(|d| d.get_temp::<(PackKey, f64)>(id))
        .is_some_and(|(key, at)| key == hit.key() && now - at < 1.5);
    let icon = if copied { Icon::Check } else { Icon::Copy };
    let resp = ui
        .add(icon_button(icon).small().frameless())
        .on_hover_text(format!("Copy “{}”", xdcc_command(hit)));
    if resp.clicked() {
        ui.ctx().copy_text(xdcc_command(hit));
        ui.data_mut(|d| d.insert_temp(id, (hit.key(), now)));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(1600));
    }
}

fn dot(ui: &mut egui::Ui, color: Color32) {
    let size = ui.text_style_height(&egui::TextStyle::Body) * 0.55;
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0, color);
}

/// `12345` → `12,345`.
fn group_digits(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `irc.rizon.net` → `rizon.net`.
pub(super) fn short_network(network: &str) -> &str {
    network.strip_prefix("irc.").unwrap_or(network)
}

/// A color of its own for each network, the same every run.
pub(super) fn network_color(visuals: &egui::Visuals, network: &str) -> Color32 {
    // FNV-1a: stable across runs and builds, unlike the std hasher
    let hash = network.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    // MurmurHash3's finalizer, so names alike in all but a letter or two
    // still land on hues far apart
    let mut h = hash;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    let hue = (h % 360) as f32 / 360.0;
    let (s, v) = if visuals.dark_mode {
        (0.6, 0.95)
    } else {
        (0.75, 0.65)
    };
    egui::ecolor::Hsva::new(hue, s, v, 1.0).into()
}

/// What sort of file a name is, by its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
    Archive,
    Disc,
    Book,
    Program,
    Other,
}

impl Kind {
    /// In the order the chips show them.
    pub(crate) const ALL: [Kind; 7] = [
        Kind::Video,
        Kind::Audio,
        Kind::Archive,
        Kind::Disc,
        Kind::Book,
        Kind::Program,
        Kind::Other,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Kind::Video => "Video",
            Kind::Audio => "Audio",
            Kind::Archive => "Archive",
            Kind::Disc => "Disc image",
            Kind::Book => "Book",
            Kind::Program => "Program",
            Kind::Other => "Other",
        }
    }
}

/// The kind of file `name` is; Other without a plausible extension.
pub(crate) fn file_kind(name: &str) -> Kind {
    kind(name).map_or(Kind::Other, |(_, k)| k)
}

/// The file's extension (as written), if it has a plausible one, and what
/// kind of file that makes it. Run for every file every frame, so it
/// allocates nothing.
fn kind(name: &str) -> Option<(&str, Kind)> {
    let (_, ext) = name.rsplit_once('.')?;
    let plausible = (1..=4).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && !ext.chars().all(|c| c.is_ascii_digit());
    if !plausible {
        return None;
    }
    // at most four ASCII letters and digits: lowercased on the stack
    let mut lower = [0u8; 4];
    lower[..ext.len()].copy_from_slice(ext.as_bytes());
    lower.make_ascii_lowercase();
    let kind = match std::str::from_utf8(&lower[..ext.len()]).unwrap_or_default() {
        "mkv" | "mp4" | "avi" | "m4v" | "mov" | "wmv" | "ts" | "webm" | "mpg" | "mpeg" => {
            Kind::Video
        }
        "mp3" | "flac" | "m4a" | "m4b" | "ogg" | "opus" | "wav" | "aac" => Kind::Audio,
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" => Kind::Archive,
        "iso" | "img" | "bin" | "cue" | "nrg" | "mdf" | "vhd" => Kind::Disc,
        "epub" | "pdf" | "mobi" | "azw3" | "cbr" | "cbz" | "djvu" | "txt" => Kind::Book,
        "exe" | "msi" | "apk" | "dmg" | "pkg" | "deb" | "rpm" | "nsp" | "xci" => Kind::Program,
        _ => Kind::Other,
    };
    Some((ext, kind))
}

/// The text color of a kind's badge; its fill is a tint of it.
fn kind_color(visuals: &egui::Visuals, kind: Kind) -> Color32 {
    let (dark, light) = match kind {
        Kind::Video => (0xC39BFF, 0x6E3CBE),
        Kind::Audio => (0xFF8CBE, 0xAA2864),
        Kind::Archive => (0xF0BE50, 0x8C5A00),
        Kind::Disc => (0x5AD2C8, 0x00736E),
        Kind::Book => (0x82D282, 0x1E7832),
        Kind::Program => (0x6EAAFF, 0x1E5ABE),
        Kind::Other => return visuals.weak_text_color(),
    };
    let hex = if visuals.dark_mode { dark } else { light };
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The extension in a colored pill, one width for all so the names after
/// it line up; blank when the name has none.
pub(super) fn kind_badge(ui: &mut egui::Ui, name: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 17.0), egui::Sense::hover());
    let Some((ext, kind)) = kind(name) else {
        return;
    };
    let color = kind_color(ui.visuals(), kind);
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, color.gamma_multiply(0.18));
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        ext.to_ascii_uppercase(),
        egui::FontId::proportional(10.5),
        color,
    );
}

/// A pill to narrow the list by, with a colored dot and how many files it
/// would leave.
fn chip(
    ui: &mut egui::Ui,
    label: &str,
    count: usize,
    dot: Option<Color32>,
    on: bool,
) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    // the size first, from a galley in any color; the visuals need the response
    let job = |text: Color32, count_color: Color32| {
        let mut job = LayoutJob::default();
        job.append(label, 0.0, egui::TextFormat::simple(font.clone(), text));
        job.append(
            &group_digits(count as u32),
            6.0,
            egui::TextFormat::simple(font.clone(), count_color),
        );
        job
    };
    let pad = egui::vec2(10.0, 4.0);
    let dot_size = if dot.is_some() { 12.0 } else { 0.0 };
    let measure = ui.painter().layout_job(job(Color32::WHITE, Color32::WHITE));
    let size = measure.size() + 2.0 * pad + egui::vec2(dot_size, 0.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let v = ui.style().interact_selectable(&resp, on);
        let radius = rect.height() / 2.0;
        let painter = ui.painter();
        painter.rect_filled(rect, radius, v.weak_bg_fill);
        painter.rect_stroke(rect, radius, v.bg_stroke, egui::StrokeKind::Inside);
        let mut x = rect.min.x + pad.x;
        if let Some(color) = dot {
            painter.circle_filled(egui::pos2(x + 3.5, rect.center().y), 3.5, color);
            x += dot_size;
        }
        let text = v.fg_stroke.color;
        let galley = painter.layout_job(job(text, text.gamma_multiply(0.65)));
        let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.0);
        painter.galley(pos, galley, text);
    }
    resp
}

/// A pill for a filter in effect, with a cross that drops it.
fn removable_chip(ui: &mut egui::Ui, label: &str, dot: Color32) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let pad = egui::vec2(10.0, 4.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE);
    let cross = galley.size().y * 0.7;
    let size = galley.size() + 2.0 * pad + egui::vec2(12.0 + 6.0 + cross, 0.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let v = ui.style().interact_selectable(&resp, true);
        let radius = rect.height() / 2.0;
        let painter = ui.painter();
        painter.rect_filled(rect, radius, v.weak_bg_fill);
        painter.rect_stroke(rect, radius, v.bg_stroke, egui::StrokeKind::Inside);
        let mut x = rect.min.x + pad.x;
        painter.circle_filled(egui::pos2(x + 3.5, rect.center().y), 3.5, dot);
        x += 12.0;
        let text = v.fg_stroke.color;
        let galley = painter.layout_no_wrap(label.to_string(), font, text);
        let width = galley.size().x;
        painter.galley(
            egui::pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            text,
        );
        let icon = egui::Rect::from_center_size(
            egui::pos2(x + width + 6.0 + cross / 2.0, rect.center().y),
            egui::Vec2::splat(cross),
        );
        super::icons::paint(painter, icon, Icon::Cross, text);
    }
    resp
}

/// Numbers line up on the right, their headers with them.
fn cell_layout(right: bool) -> Layout {
    if right {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    }
}

/// A column header, with an arrow when the table is sorted by it
/// (`Some(ascending)`); true when clicked.
fn header(ui: &mut egui::Ui, label: &str, sorted: Option<bool>) -> bool {
    let clicked = ui
        .add(egui::Button::new(RichText::new(label).strong()).frame(false))
        .clicked();
    // drawn rather than a glyph, which the bundled fonts lack; after
    // the label in reading order, so before it in a right-aligned one
    let Some(asc) = sorted else {
        return clicked;
    };
    let (rect, arrow) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), egui::Sense::click());
    let (c, dy) = (rect.center(), if asc { -2.5 } else { 2.5 });
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            c + egui::vec2(-4.0, -dy),
            c + egui::vec2(4.0, -dy),
            c + egui::vec2(0.0, dy),
        ],
        ui.visuals().strong_text_color(),
        egui::Stroke::NONE,
    ));
    clicked || arrow.clicked()
}

/// Each key worked out once per file rather than for every comparison
/// (names lowercased, sources summed); stable, so ties keep their order.
pub(crate) fn sort_files(files: &mut [File], key: SortBy, asc: bool) {
    use std::cmp::Reverse;
    match (key, asc) {
        (SortBy::Name, true) => files.sort_by_cached_key(|f| f.name().to_lowercase()),
        (SortBy::Name, false) => files.sort_by_cached_key(|f| Reverse(f.name().to_lowercase())),
        (SortBy::Size, true) => files.sort_by_cached_key(File::size),
        (SortBy::Size, false) => files.sort_by_cached_key(|f| Reverse(f.size())),
        (SortBy::Gets, true) => files.sort_by_cached_key(File::gets),
        (SortBy::Gets, false) => files.sort_by_cached_key(|f| Reverse(f.gets())),
        // by age: a later post is younger. Unknown ages go last either way
        (SortBy::Age, true) => {
            files.sort_by_cached_key(|f| (f.posted().is_none(), Reverse(f.posted())))
        }
        (SortBy::Age, false) => files.sort_by_cached_key(|f| (f.posted().is_none(), f.posted())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::group;

    fn hit(name: &str, posted: Option<u64>) -> Hit {
        Hit {
            name: name.into(),
            size_text: String::new(),
            size: 0,
            gets: 0,
            posted,
            network: "net".into(),
            channel: "#c".into(),
            bot: "bot".into(),
            pack: 1,
            source: Source::Skull,
        }
    }

    #[test]
    fn kind_reads_plausible_extensions_only() {
        assert_eq!(kind("Movie.2024.MKV"), Some(("MKV", Kind::Video)));
        assert_eq!(kind("ubuntu-24.04.iso"), Some(("iso", Kind::Disc)));
        assert_eq!(kind("notes.xyz"), Some(("xyz", Kind::Other)));
        assert_eq!(kind("archive.part.001"), None);
        assert_eq!(kind("Some.Show.S01E01.1080p-GROUP"), None);
        assert_eq!(kind("no extension"), None);
    }

    #[test]
    fn digits_group_by_thousands() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1000), "1,000");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }

    #[test]
    fn age_sorts_youngest_first_with_unknown_ages_last() {
        let mut files = group(&[
            hit("unknown", None),
            hit("old", Some(100)),
            hit("new", Some(900)),
        ]);
        let names = |files: &[File]| {
            files
                .iter()
                .map(|f| f.name().to_string())
                .collect::<Vec<_>>()
        };
        sort_files(&mut files, SortBy::Age, true);
        assert_eq!(names(&files), ["new", "old", "unknown"]);
        sort_files(&mut files, SortBy::Age, false);
        assert_eq!(names(&files), ["old", "new", "unknown"]);
    }
}
