//! The Downloads view: a card per download, the ones under way (or being
//! unpacked) first and the finished ones below, under a header that sums
//! them up.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke};

use super::icons::{button, icon_button, Icon, IconButton};
use super::results::kind_badge;
use super::App;
use crate::engine::{Extraction, Status, Transfer};
use crate::format::{format_eta, format_size};
use crate::theme;

/// What a card's buttons ask for, done once the cards are drawn.
enum Action {
    Cancel(u64),
    Retry(u64),
    Remove(u64),
    Reveal(PathBuf),
    /// Unpack the downloaded archive (again).
    Extract(u64),
    CancelExtract(u64),
    /// Open the register-a-nick dialog for this network and channel.
    Account(String, String),
    RevealDownloads,
    ClearFinished,
}

impl App {
    pub(super) fn transfers(&mut self, ui: &mut egui::Ui) {
        let mut actions = Vec::new();
        let transfers = &self.engine.transfers;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                // the full width, growing with the window
                let width = ui.available_width();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.add_space(6.0);
                        header(ui, transfers, &mut actions);
                        ui.add_space(10.0);
                        if transfers.is_empty() {
                            empty(ui);
                            return;
                        }
                        let (active, finished): (Vec<&Transfer>, Vec<&Transfer>) =
                            transfers.iter().rev().partition(|t| t.is_active());
                        for (title, list) in [("In progress", active), ("Finished", finished)] {
                            if list.is_empty() {
                                continue;
                            }
                            section(ui, title, list.len());
                            for t in list {
                                card(ui, t, &mut actions);
                                ui.add_space(8.0);
                            }
                            ui.add_space(8.0);
                        }
                    });
                });
            });
        for action in actions {
            match action {
                Action::Cancel(id) => self.engine.cancel(id),
                Action::Retry(id) => {
                    if let Some(t) = self.engine.transfer(id) {
                        let profile = self.settings.profile(&t.sources[0].network);
                        self.engine.retry(id, profile);
                    }
                }
                Action::Account(network, channel) => self.open_prompt(&network, &channel),
                Action::Remove(id) => self.engine.remove(id),
                Action::Reveal(path) => reveal(&path),
                Action::Extract(id) => self.engine.extract(
                    id,
                    self.settings.delete_archives,
                    self.settings.extract_nested,
                ),
                Action::CancelExtract(id) => self.engine.cancel_extract(id),
                Action::RevealDownloads => open_folder(&self.settings.download_dir),
                Action::ClearFinished => self.engine.clear_finished(),
            }
        }
    }
}

/// "Downloads", what they are up to and how fast, and the buttons that act
/// on all of them.
fn header(ui: &mut egui::Ui, transfers: &[Transfer], actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Downloads").size(22.0).strong());
        // the buttons first, from the right, so the facts get the rest and
        // are cut short rather than push the view wider than the window;
        // in a narrow one the buttons are icons alone
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let compact = ui.available_width() < HEADER_COMPACT_BELOW;
            let labelled = |icon: Icon, text: &str| {
                if compact {
                    icon_button(icon)
                } else {
                    button(icon, text)
                }
            };
            // what Clear finished removes: not one still being unpacked
            if transfers.iter().any(|t| !t.is_active())
                && ui
                    .add(labelled(Icon::Trash, "Clear finished"))
                    .on_hover_text("Remove the finished ones from the list")
                    .clicked()
            {
                actions.push(Action::ClearFinished);
            }
            if ui
                .add(labelled(Icon::Folder, "Open folder"))
                .on_hover_text("Open the download folder")
                .clicked()
            {
                actions.push(Action::RevealDownloads);
            }
            let mut facts = tally(transfers).describe();
            let speed = throughput(transfers);
            if !speed.is_empty() {
                facts.push(speed);
            }
            if !facts.is_empty() {
                let facts = facts.join("  ·  ");
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&facts).weak()).truncate())
                        .on_hover_text(&facts);
                });
            }
        });
    });
}

fn empty(ui: &mut egui::Ui) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        let size = 40.0;
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
        super::icons::paint(
            ui.painter(),
            rect,
            Icon::Download,
            ui.visuals().weak_text_color(),
        );
        ui.add_space(8.0);
        ui.label(RichText::new("No downloads yet").size(16.0));
        ui.label(RichText::new("Search for a file and click Download: it shows up here.").weak());
    });
}

