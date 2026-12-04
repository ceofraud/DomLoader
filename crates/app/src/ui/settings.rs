//! The settings eframe keeps between runs, and the window that edits them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Color32, Layout, RichText};
use serde::{Deserialize, Serialize};

use super::icons::{button, icon_button, Icon};
use super::transfers::open_folder;
use super::{dialog, logo, App};
use crate::engine::Profile;
use crate::irc::Account;
use crate::nick;
use crate::theme::{self, Appearance};

pub const SETTINGS_KEY: &str = "settings";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: PathBuf,
    pub nick: String,
    /// NickServ accounts, by network.
    pub accounts: BTreeMap<String, Account>,
    pub appearance: Appearance,
    /// Unpack downloaded archives (.zip, .rar, .7z, .tar, …) beside them.
    pub extract: bool,
    /// Delete an archive once it is unpacked without an error.
    pub delete_archives: bool,
    /// Unpack the archives that come out of an archive too.
    pub extract_nested: bool,
    /// The port passive DCC transfers listen on (and the next 9, for
    /// several at once); 0 for any free one.
    pub passive_port: u16,
    /// Have the router forward that port (UPnP).
    pub upnp: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let home = home_dir().unwrap_or_else(|| PathBuf::from("."));
        Self {
            download_dir: home.join("Downloads"),
            nick: nick::generate(),
            accounts: BTreeMap::new(),
            appearance: Appearance::System,
            extract: true,
            delete_archives: false,
            extract_nested: true,
            passive_port: 0,
            upnp: true,
        }
    }
}

impl Settings {
    /// What a download from `network` saves to and connects as.
    pub fn profile(&self, network: &str) -> Profile {
        Profile {
            dir: self.download_dir.clone(),
            nick: self.nick.clone(),
            account: self.accounts.get(network).cloned(),
            passive: crate::dcc::Passive {
                port: self.passive_port,
                upnp: self.upnp,
            },
        }
    }
}

impl App {
    /// A window of its own design: a header with the logo and a close
    /// button, then Appearance as three previews of the app, and cards for
    /// downloads and IRC, each setting a row with an icon, what it is and
    /// its controls; Done at the bottom.
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let settings = &mut self.settings;
        let texture = &self.logo;
        let frame = egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(20));
        dialog("Settings")
            .title_bar(false)
            .frame(frame)
            .show(ctx, |ui| {
                // narrower in a window too narrow for it (the app's
                // smallest is 520 wide), so it is never cut off
                let fit = ctx.content_rect().width() - 2.0 * 20.0 - 2.0 * 12.0;
                ui.set_width(WIDTH.min(fit).max(320.0));
                // Esc closes, unless it is leaving a text box first
                if ui.memory(|m| m.focused().is_none())
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    open = false;
                }
                if header(ui, texture) {
                    open = false;
                }
                ui.add_space(16.0);
                // in a window shorter than all of it, the middle scrolls
                let room = ctx.content_rect().height() - 180.0;
                egui::ScrollArea::vertical()
                    .max_height(room.max(160.0))
                    .show(ui, |ui| {
                        section(ui, "Appearance");
                        appearance(ui, &mut settings.appearance);
                        ui.add_space(GAP);

                        section(ui, "Downloads");
                        card(ui, |ui| {
                            folder_row(ui, &mut settings.download_dir);
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);
                            extract_rows(ui, settings);
                        });
                        ui.add_space(GAP);

                        section(ui, "IRC");
                        card(ui, |ui| {
                            nick_row(ui, &mut settings.nick);
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);
                            passive_rows(ui, &mut settings.upnp, &mut settings.passive_port);
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(4.0);
                            accounts(ui, &mut settings.accounts);
                        });
                        ui.add_space(GAP);

                        section(ui, "About");
                        card(ui, about);
                    });
                ui.add_space(16.0);
                if footer(ui) {
                    open = false;
                }
            });
        nick::clean(&mut self.settings.nick);
        // an unusable nick is replaced once the window closes
        if !open && !nick::is_valid(&self.settings.nick) {
            self.settings.nick = nick::generate();
        }
        self.show_settings = open;
    }
}

