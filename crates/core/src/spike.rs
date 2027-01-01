//! Storage spike detection.
//!
//! Trigger: a volume's free space drops by at least the user's limit (default
//! 1 GB) within the user's window (default 30 s). This check is almost free.
//!
//! Attribution: the platform file watcher reports how much each file grew,
//! where, and (when the OS allows it) which app wrote it. When a spike fires
//! we name the deepest folder holding at least 70% of the growth, and the app
//! that wrote most of it.
//!
//! Without admin rights the watcher can't say which app wrote a file, so we
//! also keep each process's running write total (see `writers`) and name the
//! app that wrote the most during the window as "likely". If no app wrote
//! enough, the alert names the folder only.
//!
//! Windows' page file grows on its own when memory runs short. No app writes
//! it, so its size is watched too (`record_swap`), and the app whose memory
//! grew most in that time is named as the likely reason.
//!
//! The alert goes out at once with what is known, but the evidence can come
//! in later than the drop. So each spike stays open for `SETTLE_SECS`, takes
//! in what the drive loses meanwhile, and is then looked at again: see
//! `take_settled`. Spikes that follow each other are marked `continues` and
//! share one alert (see `episode`).

use std::collections::{HashMap, VecDeque};

use crate::alerts::{Alert, AlertKind, MAX_GAP_SECS};
use crate::episode::Episode;
use crate::settings::Settings;
use crate::writers::{IoSample, LikelyWriter, WriteTracker, SETTLE_SECS};
use crate::Snapshot;

pub const GB: u64 = 1024 * 1024 * 1024;
/// Share of the growth a folder must hold to be named.
pub const ATTRIBUTION_SHARE: f64 = 0.70;
/// Below this share of the drop, the watcher saw too little to name a folder.
pub const MIN_COVERAGE: f64 = 0.50;
/// After a spike on a drive, the same drive alerts again within this time
/// only if it lost another full limit beyond where it was at the alert.
/// Cloud drives (Google Drive, OneDrive) fill and empty their cache in
/// waves, and each wave looked like a new spike (the owner's laptop, 20 Dec).
pub const REPEAT_SECS: u64 = 10 * 60;
/// A spike this soon after the last one on the same drive belongs to it,
/// unless the space had come back in between.
pub const MERGE_SECS: u64 = 30 * 60;
/// A drive that never stops losing space gets a new alert after this long.
pub const EPISODE_SECS: u64 = 2 * 3600;
/// The page file is mentioned from this share of the lost space.
const SWAP_SHARE: f64 = 0.10;

#[derive(Debug, Clone, PartialEq)]
pub struct Growth {
    pub at: u64,
    pub volume: String,
    /// Folder that holds the file, as the OS reports it.
    pub folder: String,
    pub bytes: u64,
    /// App that wrote the file, if known (admin mode on Windows,
    /// Endpoint Security on Mac).
    pub app: Option<String>,
}

/// How much the page file grew, and the app behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct SwapGrowth {
    pub bytes: u64,
    /// The app whose memory grew most meanwhile, and by how much.
    pub by: Option<(String, u64)>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpikeInfo {
    /// Tells spikes apart; the settled answer has the same one.
    pub id: u64,
    pub volume: String,
    /// "Local Disk (C:)"
    pub label: String,
    /// The time looked at.
    pub from: u64,
    pub at: u64,
    /// It goes on from the last spike on this drive.
    pub continues: bool,
    /// Settled only: it was in a folder the user ignores.
    pub ignored: bool,
    pub swap: Option<SwapGrowth>,
    pub folder: Option<String>,
    pub grew: u64,
    pub window_secs: u32,
    pub app: Option<String>,
    /// The app that most likely did it, from write totals, when `app` is
    /// unknown.
    pub likely: Option<LikelyWriter>,
    pub free_now: u64,
}

