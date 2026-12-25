//! Settings and Activity log on disk, in %LOCALAPPDATA%\Mecres\ResourceMonitor.
//! Writes go to a temp file first and are then renamed over the old file, so
//! a crash or a full disk never leaves a half-written settings file.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use monitor_core::activity::{self, Entry};
use monitor_core::settings::Settings;
use monitor_core::usage::{self, History};

use super::{report, settingsfile};

const LOG_UNSAVED: &str = "The activity log couldn't be saved";

/// Worked out once per run; the folder is created on first use.
pub fn data_dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let base = std::env::var_os("LOCALAPPDATA")?;
        let dir = PathBuf::from(base).join("Mecres").join("ResourceMonitor");
        fs::create_dir_all(&dir).map_err(|e| report::io_failed("The app's folder couldn't be made", &e)).ok()?;
        Some(dir)
    })
    .clone()
}

/// The file's text; None when there is none. Any other reason is reported.
/// Bytes that aren't text are replaced, so one damaged line in the activity
/// log costs that line and not the whole log.
fn read(path: &Path, what: &'static str) -> Option<String> {
    match fs::read(path) {
        Ok(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                report::io_failed(what, &e);
            }
            None
        }
    }
}

pub fn load_settings() -> Settings {
    data_dir().map(|d| settingsfile::load(&d)).unwrap_or_default()
}

/// After an edit by hand; None while the file can't be used.
pub fn edited_settings() -> Option<Settings> {
    settingsfile::edited(&data_dir()?)
}

/// Returns false when the file couldn't be written (read-only folder, disk
/// full). The app keeps running with the settings in memory.
pub fn save_settings(s: &Settings) -> bool {
    let Some(d) = data_dir() else { return false };
    settingsfile::save(&d, s)
}

/// `what`: the words for Sentry when it fails.
pub(super) fn write_atomic(path: &Path, bytes: &[u8], what: &'static str) -> bool {
    let tmp = path.with_extension("tmp");
    let done = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if let Err(e) = &done {
        report::io_failed(what, e);
        let _ = fs::remove_file(&tmp);
    }
    done.is_ok()
}

/// Load, trim to the retention limits and rewrite if anything was dropped.
pub fn load_activity(now: u64) -> Vec<Entry> {
    let Some(d) = data_dir() else { return Vec::new() };
    let path = d.join("activity.jsonl");
    let text = read(&path, "The activity log couldn't be read").unwrap_or_default();
    let parsed = activity::parse(&text);
    let before = parsed.len();
    let trimmed = activity::trim(parsed, now);
    if trimmed.len() != before || text.lines().count() != before {
        write_atomic(&path, activity::serialize(&trimmed).as_bytes(), LOG_UNSAVED);
    }
    trimmed
}

/// Rewrites the whole log from memory (newest first in, oldest line first
/// out). Used when appends have made the file much longer than the limit.
pub fn rewrite_activity(entries: &[Entry]) -> bool {
    let Some(d) = data_dir() else { return false };
    write_atomic(&d.join("activity.jsonl"), activity::serialize(entries).as_bytes(), LOG_UNSAVED)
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
    write_atomic(&d.join("usage.json"), h.save().as_bytes(), "The usage history couldn't be saved")
}

pub fn append_activity(e: &Entry) -> bool {
    let Some(d) = data_dir() else { return false };
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(d.join("activity.jsonl"))
        .and_then(|mut f| f.write_all(e.to_line().as_bytes()))
        .map_err(|e| report::io_failed(LOG_UNSAVED, &e))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_whole_or_left_as_it_was() {
        let dir = std::env::temp_dir().join(format!("mrm-store-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.json");
        assert!(write_atomic(&f, b"one", "A test couldn't write"));
        assert!(write_atomic(&f, b"two", "A test couldn't write"));
        assert_eq!(read(&f, "A test couldn't read").as_deref(), Some("two"));
        assert!(!f.with_extension("tmp").exists());
        // In a folder that isn't there: false, no crash, and it is reported.
        assert!(!write_atomic(&dir.join("no").join("a.json"), b"x", "A test couldn't write"));
        assert_eq!(read(&dir.join("no.json"), "A test couldn't read"), None);
        fs::write(&f, b"one\n\xff\xfe\ntwo").unwrap();
        assert_eq!(read(&f, "A test couldn't read").unwrap().lines().count(), 3, "a damaged line costs only itself");
        fs::remove_dir_all(dir).unwrap();
    }
}