/// The width of the window's content, where there is room for it.
const WIDTH: f32 = 540.0;
/// The space between the window's sections.
const GAP: f32 = 14.0;
/// The project's home, linked from the About line under the title.
const REPO_URL: &str = "https://github.com/ceofraud/DomLoader";

/// The logo, "Settings" and the version under it, and a close button at
/// the right; true when that was clicked.
fn header(ui: &mut egui::Ui, texture: &egui::TextureHandle) -> bool {
    let mut close = false;
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 44.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add(logo(texture, 44.0));
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(3.0);
                ui.label(RichText::new("Settings").size(22.0).strong());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(
                        RichText::new(format!(
                            "DomLoader {}  ·  build {}  ·",
                            env!("CARGO_PKG_VERSION"),
                            env!("DOMLOADER_BUILD")
                        ))
                        .small()
                        .weak(),
                    );
                    ui.hyperlink_to(RichText::new("GitHub").small(), REPO_URL);
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                close = ui
                    .add(icon_button(Icon::Cross).frameless())
                    .on_hover_text("Close (Esc)")
                    .clicked();
            });
        },
    );
    close
}

/// A small heading over a group, as over the download cards.
fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title.to_uppercase())
            .small()
            .strong()
            .color(ui.visuals().weak_text_color()),
    );
    ui.add_space(4.0);
}

/// `add` in a frame like a download card's, the full width.
fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    super::list_frame(ui.visuals())
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// A setting: its icon in a tinted tile, its name with a line about it
/// below, and its controls at the right (added right to left).
fn row(
    ui: &mut egui::Ui,
    icon: Icon,
    title: &str,
    detail: RichText,
    hover: Option<&str>,
    controls: impl FnOnce(&mut egui::Ui),
) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 40.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            icon_tile(ui, icon);
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                controls(ui);
                ui.add_space(8.0);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                    let resp = ui.add(egui::Label::new(detail).truncate());
                    if let Some(hover) = hover {
                        resp.on_hover_text(hover);
                    }
                });
            });
        },
    );
}

/// An icon on a rounded square in a tint of the accent.
fn icon_tile(ui: &mut egui::Ui, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(34.0), egui::Sense::hover());
    let accent = ui.visuals().hyperlink_color;
    ui.painter()
        .rect_filled(rect, 8.0, accent.gamma_multiply(0.16));
    let icon_rect = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(18.0));
    super::icons::paint(ui.painter(), icon_rect, icon, accent);
}

/// The three appearances as small pictures of the app in their colors,
/// the one in use outlined and checked.
fn appearance(ui: &mut egui::Ui, current: &mut Appearance) {
    let gap = 12.0;
    let width = (ui.available_width() - 2.0 * gap) / 3.0;
    let height = width * 0.46;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for a in Appearance::ALL {
            ui.vertical(|ui| {
                ui.set_width(width);
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    *current = a;
                }
                if ui.is_rect_visible(rect) {
                    paint_tile(ui, rect, a, *current == a, resp.hovered());
                }
                ui.add_space(6.0);
                let name = a.label();
                let note = match a {
                    Appearance::System => "Follows the OS",
                    Appearance::Light => "Bright and plain",
                    Appearance::Dark => "JetBrains' Darcula",
                };
                let on = *current == a;
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let mut name = RichText::new(name);
                    if on {
                        name = name.strong();
                    }
                    if ui
                        .add(egui::Label::new(name).sense(egui::Sense::click()))
                        .clicked()
                    {
                        *current = a;
                    }
                    ui.label(RichText::new(note).small().weak());
                });
            });
        }
    });
}

