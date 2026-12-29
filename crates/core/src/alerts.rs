//! The alert engine: usage limits (memory, CPU, storage) and memory/CPU spikes.
//! Storage spikes live in `spike.rs` because they need folder attribution.
//!
//! Each rule fires once when crossed, re-arms only after the value falls back
//! to the limit or below, and then waits out a cool-down before it can fire
//! again. The engine is a plain struct owned by one thread; it has no interior
//! mutability, so it cannot race.

use std::collections::{HashMap, VecDeque};

use crate::format::en as format;
use crate::logtext::{self, t};
use crate::settings::Settings;
use crate::Snapshot;

/// Minimum time between two firings of the same rule.
pub const COOLDOWN_SECS: u64 = 15 * 60;
/// CPU must stay above its limit this long before the alert fires.
pub const CPU_SUSTAIN_SECS: u64 = 60;
/// Memory spike: free RAM falls by at least this much ...
pub const MEM_SPIKE_BYTES: u64 = 3 * 1024 * 1024 * 1024;
/// ... within this window.
pub const MEM_SPIKE_WINDOW_SECS: u64 = 60;
/// CPU spike: CPU rises by at least this many points ...
pub const CPU_SPIKE_POINTS: f64 = 50.0;
/// ... and stays up this long.
pub const CPU_SPIKE_HOLD_SECS: u64 = 30;
/// A gap longer than this between samples (sleep, clock change) resets history.
pub const MAX_GAP_SECS: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Memory,
    Cpu,
    Storage,
    MemorySpike,
    CpuSpike,
    StorageSpike,
}

impl AlertKind {
    /// The Activity screen filter this alert belongs to.
    pub fn filter(&self) -> &'static str {
        match self {
            AlertKind::Memory | AlertKind::MemorySpike => "memory",
            AlertKind::Cpu | AlertKind::CpuSpike => "cpu",
            AlertKind::Storage | AlertKind::StorageSpike => "storage",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub kind: AlertKind,
    pub at: u64,
    /// In English, as the Activity log stores it; screens show it with
    /// `logtext::title`.
    pub title: String,
    /// Label and value pairs for the details panel, in English (shown with
    /// `logtext::label` and `logtext::value_of`).
    pub details: Vec<(String, String)>,
    /// The drive's id ("C:") for storage alerts, for the Activity drive filter.
    pub drive: Option<String>,
}

#[derive(Debug, Default, Clone)]
struct RuleState {
    /// True while the value is at or below its limit (ready to fire).
    armed: bool,
    last_fired: Option<u64>,
    above_since: Option<u64>,
}

#[derive(Debug, Default)]
pub struct AlertEngine {
    rules: HashMap<String, RuleState>,
    history: VecDeque<(u64, u64, f64)>, // (at, mem_free, cpu)
    last_at: Option<u64>,
}

impl AlertEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one snapshot; returns the alerts that fire now.
    pub fn evaluate(&mut self, s: &Snapshot, cfg: &Settings) -> Vec<Alert> {
        let now = s.at;
        if let Some(prev) = self.last_at {
            if now < prev || now - prev > MAX_GAP_SECS {
                // Clock went back or the machine slept: start over so the gap
                // can't look like a spike or a sustained load.
                self.history.clear();
                for r in self.rules.values_mut() {
                    r.above_since = None;
                }
            }
        }
        self.last_at = Some(now);
        self.history.push_back((now, s.mem_free(), s.cpu_percent));
        let keep_from = now.saturating_sub(MEM_SPIKE_WINDOW_SECS.max(CPU_SPIKE_HOLD_SECS * 3));
        while matches!(self.history.front(), Some((t, _, _)) if *t < keep_from) {
            self.history.pop_front();
        }

        let mut out = Vec::new();

        if cfg.mem_alert {
            let pct = s.mem_percent();
            if self.crossed("mem", pct > cfg.mem_limit as f64, now, 0) {
                out.push(Alert {
                    kind: AlertKind::Memory,
                    at: now,
                    title: logtext::en(t::MEM_TITLE, &[&format::percent(pct), &cfg.mem_limit]),
                    details: vec![
                        ("Free RAM".into(), format::bytes(s.mem_free())),
                        ("In use".into(), format::bytes(s.mem_used)),
                    ],
                    drive: None,
                });
            }
        }

        if cfg.cpu_alert {
            let above = s.cpu_percent > cfg.cpu_limit as f64;
            if self.crossed("cpu", above, now, CPU_SUSTAIN_SECS) {
                out.push(Alert {
                    kind: AlertKind::Cpu,
                    at: now,
                    title: logtext::en(t::CPU_TITLE, &[&cfg.cpu_limit]),
                    details: vec![("Now".into(), format::percent(s.cpu_percent))],
                    drive: None,
                });
            }
        }

        if cfg.disk_alert {
            for v in &s.volumes {
                let pct = v.used_percent();
                let key = format!("disk:{}", v.id);
                if self.crossed(&key, pct > cfg.disk_limit as f64, now, 0) {
                    out.push(Alert {
                        kind: AlertKind::Storage,
                        at: now,
                        title: logtext::en(t::DISK_TITLE, &[&v.label, &format::percent(pct)]),
                        details: vec![
                            ("Drive".into(), v.label.clone()),
                            ("Free".into(), format::bytes(v.free)),
                            ("Total".into(), format::bytes(v.total)),
                        ],
                        drive: Some(v.id.clone()),
                    });
                }
            }
        }

        if cfg.mem_spike {
            let drop = self.mem_drop_within(now, s.mem_free());
            if self.crossed("mem_spike", drop >= MEM_SPIKE_BYTES, now, 0) {
                out.push(Alert {
                    kind: AlertKind::MemorySpike,
                    at: now,
                    title: logtext::en(t::MEM_SPIKE_TITLE, &[&format::bytes(drop)]),
                    details: vec![("Free RAM now".into(), format::bytes(s.mem_free()))],
                    drive: None,
                });
            }
        }

        if cfg.cpu_spike {
            let spiking = self.cpu_spiking(now);
            if self.crossed("cpu_spike", spiking, now, 0) {
                out.push(Alert {
                    kind: AlertKind::CpuSpike,
                    at: now,
                    title: t::CPU_SPIKE_TITLE.into(),
                    details: vec![("Now".into(), format::percent(s.cpu_percent))],
                    drive: None,
                });
            }
        }

        out
    }