impl SpikeInfo {
    /// One short line for the notification, naming the app if we can.
    pub fn app_line(&self) -> Option<String> {
        if let Some(a) = &self.app {
            return Some(crate::i18n::trf("Written by {0}.", &[a]));
        }
        self.likely.as_ref().map(|l| crate::i18n::trf("Likely {0}.", &[&l.name]))
    }
}

#[derive(Debug, Default)]
pub struct SpikeDetector {
    free: HashMap<String, VecDeque<(u64, u64)>>,
    growth: VecDeque<Growth>,
    writes: WriteTracker,
    /// (at, page file bytes per drive), oldest first; only changes are kept.
    swaps: VecDeque<(u64, Vec<(String, u64)>)>,
    last_at: Option<u64>,
    alerted: HashMap<String, Last>,
    /// Spikes waiting for late evidence, per drive.
    open: HashMap<String, Open>,
    settled: Vec<SpikeInfo>,
    next_id: u64,
}

/// The last spike on a drive.
#[derive(Debug)]
struct Last {
    at: u64,
    /// Free space then.
    free: u64,
    /// When the first spike of its alert was.
    first: u64,
}

#[derive(Debug)]
struct Open {
    info: SpikeInfo,
    /// Free space before the drop, and the least seen since.
    start: u64,
    low: u64,
    due: u64,
}

