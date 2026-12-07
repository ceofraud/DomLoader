//! DomLoader — search XDCC packs on xdcc.eu, skullxdcc.com and
//! xdcc.ceofraud.io and download them: it connects to the bot's IRC network, joins its channel (and any
//! channel that one requires), asks the bot for the pack and receives it
//! over DCC, and unpacks it if it is an archive.

// Release builds are GUI apps on Windows: no console window alongside.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod console;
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

/// The app's name, and the window's title.
const APP_ID: &str = "DomLoader";
/// Wayland's app id and X11's WM_CLASS; also the name eframe keys its
/// settings folder on, which the console reads too (console/store.rs).
const WINDOW_APP_ID: &str = "domloader";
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

const USAGE: &str = "\
DomLoader - search XDCC packs and download them over IRC/DCC

Usage:
  DomLoader                     open the window
  DomLoader --console [words]   the console instead, searching for the words if given
  DomLoader --help | --version

In the console, type words to search and /help for the commands. With
input from a pipe it reads the commands line by line and exits once the
downloads are done:
  printf 'ubuntu 24.04 iso\\n/get 1\\n' | DomLoader --console
";

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Launch {
    Window,
    Console(Option<String>),
    Help,
    Version,
    Unknown(String),
}

/// `-c`/`--console` (also `--cli`, `--tui`, `console`) for the console,
/// with any words after it as a first search. Anything else the OS may
/// pass a GUI app (macOS's old `-psn_…`) opens the window as before.
fn launch(args: &[String]) -> Launch {
    let mut console = false;
    let mut words = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        match arg.as_str() {
            "-c" | "--console" | "--cli" | "--tui" => console = true,
            "console" | "cli" if i == 0 => console = true,
            "-h" | "--help" => return Launch::Help,
            // bare words only first: after `--console` they are a search
            "help" | "/?" if i == 0 => return Launch::Help,
            "-V" | "--version" => return Launch::Version,
            "--" => words.extend(args[i + 1..].iter().cloned()),
            a if a.starts_with("-psn_") => {}
            a if console && !a.starts_with('-') => words.push(a.to_string()),
            a if a.starts_with('-') => return Launch::Unknown(a.to_string()),
            _ => words.push(arg.clone()),
        }
        if arg == "--" {
            break;
        }
    }
    if !console {
        return if words.is_empty() {
            Launch::Window
        } else {
            Launch::Unknown(words.join(" "))
        };
    }
    let query = words.join(" ");
    Launch::Console((!query.trim().is_empty()).then_some(query))
}

/// Set by DomLoader.com (crates/launcher), the console-subsystem launcher
/// that a shell runs for a bare `DomLoader` and waits for.
#[cfg(windows)]
const LAUNCHER_ENV: &str = "DOMLOADER_LAUNCHER";