/// A small heading over a group of cards.
fn section(ui: &mut egui::Ui, title: &str, count: usize) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title.to_uppercase())
                .small()
                .strong()
                .color(ui.visuals().weak_text_color()),
        );
        ui.label(RichText::new(count.to_string()).small().weak());
    });
    ui.add_space(2.0);
}

/// One download: the file and its buttons, a progress bar, how it's doing,
/// and where it comes from.
fn card(ui: &mut egui::Ui, t: &Transfer, actions: &mut Vec<Action>) {
    let name = t.file_name();
    let frame = super::list_frame(ui.visuals()).inner_margin(egui::Margin::symmetric(14, 10));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        // the file, and what can be done with it
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            kind_badge(ui, &name);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                card_buttons(ui, t, actions);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&name).size(15.0).strong()).truncate())
                        .on_hover_text(&name);
                });
            });
        });
        bar(ui, t);
        // how it's doing, left; speed and time, or the bot's words, right
        let (left, right) = status_texts(ui, t);
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(left).truncate());
            if let Some(right) = right {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(egui::Label::new(right).truncate());
                });
            }
        });
        // where it comes from
        let mut from = format!(
            "{}  ·  {} {}  ·  pack #{}",
            t.hit.bot, t.hit.network, t.hit.channel, t.hit.pack
        );
        if t.sources.len() > 1 {
            from.push_str(&format!(
                "  ·  source {} of {}",
                t.source + 1,
                t.sources.len()
            ));
        }
        ui.add(egui::Label::new(RichText::new(from).small().weak()).truncate());
    });
}

/// Right to left: Details (the log), then what this download's state
/// allows. Icons alone in a card too narrow for their words as well as
/// some of the name, the words then on hover.
fn card_buttons(ui: &mut egui::Ui, t: &Transfer, actions: &mut Vec<Action>) {
    let compact = ui.available_width() < COMPACT_BELOW;
    let labelled = |icon: Icon, text: &str| {
        if compact {
            icon_button(icon)
        } else {
            button(icon, text)
        }
    };
    log_menu(ui, t, labelled(Icon::Details, "Details"));
    let remove = |ui: &mut egui::Ui, actions: &mut Vec<Action>| {
        let hint = "Remove from the list (the file stays)";
        if ui
            .add(labelled(Icon::Trash, "Remove"))
            .on_hover_text(hint)
            .clicked()
        {
            actions.push(Action::Remove(t.id));
        }
    };
    let add = |ui: &mut egui::Ui, b: IconButton, text: &str| {
        let resp = ui.add(b);
        if compact {
            resp.on_hover_text(text)
        } else {
            resp
        }
    };
    match &t.status {
        Status::Done if t.extraction.as_ref().is_some_and(Extraction::is_busy) => {
            let stop = labelled(Icon::Cross, "Cancel");
            if ui.add(stop).on_hover_text("Stop extracting").clicked() {
                actions.push(Action::CancelExtract(t.id));
            }
        }
        Status::Done => {
            remove(ui, actions);
            if let Some(path) = t.shown_path() {
                let text = "Show in folder";
                if add(ui, labelled(Icon::Folder, text), text).clicked() {
                    actions.push(Action::Reveal(path.to_path_buf()));
                }
            }
            if t.can_extract() {
                let hint = "Extract it into the download folder";
                if ui
                    .add(labelled(Icon::Archive, "Extract"))
                    .on_hover_text(hint)
                    .clicked()
                {
                    actions.push(Action::Extract(t.id));
                }
            }
        }
        Status::Failed(_) | Status::Cancelled => {
            remove(ui, actions);
            if add(ui, labelled(Icon::Retry, "Retry"), "Retry").clicked() {
                actions.push(Action::Retry(t.id));
            }
        }
        status => {
            if add(ui, labelled(Icon::Cross, "Cancel"), "Cancel").clicked() {
                actions.push(Action::Cancel(t.id));
            }
            if let Status::NeedsAccount(channel) = status {
                let selection = ui.visuals().selection;
                let text = "Register a nick…";
                let register = labelled(Icon::User, text)
                    .color(selection.stroke.color)
                    .fill(selection.bg_fill);
                if add(ui, register, text).clicked() {
                    actions.push(Action::Account(t.hit.network.clone(), channel.clone()));
                }
            }
        }
    }
}