impl SpikeDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_growth(&mut self, g: Growth) {
        self.growth.push_back(g);
        // Bound memory even if the trigger never runs.
        while self.growth.len() > 100_000 {
            self.growth.pop_front();
        }
    }

    /// Feed one reading of every process's write total. Call it on each tick
    /// before `check`, only while storage spike alerts are on.
    pub fn record_writes(&mut self, at: u64, samples: Vec<IoSample>, cfg: &Settings) {
        self.writes.record(at, samples, cfg.spike_window_secs as u64);
    }

    /// Feed the size of each drive's page file. Call it like `record_writes`.
    pub fn record_swap(&mut self, at: u64, files: Vec<(String, u64)>, cfg: &Settings) {
        if matches!(self.swaps.back(), Some((t, _)) if at < *t) {
            self.swaps.clear(); // Clock went backwards.
        }
        if self.swaps.back().is_none_or(|(_, f)| *f != files) {
            self.swaps.push_back((at, files));
        }
        let from = at.saturating_sub(cfg.spike_window_secs as u64 + SETTLE_SECS);
        while self.swaps.len() >= 2 && self.swaps[1].0 <= from {
            self.swaps.pop_front();
        }
    }

    /// How much a drive's page file grew since `from`, if that is a fair
    /// share of `drop`.
    fn swap_grew(&self, volume: &str, from: u64, drop: u64) -> Option<SwapGrowth> {
        let size = |f: &[(String, u64)]| f.iter().filter(|(v, _)| v == volume).map(|(_, b)| *b).sum::<u64>();
        let base = self.swaps.iter().rposition(|(t, _)| *t <= from).unwrap_or(0);
        let bytes = size(&self.swaps.back()?.1).saturating_sub(size(&self.swaps[base].1)).min(drop);
        if (bytes as f64) < (drop as f64 * SWAP_SHARE).max(1.0) {
            return None;
        }
        Some(SwapGrowth { bytes, by: self.writes.memory_grew(from, bytes) })
    }

    /// Fills in what is known now about a spike.
    fn explain(&self, info: &mut SpikeInfo) {
        let events = self.growth.iter().filter(|g| g.volume == info.volume && g.at >= info.from);
        (info.folder, info.app) = attribute(events, info.grew);
        info.likely = if info.app.is_none() { self.writes.likely(info.from, info.grew) } else { None };
        info.swap = self.swap_grew(&info.volume, info.from, info.grew);
    }

    /// Spikes whose late evidence is in, looked at again. Call after `check`.
    pub fn take_settled(&mut self) -> Vec<SpikeInfo> {
        std::mem::take(&mut self.settled)
    }

    /// Feed a snapshot; returns spikes that fire now.
    pub fn check(&mut self, s: &Snapshot, cfg: &Settings) -> Vec<(Alert, SpikeInfo)> {
        let now = s.at;
        let window = cfg.spike_window_secs as u64;
        if let Some(prev) = self.last_at {
            if now < prev || now - prev > MAX_GAP_SECS {
                self.free.clear();
                self.growth.clear();
                self.alerted.clear();
                self.writes.clear();
                self.swaps.clear();
                self.open.clear();
            }
        }
        self.last_at = Some(now);

        let keep_from = now.saturating_sub(window);
        let needed = self.open.values().map(|o| o.info.from).fold(keep_from, u64::min);
        while matches!(self.growth.front(), Some(g) if g.at < needed) {
            self.growth.pop_front();
        }
        // Don't hold on to the room a burst of writes needed.
        if self.growth.capacity() > 1024 && self.growth.capacity() / 4 > self.growth.len() {
            self.growth.shrink_to(self.growth.len() * 2);
        }

        let mut out = Vec::new();
        let limit = (cfg.spike_gb * GB as f64) as u64;
        let live: Vec<String> = s.volumes.iter().map(|v| v.id.clone()).collect();
        self.free.retain(|k, _| live.contains(k));
        self.alerted.retain(|k, l| live.contains(k) && now.saturating_sub(l.at) < MERGE_SECS && l.at <= now);
        self.open.retain(|k, _| live.contains(k) && cfg.storage_spike);

        let ignored = |folder: &Option<String>| {
            folder.as_ref().is_some_and(|f| cfg.ignored_folders.iter().any(|ig| is_within(f, ig)))
        };
        for v in &s.volumes {
            if let Some(mut o) = self.open.remove(&v.id) {
                // What it loses meanwhile is the same spike.
                o.low = o.low.min(v.free);
                if now < o.due {
                    self.open.insert(v.id.clone(), o);
                    continue;
                }
                let mut info = o.info;
                info.grew = o.start.saturating_sub(o.low);
                info.at = now;
                info.free_now = v.free;
                self.explain(&mut info);
                info.ignored = ignored(&info.folder);
                self.settled.push(info);
                if let Some(l) = self.alerted.get_mut(&v.id) {
                    (l.at, l.free) = (now, o.low);
                }
                // Start a fresh baseline so the same drop doesn't fire again.
                self.free.insert(v.id.clone(), VecDeque::from([(now, v.free)]));
                self.growth.retain(|g| g.volume != v.id);
                continue;
            }
            let hist = self.free.entry(v.id.clone()).or_default();
            hist.push_back((now, v.free));
            while matches!(hist.front(), Some((t, _)) if *t < keep_from) {
                hist.pop_front();
            }
            if !cfg.storage_spike {
                continue;
            }
            let max_free = hist.iter().map(|(_, f)| *f).max().unwrap_or(v.free);
            let drop = max_free.saturating_sub(v.free);
            if drop < limit {
                continue;
            }
            let last = self.alerted.get(&v.id);
            let soon = last.is_some_and(|l| now - l.at < REPEAT_SECS);
            if soon && last.is_some_and(|l| v.free.saturating_add(limit) > l.free) {
                // A cache wave that comes back down to where it was: not new.
                hist.clear();
                hist.push_back((now, v.free));
                continue;
            }
            // Space that came back since the last spike ends its alert.
            let last = last.filter(|l| now - l.first < EPISODE_SECS && (soon || max_free < l.free.saturating_add(limit)));
            let start = last.map_or(max_free, |l| max_free.min(l.free));
            let mut info = SpikeInfo {
                id: self.next_id,
                volume: v.id.clone(),
                label: v.label.clone(),
                // Nothing the last spike already claimed.
                from: last.map_or(keep_from, |l| keep_from.max(l.at)),
                at: now,
                continues: last.is_some(),
                grew: start.saturating_sub(v.free),
                window_secs: cfg.spike_window_secs,
                free_now: v.free,
                ..Default::default()
            };
            let first = last.map_or(now, |l| l.first);
            hist.clear();
            hist.push_back((now, v.free));
            self.explain(&mut info);
            if ignored(&info.folder) {
                continue;
            }
            self.next_id += 1;
            let (title, details) = Episode::new(0, info.clone()).text();
            let alert = Alert { kind: AlertKind::StorageSpike, at: now, title, details, drive: Some(v.id.clone()) };
            self.alerted.insert(v.id.clone(), Last { at: now, free: v.free, first });
            self.open.insert(v.id.clone(), Open { info: info.clone(), start, low: v.free, due: now + SETTLE_SECS });
            out.push((alert, info));
        }
        // Two drives can show the same folder (a cloud drive mounted twice):
        // one alert for it.
        let mut seen = std::collections::HashSet::new();
        out.retain(|(a, i)| {
            let new = seen.insert(a.title.clone());
            if !new {
                self.open.remove(&i.volume);
            }
            new
        });
        out
    }
}

