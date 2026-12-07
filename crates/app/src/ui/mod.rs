//! The window: a search box alone in the middle until the first search,
//! then the box at the top with the results below it. The Downloads
//! button beside the box switches to the downloads and back; starting a
//! download doesn't, so the results stay put.

mod account;
mod icons;
mod results;
mod settings;
mod transfers;

use std::sync::Arc;

use eframe::egui::{self, Align, Color32, Key, Layout, RichText};

use crate::engine::{Engine, Event};
use crate::search::{self, File, Hit, PackKey, Source};
use crate::theme::{self, Appearance};
use account::Prompt;
use icons::{button, icon_button, Icon};
// What the console mode (crate::console) shares with the window: the same
// settings, kinds of file, sort orders and file-manager calls.
pub(crate) use account::random_password;
pub(crate) use results::{file_kind, sort_files, Kind, SortBy};
pub(crate) use settings::{Settings, SETTINGS_KEY};
pub(crate) use transfers::{open_folder, reveal};

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Results,
    Downloads,
}

pub struct App {
    engine: Engine,
    settings: Settings,
    /// The settings entry of the settings file as last read or written
    /// here (empty for none), and these settings then (both RON): what
    /// tells a change the console saved meanwhile from one made here.
    settings_seen: (String, String),
    query: String,
    /// The query the results are for; `None` until the first search.
    searched: Option<String>,
    generation: u64,
    hits: Vec<Hit>,
    /// `hits` by file, in sort order.
    files: Vec<File>,
    /// How many networks `hits` are on.
    networks: usize,
    /// Engines still answering the current search.
    pending: Vec<Source>,
    errors: Vec<(Source, String)>,
    sort: SortBy,
    ascending: bool,
    /// The selected file, and the one whose sources show, by id.
    selected: Option<PackKey>,
    expanded: Option<PackKey>,
    /// Narrows the results to the packs whose name, bot or network hold
    /// every word of it.
    filter: String,
    /// The one kind of file the results are narrowed to, if any.
    kind_filter: Option<Kind>,
    /// The one network the results are narrowed to, if any.
    network_filter: Option<String>,
    view: View,
    show_settings: bool,
    /// Give the search box or the Refine box the keyboard next frame.
    focus_search: bool,
    focus_refine: bool,
    /// The register-a-nick dialog, and the networks waiting to show it next.
    prompt: Option<Prompt>,
    prompt_queue: Vec<(String, String)>,
    /// The appearance last applied: from the frame loop, since the window
    /// (and its title bar) doesn't exist yet when the app is built.
    applied: Option<Appearance>,
    /// Whether the native title bar was last made dark.
    title_bar_dark: Option<bool>,
    logo: egui::TextureHandle,
    /// The height of the home screen's content in the last frame, to
    /// centre it vertically.
    home_height: f32,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let on_disk = cc.storage.and_then(|s| s.get_string(SETTINGS_KEY));
        let mut settings: Settings = on_disk
            .as_deref()
            .and_then(|s| ron::from_str(s).ok())
            .unwrap_or_default();
        // the settings file may have been edited by hand, or written by an
        // older version: the nick goes into IRC commands as it is
        crate::nick::clean(&mut settings.nick);
        if !crate::nick::is_valid(&settings.nick) {
            settings.nick = crate::nick::generate();
        }
        theme::install(&cc.egui_ctx);
        Self {
            engine: Engine::new(Arc::new(move |after| ctx.request_repaint_after(after))),
            settings_seen: (
                on_disk.unwrap_or_default(),
                ron::ser::to_string(&settings).unwrap_or_default(),
            ),
            settings,
            query: String::new(),
            searched: None,
            generation: 0,
            hits: Vec::new(),
            files: Vec::new(),
            networks: 0,
            pending: Vec::new(),
            errors: Vec::new(),
            sort: SortBy::Gets,
            ascending: false,
            selected: None,
            expanded: None,
            filter: String::new(),
            kind_filter: None,
            network_filter: None,
            view: View::Results,
            show_settings: false,
            focus_search: false,
            focus_refine: false,
            prompt: None,
            prompt_queue: Vec::new(),
            applied: None,
            title_bar_dark: None,
            logo: load_logo(&cc.egui_ctx),
            home_height: 300.0,
        }
    }

    fn search(&mut self) {
        let query = self.query.trim().to_string();
        if query.is_empty() {
            return;
        }
        self.generation += 1;
        self.hits.clear();
        self.files.clear();
        self.networks = 0;
        self.errors.clear();
        self.selected = None;
        self.expanded = None;
        self.filter.clear();
        self.kind_filter = None;
        self.network_filter = None;
        self.pending = Source::ALL.to_vec();
        self.view = View::Results;
        search::spawn(&query, self.generation, self.engine.sink());
        self.searched = Some(query);
    }

    fn search_result(&mut self, generation: u64, source: Source, result: Result<Vec<Hit>, String>) {
        if generation != self.generation {
            return;
        }
        self.pending.retain(|s| *s != source);
        match result {
            Ok(hits) => {
                search::merge(&mut self.hits, hits);
                self.files = search::group(&self.hits);
                let networks: std::collections::HashSet<&str> =
                    self.hits.iter().map(|h| h.network.as_str()).collect();
                self.networks = networks.len();
                self.sort_files();
            }
            Err(e) => self.errors.push((source, e)),
        }
    }

    /// Start downloading `file` from the source most likely to send it,
    /// and from the next whenever one fails; unless one of its sources is
    /// already on it.
    fn download_file(&mut self, file: &File) {
        let busy = self
            .engine
            .transfers
            .iter()
            .any(|t| !t.status.is_finished() && t.is_of(file));
        if busy {
            return;
        }
        let engine = &self.engine;
        let accounts = &self.settings.accounts;
        let mut ranked = file.ranked(|n| engine.is_connected(n) || accounts.contains_key(n));
        // the list narrowed to one network: its sources first, the others
        // only to fall back on
        if let Some(only) = &self.network_filter {
            ranked.sort_by_key(|h| h.network != *only);
        }
        let profile = self.settings.profile(&ranked[0].network);
        self.engine.download_any(ranked, profile);
    }

    /// Start downloading `hit`. Its row shows how it goes.
    fn download(&mut self, hit: &Hit) {
        // already on its way: nothing to do
        let busy = self
            .engine
            .transfers
            .iter()
            .any(|t| !t.status.is_finished() && t.hit.same_pack(hit));
        if !busy {
            let profile = self.settings.profile(&hit.network);
            self.engine.download(hit, profile);
        }
    }

    /// Search `source` again for the current query, after it failed.
    fn retry_source(&mut self, source: Source) {
        let Some(query) = self.searched.clone() else {
            return;
        };
        self.errors.retain(|(s, _)| *s != source);
        if !self.pending.contains(&source) {
            self.pending.push(source);
        }
        search::spawn_one(source, &query, self.generation, self.engine.sink());
    }

    /// Back to the start screen: no search, an empty box.
    fn go_home(&mut self) {
        self.generation += 1;
        self.view = View::Results;
        self.searched = None;
        self.query.clear();
        self.hits.clear();
        self.files.clear();
        self.networks = 0;
        self.errors.clear();
        self.pending.clear();
        self.selected = None;
        self.expanded = None;
        self.filter.clear();
        self.kind_filter = None;
        self.network_filter = None;
    }

    /// Cmd (Ctrl elsewhere) + L to the search box, + F to Refine, + J to
    /// switch between the results and the downloads.
    fn shortcuts(&mut self, ui: &egui::Ui) {
        if self.dialog_open() {
            return;
        }
        let key = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, k));
        if key(Key::L) {
            self.focus_search = true;
        }
        if key(Key::F) {
            if self.files.is_empty() {
                self.focus_search = true;
            } else {
                // Refine is on the results: over to them, or the focus
                // request would wait there and steal the keyboard later
                self.view = View::Results;
                self.focus_refine = true;
            }
        }
        if key(Key::J) {
            self.toggle_downloads();
        }
    }

    /// To the downloads, or back from them.
    fn toggle_downloads(&mut self) {
        self.view = match self.view {
            View::Results if self.has_downloads() => View::Downloads,
            View::Results => View::Results,
            View::Downloads => View::Results,
        };
    }

    /// Whether there is anything to show on the downloads, under way or
    /// done; until then the way there is greyed out.
    fn has_downloads(&self) -> bool {
        !self.engine.transfers.is_empty()
    }

    /// Whether a dialog has the keyboard.
    fn dialog_open(&self) -> bool {
        self.show_settings || self.prompt.is_some()
    }

    /// The search box; true when the user submitted it.
    fn search_box(&mut self, ui: &mut egui::Ui, width: f32, focus: bool) -> bool {
        let edit = egui::TextEdit::singleline(&mut self.query)
            .id_salt(SEARCH_BOX)
            .hint_text("Search for a file, e.g. ubuntu")
            .font(egui::TextStyle::Heading)
            .desired_width(width)
            .margin(egui::vec2(10.0, 8.0));
        let mut output = edit.show(ui);
        let resp = &output.response;
        let submitted =
            (resp.lost_focus() || resp.has_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
        // asked for (Cmd/Ctrl+L): with the query selected, as in a browser's
        // address bar, so typing replaces it rather than adding to its end
        if std::mem::take(&mut self.focus_search) {
            resp.request_focus();
            select_all(ui.ctx(), &mut output, &self.query);
        } else if focus && ui.memory(|m| m.focused().is_none()) {
            // only take the focus when nothing else has it
            resp.request_focus();
        }
        submitted
    }

    /// The box and its Search button, side by side, `width` wide in all;
    /// `compact`, the button is its icon alone.
    fn search_row(&mut self, ui: &mut egui::Ui, width: f32, height: f32, compact: bool) {
        let button_size = if compact {
            egui::vec2(height, height)
        } else {
            egui::vec2(104.0, height)
        };
        let row = egui::vec2(width, height);
        ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
            let spacing = ui.spacing().item_spacing.x;
            let box_width = (width - button_size.x - spacing).max(120.0);
            let submitted = self.search_box(ui, box_width, false);
            let primary = if compact {
                primary_icon_button(ui, Icon::Search)
            } else {
                primary_button(ui, Icon::Search, "Search")
            };
            let resp = ui.add(primary.min_size(button_size));
            let resp = if compact {
                resp.on_hover_text("Search")
            } else {
                resp
            };
            if resp.clicked() || submitted {
                self.search();
            }
        });
    }

    fn home(&mut self, ui: &mut egui::Ui) {
        // the same bar as on the other screens, at the same size and
        // place, with the buttons alone in it: no logo, box or line
        egui::Panel::top("home_top")
            .frame(top_bar_frame(ui.style()))
            .show_separator_line(false)
            .show(ui, |ui| {
                let height = search_height(ui);
                let row = egui::vec2(ui.available_width(), height);
                ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                    // the same buttons as in the top bar, in their words
                    // unless even they alone don't fit
                    let compact = ui.available_width() < HOME_COMPACT_BELOW;
                    self.view_buttons(ui, height, compact);
                });
            });
        egui::CentralPanel::default().show(ui, |ui| {
            // centred by the content's height in the last frame
            ui.add_space(((ui.available_height() - self.home_height) / 2.0).max(0.0));
            let content = ui.vertical_centered(|ui| {
                ui.add(logo(&self.logo, 112.0));
                ui.add_space(10.0);
                ui.label(RichText::new("DomLoader").size(42.0).strong());
                ui.label(RichText::new("Easy XDCC downloader - for good dudes.").weak());
                ui.add_space(18.0);
                let width = ui.available_width().min(620.0);
                let height = search_height(ui);
                let focus = !self.dialog_open();
                // the box, and the Search button centred below it
                let submitted = self.search_box(ui, width, focus);
                ui.add_space(12.0);
                let primary =
                    primary_button(ui, Icon::Search, "Search").min_size(egui::vec2(140.0, height));
                if ui.add(primary).clicked() || submitted {
                    self.search();
                }
                ui.add_space(14.0);
                ui.label(
                    RichText::new("Searches xdcc.eu, skullxdcc.com and xdcc.ceofraud.io")
                        .small()
                        .weak(),
                );
            });
            let height = content.response.rect.height();
            if (height - self.home_height).abs() > 0.5 {
                self.home_height = height;
                ui.ctx().request_repaint();
            }
        });
    }

    /// The logo (back to the start screen), the search box, and the Results,
    /// Downloads and Settings buttons.
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top")
            .frame(top_bar_frame(ui.style()))
            .show(ui, |ui| {
                // a row as tall as the search box, so the logo and the buttons
                // centre on it rather than on a default-height row
                let height = search_height(ui);
                let row = egui::vec2(ui.available_width(), height);
                // too narrow for the buttons' words and a usable box: the
                // buttons are icons alone, their words on hover
                let compact = row.x < TOP_COMPACT_BELOW;
                ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                    // the logo as tall as the search box, and as wide: a
                    // bare image, since a button's padding would shrink it
                    let home = ui
                        .add(logo(&self.logo, height).sense(egui::Sense::click()))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("Back to the start");
                    if home.clicked() {
                        self.go_home();
                    }
                    // the buttons first, from the right, so the box gets the rest
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.view_buttons(ui, height, compact);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let width = ui.available_width();
                            self.search_row(ui, width, height, compact);
                        });
                    });
                });
            });
    }
}