/// One appearance's tile: a picture of the app in its colors (half and
/// half for System), outlined when picked or hovered.
fn paint_tile(ui: &egui::Ui, rect: egui::Rect, a: Appearance, on: bool, hovered: bool) {
    let painter = ui.painter();
    let light = egui::Visuals::light();
    let dark = theme::darcula();
    match a {
        Appearance::Light => preview(painter, rect, &light),
        Appearance::Dark => preview(painter, rect, &dark),
        Appearance::System => {
            let mid = rect.center().x;
            let (left, right) = (
                egui::Rect::from_min_max(rect.min, egui::pos2(mid, rect.max.y)),
                egui::Rect::from_min_max(egui::pos2(mid, rect.min.y), rect.max),
            );
            preview(&painter.with_clip_rect(left), rect, &light);
            preview(&painter.with_clip_rect(right), rect, &dark);
        }
    }
    let v = ui.visuals();
    let accent = v.hyperlink_color;
    let (width, color) = if on {
        (2.0, accent)
    } else if hovered {
        (1.5, v.widgets.hovered.fg_stroke.color.gamma_multiply(0.6))
    } else {
        (1.0, v.widgets.noninteractive.bg_stroke.color)
    };
    painter.rect_stroke(
        rect,
        RADIUS,
        egui::Stroke::new(width, color),
        egui::StrokeKind::Outside,
    );
    if on {
        let c = rect.right_top() + egui::vec2(-12.0, 12.0);
        painter.circle(c, 8.0, accent, egui::Stroke::new(1.5, v.window_fill));
        let check = egui::Rect::from_center_size(c, egui::Vec2::splat(11.0));
        super::icons::paint(painter, check, Icon::Check, Color32::WHITE);
    }
}

const RADIUS: f32 = 8.0;

