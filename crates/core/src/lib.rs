//! Platform-independent logic for Mecres Resource Monitor.
//!
//! Everything in this crate is pure: no OS calls, no clocks, no threads.
//! Time is always passed in as seconds since the Unix epoch, which keeps
//! the logic deterministic and testable (test-first).

#![cfg_attr(test, allow(clippy::field_reassign_with_default))]

pub mod activity;
pub mod alerts;
pub mod chart;
pub mod consent;
pub mod drives;
pub mod filechanges;
pub mod foldercache;
pub mod folders;
pub mod episode;
pub mod feedback;
pub mod format;
pub mod growth;
pub mod i18n;
pub mod inherited;
pub mod logtext;
pub mod net;
pub mod origin;
pub mod outtray;
pub mod picks;
pub mod procs;
pub mod rates;
pub mod settings;
pub mod sensors;
pub mod spike;
pub mod starters;
pub mod support;
pub mod supportwait;
pub mod tasks;
pub mod telemetry;
pub mod unsent;
pub mod update;
pub mod usage;
pub mod version;
pub mod watchdog;
pub mod wire;
pub mod writers;

/// One reading of the whole system, taken by the platform sampler.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// Seconds since the Unix epoch.
    pub at: u64,
    /// Total CPU use, 0 to 100.
    pub cpu_percent: f64,
    /// Bytes of RAM in use and in total.
    pub mem_used: u64,
    pub mem_total: u64,
    /// Network rates in bytes per second, summed over active adapters.
    pub net_down_bps: f64,
    pub net_up_bps: f64,
    /// At least one counted network adapter is connected. False means
    /// "No network" (cable out, Wi-Fi off, airplane mode).
    pub net_connected: bool,
    /// Fixed and removable volumes.
    pub volumes: Vec<Volume>,
    /// GPU busy %, when "Show GPU" is on and the PC reports it.
    pub gpu_percent: Option<f64>,
    /// The hottest sensor in °C, when "Show temperature" is on and readable.
    pub temp_c: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Volume {
    /// Stable id such as "C:" (Windows) or the mount point (Mac).
    pub id: String,
    pub label: String,
    pub free: u64,
    pub total: u64,
}

impl Snapshot {
    pub fn mem_percent(&self) -> f64 {
        if self.mem_total == 0 {
            0.0
        } else {
            self.mem_used as f64 * 100.0 / self.mem_total as f64
        }
    }
    pub fn mem_free(&self) -> u64 {
        self.mem_total.saturating_sub(self.mem_used)
    }
}

impl Volume {
    pub fn used_percent(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.total.saturating_sub(self.free) as f64 * 100.0 / self.total as f64
        }
    }
}