impl App {
    /// Right to left: Settings, Downloads, Results, `height` tall, the
    /// same on every screen; `compact`, their icons alone.
    fn view_buttons(&mut self, ui: &mut egui::Ui, height: f32, compact: bool) {
        self.settings_button(ui, height, compact);
        self.downloads_button(ui, height, compact);
        self.results_button(ui, height, compact);
    }

    /// The button back to the results of the last search, lit while they
    /// are shown and greyed out until there has been a search.
    fn results_button(&mut self, ui: &mut egui::Ui, height: f32, compact: bool) {
        // not lit on the start screen, where there is nothing to show
        let on = self.view == View::Results && self.searched.is_some();
        let b = view_button(ui, Icon::List, "Results", height, on, compact);
        let resp = ui
            .add_enabled(self.searched.is_some(), b)
            .on_hover_text("Show the results (Cmd/Ctrl+J)")
            .on_disabled_hover_text("Search for something first");
        if resp.clicked() {
            self.view = View::Results;
        }
    }

    /// The button that opens the settings.
    fn settings_button(&mut self, ui: &mut egui::Ui, height: f32, compact: bool) {
        let b = view_button(ui, Icon::Settings, "Settings", height, false, compact);
        if ui.add(b).on_hover_text("Settings").clicked() {
            self.show_settings = true;
        }
    }

