//! Turning raw OS counters into rates and percentages, safely.

/// Rate per second between two readings of a monotonically increasing
/// counter. A counter that went backwards (wrap, adapter reset, reboot) gives
/// 0 instead of a huge or negative spike.
pub fn per_second(prev: u64, now: u64, secs: f64) -> f64 {
    if secs <= 0.0 || now < prev {
        return 0.0;
    }
    (now - prev) as f64 / secs
}

/// CPU busy percent from (idle, total) time deltas, clamped to 0..=100.
pub fn cpu_percent(idle_prev: u64, total_prev: u64, idle_now: u64, total_now: u64) -> f64 {
    if total_now <= total_prev || idle_now < idle_prev {
        return 0.0;
    }
    let total = (total_now - total_prev) as f64;
    let idle = (idle_now - idle_prev) as f64;
    ((total - idle) * 100.0 / total).clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_rate() {
        assert_eq!(per_second(1000, 4000, 3.0), 1000.0);
    }

    #[test]
    fn wrap_or_reset_gives_zero() {
        assert_eq!(per_second(u64::MAX - 5, 10, 3.0), 0.0);
        assert_eq!(per_second(5000, 10, 3.0), 0.0);
    }

    #[test]
    fn zero_time() {
        assert_eq!(per_second(0, 100, 0.0), 0.0);
    }

    #[test]
    fn cpu() {
        assert_eq!(cpu_percent(0, 0, 75, 100), 25.0);
        assert_eq!(cpu_percent(10, 100, 10, 100), 0.0);
        assert_eq!(cpu_percent(50, 100, 40, 200), 0.0);
        assert!((cpu_percent(0, 0, 0, 100) - 100.0).abs() < 1e-9);
    }
}
