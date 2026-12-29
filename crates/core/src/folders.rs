//! Folder sizes for the Disks screen: click a drive to see its folders,
//! largest first (owner, 21 Dec).
//!
//! The scan is written against a small `Fs` trait so it can be tested on a
//! fake tree; the Windows layer walks the real disk on a background thread.
//! Only one total per folder is kept, never a list of files, so memory stays
//! small however big the drive is. Links (junctions, symbolic links, cloud
//! placeholders that are folders) are never followed: they would count the
//! same files twice or download them.

use std::sync::atomic::{AtomicBool, Ordering};
use crate::i18n::{tr, trf, trn};

/// What one directory entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A file and its size in bytes.
    File(u64),
    Dir,
    /// A folder that is a link to somewhere else: not followed.
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListError {
    /// The folder exists but can't be read without more rights.
    Denied,
    /// Anything else (gone, a device error).
    Other,
}

pub trait Fs {
    /// Calls `f` with each entry of `path` ("." and ".." left out). `f`
    /// returns false to stop early.
    fn visit(&self, path: &str, f: &mut dyn FnMut(&str, Kind) -> bool) -> Result<(), ListError>;
}

/// One row: a folder directly inside the folder being shown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Folder {
    pub name: String,
    pub bytes: u64,
    pub files: u64,
    /// Folders inside it that couldn't be read (their size is missing).
    pub unreadable: u32,
    /// The folder itself couldn't be read.
    pub denied: bool,
    /// Counting this folder has finished.
    pub done: bool,
}

/// Everything known about the folder being shown, so far.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Totals {
    pub path: String,
    pub folders: Vec<Folder>,
    /// Files sitting directly in the folder being shown.
    pub loose_bytes: u64,
    pub loose_files: u64,
    pub links_skipped: u32,
    /// The folder being shown couldn't be read at all: without more rights
    /// (`root_denied`), or for another reason such as a drive that went away.
    pub root_denied: bool,
    pub root_failed: bool,
    pub finished: bool,
    /// From the folder cache: how old the sizes are. None for a fresh count.
    pub age_secs: Option<u64>,
    /// Some of these sizes changed since and are being read again.
    pub updating: bool,
}

/// "C:\" + "Users" -> "C:\Users"; "C:\Users" + "a" -> "C:\Users\a".
pub fn join(base: &str, name: &str) -> String {
    if base.ends_with('\\') || base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}\\{name}")
    }
}

/// The folder above `path`, or None at the drive's top ("C:\").
pub fn parent(path: &str) -> Option<String> {
    let t = path.trim_end_matches(['\\', '/']);
    let i = t.rfind(['\\', '/'])?;
    let up = &t[..i];
    if up.is_empty() {
        return None;
    }
    // "C:" -> "C:\" so it's the drive's top folder, not the current folder on C.
    Some(if up.ends_with(':') { format!("{up}\\") } else { up.to_string() })
}

