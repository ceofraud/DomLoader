//! DomLoader — search XDCC packs on xdcc.eu, skullxdcc.com and
//! xdcc.ceofraud.io and download them: it connects to the bot's IRC network, joins its channel (and any
//! channel that one requires), asks the bot for the pack and receives it
//! over DCC, and unpacks it if it is an archive.

// Release builds are GUI apps on Windows: no console window alongside.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod dcc;
mod engine;
mod extract;
mod format;
mod irc;
mod net;
mod nick;
mod portmap;
mod proto;
mod rules;
mod search;
mod theme;
mod ui;

use eframe::egui;

/// The name eframe keys its settings folder on.
const APP_ID: &str = "DomLoader";
/// The window icon, also the logo the window shows.
const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon.png");

/// The icon the window hands the OS. On macOS that becomes the Dock icon
/// while the app runs, in place of the bundle's .icns, so it is the macOS
/// layout there too (Apple's grid, margin and shadow), not the full-bleed
/// tile, which looked out of place beside the other apps.
#[cfg(target_os = "macos")]
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../../../assets/icon-macos.png");
#[cfg(not(target_os = "macos"))]
const WINDOW_ICON_PNG: &[u8] = ICON_PNG;

fn main() -> eframe::Result<()> {
    let icon = eframe::icon_data::from_png_bytes(WINDOW_ICON_PNG)
        .expect("the window icon is a valid, bundled PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([980.0, 640.0])
            .with_min_inner_size([520.0, 360.0])
            .with_title(APP_ID)
            // Wayland's app id and X11's WM_CLASS: what the desktop
            // matches to domloader.desktop (assets/linux/) for the icon
            // and name in the dock and the window switcher
            .with_app_id("domloader")
            .with_icon(std::sync::Arc::new(icon)),
        ..Default::default()
    };
    eframe::run_native(
        APP_ID,
        options,
        Box::new(|cc| Ok(Box::new(ui::App::new(cc)))),
    )
}