    /// Edge detector with sustain time and cool-down. Returns true exactly
    /// when the alert should fire.
    fn crossed(&mut self, key: &str, above: bool, now: u64, sustain: u64) -> bool {
        let st = self.rules.entry(key.to_string()).or_insert(RuleState {
            armed: true,
            ..Default::default()
        });
        if !above {
            st.armed = true;
            st.above_since = None;
            return false;
        }
        let since = *st.above_since.get_or_insert(now);
        if !st.armed || now.saturating_sub(since) < sustain {
            return false;
        }
        if let Some(last) = st.last_fired {
            if now.saturating_sub(last) < COOLDOWN_SECS {
                return false;
            }
        }
        st.armed = false;
        st.last_fired = Some(now);
        true
    }

    fn mem_drop_within(&self, now: u64, free_now: u64) -> u64 {
        let from = now.saturating_sub(MEM_SPIKE_WINDOW_SECS);
        self.history
            .iter()
            .filter(|(t, _, _)| *t >= from)
            .map(|(_, free, _)| free.saturating_sub(free_now))
            .max()
            .unwrap_or(0)
    }

    fn cpu_spiking(&self, now: u64) -> bool {
        let hold_from = now.saturating_sub(CPU_SPIKE_HOLD_SECS);
        let base_from = now.saturating_sub(CPU_SPIKE_HOLD_SECS * 3);
        let held: Vec<f64> = self.history.iter().filter(|(t, _, _)| *t >= hold_from).map(|x| x.2).collect();
        let base: Vec<f64> = self
            .history
            .iter()
            .filter(|(t, _, _)| *t >= base_from && *t < hold_from)
            .map(|x| x.2)
            .collect();
        // Need history that actually covers the hold window.
        let covered = self.history.iter().any(|(t, _, _)| *t <= hold_from);
        if held.is_empty() || base.is_empty() || !covered {
            return false;
        }
        let baseline = base.iter().cloned().fold(f64::INFINITY, f64::min);
        held.iter().all(|c| *c >= baseline + CPU_SPIKE_POINTS)
    }
}