    /// The button that switches to the downloads and back, with how many
    /// are under way in a badge on its corner; greyed out until there is a
    /// download, unless it is the way back from them.
    fn downloads_button(&mut self, ui: &mut egui::Ui, height: f32, compact: bool) {
        let on = self.view == View::Downloads;
        let b = view_button(ui, Icon::Download, "Downloads", height, on, compact);
        let hint = if on {
            "Back to the results (Cmd/Ctrl+J)"
        } else {
            "Show the downloads (Cmd/Ctrl+J)"
        };
        let resp = ui
            .add_enabled(on || self.has_downloads(), b)
            .on_hover_text(hint)
            .on_disabled_hover_text("Download something first");
        if resp.clicked() {
            self.toggle_downloads();
        }
        let active = self.engine.active_count();
        if active > 0 && !on {
            let corner = resp.rect.right_top() + egui::vec2(-4.0, 4.0);
            transfers::badge(ui.painter(), corner, active);
        }
    }
}

/// Select all of `text` in the text box `output` is from.
pub(super) fn select_all(
    ctx: &egui::Context,
    output: &mut egui::text_edit::TextEditOutput,
    text: &str,
) {
    use egui::text::{CCursor, CCursorRange};
    let end = CCursor::new(text.chars().count());
    output
        .state
        .cursor
        .set_char_range(Some(CCursorRange::two(CCursor::new(0), end)));
    output.state.clone().store(ctx, output.response.id);
}

