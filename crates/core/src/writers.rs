//! Which app most likely caused a storage spike, without admin rights.
//!
//! Windows and macOS keep a running total of the bytes each process has
//! written since it started. The platform layer reads those totals on each
//! tick (one cheap system call on Windows, one per process on Mac) and hands
//! them here. When a spike fires we compare each process's total now with
//! its total at the start of the spike window: the process that wrote the
//! most in that time is most likely the one that filled the drive.
//!
//! It is a likely answer, not a certain one: the totals count every write a
//! process makes (to any drive, and on Windows to some pipes and devices
//! too), and a file can be written twice. So the app shows it as "Likely
//! written by" and only names a process whose writes cover at least half of
//! the drop. The exact answer (which process wrote which file) needs admin
//! rights on Windows or Apple's Endpoint Security permission on Mac.
//!
//! Process names are shown on screen only. They are never logged or sent.

use std::collections::{HashMap, HashSet, VecDeque};

/// The writer must account for at least this share of the space that was
/// lost, or the app doesn't name it.
pub const MIN_SHARE: f64 = 0.50;
/// A second writer is mentioned when it wrote at least this share too.
pub const ALSO_SHARE: f64 = 0.25;
/// Stored readings per window, about (plus the baseline and the newest).
/// Keeps memory small for the 5-minute window: about 12 readings of a few hundred
/// processes, under 100 KB.
pub const READINGS_PER_WINDOW: u64 = 10;

/// Late evidence: a spike's cause is settled this long after it fires. Windows
/// adds a big write to a process's total only when it ends, and the drop in
/// free space can be seen before that (24 Dec: a 2 GB installer's app was
/// "unknown" because its write ended a second after the alert).
pub const SETTLE_SECS: u64 = 10;
/// An app is named as the reason the page file grew when its own memory grew
/// by at least this share of it.
pub const MEMORY_SHARE: f64 = 0.25;

/// One process's write total and memory at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct IoSample {
    pub pid: u32,
    /// When the process started, in any unit the platform likes. Together
    /// with the pid it tells a reused pid apart from the old process.
    pub start: u64,
    pub name: String,
    /// Bytes written since the process started.
    pub written: u64,
    /// Private memory it has asked for, in RAM or in the page file.
    pub memory: u64,
}

/// The answer for one spike.
#[derive(Debug, Clone, PartialEq)]
pub struct LikelyWriter {
    pub name: String,
    /// How many processes with this name wrote (a browser's helpers).
    pub count: usize,
    /// Bytes they wrote during the window.
    pub written: u64,
    /// A second app that also wrote a lot, if any.
    pub also: Option<(String, u64)>,
}

type Key = (u32, u64);
/// (process, bytes written, memory)
type Row = Vec<(Key, u64, u64)>;
/// Bytes written and memory, per process.
type Numbers = HashMap<Key, (u64, u64)>;

#[derive(Debug, Default)]
pub struct WriteTracker {
    /// (at, numbers per process), oldest first.
    readings: VecDeque<(u64, Row)>,
    names: HashMap<Key, String>,
}

/// Kernel bookkeeping that writes on behalf of every app; naming it would
/// tell the user nothing.
fn is_system(name: &str) -> bool {
    ["system", "registry", "memory compression", "idle", "system idle process", "kernel_task"]
        .iter()
        .any(|s| name.eq_ignore_ascii_case(s))
}