/// The app in miniature, in `v`'s colors: the top bar with its search box
/// and button, and a list of files with their colored kinds.
fn preview(painter: &egui::Painter, rect: egui::Rect, v: &egui::Visuals) {
    let (w, h) = (rect.width(), rect.height());
    let at = |x: f32, y: f32| rect.min + egui::vec2(x * w, y * h);
    let block =
        |x0: f32, y0: f32, x1: f32, y1: f32| egui::Rect::from_min_max(at(x0, y0), at(x1, y1));
    painter.rect_filled(rect, RADIUS, v.panel_fill);
    // the top bar: a box, a button in the accent
    let bar = block(0.0, 0.0, 1.0, 0.24);
    painter.rect_filled(
        bar,
        egui::CornerRadius {
            nw: RADIUS as u8,
            ne: RADIUS as u8,
            sw: 0,
            se: 0,
        },
        v.window_fill,
    );
    // short of the right edge, where the picked one's check goes
    painter.rect_filled(block(0.07, 0.07, 0.55, 0.17), 3.0, v.extreme_bg_color);
    painter.rect_filled(block(0.59, 0.07, 0.72, 0.17), 3.0, v.selection.bg_fill);
    painter.rect_filled(
        block(0.75, 0.07, 0.82, 0.17),
        3.0,
        v.widgets.inactive.bg_fill,
    );
    // the list, in its frame
    let list = block(0.07, 0.33, 0.93, 0.9);
    painter.rect(
        list,
        4.0,
        v.faint_bg_color,
        v.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let text = v.text_color().gamma_multiply(0.55);
    let weak = v.weak_text_color().gamma_multiply(0.45);
    let kinds = [
        Color32::from_rgb(0x9B, 0x6C, 0xE8),
        Color32::from_rgb(0x2C, 0xB5, 0xA8),
        Color32::from_rgb(0xE0, 0xA0, 0x30),
    ];
    for (i, (kind, len)) in kinds.into_iter().zip([0.42, 0.3, 0.36]).enumerate() {
        let y = 0.44 + i as f32 * 0.15;
        painter.rect_filled(
            block(0.12, y, 0.19, y + 0.07),
            1.5,
            kind.gamma_multiply(0.8),
        );
        painter.rect_filled(block(0.23, y + 0.015, 0.23 + len, y + 0.055), 1.5, text);
        painter.rect_filled(block(0.76, y + 0.015, 0.88, y + 0.055), 1.5, weak);
    }
}

/// Where downloads go: the folder, short, with buttons to open and change it.
fn folder_row(ui: &mut egui::Ui, dir: &mut PathBuf) {
    let full = dir.display().to_string();
    // the folder is the setting itself: not as small as the other lines
    let detail = RichText::new(short_path(dir)).weak();
    let mut pick = false;
    let mut open = false;
    row(
        ui,
        Icon::Folder,
        "Download folder",
        detail,
        Some(&full),
        |ui| {
            pick = ui.add(egui::Button::new("Change…")).clicked();
            open = ui
                .add(icon_button(Icon::Folder))
                .on_hover_text("Open it in the file manager")
                .clicked();
        },
    );
    if open {
        open_folder(dir);
    }
    if pick {
        if let Some(picked) = rfd::FileDialog::new().set_directory(&*dir).pick_folder() {
            *dir = picked;
        }
    }
}

/// Whether to unpack downloaded archives, and whether to delete them
/// afterwards; the second only matters, and can only be changed, while the
/// first is on.
fn extract_rows(ui: &mut egui::Ui, settings: &mut Settings) {
    let Settings {
        extract,
        delete_archives: delete,
        extract_nested: nested,
        ..
    } = settings;
    let available = crate::extract::available();
    let detail = match crate::extract::version() {
        Some(version) => RichText::new(format!(
            "Unpacks .zip, .rar, .7z and .tar downloads with the built-in 7-Zip {version}"
        ))
        .small()
        .weak(),
        None => RichText::new("Not available in this build")
            .small()
            .color(ui.visuals().warn_fg_color),
    };
    let hover = "Into the download folder: a single file or folder as it is, \
                 more under a folder named after the archive. \
                 Split archives (.part1.rar, .7z.001, …) once all their parts are there.";
    row(
        ui,
        Icon::Archive,
        "Extract archives",
        detail,
        Some(hover),
        |ui| {
            ui.add_enabled_ui(available, |ui| {
                toggle(ui, extract).on_hover_text("Extract archives after downloading");
            });
        },
    );
    ui.add_space(4.0);
    let detail = RichText::new("Archives inside archives, up to four layers deep")
        .small()
        .weak();
    let hover = "Each into the folder it lies in, deleted once it came out intact; \
                 one that won't unpack is kept as it is.";
    row(
        ui,
        Icon::Archive,
        "Extract nested archives",
        detail,
        Some(hover),
        |ui| {
            ui.add_enabled_ui(available && *extract, |ui| {
                toggle(ui, nested)
                    .on_hover_text("Also extract the archives that come out of an archive");
            });
        },
    );
    ui.add_space(4.0);
    let detail = RichText::new("Only once every file came out of it intact")
        .small()
        .weak();
    row(
        ui,
        Icon::Trash,
        "Delete archives afterwards",
        detail,
        None,
        |ui| {
            ui.add_enabled_ui(available && *extract, |ui| {
                toggle(ui, delete)
                    .on_hover_text("Delete each archive (all its parts) once extracted");
            });
        },
    );
}

/// An on/off switch: a pill in the accent while on, its knob at that end.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = egui::vec2(36.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), *on, ""));
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, *on);
        let v = ui.visuals();
        let widget = v.widgets.style(&resp);
        let radius = rect.height() / 2.0;
        let off_fill = v.widgets.inactive.bg_fill;
        // on but greyed out: the accent, faded
        let on_fill = if ui.is_enabled() {
            v.hyperlink_color
        } else {
            v.hyperlink_color.gamma_multiply(0.4)
        };
        let fill = off_fill.lerp_to_gamma(on_fill, t);
        ui.painter().rect(
            rect,
            radius,
            fill,
            widget.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        let knob = if ui.is_enabled() {
            Color32::WHITE
        } else {
            v.weak_text_color()
        };
        ui.painter()
            .circle_filled(egui::pos2(x, rect.center().y), radius - 3.0, knob);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The nick to connect as, with a dice for a random one, and a warning
/// in place of the explanation while it can't be used.
fn nick_row(ui: &mut egui::Ui, nick: &mut String) {
    let detail = if nick::is_valid(nick) {
        RichText::new("Used on networks you connect to from now on")
            .small()
            .weak()
    } else {
        RichText::new("Can't be empty or start with a digit or dash")
            .small()
            .color(ui.visuals().warn_fg_color)
    };
    row(ui, Icon::User, "Nickname", detail, None, |ui| {
        if ui
            .add(icon_button(Icon::Dice))
            .on_hover_text("A random one")
            .clicked()
        {
            *nick = nick::generate();
        }
        let edit = ui.add(
            egui::TextEdit::singleline(nick)
                .id_salt("settings_nick")
                .desired_width(170.0)
                .margin(egui::vec2(8.0, 5.0)),
        );
        // the light theme's box is as pale as the card at rest: outline it
        if !edit.has_focus() && !edit.hovered() {
            let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
            ui.painter()
                .rect_stroke(edit.rect, 2.0, stroke, egui::StrokeKind::Inside);
        }
    });
}

/// How bots that send passively (they connect to us) reach this computer:
/// the router forwarding a port over UPnP, and which port.
fn passive_rows(ui: &mut egui::Ui, upnp: &mut bool, port: &mut u16) {
    let hover = "Some bots can't take connections and ask to connect to you instead \
                 (passive or reverse DCC). That needs a port on this computer the \
                 internet can reach.";
    let detail = RichText::new("Lets bots that send passively connect to you")
        .small()
        .weak();
    row(
        ui,
        Icon::Download,
        "Router port forwarding (UPnP)",
        detail,
        Some(hover),
        |ui| {
            toggle(ui, upnp)
                .on_hover_text("Ask the router to forward the port while a bot connects");
        },
    );
    ui.add_space(4.0);
    let detail = if *port == 0 && !*upnp {
        RichText::new("Set one and forward it on the router, or turn on UPnP")
            .small()
            .color(ui.visuals().warn_fg_color)
    } else if *port == 0 {
        RichText::new("Any free port, forwarded by the router")
            .small()
            .weak()
    } else if cfg!(target_os = "linux") && *port < 1024 {
        // below 1024 only root may listen on Linux
        RichText::new("Linux lets apps listen on 1024 and up only")
            .small()
            .color(ui.visuals().warn_fg_color)
    } else {
        RichText::new(format!(
            "{} to {}, for several at once",
            port,
            port.saturating_add(9)
        ))
        .small()
        .weak()
    };
    row(
        ui,
        Icon::Details,
        "Port for passive transfers",
        detail,
        Some("Forward this port (and the 9 after it) to this computer on the router if its UPnP is off. 0: any port, which needs UPnP."),
        |ui| {
            ui.add(
                egui::DragValue::new(port)
                    .range(0..=65535)
                    .speed(0.0)
                    .custom_formatter(|v, _| {
                        if v == 0.0 {
                            "Any".into()
                        } else {
                            format!("{v}")
                        }
                    })
                    .custom_parser(|text| {
                        let text = text.trim();
                        if text.eq_ignore_ascii_case("any") || text.is_empty() {
                            Some(0.0)
                        } else {
                            text.parse().ok()
                        }
                    }),
            )
            .on_hover_text("Click to type a port");
        },
    );
}

/// The registered nicks, one line each with its network's color and a
/// button to forget it; a word on what they are while there are none.
fn accounts(ui: &mut egui::Ui, accounts: &mut BTreeMap<String, Account>) {
    ui.label(
        RichText::new("Registered nicks")
            .small()
            .strong()
            .color(ui.visuals().weak_text_color()),
    );
    if accounts.is_empty() {
        ui.add_space(2.0);
        ui.label(
            RichText::new(
                "None yet. When a channel only lets in registered nicks, \
                 DomLoader offers to register one, and keeps it here.",
            )
            .small()
            .weak(),
        );
        return;
    }
    let mut forget = None;
    for (network, account) in accounts.iter() {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let color = super::results::network_color(ui.visuals(), network);
                let (dot, _) = ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, color);
                ui.label(RichText::new(super::results::short_network(network)).strong())
                    .on_hover_text(network);
                ui.label(RichText::new(&account.nick).weak());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let hint = format!("Forget it: stop identifying as {} there", account.nick);
                    if ui
                        .add(button(Icon::Trash, "Forget").small().frameless())
                        .on_hover_text(hint)
                        .clicked()
                    {
                        forget = Some(network.clone());
                    }
                });
            },
        );
    }
    if let Some(network) = forget {
        accounts.remove(&network);
    }
}