/// Name the deepest folder that holds at least 70% of the observed growth.
fn attribute<'a>(events: impl Iterator<Item = &'a Growth>, drop: u64) -> (Option<String>, Option<String>) {
    let events: Vec<&Growth> = events.collect();
    let total: u64 = events.iter().map(|g| g.bytes).sum();
    if total == 0 || (total as f64) < drop as f64 * MIN_COVERAGE {
        return (None, None);
    }
    // Sum growth for every ancestor folder of every event.
    let mut per_folder: HashMap<String, u64> = HashMap::new();
    for g in &events {
        for anc in ancestors(&g.folder) {
            *per_folder.entry(anc).or_default() += g.bytes;
        }
    }
    let need = total as f64 * ATTRIBUTION_SHARE;
    let best = per_folder
        .iter()
        .filter(|(_, b)| **b as f64 >= need)
        .max_by_key(|(f, b)| (depth(f), **b))
        .map(|(f, _)| f.clone());
    let app = best.as_ref().and_then(|f| {
        let mut per_app: HashMap<&str, u64> = HashMap::new();
        for g in events.iter().filter(|g| is_within(&g.folder, f)) {
            if let Some(a) = &g.app {
                *per_app.entry(a.as_str()).or_default() += g.bytes;
            }
        }
        per_app.into_iter().max_by_key(|(_, b)| *b).map(|(a, _)| a.to_string())
    });
    (best, app)
}

fn sep_of(path: &str) -> char {
    if path.contains('\\') {
        '\\'
    } else {
        '/'
    }
}

fn segments(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).filter(|s| !s.is_empty()).collect()
}

fn depth(path: &str) -> usize {
    segments(path).len()
}

pub(crate) fn last_segment(path: &str) -> &str {
    segments(path).last().copied().unwrap_or(path)
}

/// "C:\a\b" -> ["C:", "C:\a", "C:\a\b"]; "/Users/x" -> ["/Users", "/Users/x"].
fn ancestors(path: &str) -> Vec<String> {
    let sep = sep_of(path);
    let lead = if path.starts_with('/') { "/" } else { "" };
    let segs = segments(path);
    (1..=segs.len())
        .map(|n| format!("{}{}", lead, segs[..n].join(&sep.to_string())))
        .collect()
}

/// Case-insensitive on Windows-style paths, exact elsewhere.
pub(crate) fn is_within(path: &str, folder: &str) -> bool {
    let a = segments(path);
    let b = segments(folder);
    if b.is_empty() || b.len() > a.len() {
        return false;
    }
    let windows = path.contains('\\') || folder.contains('\\');
    a.iter().zip(b.iter()).all(|(x, y)| if windows { x.eq_ignore_ascii_case(y) } else { x == y })
}