/// Counts every folder in `root`. `progress` is called every `every`
/// entries and after each folder, with what is known so far. Returns None
/// when `cancel` is set (the user left the screen or picked another folder).
pub fn scan<F: Fs + ?Sized>(fs: &F, root: &str, cancel: &AtomicBool, every: u64, progress: &mut dyn FnMut(&Totals)) -> Option<Totals> {
    let every = every.max(1);
    let mut t = Totals { path: root.to_string(), ..Default::default() };
    let listed = fs.visit(root, &mut |name, kind| {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        match kind {
            Kind::File(b) => {
                t.loose_bytes = t.loose_bytes.saturating_add(b);
                t.loose_files += 1;
            }
            Kind::Dir => t.folders.push(Folder { name: name.to_string(), ..Default::default() }),
            Kind::Link => t.links_skipped += 1,
        }
        true
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if let Err(e) = listed {
        t.root_denied = e == ListError::Denied;
        t.root_failed = e == ListError::Other;
        t.finished = true;
        progress(&t);
        return Some(t);
    }
    progress(&t);
    let mut seen: u64 = 0;
    for i in 0..t.folders.len() {
        let top = join(root, &t.folders[i].name);
        let mut stack = vec![top.clone()];
        while let Some(dir) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let r = fs.visit(&dir, &mut |name, kind| {
                if cancel.load(Ordering::Relaxed) {
                    return false;
                }
                let f = &mut t.folders[i];
                match kind {
                    Kind::File(b) => {
                        f.bytes = f.bytes.saturating_add(b);
                        f.files += 1;
                    }
                    Kind::Dir => stack.push(join(&dir, name)),
                    Kind::Link => t.links_skipped += 1,
                }
                seen += 1;
                if seen.is_multiple_of(every) {
                    progress(&t);
                }
                true
            });
            if r.is_err() {
                if dir == top {
                    t.folders[i].denied = true;
                } else {
                    t.folders[i].unreadable += 1;
                }
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        t.folders[i].done = true;
        progress(&t);
    }
    t.finished = true;
    progress(&t);
    Some(t)
}

/// The rows to show: largest first; equal sizes by name.
pub fn sorted(t: &Totals) -> Vec<&Folder> {
    let mut v: Vec<&Folder> = t.folders.iter().collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v
}

/// "5 minutes ago", "3 hours ago", "2 days ago".
fn ago(secs: u64) -> String {
    match secs {
        s if s < 3600 => trn("{0} minute ago", "{0} minutes ago", s / 60),
        s if s < 86_400 => trn("{0} hour ago", "{0} hours ago", s / 3600),
        s => trn("{0} day ago", "{0} days ago", s / 86_400),
    }
}

/// The line above the list: progress while counting, then what was missed.
pub fn status(t: &Totals) -> String {
    if t.root_denied {
        return tr("This folder can't be read without administrator rights.").to_string();
    }
    if t.root_failed {
        return tr("This folder can't be read right now. If it's on a removable drive, check that the drive is plugged in.").to_string();
    }
    let done = t.folders.iter().filter(|f| f.done).count();
    let missed = t.folders.iter().filter(|f| f.denied || f.unreadable > 0).count();
    let mut s = if t.finished {
        match t.folders.len() {
            0 => tr("No folders here.").to_string(),
            n => trn("{0} folder, largest first.", "{0} folders, largest first.", n as u64),
        }
    } else {
        trf("Counting... {0} of {1} folders done.", &[&done, &t.folders.len()])
    };
    // Each further sentence is whole on its own, after a space.
    let mut add = |sentence: &str| {
        s.push(' ');
        s.push_str(sentence);
    };
    if let (true, Some(age)) = (t.finished, t.age_secs) {
        add(&match (t.updating, age) {
            (true, a) if a < 60 => tr("Updating...").to_string(),
            (true, a) => trf("Sizes from {0}, updating...", &[&ago(a)]),
            (false, a) if a < 60 => tr("Up to date.").to_string(),
            (false, a) => trf("Sizes from {0}.", &[&ago(a)]),
        });
    }
    if missed > 0 {
        add(&trn("{0} couldn't be fully read without administrator rights.", "{0} couldn't be fully read without administrator rights.", missed as u64));
    }
    if t.links_skipped > 0 {
        add(tr("Links to other places aren't counted."));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    type Listing = Option<Vec<(String, Kind)>>;
    type FakeDir<'a> = (&'a str, Option<&'a [(&'a str, Kind)]>);

    /// path -> entries; a path mapped to None is access denied.
    struct Fake(HashMap<String, Listing>);

    impl Fake {
        fn new(dirs: &[FakeDir]) -> Fake {
            Fake(dirs.iter().map(|(p, e)| (p.to_string(), e.map(|v| v.iter().map(|(n, k)| (n.to_string(), *k)).collect()))).collect())
        }
    }

    impl Fs for Fake {
        fn visit(&self, path: &str, f: &mut dyn FnMut(&str, Kind) -> bool) -> Result<(), ListError> {
            match self.0.get(path) {
                None => Err(ListError::Other),
                Some(None) => Err(ListError::Denied),
                Some(Some(v)) => {
                    for (n, k) in v {
                        if !f(n, *k) {
                            break;
                        }
                    }
                    Ok(())
                }
            }
        }
    }

    const GB: u64 = 1 << 30;

    fn tree() -> Fake {
        Fake::new(&[
            ("C:\\", Some(&[("Users", Kind::Dir), ("Windows", Kind::Dir), ("pagefile.sys", Kind::File(8 * GB)), ("Docs", Kind::Link), ("Locked", Kind::Dir), ("Empty", Kind::Dir)])),
            ("C:\\Users", Some(&[("a", Kind::Dir), ("note.txt", Kind::File(10))])),
            ("C:\\Users\\a", Some(&[("big.iso", Kind::File(5 * GB)), ("AppData", Kind::Dir), ("OneDrive", Kind::Link), ("Secret", Kind::Dir)])),
            ("C:\\Users\\a\\AppData", Some(&[("cache", Kind::File(GB))])),
            ("C:\\Users\\a\\Secret", None),
            ("C:\\Windows", Some(&[("System32", Kind::Dir)])),
            ("C:\\Windows\\System32", Some(&[("x.dll", Kind::File(2 * GB))])),
            ("C:\\Locked", None),
            ("C:\\Empty", Some(&[])),
        ])
    }

    #[test]
    fn sizes_add_up_and_sort_largest_first() {
        let mut calls = 0;
        let t = scan(&tree(), "C:\\", &AtomicBool::new(false), 1, &mut |_| calls += 1).unwrap();
        assert!(t.finished);
        assert!(calls > 3, "progress is reported as it goes");
        assert_eq!(t.loose_bytes, 8 * GB);
        assert_eq!(t.loose_files, 1);
        let rows = sorted(&t);
        let names: Vec<&str> = rows.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["Users", "Windows", "Empty", "Locked"]);
        assert_eq!(rows[0].bytes, 6 * GB + 10);
        assert_eq!(rows[0].files, 3);
        assert_eq!(rows[0].unreadable, 1, "Secret couldn't be read");
        assert!(!rows[0].denied);
        assert!(rows.iter().find(|f| f.name == "Locked").unwrap().denied);
        assert!(rows.iter().all(|f| f.done));
        // The two links (Docs, OneDrive) are skipped, not followed.
        assert_eq!(t.links_skipped, 2);
        let s = status(&t);
        assert!(s.starts_with("4 folders, largest first."));
        assert!(s.contains("2 couldn't be fully read"));
        assert!(s.contains("Links"));
    }

    #[test]
    fn drilling_in_shows_that_folder() {
        let t = scan(&tree(), "C:\\Users\\a", &AtomicBool::new(false), 100, &mut |_| {}).unwrap();
        assert_eq!(t.loose_bytes, 5 * GB);
        assert_eq!(sorted(&t).iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["AppData", "Secret"]);
        assert_eq!(parent("C:\\Users\\a").as_deref(), Some("C:\\Users"));
        assert_eq!(parent("C:\\Users").as_deref(), Some("C:\\"));
        assert_eq!(parent("C:\\Users\\").as_deref(), Some("C:\\"));
        assert_eq!(parent("C:\\"), None);
        assert_eq!(parent(""), None);
        assert_eq!(join("C:\\", "Users"), "C:\\Users");
        assert_eq!(join("C:\\Users", "a"), "C:\\Users\\a");
    }

    #[test]
    fn an_unreadable_root_says_so() {
        let t = scan(&tree(), "C:\\Locked", &AtomicBool::new(false), 1, &mut |_| {}).unwrap();
        assert!(t.root_denied && t.finished && t.folders.is_empty());
        assert!(status(&t).contains("administrator"));
        let t = scan(&tree(), "C:\\Empty", &AtomicBool::new(false), 1, &mut |_| {}).unwrap();
        assert_eq!(status(&t), "No folders here.");
        let t = scan(&tree(), "Q:\\", &AtomicBool::new(false), 1, &mut |_| {}).unwrap();
        assert!(t.root_failed && !t.root_denied);
        assert!(status(&t).contains("plugged in"));
    }

    #[test]
    fn cancel_stops_the_scan() {
        let cancel = AtomicBool::new(false);
        let mut seen = 0;
        let r = scan(&tree(), "C:\\", &cancel, 1, &mut |_| {
            seen += 1;
            if seen == 2 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert!(r.is_none());
        let pre = AtomicBool::new(true);
        assert!(scan(&tree(), "C:\\", &pre, 1, &mut |_| {}).is_none());
    }

    #[test]
    fn partial_results_while_counting() {
        let mut snaps: Vec<Totals> = Vec::new();
        scan(&tree(), "C:\\", &AtomicBool::new(false), 1000, &mut |t| snaps.push(t.clone()));
        let first = &snaps[0];
        assert!(!first.finished);
        assert!(first.folders.iter().all(|f| !f.done));
        assert!(status(first).starts_with("Counting... 0 of 4"));
        assert!(snaps.last().unwrap().finished);
        assert_eq!(status(&Totals { folders: vec![Folder::default()], finished: true, ..Default::default() }), "1 folder, largest first.");
    }

    #[test]
    fn cached_sizes_say_how_old_they_are() {
        let s = |age, updating| status(&Totals { folders: vec![Folder::default()], finished: true, age_secs: Some(age), updating, ..Default::default() });
        assert_eq!(s(5, false), "1 folder, largest first. Up to date.");
        assert_eq!(s(5, true), "1 folder, largest first. Updating...");
        assert_eq!(s(7300, true), "1 folder, largest first. Sizes from 2 hours ago, updating...");
        assert_eq!(s(60, false), "1 folder, largest first. Sizes from 1 minute ago.");
        assert_eq!(s(200_000, false), "1 folder, largest first. Sizes from 2 days ago.");
    }

    #[test]
    fn huge_sizes_do_not_overflow() {
        let f = Fake::new(&[("D:\\", Some(&[("x", Kind::Dir)])), ("D:\\x", Some(&[("a", Kind::File(u64::MAX)), ("b", Kind::File(5))]))]);
        let t = scan(&f, "D:\\", &AtomicBool::new(false), 1, &mut |_| {}).unwrap();
        assert_eq!(t.folders[0].bytes, u64::MAX);
    }

    #[test]
    fn deep_trees_need_no_recursion() {
        // 5000 folders deep would overflow a recursive walk's stack.
        let mut dirs: Vec<(String, Listing)> = vec![("R:\\".into(), Some(vec![("d".into(), Kind::Dir)]))];
        let mut p = "R:\\d".to_string();
        for _ in 0..5000 {
            dirs.push((p.clone(), Some(vec![("d".into(), Kind::Dir), ("f".into(), Kind::File(1))])));
            p = join(&p, "d");
        }
        let fake = Fake(dirs.into_iter().collect());
        let t = scan(&fake, "R:\\", &AtomicBool::new(false), 10_000, &mut |_| {}).unwrap();
        assert_eq!(t.folders[0].bytes, 5000);
        assert_eq!(t.folders[0].unreadable, 1, "the last, missing one");
    }
}