/// Third-party software in the app: its name, what it does here, its
/// license and its home. Keep in step with "Third-party software" in the
/// README.
const CREDITS: &[(&str, &str, &str, &str)] = &[
    (
        "egui / eframe",
        "The window and everything in it",
        "MIT or Apache-2.0",
        "https://github.com/emilk/egui",
    ),
    (
        "egui's fonts",
        "Ubuntu, Hack, Noto Emoji and icon fonts",
        "UFL-1.0, MIT, OFL-1.1",
        "https://github.com/emilk/egui/tree/main/crates/epaint_default_fonts",
    ),
    (
        "winit",
        "Windows and input on each OS",
        "Apache-2.0",
        "https://github.com/rust-windowing/winit",
    ),
    (
        "rfd",
        "The folder picker",
        "MIT",
        "https://github.com/PolyMeilex/rfd",
    ),
    (
        "rustls",
        "TLS for IRC and the searches",
        "Apache-2.0, ISC or MIT",
        "https://github.com/rustls/rustls",
    ),
    (
        "ring",
        "rustls's cryptography",
        "Apache-2.0 and ISC",
        "https://github.com/briansmith/ring",
    ),
    (
        "webpki-roots",
        "Mozilla's CA certificates, as a fallback",
        "CDLA-Permissive-2.0",
        "https://github.com/rustls/webpki-roots",
    ),
    (
        "ureq",
        "HTTP for the search engines",
        "MIT or Apache-2.0",
        "https://github.com/algesten/ureq",
    ),
    (
        "serde",
        "Settings and search results as JSON",
        "MIT or Apache-2.0",
        "https://serde.rs",
    ),
    (
        "igd-next",
        "Router port forwarding (UPnP) for passive DCC",
        "MIT",
        "https://github.com/dariusc93/rust-igd",
    ),
];

