//! settings.json and what protects it. The last good copy is kept as
//! settings.json.bak; a damaged file is put aside as settings.bad.json (one
//! copy) and the good copy is used, so a power cut or a slip in an editor
//! doesn't lose the user's settings.
//!
//! Thread safety: the UI thread only, like the settings themselves. The folder
//! is passed in, so tests use one of their own.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use monitor_core::settings::Settings;

use super::report;
use super::store::write_atomic;

const FILE: &str = "settings.json";
const GOOD: &str = "settings.json.bak";
const BAD: &str = "settings.bad.json";
/// The real file is about 2 KB. A bigger one isn't read.
const MAX_BYTES: u64 = 1024 * 1024;

enum Found {
    Good(String, Box<Settings>),
    None,
    Damaged,
    /// There is a file, but it can't be opened now (locked, no rights).
    Closed,
}

fn look(path: &Path) -> Found {
    match fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() > MAX_BYTES => return Found::Damaged,
        Err(e) if e.kind() == ErrorKind::NotFound => return Found::None,
        _ => {}
    }
    match fs::read(path) {
        Ok(b) => match String::from_utf8(b).ok().and_then(|t| Settings::parse(&t).map(|s| (t, Box::new(s)))) {
            Some((t, s)) => Found::Good(t, s),
            None => Found::Damaged,
        },
        Err(e) if e.kind() == ErrorKind::NotFound => Found::None,
        Err(e) => {
            report::io_failed("The settings couldn't be read", &e);
            Found::Closed
        }
    }
}

fn put_aside(dir: &Path) {
    if let Err(e) = fs::rename(dir.join(FILE), dir.join(BAD)) {
        report::io_failed("The damaged settings couldn't be put aside", &e);
    }
}

/// At start. No file at all means a new user, or one who deleted it to start
/// afresh: the defaults, not the old copy.
pub fn load(dir: &Path) -> Settings {
    match look(&dir.join(FILE)) {
        Found::Good(_, s) => return *s,
        Found::None => return Settings::default(),
        Found::Damaged => put_aside(dir),
        Found::Closed => {}
    }
    match look(&dir.join(GOOD)) {
        Found::Good(_, s) => {
            report::failed("The settings were damaged and the last good copy was used", 0);
            *s
        }
        _ => {
            report::failed("The settings were damaged and start again", 0);
            Settings::after_damage()
        }
    }
}

/// The settings after an edit by hand; None while the file can't be used, so
/// the app keeps the ones it has (the editor may still be writing).
pub fn edited(dir: &Path) -> Option<Settings> {
    match look(&dir.join(FILE)) {
        Found::Good(_, s) => Some(*s),
        _ => None,
    }
}

/// Writes the settings and then the good copy, only when something changed.
/// False when they couldn't be written.
pub fn save(dir: &Path, s: &Settings) -> bool {
    let text = s.to_json();
    let good = dir.join(GOOD);
    match look(&dir.join(FILE)) {
        Found::Good(t, _) if t == text && good.exists() => return true,
        Found::Damaged => put_aside(dir), // An edit gone wrong: the user can still get at it.
        _ => {}
    }
    if !write_atomic(&dir.join(FILE), text.as_bytes(), "The settings couldn't be saved") {
        return false;
    }
    write_atomic(&good, text.as_bytes(), "The copy of the settings couldn't be saved");
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mrm-settings-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn mine() -> Settings {
        Settings { refresh_secs: 10, share_data: false, ..Settings::default() }
    }

    #[test]
    fn a_damaged_file_is_put_aside_and_the_good_copy_used() {
        let zeroes = [0u8; 600];
        for bad in [&b"{\"refresh_secs\": 1"[..], b"", &zeroes, b"\xff\xfe\x00", b"[]"] {
            let d = temp("bad");
            assert!(save(&d, &mine()));
            fs::write(d.join(BAD), b"older").unwrap();
            fs::write(d.join(FILE), bad).unwrap();
            assert_eq!(load(&d), mine());
            assert_eq!(fs::read(d.join(BAD)).unwrap(), bad, "one copy, the newest");
            assert!(save(&d, &mine()));
            assert_eq!(load(&d), mine());
            fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn both_damaged_starts_again_and_shares_nothing() {
        let d = temp("both");
        fs::write(d.join(FILE), b"{").unwrap();
        fs::write(d.join(GOOD), b"{").unwrap();
        assert_eq!(load(&d), Settings::after_damage());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn no_file_is_a_fresh_start() {
        let d = temp("none");
        assert_eq!(load(&d), Settings::default());
        save(&d, &mine());
        fs::remove_file(d.join(FILE)).unwrap();
        assert_eq!(load(&d), Settings::default());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn nothing_is_written_when_nothing_changed() {
        let d = temp("same");
        assert!(save(&d, &mine()));
        let when = |f: &str| fs::metadata(d.join(f)).unwrap().modified().unwrap();
        let before = (when(FILE), when(GOOD));
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(save(&d, &mine()));
        assert_eq!((when(FILE), when(GOOD)), before);
        assert!(save(&d, &Settings::default()));
        assert_eq!(fs::read(d.join(FILE)).unwrap(), fs::read(d.join(GOOD)).unwrap());
        assert!(when(FILE) > before.0);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_slip_in_an_editor_changes_nothing_and_is_kept() {
        let d = temp("edit");
        assert!(save(&d, &mine()));
        fs::write(d.join(FILE), b"{\"refresh_secs\": 5,,}").unwrap();
        assert_eq!(edited(&d), None);
        assert!(save(&d, &mine()));
        assert_eq!(edited(&d), Some(mine()));
        assert_eq!(fs::read(d.join(BAD)).unwrap(), b"{\"refresh_secs\": 5,,}");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_only_a_false() {
        let d = temp("gone").join("no");
        for _ in 0..3 {
            assert!(!save(&d, &mine()));
        }
        assert_eq!(load(&d), Settings::default());
        // Something else in the file's place: no crash, and the good copy works.
        let d = temp("folder");
        assert!(save(&d, &mine()));
        fs::remove_file(d.join(FILE)).unwrap();
        fs::create_dir(d.join(FILE)).unwrap();
        assert_eq!(load(&d), mine());
        assert!(!save(&d, &mine()) || edited(&d) == Some(mine()));
        fs::remove_dir_all(d).unwrap();
    }
}
