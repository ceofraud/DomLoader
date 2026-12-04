//! Buttons with an icon before the label. The icons are drawn, not glyphs:
//! the bundled fonts have none of these, and the system's emoji fonts differ
//! from one platform to the next (and are often in color).

use std::f32::consts::{PI, TAU};

use eframe::egui::{self, Atom, Color32, IdSalt, Pos2, RichText, Stroke, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Search,
    Settings,
    Download,
    /// The results: a list of rows.
    List,
    Copy,
    Check,
    Folder,
    /// Close, cancel, clear: a cross.
    Cross,
    Trash,
    Retry,
    Back,
    Dice,
    Eye,
    EyeOff,
    User,
    ChevronDown,
    /// A row that opens: a chevron pointing right.
    ChevronRight,
    /// The details of something: a page of lines.
    Details,
    /// An archive to unpack: a box with its lid.
    Archive,
}

/// A [`egui::Button`] with `icon` before its text, the icon in the text's
/// color.
pub struct IconButton {
    icon: Icon,
    text: RichText,
    small: bool,
    min_size: Vec2,
    fill: Option<Color32>,
    color: Option<Color32>,
    frame: bool,
}

pub fn button(icon: Icon, text: impl Into<RichText>) -> IconButton {
    IconButton {
        icon,
        text: text.into(),
        small: false,
        min_size: Vec2::ZERO,
        fill: None,
        color: None,
        frame: true,
    }
}

/// An [`IconButton`] with no text: the icon alone.
pub fn icon_button(icon: Icon) -> IconButton {
    button(icon, "")
}

impl IconButton {
    /// Without the top and bottom margin, as [`egui::Button::small`].
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn min_size(mut self, size: Vec2) -> Self {
        self.min_size = size;
        self
    }

    pub fn fill(mut self, fill: Color32) -> Self {
        self.fill = Some(fill);
        self
    }

    /// Without a background until hovered.
    pub fn frameless(mut self) -> Self {
        self.frame = false;
        self
    }

    /// The color of the text and the icon both.
    pub fn color(mut self, color: Color32) -> Self {
        self.color = Some(color);
        self
    }
}

impl egui::Widget for IconButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let id = IdSalt::new("icon");
        let size = ui.text_style_height(&egui::TextStyle::Body);
        let text = match self.color {
            Some(c) => self.text.color(c),
            None => self.text,
        };
        let icon = Atom::custom(id, Vec2::splat(size));
        let mut button = if text.is_empty() {
            egui::Button::new(icon)
        } else {
            egui::Button::new((icon, text))
        }
        .min_size(self.min_size)
        .frame(self.frame);
        if self.small {
            button = button.small();
        }
        if let Some(fill) = self.fill {
            button = button.fill(fill);
        }
        let resp = button.atom_ui(ui);
        if let Some(rect) = resp.rect(id) {
            let color = self
                .color
                .unwrap_or_else(|| ui.style().interact(&resp).text_color());
            paint(ui.painter(), rect, self.icon, color);
        }
        resp.response
    }
}

