//! Network rates from per-adapter byte counters, safe when adapters come
//! and go (Wi-Fi off, cable out, VPN, USB tether), when counters reset or
//! wrap, and across sleep.
//!
//! The platform layer reads one row per adapter and passes the rows here
//! with a monotonic time in seconds. Adapters are matched by their id (the
//! Windows LUID), never by their place in the list.

use std::collections::HashMap;

use crate::alerts::MAX_GAP_SECS;

/// Two readings closer than this give no new rate (the last one is kept),
/// so a reading taken twice in a row can't turn a few bytes into a spike.
pub const MIN_INTERVAL_SECS: f64 = 0.2;
/// A rate above this (about 800 Gbit/s) for one adapter is a counter glitch,
/// not traffic, and counts as 0 for that interval.
pub const MAX_BYTES_PER_SEC: f64 = 100e9;

/// One adapter as the OS reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetIf {
    /// Stable id for as long as the adapter exists (LUID on Windows).
    pub id: u64,
    /// A physical adapter (not a filter, virtual switch, VPN or tunnel layer).
    pub hardware: bool,
    pub loopback: bool,
    /// Connected and passing traffic.
    pub up: bool,
    pub rx: u64,
    pub tx: u64,
}

/// The adapters whose traffic is counted: hardware adapters that are up, so
/// the same bytes aren't counted again through filter and VPN layers. On a
/// machine that reports no hardware adapter at all (some virtual machines),
/// every adapter that is up and isn't loopback.
pub fn counted(all: &[NetIf]) -> Vec<NetIf> {
    let any_hardware = all.iter().any(|a| a.hardware && !a.loopback);
    all.iter().filter(|a| a.up && !a.loopback && (a.hardware || !any_hardware)).copied().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NetReading {
    pub down_bps: f64,
    pub up_bps: f64,
    /// At least one counted adapter is up.
    pub connected: bool,
}

/// Keeps the previous counters per adapter.
#[derive(Debug, Default)]
pub struct NetMeter {
    prev: HashMap<u64, (u64, u64)>,
    at: Option<f64>,
    last: NetReading,
}

fn rate(prev: u64, now: u64, secs: f64) -> f64 {
    let r = crate::rates::per_second(prev, now, secs);
    if r.is_finite() && r <= MAX_BYTES_PER_SEC {
        r
    } else {
        0.0
    }
}

impl NetMeter {
    pub fn new() -> NetMeter {
        NetMeter::default()
    }

    /// Forget the previous counters (after sleep), so the next reading
    /// starts fresh instead of spreading hours of counting over one tick.
    pub fn reset(&mut self) {
        self.prev.clear();
        self.at = None;
        self.last = NetReading { connected: self.last.connected, ..NetReading::default() };
    }

    /// `rows` are the counted adapters (see `counted`); `now` is monotonic
    /// seconds. Rates are bytes per second summed over adapters seen in both
    /// readings. A new adapter starts fresh; a removed one simply drops out;
    /// a counter that went back (reset, wrap) counts as 0 for that interval.
    pub fn update(&mut self, rows: &[NetIf], now: f64) -> NetReading {
        let connected = rows.iter().any(|r| r.up);
        let secs = match self.at {
            Some(t) if now.is_finite() && now >= t => now - t,
            _ => -1.0,
        };
        if (0.0..MIN_INTERVAL_SECS).contains(&secs) {
            // Too soon: keep the last rates, keep the baseline.
            self.last.connected = connected;
            return self.last;
        }
        let fresh = secs < 0.0 || secs > MAX_GAP_SECS as f64;
        let (mut down, mut up) = (0.0, 0.0);
        if !fresh {
            for r in rows {
                if let Some(&(pi, po)) = self.prev.get(&r.id) {
                    down += rate(pi, r.rx, secs);
                    up += rate(po, r.tx, secs);
                }
            }
        }
        self.prev = rows.iter().map(|r| (r.id, (r.rx, r.tx))).collect();
        self.at = now.is_finite().then_some(now);
        self.last = NetReading { down_bps: down, up_bps: up, connected };
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nic(id: u64, rx: u64, tx: u64) -> NetIf {
        NetIf { id, hardware: true, loopback: false, up: true, rx, tx }
    }

    #[test]
    fn steady_rate() {
        let mut m = NetMeter::new();
        assert_eq!(m.update(&[nic(1, 1000, 500)], 0.0).down_bps, 0.0); // First reading.
        let r = m.update(&[nic(1, 4000, 1100)], 3.0);
        assert_eq!((r.down_bps, r.up_bps), (1000.0, 200.0));
        assert!(r.connected);
    }

    #[test]
    fn adapter_disappears_then_reappears_with_reset_counters() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, 10_000, 10_000), nic(2, 5_000_000, 5_000_000)], 0.0);
        // Wi-Fi (2) switched off: only the cable counts, no negative or spike.
        let r = m.update(&[nic(1, 13_000, 10_300)], 3.0);
        assert_eq!((r.down_bps, r.up_bps), (1000.0, 100.0));
        // Wi-Fi back with counters reset to small numbers: starts fresh.
        let r = m.update(&[nic(1, 16_000, 10_600), nic(2, 300, 300)], 6.0);
        assert_eq!((r.down_bps, r.up_bps), (1000.0, 100.0));
        let r = m.update(&[nic(1, 19_000, 10_900), nic(2, 3_300, 600)], 9.0);
        assert_eq!((r.down_bps, r.up_bps), (2000.0, 200.0));
    }

    #[test]
    fn same_id_with_counter_reset_counts_zero() {
        let mut m = NetMeter::new();
        m.update(&[nic(7, 9_000_000, 9_000_000)], 0.0);
        let r = m.update(&[nic(7, 100, 50)], 3.0);
        assert_eq!((r.down_bps, r.up_bps), (0.0, 0.0));
        let r = m.update(&[nic(7, 3_100, 350)], 6.0);
        assert_eq!((r.down_bps, r.up_bps), (1000.0, 100.0));
    }

    #[test]
    fn wrap_counts_zero_not_huge() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, u64::MAX - 10, u64::MAX - 10)], 0.0);
        let r = m.update(&[nic(1, 20, 20)], 3.0);
        assert_eq!((r.down_bps, r.up_bps), (0.0, 0.0));
    }

    #[test]
    fn two_adapters_swap_order() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, 1_000, 0), nic(2, 1_000_000, 0)], 0.0);
        // Listed the other way round: matched by id, not by position.
        let r = m.update(&[nic(2, 1_003_000, 0), nic(1, 4_000, 0)], 3.0);
        assert_eq!(r.down_bps, 2000.0);
    }

    #[test]
    fn no_adapters_is_no_network() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, 0, 0)], 0.0);
        let r = m.update(&[], 3.0);
        assert_eq!(r, NetReading { down_bps: 0.0, up_bps: 0.0, connected: false });
    }

    #[test]
    fn too_soon_keeps_last_rate_and_baseline() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, 0, 0)], 0.0);
        assert_eq!(m.update(&[nic(1, 3000, 0)], 3.0).down_bps, 1000.0);
        // 1 ms later with 5 KB more: not 5 MB/s.
        assert_eq!(m.update(&[nic(1, 8000, 0)], 3.001).down_bps, 1000.0);
        // Baseline still at 3.0 s.
        assert_eq!(m.update(&[nic(1, 9000, 0)], 6.0).down_bps, 2000.0);
    }

    #[test]
    fn long_gap_or_time_going_back_starts_fresh() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, 0, 0)], 0.0);
        // Slept for an hour with counters that kept counting: no spike.
        let r = m.update(&[nic(1, 50_000_000_000, 0)], 3600.0);
        assert_eq!(r.down_bps, 0.0);
        assert_eq!(m.update(&[nic(1, 50_000_003_000, 0)], 3603.0).down_bps, 1000.0);
        // Time going back never divides by a negative.
        assert_eq!(m.update(&[nic(1, 50_000_009_000, 0)], 10.0).down_bps, 0.0);
        assert_eq!(m.update(&[nic(1, 50_000_012_000, 0)], f64::NAN).down_bps, 0.0);
    }

    #[test]
    fn reset_after_sleep() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, 0, 0)], 0.0);
        m.update(&[nic(1, 3000, 0)], 3.0);
        m.reset();
        let r = m.update(&[nic(1, 900_000_000, 0)], 6.0);
        assert_eq!(r.down_bps, 0.0);
        assert!(r.connected);
    }

    #[test]
    fn absurd_rate_is_a_glitch() {
        let mut m = NetMeter::new();
        m.update(&[nic(1, 0, 0), nic(2, 0, 0)], 0.0);
        let r = m.update(&[nic(1, 3_000_000_000_000, 0), nic(2, 3000, 0)], 3.0);
        assert_eq!(r.down_bps, 1000.0);
    }

    #[test]
    fn which_adapters_count() {
        let hw = nic(1, 0, 0);
        let filter = NetIf { id: 2, hardware: false, ..hw };
        let lo = NetIf { id: 3, loopback: true, hardware: false, ..hw };
        let down = NetIf { id: 4, up: false, ..hw };
        let ids = |v: Vec<NetIf>| v.iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids(counted(&[hw, filter, lo, down])), vec![1]);
        // Cable out and Wi-Fi off: nothing counts, even with a VPN layer up.
        assert!(counted(&[down, filter, lo]).is_empty());
        // A virtual machine with no hardware adapter: count what's up.
        assert_eq!(ids(counted(&[filter, lo])), vec![2]);
        assert!(counted(&[]).is_empty());
    }
}