/// Release builds on Windows are GUI apps, which get no console: take the
/// one they were started from, else open one, and have it understand the
/// console's color and cursor codes.
///
/// Joining a console points the standard handles at it, so the ones a
/// shell redirected (`< script.txt`, `| more`, `> log.txt`) are put back.
///
/// `prompt` is for the interactive console: cmd and PowerShell don't wait
/// for a GUI app, so one typed at their prompt as `DomLoader.exe --console`
/// would share the keyboard with the shell. Unless DomLoader.com started
/// it (and waits), it then opens a console window of its own instead.
#[cfg(windows)]
fn attach_console(prompt: bool) {
    use std::io::Write;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE};
    use windows_sys::Win32::System::Console::{
        AllocConsole, AttachConsole, FreeConsole, GetConsoleMode, GetConsoleWindow, GetStdHandle,
        SetConsoleMode, SetStdHandle, ATTACH_PARENT_PROCESS, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    /// A file or a pipe, not a console (nor nothing).
    unsafe fn redirected(h: HANDLE) -> bool {
        !h.is_null()
            && h != INVALID_HANDLE_VALUE
            && matches!(GetFileType(h), FILE_TYPE_DISK | FILE_TYPE_PIPE)
    }

    // SAFETY: plain Win32 calls; the handles are only passed back to the
    // calls that hand them out, and the mode out-param is a local.
    unsafe {
        // a debug build is a console app: its console is the shell's, and
        // the shell waits for it
        if GetConsoleWindow().is_null() {
            let ids: [STD_HANDLE; 3] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
            let saved = ids.map(|id| (id, GetStdHandle(id)));
            let restore = || {
                for (id, h) in saved {
                    if redirected(h) {
                        SetStdHandle(id, h);
                    }
                }
            };
            if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
                restore();
                let typed = !redirected(saved[0].1);
                if prompt && typed && std::env::var_os(LAUNCHER_ENV).is_none() {
                    let _ = writeln!(
                        std::io::stderr(),
                        "DomLoader: the console opens in a window of its own. Type \
                         `DomLoader --console` (without .exe) to have it here."
                    );
                    FreeConsole();
                    AllocConsole();
                    restore();
                }
            } else {
                AllocConsole();
                restore();
            }
        }
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(out, &mut mode) != 0 {
            SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

#[cfg(not(windows))]
fn attach_console(_prompt: bool) {}

/// Whether there is a terminal to fall back to the console in. On Windows
/// the release exe has no console until it attaches to one, so its handles
/// never look like a terminal: there, DomLoader.com waiting for it is what
/// says it was typed at a shell's prompt.
fn has_terminal() -> bool {
    use std::io::IsTerminal;
    #[cfg(windows)]
    if std::env::var_os(LAUNCHER_ENV).is_some() {
        return true;
    }
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Linux with no display server at all (an SSH session, a server): the
/// window can't open, so a terminal gets the console instead.
fn headless() -> bool {
    cfg!(all(unix, not(target_os = "macos")))
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match launch(&args) {
        Launch::Help => {
            attach_console(false);
            print!("{USAGE}");
            0
        }
        Launch::Version => {
            attach_console(false);
            println!("DomLoader {}", env!("CARGO_PKG_VERSION"));
            0
        }
        // from a terminal, say what was wrong; a launcher (a desktop file,
        // Explorer) gets the window as before
        Launch::Unknown(arg) if has_terminal() => {
            attach_console(false);
            eprintln!("DomLoader: unknown argument {arg:?}\n\n{USAGE}");
            2
        }
        Launch::Console(query) => {
            attach_console(true);
            console::run(query, None)
        }
        Launch::Window if headless() && has_terminal() => console::run(
            None,
            Some("No display to open the window on: here is the console instead.".into()),
        ),
        Launch::Window | Launch::Unknown(_) => match window() {
            Ok(()) => 0,
            Err(e) if has_terminal() => {
                attach_console(true);
                console::run(
                    None,
                    Some(format!(
                        "The window could not open ({e}): here is the console instead."
                    )),
                )
            }
            Err(e) => {
                eprintln!("DomLoader: {e}");
                1
            }
        },
    };
    std::process::exit(code);
}

fn window() -> eframe::Result<()> {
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
            .with_app_id(WINDOW_APP_ID)
            .with_icon(std::sync::Arc::new(icon)),
        ..Default::default()
    };
    eframe::run_native(
        APP_ID,
        options,
        Box::new(|cc| Ok(Box::new(ui::App::new(cc)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn the_command_line_picks_window_or_console() {
        assert_eq!(launch(&[]), Launch::Window);
        assert_eq!(launch(&args("-psn_0_12345")), Launch::Window);
        assert_eq!(launch(&args("--console")), Launch::Console(None));
        assert_eq!(
            launch(&args("-c ubuntu iso")),
            Launch::Console(Some("ubuntu iso".into()))
        );
        assert_eq!(launch(&args("console")), Launch::Console(None));
        assert_eq!(launch(&args("--help")), Launch::Help);
        assert_eq!(launch(&args("help")), Launch::Help);
        assert_eq!(
            launch(&args("--console help desk")),
            Launch::Console(Some("help desk".into()))
        );
        assert_eq!(launch(&args("-V")), Launch::Version);
        assert!(matches!(launch(&args("--bogus")), Launch::Unknown(_)));
        assert!(matches!(launch(&args("ubuntu")), Launch::Unknown(_)));
    }
}