/// Whether an alert should pop a balloon/notification, as opposed to only
/// being written to the Activity log.
pub fn should_notify(cfg: &Settings, now: u64, paused_until: Option<u64>) -> bool {
    cfg.notifications && paused_until.is_none_or(|p| now >= p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Volume;

    const GB: u64 = 1024 * 1024 * 1024;

    fn snap(at: u64, cpu: f64, mem_used_gb: f64) -> Snapshot {
        Snapshot {
            at,
            cpu_percent: cpu,
            mem_used: (mem_used_gb * GB as f64) as u64,
            mem_total: 16 * GB,
            ..Default::default()
        }
    }

    fn only(cfg_edit: impl Fn(&mut Settings)) -> Settings {
        let mut c = Settings::default();
        c.mem_alert = false;
        c.cpu_alert = false;
        c.disk_alert = false;
        c.mem_spike = false;
        c.cpu_spike = false;
        cfg_edit(&mut c);
        c
    }

    #[test]
    fn memory_fires_once_above_limit() {
        let cfg = only(|c| c.mem_alert = true);
        let mut e = AlertEngine::new();
        assert!(e.evaluate(&snap(0, 10.0, 12.6), &cfg).is_empty()); // 78.8%
        let a = e.evaluate(&snap(3, 10.0, 13.2), &cfg); // 82.5%
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].kind, AlertKind::Memory);
        for t in (6..1800).step_by(3) {
            assert!(e.evaluate(&snap(t, 10.0, 13.5), &cfg).is_empty(), "no repeat at {t}");
        }
    }

    #[test]
    fn memory_exactly_at_limit_does_not_fire() {
        let cfg = only(|c| c.mem_alert = true);
        let mut e = AlertEngine::new();
        assert!(e.evaluate(&snap(0, 0.0, 12.8), &cfg).is_empty()); // exactly 80%
    }

    #[test]
    fn rearms_after_drop_and_cooldown() {
        let cfg = only(|c| c.mem_alert = true);
        let mut e = AlertEngine::new();
        assert_eq!(e.evaluate(&snap(0, 0.0, 14.0), &cfg).len(), 1);
        assert!(e.evaluate(&snap(3, 0.0, 8.0), &cfg).is_empty());
        // Above again but inside cool-down.
        assert!(e.evaluate(&snap(6, 0.0, 14.0), &cfg).is_empty());
        // Walk time forward in small steps so no gap reset happens.
        let mut t = 6;
        let mut fired = false;
        while t < COOLDOWN_SECS + 60 {
            t += 3;
            if !e.evaluate(&snap(t, 0.0, 14.0), &cfg).is_empty() {
                fired = true;
                break;
            }
        }
        assert!(fired);
        assert!(t >= COOLDOWN_SECS);
    }

    #[test]
    fn cpu_needs_a_full_minute() {
        let cfg = only(|c| c.cpu_alert = true);
        let mut e = AlertEngine::new();
        let mut fired_at = None;
        for t in (0..=70).step_by(1) {
            if !e.evaluate(&snap(t, 95.0, 4.0), &cfg).is_empty() {
                fired_at = Some(t);
                break;
            }
        }
        assert_eq!(fired_at, Some(60));
    }

    #[test]
    fn cpu_short_burst_no_alert() {
        let cfg = only(|c| c.cpu_alert = true);
        let mut e = AlertEngine::new();
        for t in 0..30 {
            assert!(e.evaluate(&snap(t, 95.0, 4.0), &cfg).is_empty());
        }
        for t in 30..200 {
            assert!(e.evaluate(&snap(t, 20.0, 4.0), &cfg).is_empty());
        }
    }

    #[test]
    fn storage_per_volume() {
        let cfg = only(|c| c.disk_alert = true);
        let mut e = AlertEngine::new();
        let mut s = snap(0, 0.0, 1.0);
        s.volumes = vec![
            Volume { id: "C:".into(), label: "Windows (C:)".into(), free: 50 * GB, total: 475 * GB },
            Volume { id: "D:".into(), label: "Backup (D:)".into(), free: 30 * GB, total: 931 * GB },
        ];
        let a = e.evaluate(&s, &cfg);
        assert_eq!(a.len(), 1);
        assert!(a[0].title.starts_with("Backup (D:)"));
    }

    #[test]
    fn switched_off_rules_never_fire() {
        let cfg = only(|_| {});
        let mut e = AlertEngine::new();
        for t in 0..200 {
            assert!(e.evaluate(&snap(t, 100.0, 15.9), &cfg).is_empty());
        }
    }

    #[test]
    fn memory_spike() {
        let cfg = only(|c| c.mem_spike = true);
        let mut e = AlertEngine::new();
        assert!(e.evaluate(&snap(0, 0.0, 6.0), &cfg).is_empty());
        assert!(e.evaluate(&snap(30, 0.0, 8.0), &cfg).is_empty());
        let a = e.evaluate(&snap(55, 0.0, 9.5), &cfg);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].kind, AlertKind::MemorySpike);
    }

    #[test]
    fn slow_memory_growth_is_not_a_spike() {
        let cfg = only(|c| c.mem_spike = true);
        let mut e = AlertEngine::new();
        // 3.5 GB over 5 minutes.
        for i in 0..=100u64 {
            let used = 6.0 + 3.5 * i as f64 / 100.0;
            assert!(e.evaluate(&snap(i * 3, 0.0, used), &cfg).is_empty());
        }
    }

    #[test]
    fn cpu_spike() {
        let cfg = only(|c| c.cpu_spike = true);
        let mut e = AlertEngine::new();
        for t in 0..60 {
            assert!(e.evaluate(&snap(t, 10.0, 4.0), &cfg).is_empty());
        }
        let mut fired = None;
        for t in 60..120 {
            if !e.evaluate(&snap(t, 75.0, 4.0), &cfg).is_empty() {
                fired = Some(t);
                break;
            }
        }
        assert_eq!(fired, Some(90));
    }

    #[test]
    fn sleep_gap_resets_history() {
        let cfg = only(|c| {
            c.mem_spike = true;
            c.cpu_alert = true;
        });
        let mut e = AlertEngine::new();
        assert!(e.evaluate(&snap(0, 95.0, 4.0), &cfg).is_empty());
        // Wake an hour later with lots of RAM used and high CPU.
        assert!(e.evaluate(&snap(3600, 95.0, 12.0), &cfg).is_empty());
        assert!(e.evaluate(&snap(3603, 95.0, 12.0), &cfg).is_empty());
    }

    #[test]
    fn clock_going_back_is_safe() {
        let cfg = only(|c| c.cpu_alert = true);
        let mut e = AlertEngine::new();
        for t in 1000..1030 {
            e.evaluate(&snap(t, 95.0, 4.0), &cfg);
        }
        assert!(e.evaluate(&snap(10, 95.0, 4.0), &cfg).is_empty());
    }

    #[test]
    fn notify_rules() {
        let mut c = Settings::default();
        assert!(should_notify(&c, 100, None));
        assert!(!should_notify(&c, 100, Some(200)));
        assert!(should_notify(&c, 200, Some(200)));
        c.notifications = false;
        assert!(!should_notify(&c, 100, None));
    }

    #[test]
    fn no_network_alert_kind_exists() {
        for k in [
            AlertKind::Memory,
            AlertKind::Cpu,
            AlertKind::Storage,
            AlertKind::MemorySpike,
            AlertKind::CpuSpike,
            AlertKind::StorageSpike,
        ] {
            assert_ne!(k.filter(), "network");
        }
    }
}
