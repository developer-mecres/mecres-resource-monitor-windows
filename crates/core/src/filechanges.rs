//! Works out how much files grew from the changes Windows reports for a drive.
//!
//! A busy file is reported hundreds of times a second (one report for each
//! write), and asking for its size is the expensive part. So each batch of
//! reports asks once per file: the batch is read after it all happened, so
//! that one answer already covers every report in it.
//!
//! Only a 64-bit number made from each path is kept, not the path: 16 bytes
//! a file instead of 100 or more, which adds up over days. The key is random
//! for each run, so nobody can make two paths collide on purpose.
//!
//! Pure logic: the watcher (app/src/win/watcher.rs) reads the changes.

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};

/// Most files remembered per drive. Past this all are forgotten; the cost is
/// that the next write to each counts from nothing once.
pub const MAX_TRACKED: usize = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Removed,
    RenamedFrom,
    RenamedTo,
}

#[derive(Debug, Default)]
pub struct Changes {
    hasher: RandomState,
    sizes: HashMap<u64, u64>,
    renamed_from: Option<u64>,
    /// Files already measured in this batch.
    measured: HashSet<u64>,
    /// This batch's growth, by folder (UTF-16, without the last "\").
    grew: HashMap<Vec<u16>, u64>,
}

impl Changes {
    pub fn new() -> Changes {
        Changes::default()
    }

    /// One reported change. `path` is relative to the drive, as Windows wrote
    /// it. `size` is asked at most once per file and batch, and answers None
    /// for folders, links and files that can't be read.
    pub fn note(&mut self, change: Change, path: &[u16], size: impl FnOnce() -> Option<u64>) {
        let key = self.key(path);
        match change {
            Change::Removed => {
                self.sizes.remove(&key);
                self.measured.remove(&key);
            }
            Change::RenamedFrom => {
                self.renamed_from = self.sizes.remove(&key);
                self.measured.remove(&key);
            }
            Change::RenamedTo => {
                // A rename moves bytes, it doesn't add them (for example a
                // browser renaming .crdownload to the final name).
                if let Some(s) = self.renamed_from.take().or_else(size) {
                    self.sizes.insert(key, s);
                }
                self.measured.remove(&key);
            }
            Change::Added | Change::Modified => {
                if !self.measured.insert(key) {
                    return;
                }
                let Some(now) = size() else { return };
                // A file seen for the first time when it is written to: its
                // old size isn't known, so it counts from now on.
                let new = if change == Change::Added { 0 } else { now };
                let before = self.sizes.insert(key, now).unwrap_or(new);
                if now > before {
                    let end = path.iter().rposition(|c| *c == u16::from(b'\\')).unwrap_or(0);
                    let sum = self.grew.entry(path[..end].to_vec()).or_default();
                    *sum = sum.saturating_add(now - before);
                }
            }
        }
    }

