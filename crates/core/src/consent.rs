//! Decide whether to ask for data-sharing consent on first launch.
//!
//! The owner's rule: ask once in the EU and UK; elsewhere sharing starts on.
//! Detection uses only the OS region setting and the time zone. No network
//! call, so no IP lookup. If either one points to the EU or the UK, ask.

/// ISO 3166-1 alpha-2 codes of the 27 EU member states plus the UK.
pub const EU_UK_REGIONS: [&str; 28] = [
    "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV",
    "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE", "GB",
];

/// IANA time zones whose territory is in the EU or the UK.
pub const EU_UK_TIME_ZONES: [&str; 40] = [
    "Europe/Vienna", "Europe/Brussels", "Europe/Sofia", "Europe/Zagreb", "Asia/Nicosia",
    "Asia/Famagusta", "Europe/Nicosia", "Europe/Prague", "Europe/Copenhagen", "Europe/Tallinn",
    "Europe/Helsinki", "Europe/Mariehamn", "Europe/Paris", "Europe/Berlin", "Europe/Busingen",
    "Europe/Athens", "Europe/Budapest", "Europe/Dublin", "Europe/Rome", "Europe/Riga",
    "Europe/Vilnius", "Europe/Luxembourg", "Europe/Malta", "Europe/Amsterdam", "Europe/Warsaw",
    "Europe/Lisbon", "Atlantic/Madeira", "Atlantic/Azores", "Europe/Bucharest", "Europe/Bratislava",
    "Europe/Ljubljana", "Europe/Madrid", "Africa/Ceuta", "Atlantic/Canary", "Europe/Stockholm",
    "Europe/London", "Europe/Belfast", "GB", "GB-Eire", "Eire",
];

/// Windows reports time zones by its own names, not IANA ones.
pub const EU_UK_WINDOWS_ZONES: [&str; 6] = [
    "GMT Standard Time",
    "W. Europe Standard Time",
    "Central Europe Standard Time",
    "Romance Standard Time",
    "Central European Standard Time",
    "GTB Standard Time",
];

/// Extra Windows zones that are only partly in the EU; counted as EU because
/// asking when unsure is the safer side.
pub const EU_UK_WINDOWS_ZONES_EXTRA: [&str; 2] = ["E. Europe Standard Time", "FLE Standard Time"];

pub fn region_is_eu_uk(region: &str) -> bool {
    let r = region.trim().to_ascii_uppercase();
    // "UK" is not ISO but some systems return it.
    r == "UK" || EU_UK_REGIONS.contains(&r.as_str())
}

pub fn time_zone_is_eu_uk(tz: &str) -> bool {
    let t = tz.trim();
    EU_UK_TIME_ZONES.iter().any(|z| z.eq_ignore_ascii_case(t))
        || EU_UK_WINDOWS_ZONES.iter().any(|z| z.eq_ignore_ascii_case(t))
        || EU_UK_WINDOWS_ZONES_EXTRA.iter().any(|z| z.eq_ignore_ascii_case(t))
}

/// True when the first-launch question must be shown.
pub fn needs_consent(region: Option<&str>, time_zone: Option<&str>) -> bool {
    region.is_some_and(region_is_eu_uk) || time_zone.is_some_and(time_zone_is_eu_uk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn india_not_asked() {
        assert!(!needs_consent(Some("IN"), Some("Asia/Kolkata")));
        assert!(!needs_consent(Some("IN"), Some("India Standard Time")));
    }

    #[test]
    fn eu_region_asked() {
        assert!(needs_consent(Some("DE"), Some("Europe/Berlin")));
        assert!(needs_consent(Some("fr"), Some("Asia/Kolkata")));
    }

    #[test]
    fn uk_time_zone_alone_is_enough() {
        assert!(needs_consent(Some("US"), Some("Europe/London")));
        assert!(needs_consent(Some("US"), Some("GMT Standard Time")));
        assert!(needs_consent(Some("UK"), None));
    }

    #[test]
    fn every_eu_uk_region_asked() {
        for r in EU_UK_REGIONS {
            assert!(needs_consent(Some(r), None), "{r}");
        }
    }

    #[test]
    fn non_eu_europe_not_asked() {
        assert!(!needs_consent(Some("CH"), Some("Europe/Zurich")));
        assert!(!needs_consent(Some("NO"), Some("Europe/Oslo")));
        assert!(!needs_consent(Some("US"), Some("America/New_York")));
    }

    #[test]
    fn unknown_both_not_asked() {
        assert!(!needs_consent(None, None));
        assert!(!needs_consent(Some(""), Some("")));
    }
}