/// Draw `icon` in `rect`, on a grid of its size from 0 to 1.
pub fn paint(painter: &egui::Painter, rect: egui::Rect, icon: Icon, color: Color32) {
    // a little in from the edges, which the text's own glyphs leave too
    let rect = rect.shrink(rect.width() * 0.08);
    let s = rect.width();
    let stroke = Stroke::new((s / 10.0).max(1.2), color);
    let p = |x: f32, y: f32| rect.min + Vec2::new(x, y) * s;
    let line = |points: &[(f32, f32)]| {
        let points: Vec<Pos2> = points.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::line(points, stroke));
    };
    let closed = |points: &[(f32, f32)]| {
        let points: Vec<Pos2> = points.iter().map(|&(x, y)| p(x, y)).collect();
        painter.add(egui::Shape::closed_line(points, stroke));
    };
    // from `from` to `to` radians, clockwise on screen (y grows downwards)
    let arc = |c: (f32, f32), r: f32, from: f32, to: f32| -> Vec<Pos2> {
        (0..=24)
            .map(|i| {
                let a = from + (to - from) * i as f32 / 24.0;
                p(c.0 + r * a.cos(), c.1 + r * a.sin())
            })
            .collect()
    };
    match icon {
        Icon::Search => {
            painter.circle_stroke(p(0.42, 0.42), 0.28 * s, stroke);
            line(&[(0.63, 0.63), (0.9, 0.9)]);
        }
        Icon::Settings => {
            painter.circle_stroke(p(0.5, 0.5), 0.14 * s, stroke);
            painter.circle_stroke(p(0.5, 0.5), 0.3 * s, stroke);
            for i in 0..8 {
                let a = i as f32 * TAU / 8.0;
                let (dx, dy) = (a.cos(), a.sin());
                line(&[
                    (0.5 + 0.3 * dx, 0.5 + 0.3 * dy),
                    (0.5 + 0.45 * dx, 0.5 + 0.45 * dy),
                ]);
            }
        }
        Icon::Download => {
            line(&[(0.5, 0.1), (0.5, 0.62)]);
            line(&[(0.28, 0.42), (0.5, 0.64), (0.72, 0.42)]);
            line(&[(0.12, 0.66), (0.12, 0.88), (0.88, 0.88), (0.88, 0.66)]);
        }
        Icon::List => {
            for y in [0.24, 0.5, 0.76] {
                painter.circle_filled(p(0.14, y), stroke.width * 0.8, color);
                line(&[(0.32, y), (0.88, y)]);
            }
        }
        Icon::Copy => {
            closed(&[(0.36, 0.36), (0.88, 0.36), (0.88, 0.88), (0.36, 0.88)]);
            line(&[(0.12, 0.64), (0.12, 0.12), (0.64, 0.12)]);
        }
        Icon::Check => line(&[(0.15, 0.52), (0.4, 0.76), (0.86, 0.26)]),
        Icon::Folder => closed(&[
            (0.08, 0.2),
            (0.4, 0.2),
            (0.5, 0.32),
            (0.92, 0.32),
            (0.92, 0.82),
            (0.08, 0.82),
        ]),
        Icon::Back => {
            line(&[(0.88, 0.5), (0.14, 0.5)]);
            line(&[(0.4, 0.24), (0.14, 0.5), (0.4, 0.76)]);
        }
        Icon::Cross => {
            line(&[(0.22, 0.22), (0.78, 0.78)]);
            line(&[(0.78, 0.22), (0.22, 0.78)]);
        }
        Icon::Trash => {
            line(&[(0.12, 0.24), (0.88, 0.24)]);
            line(&[(0.38, 0.24), (0.38, 0.1), (0.62, 0.1), (0.62, 0.24)]);
            line(&[(0.22, 0.24), (0.28, 0.9), (0.72, 0.9), (0.78, 0.24)]);
            line(&[(0.44, 0.4), (0.44, 0.74)]);
            line(&[(0.56, 0.4), (0.56, 0.74)]);
        }
        Icon::Retry => {
            // three quarters of a circle, an arrowhead on its end
            let points = arc((0.5, 0.5), 0.34, -PI / 2.0, PI);
            painter.add(egui::Shape::line(points, stroke));
            line(&[(0.04, 0.6), (0.16, 0.46), (0.28, 0.6)]);
        }
        Icon::Dice => {
            closed(&[(0.12, 0.12), (0.88, 0.12), (0.88, 0.88), (0.12, 0.88)]);
            for (x, y) in [(0.32, 0.32), (0.5, 0.5), (0.68, 0.68)] {
                painter.circle_filled(p(x, y), stroke.width * 0.9, color);
            }
        }
        Icon::Eye | Icon::EyeOff => {
            // two arcs meeting in the corners at (0.08, 0.5) and (0.92, 0.5)
            let mut points = arc((0.5, 0.71), 0.47, -2.68, -0.46);
            points.extend(arc((0.5, 0.29), 0.47, 0.46, 2.68));
            painter.add(egui::Shape::closed_line(points, stroke));
            painter.circle_filled(p(0.5, 0.5), 0.12 * s, color);
            if icon == Icon::EyeOff {
                line(&[(0.14, 0.86), (0.86, 0.14)]);
            }
        }
        Icon::User => {
            painter.circle_stroke(p(0.5, 0.32), 0.18 * s, stroke);
            let points = arc((0.5, 0.92), 0.36, PI, TAU);
            painter.add(egui::Shape::line(points, stroke));
        }
        Icon::ChevronDown => line(&[(0.2, 0.36), (0.5, 0.66), (0.8, 0.36)]),
        Icon::ChevronRight => line(&[(0.36, 0.2), (0.66, 0.5), (0.36, 0.8)]),
        Icon::Details => {
            // a page with a folded corner, three lines of text on it
            closed(&[
                (0.18, 0.08),
                (0.6, 0.08),
                (0.82, 0.3),
                (0.82, 0.92),
                (0.18, 0.92),
            ]);
            line(&[(0.6, 0.08), (0.6, 0.3), (0.82, 0.3)]);
            for y in [0.5, 0.64, 0.78] {
                line(&[(0.32, y), (0.68, y)]);
            }
        }
        Icon::Archive => {
            closed(&[(0.08, 0.16), (0.92, 0.16), (0.92, 0.36), (0.08, 0.36)]);
            line(&[(0.16, 0.36), (0.16, 0.86), (0.84, 0.86), (0.84, 0.36)]);
            line(&[(0.38, 0.54), (0.62, 0.54)]);
        }
    }
}