impl WriteTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.readings.clear();
        self.names.clear();
    }

    /// Stores one reading of every process. `window_secs` is the user's
    /// spike window; readings older than it (but the one just before it,
    /// which is the baseline) are dropped, after the time late evidence needs.
    pub fn record(&mut self, at: u64, samples: Vec<IoSample>, window_secs: u64) {
        if matches!(self.readings.back(), Some((t, _)) if at < *t) {
            self.clear(); // Clock went backwards.
        }
        let mut row: Row = Vec::with_capacity(samples.len());
        for s in samples {
            if is_system(&s.name) {
                continue;
            }
            let k = (s.pid, s.start);
            row.push((k, s.written, s.memory));
            self.names.entry(k).or_insert(s.name);
        }
        row.sort_unstable_by_key(|r| r.0);
        // Space readings out so a long window holds about READINGS_PER_WINDOW.
        let spacing = (window_secs / READINGS_PER_WINDOW).max(1);
        let n = self.readings.len();
        if n >= 2 && at.saturating_sub(self.readings[n - 2].0) < spacing {
            self.readings[n - 1] = (at, row);
        } else {
            self.readings.push_back((at, row));
        }
        let from = at.saturating_sub(window_secs + SETTLE_SECS);
        while self.readings.len() >= 2 && self.readings[1].0 <= from {
            self.readings.pop_front();
        }
        if self.names.len() > 4 * self.readings.back().map(|r| r.1.len()).unwrap_or(0) + 64 {
            let live: HashSet<Key> = self.readings.iter().flat_map(|(_, r)| r.iter().map(|r| r.0)).collect();
            self.names.retain(|k, _| live.contains(k));
        }
    }

    /// The baseline for `from` (the newest reading at or before it, else the
    /// oldest) and the newest numbers of each process seen after it, so one
    /// that quit meanwhile still counts. None until there are two readings.
    fn since(&self, from: u64) -> Option<(Numbers, Numbers)> {
        let base_idx = self.readings.iter().rposition(|(t, _)| *t <= from).unwrap_or(0);
        if self.readings.len() < base_idx + 2 {
            return None;
        }
        let base = self.readings[base_idx].1.iter().map(|(k, w, m)| (*k, (*w, *m))).collect();
        let mut last = HashMap::new();
        for (_, row) in self.readings.iter().skip(base_idx + 1) {
            last.extend(row.iter().map(|(k, w, m)| (*k, (*w, *m))));
        }
        Some((base, last))
    }

    /// The app whose memory grew the most since `from`, and by how much, if
    /// it explains a page file that grew by `swap`.
    pub fn memory_grew(&self, from: u64, swap: u64) -> Option<(String, u64)> {
        let (base, last) = self.since(from)?;
        // (growth of all its processes, shown name, biggest single growth)
        let mut by_name: HashMap<String, (i64, String, i64)> = HashMap::new();
        for (k, (_, now)) in last {
            let was = base.get(&k).map_or(0, |b| b.1);
            let grew = now as i64 - was as i64;
            let Some(name) = self.names.get(&k) else { continue };
            let e = by_name.entry(name.to_lowercase()).or_insert((0, name.clone(), i64::MIN));
            e.0 = e.0.saturating_add(grew);
            if grew > e.2 || (grew == e.2 && *name < e.1) {
                e.1 = name.clone();
                e.2 = grew;
            }
        }
        let top = by_name.into_values().max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))?;
        (top.0 as f64 >= (swap as f64 * MEMORY_SHARE).max(1.0)).then_some((top.1, top.0 as u64))
    }

    /// The app that wrote the most since `from`, if its writes cover at
    /// least half of `drop` bytes. None when there aren't two readings yet.
    pub fn likely(&self, from: u64, drop: u64) -> Option<LikelyWriter> {
        let (base, last) = self.since(from)?;
        // (count, total, shown name, biggest single writer's bytes)
        let mut by_name: HashMap<String, (usize, u64, String, u64)> = HashMap::new();
        for (k, (now, _)) in last {
            // Not in the baseline: every reading lists every process we can
            // read, so it started since and its total began at zero.
            let was = base.get(&k).map_or(0, |b| b.0);
            let wrote = now.saturating_sub(was);
            if wrote == 0 {
                continue;
            }
            let Some(name) = self.names.get(&k) else { continue };
            let e = by_name.entry(name.to_lowercase()).or_insert((0, 0, name.clone(), 0));
            e.0 += 1;
            e.1 = e.1.saturating_add(wrote);
            // Show the name as the busiest of them spells it, so it doesn't
            // change from one alert to the next.
            if wrote > e.3 || (wrote == e.3 && *name < e.2) {
                e.2 = name.clone();
                e.3 = wrote;
            }
        }
        let mut list: Vec<(usize, u64, String)> = by_name.into_values().map(|(c, t, n, _)| (c, t, n)).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase())));
        let top = list.first()?;
        let need = |share: f64| (drop as f64 * share).max(1.0);
        if (top.1 as f64) < need(MIN_SHARE) {
            return None;
        }
        let also = list.get(1).filter(|b| b.1 as f64 >= need(ALSO_SHARE)).map(|b| (b.2.clone(), b.1));
        Some(LikelyWriter { name: top.2.clone(), count: top.0, written: top.1, also })
    }

    /// Readings held now (for tests and the memory check).
    pub fn len(&self) -> usize {
        self.readings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.readings.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    fn s(pid: u32, name: &str, written: u64) -> IoSample {
        IoSample { pid, start: pid as u64 * 10, name: name.into(), written, memory: 0 }
    }

    #[test]
    fn names_the_biggest_writer_in_the_window() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(1, "chrome.exe", 5 * GB), s(2, "code.exe", GB)], 30);
        t.record(10, vec![s(1, "chrome.exe", 6 * GB), s(2, "code.exe", GB)], 30);
        t.record(20, vec![s(1, "chrome.exe", 7 * GB), s(2, "code.exe", GB + 100)], 30);
        let w = t.likely(0, 2 * GB).unwrap();
        assert_eq!(w.name, "chrome.exe");
        assert_eq!(w.written, 2 * GB);
        assert_eq!(w.also, None);
    }

    #[test]
    fn writes_before_the_window_dont_count() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(1, "a.exe", 0), s(2, "b.exe", 0)], 30);
        t.record(10, vec![s(1, "a.exe", 10 * GB), s(2, "b.exe", 0)], 30);
        t.record(40, vec![s(1, "a.exe", 10 * GB), s(2, "b.exe", 2 * GB)], 30);
        // Window starts at 10: a.exe wrote nothing since.
        let w = t.likely(10, 2 * GB).unwrap();
        assert_eq!(w.name, "b.exe");
    }

    #[test]
    fn too_little_writing_names_nobody() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(1, "a.exe", 0)], 30);
        t.record(20, vec![s(1, "a.exe", GB / 4)], 30);
        assert_eq!(t.likely(0, 2 * GB), None);
    }

    #[test]
    fn helpers_with_the_same_name_add_up() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(1, "Chrome.exe", 0), s(2, "chrome.exe", 0), s(3, "x.exe", 0)], 30);
        t.record(20, vec![s(1, "Chrome.exe", GB), s(2, "chrome.exe", GB / 2), s(3, "x.exe", GB)], 30);
        let w = t.likely(0, 2 * GB).unwrap();
        assert_eq!((w.name.as_str(), w.count, w.written), ("Chrome.exe", 2, GB + GB / 2));
        assert_eq!(w.also, Some(("x.exe".to_string(), GB)));
    }

    #[test]
    fn a_process_started_in_the_window_counts_from_zero() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(1, "a.exe", 3 * GB)], 30);
        t.record(20, vec![s(1, "a.exe", 3 * GB), s(9, "setup.exe", 2 * GB)], 30);
        assert_eq!(t.likely(0, 2 * GB).unwrap().name, "setup.exe");
    }

    #[test]
    fn a_process_that_quit_still_counts() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(1, "copy.exe", 0), s(2, "b.exe", 0)], 30);
        t.record(10, vec![s(1, "copy.exe", 2 * GB), s(2, "b.exe", 0)], 30);
        t.record(20, vec![s(2, "b.exe", 0)], 30);
        assert_eq!(t.likely(0, 2 * GB).unwrap().name, "copy.exe");
    }

    #[test]
    fn reused_pid_is_a_new_process() {
        let mut t = WriteTracker::new();
        t.record(0, vec![IoSample { pid: 5, start: 1, name: "old.exe".into(), written: 50 * GB, memory: 0 }], 30);
        t.record(20, vec![IoSample { pid: 5, start: 2, name: "new.exe".into(), written: 2 * GB, memory: 0 }], 30);
        let w = t.likely(0, 2 * GB).unwrap();
        assert_eq!((w.name.as_str(), w.written), ("new.exe", 2 * GB));
    }

    #[test]
    fn kernel_bookkeeping_is_never_named() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(4, "System", 0), s(1, "app.exe", 0)], 30);
        t.record(20, vec![s(4, "System", 9 * GB), s(1, "app.exe", 2 * GB)], 30);
        assert_eq!(t.likely(0, 2 * GB).unwrap().name, "app.exe");
    }

    #[test]
    fn needs_two_readings() {
        let mut t = WriteTracker::new();
        assert_eq!(t.likely(0, GB), None);
        t.record(0, vec![s(1, "a.exe", 9 * GB)], 30);
        assert_eq!(t.likely(0, GB), None);
    }

    #[test]
    fn counter_going_backwards_counts_as_zero() {
        let mut t = WriteTracker::new();
        t.record(0, vec![s(1, "a.exe", 5 * GB)], 30);
        t.record(20, vec![s(1, "a.exe", GB)], 30);
        assert_eq!(t.likely(0, GB), None);
    }

    #[test]
    fn memory_stays_bounded_for_long_windows() {
        let mut t = WriteTracker::new();
        for i in 0..1000u64 {
            t.record(i * 3, vec![s(1, "a.exe", i * GB)], 300);
        }
        assert!(t.len() <= READINGS_PER_WINDOW as usize + 3, "{} readings", t.len());
        // The baseline still sits at or before the window start.
        let now = 999 * 3;
        let w = t.likely(now - 300, GB).unwrap();
        assert!(w.written >= 100 * GB && w.written <= 112 * GB, "{}", w.written / GB);
    }

    #[test]
    fn short_window_keeps_every_tick() {
        let mut t = WriteTracker::new();
        for i in 0..20u64 {
            t.record(i * 3, vec![s(1, "a.exe", i * GB)], 30);
        }
        // 30 s at 3 s ticks: the baseline at 27 (57 - 30) is kept exactly.
        assert_eq!(t.likely(27, GB).unwrap().written, 10 * GB);
    }

    #[test]
    fn clock_going_backwards_starts_over() {
        let mut t = WriteTracker::new();
        t.record(100, vec![s(1, "a.exe", 0)], 30);
        t.record(50, vec![s(1, "a.exe", 5 * GB)], 30);
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn names_of_gone_processes_are_forgotten() {
        let mut t = WriteTracker::new();
        for i in 0..200u32 {
            t.record(i as u64 * 3, vec![s(1000 + i, "short.exe", 1)], 30);
        }
        assert!(t.names.len() < 200, "{}", t.names.len());
    }

    #[test]
    fn the_app_behind_a_growing_page_file() {
        let m = |pid: u32, name: &str, memory: u64| IoSample { memory, ..s(pid, name, 0) };
        let mut t = WriteTracker::new();
        t.record(0, vec![m(1, "chrome.exe", 4 * GB), m(4, "System", 0)], 30);
        // A model loads in two processes; the browser shrinks.
        t.record(20, vec![m(1, "chrome.exe", 3 * GB), m(4, "System", 90 * GB), m(7, "llama.exe", 6 * GB), m(8, "Llama.exe", 3 * GB)], 30);
        assert_eq!(t.memory_grew(0, 10 * GB), Some(("llama.exe".into(), 9 * GB)));
        assert_eq!(t.memory_grew(0, 40 * GB), None, "too little to be the reason");
        assert_eq!(t.memory_grew(20, GB), None);
    }
}
