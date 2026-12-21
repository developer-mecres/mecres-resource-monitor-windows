//! Number formatting shared by every screen.

const KB: f64 = 1024.0;

/// "6.3 GB", "846 MB", "12 KB". Binary units, like Task Manager.
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= KB * KB * KB * KB {
        format!("{:.1} TB", n / (KB * KB * KB * KB))
    } else if n >= KB * KB * KB {
        format!("{:.1} GB", n / (KB * KB * KB))
    } else if n >= KB * KB {
        format!("{:.0} MB", n / (KB * KB))
    } else if n >= KB {
        format!("{:.0} KB", n / KB)
    } else {
        format!("{:.0} B", n)
    }
}

/// Network speed in megabits per second, as people quote line speeds.
pub fn mbps(bytes_per_sec: f64) -> String {
    let v = (bytes_per_sec.max(0.0) * 8.0) / 1_000_000.0;
    if v >= 100.0 {
        format!("{:.0} Mbps", v)
    } else {
        format!("{:.1} Mbps", v)
    }
}

/// The line under the download speed: the upload speed, or, with no
/// adapter connected (cable out, Wi-Fi off), that there is no network.
pub fn net_detail(connected: bool, up_bps: f64) -> String {
    if connected {
        format!("down  \u{b7}  \u{2191} {} up", mbps(up_bps))
    } else {
        "No network connection".into()
    }
}

pub fn percent(v: f64) -> String {
    format!("{:.0}%", v.clamp(0.0, 100.0))
}

/// "54 °C", whole degrees.
pub fn celsius(c: f64) -> String {
    format!("{:.0} \u{b0}C", c.clamp(-99.0, 999.0))
}

/// "30 seconds", "1 minute", "5 minutes".
pub fn window(secs: u32) -> String {
    match secs {
        s if s < 60 => format!("{} seconds", s),
        60 => "1 minute".to_string(),
        s => format!("{} minutes", s / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_detail_line() {
        assert_eq!(net_detail(true, 125_000.0), "down  \u{b7}  \u{2191} 1.0 Mbps up");
        assert_eq!(net_detail(false, 0.0), "No network connection");
    }

    #[test]
    fn byte_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(2048), "2 KB");
        assert_eq!(bytes(846 * 1024 * 1024), "846 MB");
        assert_eq!(bytes(6_764_573_696), "6.3 GB");
    }

    #[test]
    fn speeds() {
        assert_eq!(mbps(0.0), "0.0 Mbps");
        assert_eq!(mbps(-5.0), "0.0 Mbps");
        assert_eq!(mbps(762_500.0), "6.1 Mbps");
        assert_eq!(mbps(25_000_000.0), "200 Mbps");
    }

    #[test]
    fn windows_text() {
        assert_eq!(window(30), "30 seconds");
        assert_eq!(window(60), "1 minute");
        assert_eq!(window(300), "5 minutes");
    }

    #[test]
    fn percent_clamped() {
        assert_eq!(percent(140.0), "100%");
        assert_eq!(percent(-1.0), "0%");
    }
}