/// The id of the search box, the same on both screens.
const SEARCH_BOX: &str = "search_box";

/// `add` in a column the full width and height of the window, so the
/// results table grows with it.
fn page<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let rect = ui.available_rect_before_wrap();
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        add,
    )
    .inner
}

/// The frame around a view's list: the results table, a download card.
pub(super) fn list_frame(visuals: &egui::Visuals) -> egui::Frame {
    egui::Frame::new()
        .fill(visuals.faint_bg_color)
        .stroke(visuals.widgets.noninteractive.bg_stroke)
        .corner_radius(8)
}

/// The frame of the bar along the top, on the start screen too.
fn top_bar_frame(style: &egui::Style) -> egui::Frame {
    egui::Frame::side_top_panel(style).inner_margin(egui::Margin::symmetric(12, 10))
}

/// The height of the search box, which the buttons beside it match.
fn search_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Heading) + 2.0 * 8.0
}

/// The width of the top bar below which its buttons are icons alone:
/// about what the logo, the buttons in their words and a box worth typing
/// in take.
const TOP_COMPACT_BELOW: f32 = 740.0;

/// The same for the start screen's bar, which has the buttons alone.
const HOME_COMPACT_BELOW: f32 = 400.0;

/// A button for one of the views, in a faint tint of the selection while
/// that view is shown: Search keeps the one solid fill. `compact`, a
/// square with the icon alone.
fn view_button(
    ui: &egui::Ui,
    icon: Icon,
    text: &str,
    height: f32,
    on: bool,
    compact: bool,
) -> icons::IconButton {
    let b = if compact {
        icon_button(icon).min_size(egui::vec2(height, height))
    } else {
        button(icon, text).min_size(egui::vec2(0.0, height))
    };
    if !on {
        return b;
    }
    let selection = ui.visuals().selection;
    b.color(selection.stroke.color)
        .fill(selection.bg_fill.gamma_multiply(0.5))
}

