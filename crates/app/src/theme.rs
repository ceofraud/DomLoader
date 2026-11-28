//! The System / Light / Dark appearance setting. Dark is JetBrains'
//! Darcula, with the text colors nudged to stay readable (the palette the
//! IRC client this grew out of used). System follows the OS, so it shows
//! Darcula too whenever the OS is in dark mode.

use eframe::egui::{self, Color32, Stroke, Theme, ThemePreference};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }
}

/// Make Darcula the dark style, once at startup.
pub fn install(ctx: &egui::Context) {
    ctx.set_visuals_of(Theme::Dark, darcula());
}

pub fn apply(ctx: &egui::Context, appearance: Appearance) {
    let (preference, title_bar) = match appearance {
        Appearance::System => (ThemePreference::System, egui::SystemTheme::SystemDefault),
        Appearance::Light => (ThemePreference::Light, egui::SystemTheme::Light),
        Appearance::Dark => (ThemePreference::Dark, egui::SystemTheme::Dark),
    };
    ctx.set_theme(preference);
    // the native title bar (Windows, macOS) follows the OS unless told
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(title_bar));
}

/// Make the native title bar dark or light. Windows only: macOS follows
/// the `SetTheme` viewport command `apply` sends, and on Linux the window
/// manager draws it. winit's own switch on Windows uses an undocumented
/// call that current Windows 11 builds ignore; this is the documented one.
/// False when there is no window to set it on yet, to be tried again.
#[cfg(windows)]
pub fn title_bar(frame: &eframe::Frame, dark: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    let Ok(handle) = frame.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        // not a Win32 window: nothing this can do, so don't retry
        return true;
    };
    let value = i32::from(dark);
    // SAFETY: a live window handle from eframe, and a pointer to an i32 of
    // the size passed, as this attribute takes.
    unsafe {
        DwmSetWindowAttribute(
            win.hwnd.get() as _,
            DWMWA_USE_IMMERSIVE_DARK_MODE as _,
            std::ptr::from_ref(&value).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
    true
}

#[cfg(not(windows))]
pub fn title_bar(_frame: &eframe::Frame, _dark: bool) -> bool {
    true
}

/// For finished downloads and accepted nicks.
pub fn ok_color(visuals: &egui::Visuals) -> Color32 {
    if visuals.dark_mode {
        Color32::from_rgb(110, 200, 120)
    } else {
        Color32::from_rgb(30, 130, 50)
    }
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Backdrop of panels and the transcript-like lists.
const BG: Color32 = rgb(0x2B2B2B);
/// Windows, menus, the settings and register dialogs.
const SURFACE: Color32 = rgb(0x3C3F41);
/// Buttons at rest: Darcula's #4C5052, a touch darker for 4.5:1 text.
const RAISED: Color32 = rgb(0x4A4D4F);
const HOVER: Color32 = rgb(0x5C6164);
const PRESSED: Color32 = rgb(0x6A6F72);
/// Text fields and the progress-bar trough.
const WELL: Color32 = rgb(0x45494A);
/// Every other table row.
const STRIPE: Color32 = rgb(0x313335);
const BORDER: Color32 = rgb(0x323232);
const BORDER_STRONG: Color32 = rgb(0x555555);
/// Darcula's #A9B7C6, a step lighter for 7:1 on the backdrop.
const TEXT: Color32 = rgb(0xB3C0CE);
const TEXT_STRONG: Color32 = rgb(0xDCE3EA);
/// Darcula's #808080, lighter for 4.5:1 in dialogs as well as panels.
const TEXT_MUTED: Color32 = rgb(0xA6AEB8);
const ACCENT: Color32 = rgb(0x589DF6);
/// Darcula's selection blue.
const SELECTION: Color32 = rgb(0x214283);
const WARNING: Color32 = rgb(0xF0BE50);
/// JetBrains' error red, which clears 4.5:1 here where a plain red doesn't.
const DANGER: Color32 = rgb(0xFF6B68);

pub fn darcula() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    v.faint_bg_color = STRIPE;
    v.extreme_bg_color = WELL;
    v.text_edit_bg_color = Some(WELL);
    v.code_bg_color = SURFACE;
    v.weak_text_color = Some(TEXT_MUTED);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARNING;
    v.error_fg_color = DANGER;
    v.selection.bg_fill = SELECTION;
    v.selection.stroke = Stroke::new(1.0, TEXT_STRONG);

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);

    w.inactive.bg_fill = RAISED;
    w.inactive.weak_bg_fill = RAISED;
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);

    w.hovered.bg_fill = HOVER;
    w.hovered.weak_bg_fill = HOVER;
    w.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    w.hovered.fg_stroke = Stroke::new(1.5, TEXT_STRONG);

    w.active.bg_fill = PRESSED;
    w.active.weak_bg_fill = PRESSED;
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.active.fg_stroke = Stroke::new(2.0, TEXT_STRONG);

    w.open.bg_fill = SURFACE;
    w.open.weak_bg_fill = RAISED;
    w.open.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    w.open.fg_stroke = Stroke::new(1.0, TEXT_STRONG);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG contrast ratio of two opaque colors.
    fn contrast(a: Color32, b: Color32) -> f64 {
        let lum = |c: Color32| {
            let ch = |x: u8| {
                let x = f64::from(x) / 255.0;
                if x <= 0.039_28 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
        };
        let (hi, lo) = {
            let (x, y) = (lum(a), lum(b));
            if x > y {
                (x, y)
            } else {
                (y, x)
            }
        };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn darcula_text_is_readable() {
        assert!(contrast(TEXT, BG) >= 7.0, "{}", contrast(TEXT, BG));
        assert!(contrast(TEXT, SURFACE) >= 4.5);
        assert!(contrast(TEXT, RAISED) >= 4.5);
        assert!(contrast(TEXT, WELL) >= 4.5);
        assert!(contrast(TEXT_MUTED, BG) >= 4.5);
        assert!(contrast(TEXT_MUTED, SURFACE) >= 4.5);
        assert!(contrast(TEXT_STRONG, HOVER) >= 4.5);
        assert!(contrast(DANGER, BG) >= 4.5);
        assert!(contrast(WARNING, BG) >= 4.5);
        assert!(contrast(TEXT_STRONG, SELECTION) >= 4.5);
    }

    #[test]
    fn darcula_is_a_dark_style() {
        let v = darcula();
        assert!(v.dark_mode);
        assert_eq!(v.panel_fill, BG);
    }
}
