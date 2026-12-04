//! The 7-Zip console program built into the app (see vendor/7zip/ and
//! build.rs): written to the cache folder on first use and run from there,
//! since an OS can only start a program from a file.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The program and the files it needs beside it, by name.
#[cfg(all(sevenzip, not(windows)))]
const FILES: &[(&str, &[u8])] = &[(
    "7zz",
    include_bytes!(concat!(env!("DOMLOADER_7ZIP_DIR"), "/7zz")),
)];
#[cfg(all(sevenzip, windows))]
const FILES: &[(&str, &[u8])] = &[
    (
        "7z.exe",
        include_bytes!(concat!(env!("DOMLOADER_7ZIP_DIR"), "/7z.exe")),
    ),
    (
        "7z.dll",
        include_bytes!(concat!(env!("DOMLOADER_7ZIP_DIR"), "/7z.dll")),
    ),
];
#[cfg(not(sevenzip))]
const FILES: &[(&str, &[u8])] = &[];

/// The 7-Zip version built in; `None` in a build for a platform without one.
pub fn version() -> Option<&'static str> {
    option_env!("DOMLOADER_7ZIP_VERSION").filter(|_| !FILES.is_empty())
}

/// Whether this build can extract at all.
pub fn available() -> bool {
    version().is_some()
}

/// The program, written to the app's cache folder if it isn't there (or
/// isn't the same) already.
pub fn install() -> Result<PathBuf, String> {
    let dir = cache_dir()
        .ok_or("no folder to put 7-Zip in")?
        .join(format!(
            "7zip-{}",
            version().ok_or("this build has no 7-Zip")?
        ));
    install_in(&dir)
}

/// [`install`] into `dir`.
pub fn install_in(dir: &Path) -> Result<PathBuf, String> {
    let (exe, _) = FILES.first().ok_or("this build has no 7-Zip")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    for (name, bytes) in FILES {
        let path = dir.join(name);
        // compared whole, not by size: a damaged or swapped copy is
        // replaced. A few MB, read once per archive.
        if std::fs::read(&path).is_ok_and(|have| have == *bytes) {
            continue;
        }
        // written aside and renamed into place, so another copy of the
        // app starting it meanwhile never runs half a file
        let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
        let written = std::fs::write(&tmp, bytes).and_then(|()| {
            make_executable(&tmp)?;
            std::fs::rename(&tmp, &path)
        });
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("could not write {}: {e}", path.display()));
        }
    }
    Ok(dir.join(exe))
}

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// A command running `exe` without a console window popping up beside the
/// app on Windows.
pub fn command(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The app's folder for files it can always make again: the platform's
/// cache folder.
fn cache_dir() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
    };
    Some(base?.join(crate::APP_ID))
}