/// The width beside the heading below which its buttons drop their
/// words: what both take with a little room left for the facts.
const HEADER_COMPACT_BELOW: f32 = 420.0;

/// The width of a card's button row below which its buttons drop their
/// words: about what the widest set (Extract, Show in folder, Remove,
/// Details) takes with room left for the name.
const COMPACT_BELOW: f32 = 600.0;

/// The card's line of state: how it's doing, and, when there is something
/// to say there, its speed and time left or the bot's words.
fn status_texts(ui: &egui::Ui, t: &Transfer) -> (RichText, Option<RichText>) {
    let v = ui.visuals();
    let plain = |s: String| RichText::new(s);
    match &t.status {
        Status::Downloading => {
            let left = format!(
                "{:.0}%  ·  {} of {}",
                t.fraction() * 100.0,
                format_size(t.received),
                format_size(t.size)
            );
            let right = (t.rate > 0.0).then(|| {
                let mut s = format!("{}/s", format_size(t.rate as u64));
                let eta = format_eta(t.size.saturating_sub(t.received), t.rate);
                if !eta.is_empty() {
                    s.push_str(&format!("  ·  {eta} left"));
                }
                RichText::new(s).weak()
            });
            (plain(left), right)
        }
        Status::Connecting if t.source > 0 => (
            plain(format!(
                "The last source failed: trying {} of {}…",
                t.source + 1,
                t.sources.len()
            )),
            None,
        ),
        Status::Connecting => (plain(format!("Connecting to {}…", t.hit.network)), None),
        Status::Joining => (plain(format!("Joining {}…", t.hit.channel)), None),
        Status::Requested => (
            plain(format!("Waiting for {} to send the file…", t.hit.bot)),
            None,
        ),
        Status::Queued(msg) => (
            plain("Queued by the bot".into()),
            Some(RichText::new(msg).weak()),
        ),
        Status::NeedsAccount(channel) => (
            RichText::new(format!("{channel} only admits registered nicks")).color(v.warn_fg_color),
            None,
        ),
        Status::Done => extraction_texts(v, t),
        Status::Failed(e) => (
            RichText::new(format!("Failed: {e}")).color(v.error_fg_color),
            None,
        ),
        Status::Cancelled => (RichText::new("Cancelled").weak(), None),
    }
}

/// A finished download's line of state: finished, and, for an archive,
/// how unpacking it goes or went.
fn extraction_texts(v: &egui::Visuals, t: &Transfer) -> (RichText, Option<RichText>) {
    let ok = theme::ok_color(v);
    let size = format_size(t.size);
    let finished = RichText::new(format!("Finished  ·  {size}")).color(ok);
    let weak = |s: String| Some(RichText::new(s).weak());
    match &t.extraction {
        None => (finished, None),
        Some(Extraction::Queued) => (
            RichText::new("Downloaded  ·  waiting to extract"),
            weak(size),
        ),
        Some(Extraction::Running(f)) => (
            RichText::new(format!("Extracting  ·  {:.0}%", f * 100.0)),
            weak(format!("Downloaded {size}")),
        ),
        Some(Extraction::WaitingForParts) => (
            finished,
            weak("Extracts once all its parts are here".into()),
        ),
        Some(Extraction::Done(dest)) => {
            let to = dest.file_name().map_or_else(
                || dest.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            (
                RichText::new(format!("Finished  ·  {size}  ·  extracted")).color(ok),
                weak(format!("to {to}")),
            )
        }
        Some(Extraction::Failed(e)) => (
            finished,
            Some(RichText::new(format!("Couldn't extract: {e}")).color(v.error_fg_color)),
        ),
        Some(Extraction::Cancelled) => (finished, weak("Extraction cancelled".into())),
    }
}

/// A slim bar: filled as far as it got, in the color of its state; a
/// stripe sliding along it while it waits for its turn.
fn bar(ui: &mut egui::Ui, t: &Transfer) {
    let height = 6.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    if !ui.is_rect_visible(rect) {
        return;
    }
    let v = ui.visuals();
    let radius = height / 2.0;
    let painter = ui.painter();
    painter.rect_filled(rect, radius, v.extreme_bg_color);
    let (fraction, color) = match (&t.status, &t.extraction) {
        // unpacking it: filled again, as far as that got
        (Status::Done, Some(Extraction::Running(f))) => (*f, v.hyperlink_color),
        (Status::Done, Some(Extraction::Queued)) => {
            stripe(ui, rect, radius);
            return;
        }
        (Status::Done, _) => (1.0, theme::ok_color(v)),
        (Status::Failed(_), _) => (t.fraction(), v.error_fg_color),
        (Status::Cancelled, _) => (t.fraction(), v.weak_text_color()),
        (Status::NeedsAccount(_), _) => (t.fraction().max(0.02), v.warn_fg_color),
        (Status::Downloading, _) => (t.fraction(), v.hyperlink_color),
        _ => {
            stripe(ui, rect, radius);
            return;
        }
    };
    if fraction > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * fraction).max(height));
        painter.rect_filled(fill, radius, color);
    }
}