#[cfg(test)]
mod repeat_tests {
    use super::*;
    use crate::{Snapshot, Volume};

    fn snap(at: u64, free: u64) -> Snapshot {
        Snapshot { at, volumes: vec![Volume { id: "G:".into(), label: "Google Drive (G:)".into(), free, total: 100 * GB }], ..Default::default() }
    }

    #[test]
    fn cloud_cache_waves_alert_once() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        assert!(d.check(&snap(0, 50 * GB), &cfg).is_empty());
        assert_eq!(d.check(&snap(3, 48 * GB), &cfg).len(), 1);
        // The cache empties and fills again, three times.
        let mut t = 6;
        for _ in 0..3 {
            assert!(d.check(&snap(t, 50 * GB), &cfg).is_empty());
            assert!(d.check(&snap(t + 3, 48 * GB), &cfg).is_empty(), "wave at {t} alerted again");
            t += 6;
        }
        // Real growth past the first alert by another full limit alerts again.
        assert_eq!(d.check(&snap(t, 46 * GB), &cfg).len(), 1);
        // After the quiet time, a new spike alerts as usual.
        let later = t + REPEAT_SECS + 3;
        assert!(d.check(&snap(later, 48 * GB), &cfg).is_empty());
        assert_eq!(d.check(&snap(later + 3, 45 * GB), &cfg).len(), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Volume;

    fn vol(free_gb: f64) -> Volume {
        Volume { id: "C:".into(), label: "Windows (C:)".into(), free: (free_gb * GB as f64) as u64, total: 475 * GB }
    }

    fn snap(at: u64, free_gb: f64) -> Snapshot {
        Snapshot { at, volumes: vec![vol(free_gb)], ..Default::default() }
    }

    fn grow(at: u64, folder: &str, gb: f64, app: Option<&str>) -> Growth {
        Growth { at, volume: "C:".into(), folder: folder.into(), bytes: (gb * GB as f64) as u64, app: app.map(|s| s.into()) }
    }

    #[test]
    fn two_gb_in_twenty_seconds_fires_with_folder() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        assert!(d.check(&snap(0, 162.0), &cfg).is_empty());
        d.record_growth(grow(10, r"C:\Users\you\Downloads", 2.0, None));
        let out = d.check(&snap(20, 160.0), &cfg);
        assert_eq!(out.len(), 1);
        let (a, info) = &out[0];
        assert_eq!(a.title, "Downloads grew by 2.0 GB in 30 seconds");
        assert_eq!(info.folder.as_deref(), Some(r"C:\Users\you\Downloads"));
        assert_eq!(info.app, None);
    }

