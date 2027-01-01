//! Number formatting shared by every screen.
//!
//! Each function writes in the language in use (`i18n`). The `en` module
//! writes the same text in English: the Activity log stores its text in
//! English, and `logtext` translates it when it is shown, so a log written
//! in one language reads right after the language changes.

use crate::i18n::{self, Catalog};

const KB: f64 = 1024.0;

/// "6.3 GB", "846 MB", "12 KB". Binary units, like Task Manager.
pub fn bytes(n: u64) -> String {
    bytes_in(i18n::catalog(), n)
}

/// Network speed in megabits per second, as people quote line speeds.
pub fn mbps(bytes_per_sec: f64) -> String {
    mbps_in(i18n::catalog(), bytes_per_sec)
}

/// The line under the download speed: the upload speed, or, with no
/// adapter connected (cable out, Wi-Fi off), that there is no network.
pub fn net_detail(connected: bool, up_bps: f64) -> String {
    if connected {
        i18n::trf("down  \u{b7}  \u{2191} {0} up", &[&mbps(up_bps)])
    } else {
        i18n::tr("No network connection").into()
    }
}

pub fn percent(v: f64) -> String {
    percent_in(i18n::catalog(), v)
}

/// "54 °C", whole degrees.
pub fn celsius(c: f64) -> String {
    i18n::trf("{0} \u{b0}C", &[&format!("{:.0}", c.clamp(-99.0, 999.0))])
}

/// "30 seconds", "1 minute", "5 minutes".
pub fn window(secs: u32) -> String {
    window_in(i18n::catalog(), secs)
}

/// Month abbreviations, for dates the app writes itself. Each has a
/// context, so translators know "May" is the month.
const MONTHS: [&str; 12] = [
    i18n::n_("month\u{4}Jan"),
    i18n::n_("month\u{4}Feb"),
    i18n::n_("month\u{4}Mar"),
    i18n::n_("month\u{4}Apr"),
    i18n::n_("month\u{4}May"),
    i18n::n_("month\u{4}Jun"),
    i18n::n_("month\u{4}Jul"),
    i18n::n_("month\u{4}Aug"),
    i18n::n_("month\u{4}Sep"),
    i18n::n_("month\u{4}Oct"),
    i18n::n_("month\u{4}Nov"),
    i18n::n_("month\u{4}Dec"),
];

/// "Dec" for 12; "" outside 1 to 12.
pub fn month(m: usize) -> &'static str {
    m.checked_sub(1).and_then(|i| MONTHS.get(i)).map_or("", |k| i18n::tr(k))
}

/// "29 Dec": the day as given (the caller pads it or not), then the month.
pub fn day_month(day: &str, m: usize) -> String {
    i18n::trf("date\u{4}{0} {1}", &[&day, &month(m)])
}

/// "29 Dec 2026".
pub fn day_month_year(day: &str, m: usize, year: &str) -> String {
    i18n::trf("date\u{4}{0} {1} {2}", &[&day, &month(m), &year])
}

/// The same texts, always in English, for the Activity log.
pub mod en {
    use super::*;

    pub fn bytes(n: u64) -> String {
        bytes_in(&Catalog::english(), n)
    }
    pub fn percent(v: f64) -> String {
        percent_in(&Catalog::english(), v)
    }
    pub fn window(secs: u32) -> String {
        window_in(&Catalog::english(), secs)
    }
}

pub(crate) fn bytes_in(c: &Catalog, n: u64) -> String {
    let n = n as f64;
    if n >= KB * KB * KB * KB {
        c.trf("{0} TB", &[&c.num(n / (KB * KB * KB * KB), 1)])
    } else if n >= KB * KB * KB {
        c.trf("{0} GB", &[&c.num(n / (KB * KB * KB), 1)])
    } else if n >= KB * KB {
        c.trf("{0} MB", &[&c.num(n / (KB * KB), 0)])
    } else if n >= KB {
        c.trf("{0} KB", &[&c.num(n / KB, 0)])
    } else {
        c.trf("{0} B", &[&c.num(n, 0)])
    }
}

fn mbps_in(c: &Catalog, bytes_per_sec: f64) -> String {
    let v = (bytes_per_sec.max(0.0) * 8.0) / 1_000_000.0;
    c.trf("{0} Mbps", &[&c.num(v, if v >= 100.0 { 0 } else { 1 })])
}

pub(crate) fn percent_in(c: &Catalog, v: f64) -> String {
    c.trf("{0}%", &[&format!("{:.0}", v.clamp(0.0, 100.0))])
}

pub(crate) fn window_in(c: &Catalog, secs: u32) -> String {
    match secs {
        s if s < 60 => c.trn("{0} second", "{0} seconds", s as u64, &[]),
        s => c.trn("{0} minute", "{0} minutes", (s / 60) as u64, &[]),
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
        assert_eq!(en::bytes(6_764_573_696), "6.3 GB");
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
        assert_eq!(en::window(300), "5 minutes");
    }

    #[test]
    fn percent_clamped() {
        assert_eq!(percent(140.0), "100%");
        assert_eq!(percent(-1.0), "0%");
    }

    #[test]
    fn german_writes_its_own_numbers() {
        let de = crate::i18n::LANGUAGES.iter().find(|l| l.tag == "de").unwrap();
        let c = Catalog::parse(de, r#"{"{0} GB":"{0} GB","{0} minutes":{"one":"{0} Minute","other":"{0} Minuten"}}"#).unwrap();
        assert_eq!(bytes_in(&c, 6_764_573_696), "6,3 GB");
        assert_eq!(window_in(&c, 300), "5 Minuten");
        assert_eq!(bytes_in(&Catalog::english(), 6_764_573_696), "6.3 GB");
    }
}