/// Waiting: a third of the bar `rect` sliding across every 1.5 s.
fn stripe(ui: &egui::Ui, rect: egui::Rect, radius: f32) {
    let time = ui.input(|i| i.time);
    let phase = (time / 1.5).fract() as f32;
    let span = rect.width() / 3.0;
    let x = rect.min.x - span + phase * (rect.width() + span);
    let stripe = egui::Rect::from_min_max(
        egui::pos2(x.max(rect.min.x), rect.min.y),
        egui::pos2((x + span).min(rect.max.x), rect.max.y),
    );
    let color = ui.visuals().hyperlink_color.gamma_multiply(0.7);
    ui.painter().rect_filled(stripe, radius, color);
    // about 30 frames a second is smooth for a stripe this slow, and a
    // wait for a bot's queue can last hours: not every frame the display
    // could show
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
}

/// The log, behind `details`, a Details button.
fn log_menu(ui: &mut egui::Ui, t: &Transfer, details: IconButton) {
    if t.log.is_empty() {
        return;
    }
    let resp = ui
        .add(details)
        .on_hover_text("Details: what happened, step by step");
    egui::Popup::menu(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(460.0)
        .show(|ui| {
            if let Some(path) = &t.path {
                ui.label(RichText::new(path.display().to_string()).small().weak());
                ui.separator();
            }
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &t.log {
                        ui.label(RichText::new(line).monospace().small());
                    }
                });
        });
}

/// How many downloads are in each state, for the header.
#[derive(Default, Debug, PartialEq, Eq)]
struct Tally {
    downloading: usize,
    extracting: usize,
    waiting: usize,
    attention: usize,
    done: usize,
    failed: usize,
    cancelled: usize,
}