    #[test]
    fn app_named_when_known() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\Downloads", 1.5, Some("chrome.exe")));
        d.record_growth(grow(6, r"C:\Users\you\Downloads", 0.5, Some("other.exe")));
        let out = d.check(&snap(20, 160.0), &cfg);
        assert_eq!(out[0].1.app.as_deref(), Some("chrome.exe"));
    }

    #[test]
    fn below_limit_no_alert() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        assert!(d.check(&snap(20, 161.15), &cfg).is_empty()); // 0.85 GB
    }

    #[test]
    fn slow_growth_no_alert() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        // 2 GB over 5 minutes in 3 s steps.
        for i in 0..=100u64 {
            let free = 162.0 - 2.0 * i as f64 / 100.0;
            assert!(d.check(&snap(i * 3, free), &cfg).is_empty(), "step {i}");
        }
    }

    #[test]
    fn one_minute_window() {
        let mut cfg = Settings::default();
        cfg.spike_window_secs = 60;
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.check(&snap(25, 161.4), &cfg);
        let out = d.check(&snap(50, 160.8), &cfg);
        assert_eq!(out.len(), 1);
        assert!(out[0].0.title.ends_with("in 1 minute"));
    }

    #[test]
    fn higher_limit() {
        let mut cfg = Settings::default();
        cfg.spike_gb = 5.0;
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        assert!(d.check(&snap(20, 159.0), &cfg).is_empty());
    }

    #[test]
    fn deepest_folder_named() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\Downloads\iso", 2.0, None));
        let out = d.check(&snap(20, 160.0), &cfg);
        assert_eq!(out[0].1.folder.as_deref(), Some(r"C:\Users\you\Downloads\iso"));
    }

    #[test]
    fn spread_growth_names_common_parent() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\a", 0.6, None));
        d.record_growth(grow(5, r"C:\Users\you\b", 0.6, None));
        d.record_growth(grow(5, r"C:\Users\you\c", 0.6, None));
        let out = d.check(&snap(20, 160.2), &cfg);
        assert_eq!(out[0].1.folder.as_deref(), Some(r"C:\Users\you"));
    }

    #[test]
    fn unseen_growth_gives_drive_level_alert() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\tiny", 0.1, None));
        let out = d.check(&snap(20, 160.0), &cfg);
        assert_eq!(out[0].1.folder, None);
        assert!(out[0].0.title.starts_with("Windows (C:) grew by"));
    }

    #[test]
    fn delete_then_write_is_not_a_spike() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\Downloads", 2.0, None));
        assert!(d.check(&snap(20, 162.0), &cfg).is_empty());
    }

    #[test]
    fn switched_off() {
        let mut cfg = Settings::default();
        cfg.storage_spike = false;
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        assert!(d.check(&snap(20, 150.0), &cfg).is_empty());
    }

    #[test]
    fn fires_once_per_drop() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        assert_eq!(d.check(&snap(20, 160.0), &cfg).len(), 1);
        assert!(d.check(&snap(23, 160.0), &cfg).is_empty());
        assert!(d.check(&snap(26, 160.0), &cfg).is_empty());
    }

    #[test]
    fn ignored_folder() {
        let mut cfg = Settings::default();
        cfg.ignored_folders.push(r"c:\users\you\downloads".into());
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\Downloads\iso", 2.0, None));
        assert!(d.check(&snap(20, 160.0), &cfg).is_empty());
    }

    #[test]
    fn sleep_gap_no_false_spike() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        assert!(d.check(&snap(3600, 150.0), &cfg).is_empty());
    }

    #[test]
    fn unplugged_volume_forgotten() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        d.check(&Snapshot { at: 3, ..Default::default() }, &cfg);
        assert!(d.free.is_empty());
    }

    fn io(pid: u32, name: &str, gb: f64) -> IoSample {
        IoSample { pid, start: 1, name: name.into(), written: (gb * GB as f64) as u64, memory: 0 }
    }

    #[test]
    fn likely_app_named_from_write_totals() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.record_writes(0, vec![io(1, "steam.exe", 10.0), io(2, "code.exe", 1.0)], &cfg);
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(10, r"C:\Program Files\Steam\steamapps", 2.0, None));
        d.record_writes(20, vec![io(1, "steam.exe", 12.1), io(2, "code.exe", 1.0)], &cfg);
        let out = d.check(&snap(20, 160.0), &cfg);
        let (a, info) = &out[0];
        assert_eq!(info.app, None);
        assert_eq!(info.likely.as_ref().map(|l| l.name.as_str()), Some("steam.exe"));
        assert_eq!(info.app_line().as_deref(), Some("Likely steam.exe."));
        let row = a.details.iter().find(|(k, _)| k == "Likely written by").unwrap();
        assert_eq!(row.1, "steam.exe, wrote 2.1 GB in this time");
        assert!(a.details.iter().any(|(k, _)| k == "How we know"));
        assert!(!a.details.iter().any(|(k, _)| k == "Written by"));
    }

    #[test]
    fn likely_app_named_even_when_folder_unknown() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.record_writes(0, vec![io(1, "backup.exe", 0.0)], &cfg);
        d.check(&snap(0, 162.0), &cfg);
        d.record_writes(20, vec![io(1, "backup.exe", 2.0)], &cfg);
        let out = d.check(&snap(20, 160.0), &cfg);
        assert_eq!(out[0].1.folder, None);
        assert_eq!(out[0].1.likely.as_ref().unwrap().name, "backup.exe");
    }

    #[test]
    fn exact_app_wins_over_likely() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.record_writes(0, vec![io(1, "other.exe", 0.0)], &cfg);
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\Downloads", 2.0, Some("chrome.exe")));
        d.record_writes(20, vec![io(1, "other.exe", 5.0)], &cfg);
        let out = d.check(&snap(20, 160.0), &cfg);
        assert_eq!(out[0].1.likely, None);
        assert_eq!(out[0].1.app_line().as_deref(), Some("Written by chrome.exe."));
        assert!(out[0].0.details.contains(&("Written by".to_string(), "chrome.exe".to_string())));
    }

    #[test]
    fn small_writers_fall_back_to_folder_only() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.record_writes(0, vec![io(1, "a.exe", 0.0)], &cfg);
        d.check(&snap(0, 162.0), &cfg);
        d.record_growth(grow(5, r"C:\Users\you\Downloads", 2.0, None));
        d.record_writes(20, vec![io(1, "a.exe", 0.3)], &cfg);
        let out = d.check(&snap(20, 160.0), &cfg);
        assert_eq!(out[0].1.folder.as_deref(), Some(r"C:\Users\you\Downloads"));
        assert_eq!(out[0].1.likely, None);
        assert_eq!(out[0].1.app_line(), None);
        assert!(out[0].0.details.contains(&("Written by".to_string(), "Unknown app".to_string())));
    }

    #[test]
    fn second_big_writer_is_mentioned() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.record_writes(0, vec![io(1, "a.exe", 0.0), io(2, "b.exe", 0.0)], &cfg);
        d.check(&snap(0, 162.0), &cfg);
        d.record_writes(20, vec![io(1, "a.exe", 1.5), io(2, "b.exe", 0.8)], &cfg);
        let out = d.check(&snap(20, 160.0), &cfg);
        let also = out[0].0.details.iter().find(|(k, _)| k == "Also writing").unwrap();
        assert!(also.1.starts_with("b.exe, "));
    }

    #[test]
    fn sleep_gap_forgets_write_totals() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.record_writes(0, vec![io(1, "a.exe", 0.0)], &cfg);
        d.check(&snap(0, 162.0), &cfg);
        d.record_writes(3600, vec![io(1, "a.exe", 50.0)], &cfg);
        d.check(&snap(3600, 162.0), &cfg);
        assert!(d.writes.len() <= 1);
    }

    /// A write that Windows counts only when it ends, after the alert.
    #[test]
    fn late_evidence_names_the_app() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        d.record_writes(0, vec![io(1, "ollama app.exe", 0.0)], &cfg);
        d.check(&snap(0, 162.0), &cfg);
        d.record_writes(20, vec![io(1, "ollama app.exe", 0.0)], &cfg);
        let id = {
            let out = d.check(&snap(20, 160.7), &cfg);
            assert_eq!((out[0].1.likely.as_ref(), out[0].1.folder.as_ref()), (None, None));
            out[0].1.id
        };
        assert!(d.take_settled().is_empty());
        d.record_growth(grow(22, r"C:\Users\you\updates", 2.0, None));
        d.record_writes(24, vec![io(1, "ollama app.exe", 2.0)], &cfg);
        assert!(d.check(&snap(24, 160.0), &cfg).is_empty(), "the rest of it isn't a new spike");
        d.record_writes(30, vec![io(1, "ollama app.exe", 2.0)], &cfg);
        assert!(d.check(&snap(30, 160.0), &cfg).is_empty());
        let s = d.take_settled();
        assert_eq!((s.len(), s[0].id, s[0].grew), (1, id, 2 * GB));
        assert_eq!(s[0].likely.as_ref().unwrap().name, "ollama app.exe");
        assert_eq!(s[0].folder.as_deref(), Some(r"C:\Users\you\updates"));
        assert!(d.take_settled().is_empty());
    }

    #[test]
    fn a_growing_page_file_is_the_cause() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        let mem = |gb: u64| vec![IoSample { memory: gb * GB, ..io(1, "llama-server.exe", 0.0) }];
        let swap = |gb: u64| vec![("C:".to_string(), gb * GB), ("D:".to_string(), 50 * GB)];
        d.record_writes(0, mem(0), &cfg);
        d.record_swap(0, swap(4), &cfg);
        d.check(&snap(0, 20.0), &cfg);
        d.record_writes(20, mem(9), &cfg);
        d.record_swap(20, swap(12), &cfg);
        let out = d.check(&snap(20, 12.0), &cfg);
        assert_eq!(out[0].0.title, "Windows page file grew by 8.0 GB in 30 seconds");
        assert_eq!(out[0].1.swap, Some(SwapGrowth { bytes: 8 * GB, by: Some(("llama-server.exe".into(), 9 * GB)) }));
        assert_eq!(out[0].1.app_line(), None);
    }

    #[test]
    fn spikes_in_a_row_continue_the_first() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        let mut found = Vec::new();
        // 1.5 GB lost every 5 minutes, for 3 hours.
        for t in (0..3 * 3600u64).step_by(5) {
            found.extend(d.check(&snap(t, 400.0 - (t / 300) as f64 * 1.5), &cfg).into_iter().map(|(_, i)| i));
        }
        assert_eq!(found.len(), 35);
        assert_eq!(found.iter().filter(|i| !i.continues).count(), 2, "a new alert only after two hours");
        assert!(found.iter().all(|i| i.grew == 3 * GB / 2));
        let settled = d.take_settled();
        assert_eq!(settled.iter().map(|i| i.id).collect::<Vec<_>>(), found.iter().map(|i| i.id).collect::<Vec<_>>());
    }

    #[test]
    fn space_that_came_back_starts_a_new_alert() {
        let cfg = Settings::default();
        let mut d = SpikeDetector::new();
        let mut run = |from: u64, to: u64, free: f64| {
            (from..to).step_by(5).flat_map(|t| d.check(&snap(t, free), &cfg)).map(|(_, i)| i.continues).collect::<Vec<_>>()
        };
        assert!(run(0, 60, 50.0).is_empty());
        assert_eq!(run(60, 200, 40.0), [false]);
        assert!(run(200, 900, 60.0).is_empty(), "20 GB was freed");
        assert_eq!(run(900, 950, 55.0), [false]);
    }

    #[test]
    fn a_folder_known_later_can_still_be_ignored() {
        let mut cfg = Settings::default();
        cfg.ignored_folders.push(r"C:\cache".into());
        let mut d = SpikeDetector::new();
        d.check(&snap(0, 162.0), &cfg);
        assert_eq!(d.check(&snap(20, 160.0), &cfg).len(), 1);
        d.record_growth(grow(22, r"C:\cache\x", 2.0, None));
        d.check(&snap(30, 160.0), &cfg);
        assert!(d.take_settled()[0].ignored);
    }

    #[test]
    fn mac_paths() {
        assert_eq!(ancestors("/Users/x/Downloads"), vec!["/Users", "/Users/x", "/Users/x/Downloads"]);
        assert!(is_within("/Users/x/Downloads/a", "/Users/x/Downloads"));
        assert!(!is_within("/Users/x/downloads/a", "/Users/x/Downloads"));
        assert!(is_within(r"C:\Users\X\a", r"c:\users\x"));
        assert!(!is_within(r"C:\Users\Xy", r"C:\Users\X"));
    }
}