/// DomLoader's own license, then the 7-Zip built in and the main Rust
/// libraries the app is made of, each with its license and a link.
fn about(ui: &mut egui::Ui) {
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new("DomLoader is free software under the").small());
        ui.hyperlink_to(
            RichText::new("GPL-3.0-or-later").small(),
            format!("{REPO_URL}/blob/main/LICENSE"),
        );
    });
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(2.0);
    ui.label(
        RichText::new("Built with")
            .small()
            .strong()
            .color(ui.visuals().weak_text_color()),
    );
    let seven = match crate::extract::version() {
        Some(version) => format!("7-Zip {version}"),
        None => "7-Zip".to_string(),
    };
    credit(
        ui,
        &seven,
        "Unpacks archives, © Igor Pavlov",
        "LGPL-2.1+ with the unRAR restriction, parts BSD",
        "https://www.7-zip.org",
    );
    for (name, what, license, url) in CREDITS {
        credit(ui, name, what, license, url);
    }
    ui.add_space(2.0);
    ui.label(
        RichText::new(
            "The license texts ship beside the app: LICENSE-7zip.txt, with 7-Zip's \
             source in 7zip-src.tar.xz, and THIRD-PARTY-LICENSES.txt for every Rust \
             library in it, these and the smaller ones they use.",
        )
        .small()
        .weak(),
    );
}

/// One line of the About card, wrapping where the window is narrow: the
/// name linked to its home, what it does here, and its license.
fn credit(ui: &mut egui::Ui, name: &str, what: &str, license: &str, url: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.hyperlink_to(RichText::new(name).small().strong(), url);
        ui.label(RichText::new(what).small());
        ui.label(RichText::new(format!("· {license}")).small().weak());
    });
}

/// The app's motto and a Done button; true when that was clicked.
fn footer(ui: &mut egui::Ui) -> bool {
    let mut done = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Easy XDCC downloader - for good dudes.")
                .small()
                .weak()
                .italics(),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let done_button =
                super::primary_button(ui, Icon::Check, "Done").min_size(egui::vec2(96.0, 30.0));
            done = ui.add(done_button).clicked();
        });
    });
    done
}

/// The user's home folder.
fn home_dir() -> Option<PathBuf> {
    // USERPROFILE first on Windows: a HOME there comes from a Unix shell
    // (Git Bash, MSYS) the app happened to be started from
    let vars = if cfg!(windows) {
        ["USERPROFILE", "HOME"]
    } else {
        ["HOME", "USERPROFILE"]
    };
    vars.iter().find_map(std::env::var_os).map(PathBuf::from)
}

/// `path` with the home folder written as `~`, as macOS and Linux users
/// know it; unchanged on Windows, where `~` means nothing.
fn short_path(path: &Path) -> String {
    let rest = home_dir()
        .filter(|home| !cfg!(windows) && !home.as_os_str().is_empty())
        .and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf));
    match rest {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}
