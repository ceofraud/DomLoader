//! The settings, shared with the window: eframe keeps them in its storage
//! file (`app.ron`, a map of keys to RON strings). The console reads and
//! writes the same entry, leaving the window's own (size, egui state) as
//! they are.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use crate::ui::{Settings, SETTINGS_KEY};

/// eframe's storage file for the app: eframe names its folder after the
/// viewport's app id when there is one (as the window sets), not the app
/// name, and the two differ in case.
fn file() -> Option<PathBuf> {
    eframe::storage_dir(crate::WINDOW_APP_ID).map(|d| d.join("app.ron"))
}

/// The console's own files go beside it: the prompt's history.
pub fn history_file() -> Option<PathBuf> {
    eframe::storage_dir(crate::WINDOW_APP_ID).map(|d| d.join("console_history"))
}

/// The file's entries: none when there is no file yet, an error when it
/// can't be read or doesn't parse (and must not be written over then).
fn read_map() -> Result<HashMap<String, String>, String> {
    let Some(path) = file() else {
        return Ok(HashMap::new());
    };
    match std::fs::read_to_string(&path) {
        Ok(s) => ron::from_str(&s).map_err(|e| format!("{} doesn't parse: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(e) => Err(format!("can't read {}: {e}", path.display())),
    }
}

/// The settings entry as it is in the file now, as RON: for the window,
/// to notice the console saved settings while it was open.
pub fn saved_settings() -> Option<String> {
    read_map().ok()?.remove(SETTINGS_KEY)
}

/// The settings the window saved last, or the defaults.
pub fn load() -> Settings {
    let mut settings: Settings = read_map()
        .unwrap_or_default()
        .get(SETTINGS_KEY)
        .and_then(|s| ron::from_str(s).ok())
        .unwrap_or_default();
    // as the window does: the file may have been edited by hand
    crate::nick::clean(&mut settings.nick);
    if !crate::nick::is_valid(&settings.nick) {
        settings.nick = crate::nick::generate();
    }
    settings
}

/// Write `settings` back, keeping every other entry of the file. Through
/// a temporary file, so a crash never leaves half of one. Not over a file
/// that can't be read: the window's entries in it would be lost.
pub fn save(settings: &Settings) -> Result<PathBuf, String> {
    let path = file().ok_or("no folder for settings on this system")?;
    let mut map = read_map()?;
    map.insert(
        SETTINGS_KEY.to_string(),
        ron::ser::to_string(settings).map_err(|e| e.to_string())?,
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("ron.console");
    let mut writer =
        std::io::BufWriter::new(std::fs::File::create(&tmp).map_err(|e| e.to_string())?);
    ron::Options::default()
        .to_io_writer_pretty(&mut writer, &map, ron::ser::PrettyConfig::default())
        .map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())?;
    drop(writer);
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}
