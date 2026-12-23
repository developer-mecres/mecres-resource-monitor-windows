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

use std::collections::{HashMap, VecDeque};

use crate::alerts::{Alert, AlertKind, MAX_GAP_SECS};
use crate::format;
use crate::settings::Settings;
use crate::writers::{IoSample, LikelyWriter, WriteTracker};
use crate::Snapshot;

pub const GB: u64 = 1024 * 1024 * 1024;
/// Share of the growth a folder must hold to be named.
pub const ATTRIBUTION_SHARE: f64 = 0.70;
/// Below this share of the drop, the watcher saw too little to name a folder.
pub const MIN_COVERAGE: f64 = 0.50;
/// After a spike on a drive, the same drive alerts again within this time
/// only if it lost another full limit beyond where it was at the alert.
/// Cloud drives (Google Drive, OneDrive) fill and empty their cache in
/// waves, and each wave looked like a new spike (Arif's laptop, 20 Dec).
pub const REPEAT_SECS: u64 = 10 * 60;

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

#[derive(Debug, Clone, PartialEq)]
pub struct SpikeInfo {
    pub volume: String,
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
            return Some(format!("Written by {a}."));
        }
        self.likely.as_ref().map(|l| format!("Likely {}.", l.name))
    }
}

#[derive(Debug, Default)]
pub struct SpikeDetector {
    free: HashMap<String, VecDeque<(u64, u64)>>,
    growth: VecDeque<Growth>,
    writes: WriteTracker,
    last_at: Option<u64>,
    /// Per drive: when it last alerted and its free space then.
    alerted: HashMap<String, (u64, u64)>,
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
            }
        }
        self.last_at = Some(now);

        let keep_from = now.saturating_sub(window);
        while matches!(self.growth.front(), Some(g) if g.at < keep_from) {
            self.growth.pop_front();
        }

        let mut out = Vec::new();
        let limit = (cfg.spike_gb * GB as f64) as u64;
        let live: Vec<String> = s.volumes.iter().map(|v| v.id.clone()).collect();
        self.free.retain(|k, _| live.contains(k));
        self.alerted.retain(|k, (at, _)| live.contains(k) && now.saturating_sub(*at) < REPEAT_SECS && *at <= now);

        for v in &s.volumes {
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
            if let Some((_, free_then)) = self.alerted.get(&v.id) {
                // A cache wave that comes back down to where it was: not new.
                if v.free.saturating_add(limit) > *free_then {
                    hist.clear();
                    hist.push_back((now, v.free));
                    continue;
                }
            }
            let (folder, app) = attribute(
                self.growth.iter().filter(|g| g.volume == v.id && g.at >= keep_from),
                drop,
            );
            if let Some(f) = &folder {
                if cfg.ignored_folders.iter().any(|ig| is_within(f, ig)) {
                    hist.clear();
                    hist.push_back((now, v.free));
                    continue;
                }
            }
            let likely = if app.is_none() { self.writes.likely(keep_from, drop) } else { None };
            let info = SpikeInfo {
                volume: v.id.clone(),
                folder: folder.clone(),
                grew: drop,
                window_secs: cfg.spike_window_secs,
                app: app.clone(),
                likely: likely.clone(),
                free_now: v.free,
            };
            let name = folder.as_deref().map(last_segment).unwrap_or(v.label.as_str()).to_string();
            let mut details = vec![
                ("Folder".to_string(), folder.clone().unwrap_or_else(|| "Couldn't name the folder".into())),
                ("Grew by".to_string(), format::bytes(drop)),
                ("Window".to_string(), format::window(cfg.spike_window_secs)),
            ];
            details.extend(writer_details(app.as_deref(), likely.as_ref()));
            details.push(("Drive".to_string(), format!("{}, {} free", v.label, format::bytes(v.free))));
            if folder.is_none() {
                details.push(("Why".into(), "The app can't see where this happened without more access".into()));
            }
            out.push((
                Alert {
                    kind: AlertKind::StorageSpike,
                    at: now,
                    title: format!("{} grew by {} in {}", name, format::bytes(drop), format::window(cfg.spike_window_secs)),
                    details,
                    drive: Some(v.id.clone()),
                },
                info,
            ));
            self.alerted.insert(v.id.clone(), (now, v.free));
            // Start a fresh baseline so the same drop doesn't fire again.
            hist.clear();
            hist.push_back((now, v.free));
            self.growth.retain(|g| g.volume != v.id);
        }
        // Two drives can show the same folder (a cloud drive mounted twice):
        // one alert for it.
        let mut seen = std::collections::HashSet::new();
        out.retain(|(a, _)| seen.insert(a.title.clone()));
        out
    }
}

/// Detail rows naming the app: the exact one, the likely one, or neither.
fn writer_details(app: Option<&str>, likely: Option<&LikelyWriter>) -> Vec<(String, String)> {
    if let Some(a) = app {
        return vec![("Written by".into(), a.to_string())];
    }
    let Some(l) = likely else {
        return vec![("Written by".into(), "Unknown app".into())];
    };
    let who = if l.count > 1 { format!("{} ({} processes)", l.name, l.count) } else { l.name.clone() };
    let mut v = vec![("Likely written by".into(), format!("{who}, wrote {} in this time", format::bytes(l.written)))];
    if let Some((n, b)) = &l.also {
        v.push(("Also writing".into(), format!("{n}, {}", format::bytes(*b))));
    }
    v.push((
        "How we know".into(),
        "From how much each app wrote during this time. Naming the exact app needs admin rights".into(),
    ));
    v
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

fn last_segment(path: &str) -> &str {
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
fn is_within(path: &str, folder: &str) -> bool {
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
        IoSample { pid, start: 1, name: name.into(), written: (gb * GB as f64) as u64 }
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

    #[test]
    fn mac_paths() {
        assert_eq!(ancestors("/Users/x/Downloads"), vec!["/Users", "/Users/x", "/Users/x/Downloads"]);
        assert!(is_within("/Users/x/Downloads/a", "/Users/x/Downloads"));
        assert!(!is_within("/Users/x/downloads/a", "/Users/x/Downloads"));
        assert!(is_within(r"C:\Users\X\a", r"c:\users\x"));
        assert!(!is_within(r"C:\Users\Xy", r"C:\Users\X"));
    }
}
