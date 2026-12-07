//! DomLoader.com, the console launcher for Windows.
//!
//! DomLoader.exe is a GUI-subsystem program, so cmd and PowerShell don't
//! wait for it: typed at a prompt, `DomLoader.exe --console` leaves the
//! shell reading the keyboard alongside it, and a script's exit code never
//! reaches `%ERRORLEVEL%`. This console-subsystem program, shipped as
//! DomLoader.com beside it, is what a bare `DomLoader` runs (PATHEXT puts
//! .COM before .EXE). The shell waits for it; it starts DomLoader.exe with
//! the same arguments and standard handles (the exe joins this console),
//! waits for it and exits with its code.
//!
//! With no arguments it opens the window and returns at once, as the exe
//! alone would: a shell has no reason to wait for the window.

/// Set for DomLoader.exe, so it knows a launcher is waiting for it and the
/// console it joins is its own to read.
const LAUNCHER_ENV: &str = "DOMLOADER_LAUNCHER";

#[cfg(windows)]
fn main() {
    use std::process::Command;

    let exe = match std::env::current_exe() {
        Ok(me) => me.with_file_name("DomLoader.exe"),
        Err(e) => {
            eprintln!("DomLoader: can't find DomLoader.exe: {e}");
            std::process::exit(1);
        }
    };
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut command = Command::new(&exe);
    command.args(&args);

    if args.is_empty() {
        // the window: start it and give the prompt back
        if let Err(e) = command.spawn() {
            eprintln!("DomLoader: can't start {}: {e}", exe.display());
            std::process::exit(1);
        }
        return;
    }

    // Ctrl+C reaches every program on the console: the exe handles it (or
    // is ended by it); this one stays to pass on the exit code. A handler,
    // not SetConsoleCtrlHandler(None, TRUE), whose ignoring the exe would
    // inherit.
    unsafe extern "system" fn ignore(_: u32) -> windows_sys::core::BOOL {
        1
    }
    // SAFETY: registers a handler that only returns; no pointers are kept.
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(ignore), 1);
    }

    let code = match command.env(LAUNCHER_ENV, "1").status() {
        // a code outside u8 (an NTSTATUS from a crash) goes through whole
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("DomLoader: can't start {}: {e}", exe.display());
            1
        }
    };
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    // built with the workspace everywhere, used only on Windows
    let _ = LAUNCHER_ENV;
    eprintln!("DomLoader.com is the Windows console launcher; run DomLoader instead.");
    std::process::exit(1);
}