    /// Ends a batch: which folders grew, and by how much.
    pub fn end_batch(&mut self) -> impl Iterator<Item = (Vec<u16>, u64)> + '_ {
        self.measured.clear();
        // One huge batch mustn't leave its room behind for good.
        self.measured.shrink_to(1024);
        if self.sizes.len() > MAX_TRACKED {
            self.sizes = HashMap::new();
        }
        self.grew.shrink_to(256);
        self.grew.drain()
    }

    /// Windows dropped reports because they came too fast. Sizes known so far
    /// may be old, so start over rather than miscount.
    pub fn lost_some(&mut self) {
        *self = Changes { hasher: std::mem::take(&mut self.hasher), ..Changes::default() };
    }

    pub fn tracked(&self) -> usize {
        self.sizes.len()
    }

    /// The same for "A.TXT" and "a.txt", without building either.
    fn key(&self, path: &[u16]) -> u64 {
        let mut h = self.hasher.build_hasher();
        for c in char::decode_utf16(path.iter().copied()) {
            match c {
                Ok(c) if c.is_ascii() => h.write_u32(u32::from(c.to_ascii_lowercase())),
                Ok(c) => c.to_lowercase().for_each(|l| h.write_u32(u32::from(l))),
                Err(e) => h.write_u32(u32::from(e.unpaired_surrogate())),
            }
        }
        h.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn note(c: &mut Changes, what: Change, path: &str, size: u64) {
        c.note(what, &u(path), || Some(size));
    }

    fn end(c: &mut Changes) -> Vec<(String, u64)> {
        let mut v: Vec<_> = c.end_batch().map(|(f, b)| (String::from_utf16(&f).unwrap(), b)).collect();
        v.sort();
        v
    }

    #[test]
    fn a_busy_file_is_measured_once_per_batch() {
        let mut c = Changes::new();
        let asked = Cell::new(0);
        for batch in 1..=3u64 {
            for _ in 0..10_000 {
                c.note(Change::Modified, &u("logs\\Busy.log"), || {
                    asked.set(asked.get() + 1);
                    Some(batch * 100)
                });
            }
            let grew = end(&mut c);
            // The first time its old size isn't known.
            assert_eq!(grew, if batch == 1 { vec![] } else { vec![("logs".to_string(), 100)] });
        }
        assert_eq!(asked.get(), 3);
    }

    #[test]
    fn new_files_count_whole_and_a_folder_is_added_up() {
        let mut c = Changes::new();
        note(&mut c, Change::Added, "Downloads\\a.zip", 700);
        note(&mut c, Change::Modified, "downloads\\A.ZIP", 700);
        note(&mut c, Change::Added, "Downloads\\b.zip", 300);
        note(&mut c, Change::Added, "top.bin", 5);
        assert_eq!(end(&mut c), [(String::new(), 5), ("Downloads".to_string(), 1000)]);
        note(&mut c, Change::Modified, "Downloads\\a.zip", 750);
        assert_eq!(end(&mut c), [("Downloads".to_string(), 50)]);
        assert_eq!(end(&mut c), []);
    }

    #[test]
    fn a_rename_adds_nothing_even_across_batches() {
        let mut c = Changes::new();
        note(&mut c, Change::Added, "d\\x.crdownload", 1000);
        end(&mut c);
        note(&mut c, Change::RenamedFrom, "d\\x.crdownload", 0);
        end(&mut c);
        note(&mut c, Change::RenamedTo, "d\\x.zip", 1000);
        note(&mut c, Change::Modified, "d\\x.zip", 1000);
        assert_eq!(end(&mut c), []);
        assert_eq!(c.tracked(), 1);
    }

    #[test]
    fn removed_and_made_again_counts_again() {
        let mut c = Changes::new();
        note(&mut c, Change::Added, "a", 10);
        note(&mut c, Change::Removed, "a", 0);
        note(&mut c, Change::Added, "a", 40);
        assert_eq!(end(&mut c), [(String::new(), 50)]);
    }

    #[test]
    fn a_shrinking_or_unreadable_file_adds_nothing() {
        let mut c = Changes::new();
        note(&mut c, Change::Added, "a", 100);
        end(&mut c);
        note(&mut c, Change::Modified, "a", 20);
        c.note(Change::Modified, &u("gone"), || None);
        assert_eq!(end(&mut c), []);
        note(&mut c, Change::Modified, "a", 30);
        assert_eq!(end(&mut c), [(String::new(), 10)]);
    }

    #[test]
    fn letters_of_any_script_match_without_case_and_broken_text_is_fine() {
        let mut c = Changes::new();
        note(&mut c, Change::Added, "ÄÖ\\Ж.txt", 10);
        end(&mut c);
        note(&mut c, Change::Modified, "äö\\ж.TXT", 15);
        assert_eq!(end(&mut c), [("äö".to_string(), 5)]);
        c.note(Change::Added, &[0xD800, 0x41], || Some(1));
        assert_eq!(c.tracked(), 2);
    }

    #[test]
    fn what_it_remembers_has_a_limit() {
        let mut c = Changes::new();
        for i in 0..=MAX_TRACKED {
            c.note(Change::Modified, &u(&i.to_string()), || Some(1));
        }
        assert_eq!(c.tracked(), MAX_TRACKED + 1, "no two paths share a number");
        end(&mut c);
        assert_eq!(c.tracked(), 0);
        note(&mut c, Change::Added, "a", 1);
        c.lost_some();
        assert_eq!((c.tracked(), end(&mut c)), (0, vec![]));
    }
}