impl Tally {
    /// `2 downloading`, `1 waiting`, … for the states that have any.
    fn describe(&self) -> Vec<String> {
        let mut parts = Vec::new();
        for (n, what) in [
            (self.downloading, "downloading"),
            (self.extracting, "extracting"),
            (self.waiting, "waiting"),
            (self.attention, "need a nick"),
            (self.done, "done"),
            (self.failed, "failed"),
            (self.cancelled, "cancelled"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        parts
    }
}

fn tally(transfers: &[Transfer]) -> Tally {
    let mut n = Tally::default();
    for t in transfers {
        if t.extraction.as_ref().is_some_and(Extraction::is_busy) {
            n.extracting += 1;
            continue;
        }
        match t.status {
            Status::Downloading => n.downloading += 1,
            Status::NeedsAccount(_) => n.attention += 1,
            Status::Done => n.done += 1,
            Status::Failed(_) => n.failed += 1,
            Status::Cancelled => n.cancelled += 1,
            _ => n.waiting += 1,
        }
    }
    n
}

/// The speed of all running downloads together and the time until the
/// last of them is done; empty while nothing is downloading.
fn throughput(transfers: &[Transfer]) -> String {
    let running = transfers.iter().filter(|t| t.status == Status::Downloading);
    let (rate, left) = running.fold((0.0, 0_u64), |(rate, left), t| {
        (rate + t.rate, left + t.size.saturating_sub(t.received))
    });
    if rate <= 0.0 {
        return String::new();
    }
    let eta = format_eta(left, rate);
    if eta.is_empty() {
        format!("{}/s", format_size(rate as u64))
    } else {
        format!("{}/s  ·  {eta} left", format_size(rate as u64))
    }
}

/// A count in a small accent pill centred on `at`, for the corner of the
/// Downloads button.
pub(super) fn badge(painter: &egui::Painter, at: egui::Pos2, count: usize) {
    let visuals = painter.ctx().global_style().visuals.clone();
    let font = egui::FontId::proportional(11.0);
    let galley = painter.layout_no_wrap(count.to_string(), font, Color32::WHITE);
    let size = egui::vec2((galley.size().x + 8.0).max(16.0), 16.0);
    let rect = egui::Rect::from_center_size(at, size);
    painter.rect(
        rect,
        8.0,
        visuals.hyperlink_color,
        Stroke::new(1.5, visuals.panel_fill),
        egui::StrokeKind::Outside,
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

/// Show a downloaded file in the platform's file manager, selected in its
/// folder; just the folder if the file has gone since.
pub(super) fn reveal(path: &Path) {
    if path.is_file() {
        launch(file_manager(path, true));
    } else if let Some(dir) = path.parent() {
        open_folder(dir);
    }
}

/// Open `dir` in the platform's file manager, creating it first if need be.
pub(super) fn open_folder(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    launch(file_manager(dir, false));
}

fn launch(mut command: std::process::Command) {
    // waited for on a thread of its own: an unwaited child stays behind as
    // a zombie process until the app quits
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(target_os = "windows")]
fn file_manager(path: &Path, is_file: bool) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new("explorer");
    if is_file {
        // `/select,"path"` as it is: passed as one argument, Rust would
        // quote it whole when the path has a space, and Explorer then
        // opens the Documents folder instead
        command.raw_arg(format!("/select,\"{}\"", path.display()));
    } else {
        command.arg(path);
    }
    command
}

#[cfg(target_os = "macos")]
fn file_manager(path: &Path, is_file: bool) -> std::process::Command {
    let mut command = std::process::Command::new("open");
    if is_file {
        command.arg("-R");
    }
    command.arg(path);
    command
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn file_manager(path: &Path, is_file: bool) -> std::process::Command {
    let mut command = std::process::Command::new("xdg-open");
    command.arg(if is_file {
        path.parent().unwrap_or(path)
    } else {
        path
    });
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{Hit, Source};

    fn transfer(status: Status, size: u64, received: u64, rate: f64) -> Transfer {
        let hit = Hit {
            name: "f.iso".into(),
            size_text: String::new(),
            size,
            gets: 0,
            posted: None,
            network: "net".into(),
            channel: "#c".into(),
            bot: "bot".into(),
            pack: 1,
            source: Source::Skull,
        };
        let mut t = Transfer::for_test(hit, status);
        t.received = received;
        t.rate = rate;
        t
    }

    #[test]
    fn the_tally_counts_each_state() {
        let ts = [
            transfer(Status::Downloading, 10, 0, 0.0),
            transfer(Status::Connecting, 10, 0, 0.0),
            transfer(Status::Queued("3".into()), 10, 0, 0.0),
            transfer(Status::NeedsAccount("#c".into()), 10, 0, 0.0),
            transfer(Status::Done, 10, 10, 0.0),
            transfer(Status::Failed("gone".into()), 10, 0, 0.0),
            transfer(Status::Cancelled, 10, 0, 0.0),
        ];
        let n = tally(&ts);
        assert_eq!(
            n,
            Tally {
                downloading: 1,
                extracting: 0,
                waiting: 2,
                attention: 1,
                done: 1,
                failed: 1,
                cancelled: 1,
            }
        );
        assert_eq!(
            n.describe(),
            [
                "1 downloading",
                "2 waiting",
                "1 need a nick",
                "1 done",
                "1 failed",
                "1 cancelled"
            ]
        );
    }

    #[test]
    fn throughput_adds_up_running_downloads() {
        assert_eq!(throughput(&[]), "");
        let ts = [
            transfer(Status::Downloading, 3 * 1024 * 1024, 0, 512.0 * 1024.0),
            transfer(Status::Downloading, 3 * 1024 * 1024, 0, 512.0 * 1024.0),
            // finished or waiting ones don't count
            transfer(Status::Done, 100, 100, 9999.0),
        ];
        assert_eq!(throughput(&ts), "1.0 MB/s  ·  6s left");
    }
}