/// A button in the selection colors, for the one thing a screen is for.
fn primary_button(ui: &egui::Ui, icon: Icon, text: &str) -> icons::IconButton {
    let selection = ui.visuals().selection;
    button(icon, RichText::new(text).strong())
        .color(selection.stroke.color)
        .fill(selection.bg_fill)
}

/// [`primary_button`] with the icon alone.
fn primary_icon_button(ui: &egui::Ui, icon: Icon) -> icons::IconButton {
    let selection = ui.visuals().selection;
    icon_button(icon)
        .color(selection.stroke.color)
        .fill(selection.bg_fill)
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for event in self.engine.poll() {
            match event {
                Event::Account { network, update } => self.account_event(&network, &update),
                Event::Fallback { id } => {
                    let next = self.engine.transfer(id).and_then(|t| t.next_source());
                    if let Some(network) = next.map(|h| h.network.clone()) {
                        let profile = self.settings.profile(&network);
                        self.engine.fall_back(id, profile);
                    }
                }
                Event::Downloaded { id } => {
                    if self.settings.extract && crate::extract::available() {
                        self.engine.extract(
                            id,
                            self.settings.delete_archives,
                            self.settings.extract_nested,
                        );
                    }
                }
                Event::Search {
                    generation,
                    source,
                    result,
                } => self.search_result(generation, source, result),
                _ => {}
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.shortcuts(ui);
        if self.applied != Some(self.settings.appearance) {
            self.applied = Some(self.settings.appearance);
            theme::apply(ui.ctx(), self.settings.appearance);
        }
        // the theme in effect, which under System follows the OS as it changes
        let dark = ui.ctx().theme() == egui::Theme::Dark;
        if self.title_bar_dark != Some(dark) && theme::title_bar(frame, dark) {
            self.title_bar_dark = Some(dark);
        }
        if self.view == View::Downloads {
            self.top_bar(ui);
            egui::CentralPanel::default().show(ui, |ui| self.transfers(ui));
        } else if self.searched.is_none() {
            self.home(ui);
        } else {
            self.top_bar(ui);
            egui::CentralPanel::default().show(ui, |ui| page(ui, |ui| self.results(ui)));
        }
        let ctx = ui.ctx().clone();
        self.settings_window(&ctx);
        self.prompt_window(&ctx);
        // keep the ETA and rates fresh between progress events
        if self.engine.active_count() > 0 {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // the console saved settings while this window was open, and
        // nothing changed here since: take those rather than write over
        // them (when both changed, the window's win, as before)
        if let Some(disk) = crate::console::store::saved_settings() {
            let (disk_seen, mine_seen) = &self.settings_seen;
            let mine = ron::ser::to_string(&self.settings).unwrap_or_default();
            if disk != *disk_seen && mine == *mine_seen {
                if let Ok(mut theirs) = ron::from_str::<Settings>(&disk) {
                    crate::nick::clean(&mut theirs.nick);
                    if crate::nick::is_valid(&theirs.nick) {
                        self.settings = theirs;
                    }
                }
            }
        }
        if let Ok(mine) = ron::ser::to_string(&self.settings) {
            storage.set_string(SETTINGS_KEY, mine.clone());
            self.settings_seen = (mine.clone(), mine);
        }
    }
}

/// A dialog window: fixed in size, in the middle of the main one.
fn dialog<'a>(title: &str) -> egui::Window<'a> {
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
}

/// The app icon as a texture, mipmapped since it is drawn far below its
/// 1024 px.
fn load_logo(ctx: &egui::Context) -> egui::TextureHandle {
    let icon = eframe::icon_data::from_png_bytes(crate::ICON_PNG)
        .expect("assets/icon.png is a valid, bundled PNG");
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    let options = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
    ctx.load_texture("logo", image, options)
}

fn logo(texture: &egui::TextureHandle, size: f32) -> egui::Image<'static> {
    egui::Image::from_texture((texture.id(), egui::Vec2::splat(size)))
}

fn error_color(ui: &egui::Ui) -> Color32 {
    ui.visuals().error_fg_color
}
