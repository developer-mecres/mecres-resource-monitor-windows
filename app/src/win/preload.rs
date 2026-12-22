//! Counts the drives' folder sizes before the Disks screen asks, gently: one
//! drive at a time, only while the PC's CPU is under 65%, and using at most a
//! quarter of one core. Opening the Disks screen lifts that limit, and picking
//! the drive being counted carries the same scan on at full speed.
//!
//! Finished drive totals are kept for 15 minutes (one small list per drive).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use monitor_core::folders::{self, Totals};
use windows_sys::Win32::Foundation::HWND;

use super::folderscan::Scanner;

/// The PC is "very busy" at this CPU use or more.
const BUSY: f64 = 65.0;
/// How long a finished count is shown without counting again.
const KEEP: Duration = Duration::from_secs(15 * 60);

pub struct Preload {
    scanner: Scanner,
    /// What the running scan has found so far.
    latest: Option<Totals>,
    /// Finished drive roots, by upper-case path.
    done: HashMap<String, (Instant, Totals)>,
}

impl Preload {
    pub fn new() -> Preload {
        Preload { scanner: Scanner::new(), latest: None, done: HashMap::new() }
    }

    /// Called on every reading and screen change. `roots` are the drives
    /// worth counting ("C:\\"), `may_start` is false while the window is shut.
    pub fn step(&mut self, notify: HWND, roots: &[String], cpu: f64, on_disks: bool, may_start: bool) {
        self.scanner.set_limited(!on_disks);
        self.scanner.set_paused(cpu >= BUSY);
        if !may_start || self.scanner.running() {
            return;
        }
        if let Some(root) = self.next(roots, cpu, on_disks) {
            self.latest = None;
            self.scanner.start_paced(notify, &root, !on_disks);
        }
    }

    /// The drive to count next, if any should be started now.
    fn next(&self, roots: &[String], cpu: f64, on_disks: bool) -> Option<String> {
        if !on_disks && cpu >= BUSY {
            return None;
        }
        roots.iter().find(|r| !self.done.get(&r.to_uppercase()).is_some_and(|(at, _)| at.elapsed() < KEEP)).cloned()
    }

    /// A recent, complete count of this drive.
    pub fn ready(&self, path: &str) -> Option<Totals> {
        let (at, t) = self.done.get(&path.to_uppercase())?;
        (at.elapsed() < KEEP && !t.root_denied && !t.root_failed).then(|| t.clone())
    }

    /// Keeps a finished count of a drive's top folder (the user's own scans
    /// too); anything else is ignored.
    pub fn keep(&mut self, t: &Totals) {
        if t.finished && folders::parent(&t.path).is_none() {
            self.done.insert(t.path.to_uppercase(), (Instant::now(), t.clone()));
        }
    }

    /// Newer totals from the preload's own thread.
    pub fn poll(&mut self, gen: usize) {
        if let Some(t) = self.scanner.poll(gen) {
            self.keep(&t);
            self.latest = Some(t);
        }
    }

    /// Hands over the running scan of `path`, at full speed, with what it has
    /// found so far. None when `path` isn't the one being counted.
    pub fn take(&mut self, path: &str) -> Option<(Scanner, Option<Totals>)> {
        if !self.scanner.running() || !self.scanner.path.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(path)) {
            return None;
        }
        let s = std::mem::replace(&mut self.scanner, Scanner::new());
        s.set_limited(false);
        s.set_paused(false);
        Some((s, self.latest.take()))
    }

    /// Drops the running scan: the user picked another folder.
    pub fn stop(&mut self) {
        self.scanner.stop();
        self.latest = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(path: &str) -> Totals {
        Totals { path: path.into(), finished: true, ..Default::default() }
    }

    #[test]
    fn starts_only_when_the_pc_is_not_busy_or_disks_is_open() {
        let p = Preload::new();
        let roots = vec!["C:\\".to_string()];
        assert_eq!(p.next(&roots, 64.9, false).as_deref(), Some("C:\\"));
        assert_eq!(p.next(&roots, 65.0, false), None);
        assert!(p.next(&roots, 90.0, true).is_some());
    }

    #[test]
    fn a_counted_drive_is_reused_and_not_counted_again() {
        let mut p = Preload::new();
        let roots = vec!["C:\\".to_string(), "D:\\".to_string()];
        p.keep(&done("c:\\"));
        assert!(p.ready("C:\\").is_some());
        assert_eq!(p.next(&roots, 0.0, false).as_deref(), Some("D:\\"));
        // Folders below the top, and unfinished counts, are not kept.
        p.keep(&done("D:\\Users"));
        p.keep(&Totals { path: "D:\\".into(), ..Default::default() });
        assert!(p.ready("D:\\").is_none() && p.ready("D:\\Users").is_none());
        // An unreadable drive isn't retried at once, and isn't shown from here.
        p.keep(&Totals { root_failed: true, ..done("D:\\") });
        assert!(p.ready("D:\\").is_none());
        assert_eq!(p.next(&roots, 0.0, false), None);
    }
}
