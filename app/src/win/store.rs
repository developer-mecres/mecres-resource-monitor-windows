//! Settings and Activity log on disk, in %LOCALAPPDATA%\Mecres\ResourceMonitor.
//! Writes go to a temp file first and are then renamed over the old file, so
//! a crash or a full disk never leaves a half-written settings file.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use monitor_core::activity::{self, Entry};
use monitor_core::settings::Settings;
use monitor_core::usage::{self, History};

/// Worked out once per run; the folder is created on first use.
pub fn data_dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::var_os("LOCALAPPDATA")?;
        let dir = PathBuf::from(base).join("Mecres").join("ResourceMonitor");
        fs::create_dir_all(&dir).ok()?;
        Some(dir)
    })
    .clone()
}

pub fn load_settings() -> Settings {
    data_dir()
        .and_then(|d| fs::read_to_string(d.join("settings.json")).ok())
        .map(|t| Settings::from_json(&t))
        .unwrap_or_default()
}

/// Returns false when the file couldn't be written (read-only folder, disk
/// full). The app keeps running with the settings in memory.
pub fn save_settings(s: &Settings) -> bool {
    let Some(d) = data_dir() else { return false };
    write_atomic(&d.join("settings.json"), s.to_json().as_bytes())
}

pub(super) fn write_atomic(path: &PathBuf, bytes: &[u8]) -> bool {
    let tmp = path.with_extension("tmp");
    let ok = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })()
    .is_ok();
    if !ok {
        let _ = fs::remove_file(&tmp);
    }
    ok
}

/// Load, trim to the retention limits and rewrite if anything was dropped.
pub fn load_activity(now: u64) -> Vec<Entry> {
    let Some(d) = data_dir() else { return Vec::new() };
    let path = d.join("activity.jsonl");
    let text = fs::read_to_string(&path).unwrap_or_default();
    let parsed = activity::parse(&text);
    let before = parsed.len();
    let trimmed = activity::trim(parsed, now);
    if trimmed.len() != before || text.lines().count() != before {
        write_atomic(&path, activity::serialize(&trimmed).as_bytes());
    }
    trimmed
}

/// Rewrites the whole log from memory (newest first in, oldest line first
/// out). Used when appends have made the file much longer than the limit.
pub fn rewrite_activity(entries: &[Entry]) -> bool {
    let Some(d) = data_dir() else { return false };
    write_atomic(&d.join("activity.jsonl"), activity::serialize(entries).as_bytes())
}

/// What each app used over the last week (app names stay in this file).
/// The second value is true when there was a file that couldn't be read.
pub fn load_usage(now: u64) -> (History, bool) {
    let Some(path) = data_dir().map(|d| d.join("usage.json")) else { return (History::new(), false) };
    let Ok(m) = fs::metadata(&path) else { return (History::new(), false) };
    let text = if m.len() <= usage::MAX_FILE as u64 { fs::read_to_string(&path).ok() } else { None };
    match text.and_then(|t| History::load(&t, now)) {
        Some(h) => (h, false),
        None => (History::new(), true),
    }
}

pub fn save_usage(h: &mut History) -> bool {
    let Some(d) = data_dir() else { return false };
    write_atomic(&d.join("usage.json"), h.save().as_bytes())
}

pub fn append_activity(e: &Entry) -> bool {
    let Some(d) = data_dir() else { return false };
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.join("activity.jsonl"))
        .and_then(|mut f| f.write_all(e.to_line().as_bytes()))
        .is_ok()
}
