//! Version numbers (YYYY.MM.DD with an optional same-day build counter) and
//! the choice of which GitHub release to install.

use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    /// Same-day build counter; 0 when absent.
    pub build: u16,
}

impl Version {
    /// Accepts "2026.12.19", "2026.12.19.3", "v2026.12.19" and a trailing
    /// "-beta" style suffix, which is ignored here (GitHub's pre-release flag
    /// decides the channel).
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches(['v', 'V']);
        let core = s.split(['-', '+']).next()?;
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() < 3 || parts.len() > 4 {
            return None;
        }
        let year: u16 = parts[0].parse().ok()?;
        let month: u8 = parts[1].parse().ok()?;
        let day: u8 = parts[2].parse().ok()?;
        let build: u16 = if parts.len() == 4 { parts[3].parse().ok()? } else { 0 };
        if !(2000..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        Some(Version { year, month, day, build })
    }

    /// Shown to users: "2026.12.19".
    pub fn display(&self) -> String {
        format!("{}.{:02}.{:02}", self.year, self.month, self.day)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:02}.{:02}.{}", self.year, self.month, self.day, self.build)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
    pub draft: bool,
}

/// Pick the release to update to, or None when already up to date.
/// Beta users get pre-releases too; everyone else gets full releases only.
pub fn choose_update(current: Version, releases: &[Release], beta: bool) -> Option<&Release> {
    releases
        .iter()
        .filter(|r| !r.draft && (beta || !r.prerelease))
        .filter_map(|r| Version::parse(&r.tag).map(|v| (v, r)))
        .filter(|(v, _)| v.cmp(&current) == Ordering::Greater)
        .max_by_key(|(v, _)| *v)
        .map(|(_, r)| r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, pre: bool) -> Release {
        Release { tag: tag.into(), prerelease: pre, draft: false }
    }

    #[test]
    fn parse_forms() {
        assert_eq!(Version::parse("2026.12.19"), Some(Version { year: 2026, month: 12, day: 19, build: 0 }));
        assert_eq!(Version::parse("v2026.12.19.3").unwrap().build, 3);
        assert_eq!(Version::parse("2026.12.21-beta").unwrap().day, 21);
        assert_eq!(Version::parse("2026.13.01"), None);
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("abc"), None);
    }

    #[test]
    fn same_day_builds_ordered() {
        assert!(Version::parse("2026.12.19.2") > Version::parse("2026.12.19.1"));
        assert!(Version::parse("2026.12.20") > Version::parse("2026.12.19.9"));
    }

    #[test]
    fn display_format() {
        assert_eq!(Version::parse("2026.1.5").unwrap().display(), "2026.01.05");
    }

    #[test]
    fn stable_ignores_prerelease() {
        let cur = Version::parse("2026.12.19").unwrap();
        let rs = vec![rel("2026.12.21", true), rel("2026.12.20", false)];
        assert_eq!(choose_update(cur, &rs, false).unwrap().tag, "2026.12.20");
    }

    #[test]
    fn beta_gets_prerelease() {
        let cur = Version::parse("2026.12.19").unwrap();
        let rs = vec![rel("2026.12.21", true), rel("2026.12.20", false)];
        assert_eq!(choose_update(cur, &rs, true).unwrap().tag, "2026.12.21");
    }

    #[test]
    fn up_to_date() {
        let cur = Version::parse("2026.12.21").unwrap();
        let rs = vec![rel("2026.12.21", false), rel("2026.12.20", false)];
        assert!(choose_update(cur, &rs, false).is_none());
    }

    #[test]
    fn leaving_beta_waits_for_newer_release() {
        let cur = Version::parse("2026.12.21").unwrap(); // on a beta
        let rs = vec![rel("2026.12.21", true), rel("2026.12.20", false)];
        assert!(choose_update(cur, &rs, false).is_none());
        let rs2 = vec![rel("2026.12.22", false)];
        assert_eq!(choose_update(cur, &rs2, false).unwrap().tag, "2026.12.22");
    }

    #[test]
    fn drafts_and_bad_tags_skipped() {
        let cur = Version::parse("2026.12.19").unwrap();
        let rs = vec![
            Release { tag: "2026.12.30".into(), prerelease: false, draft: true },
            rel("latest", false),
        ];
        assert!(choose_update(cur, &rs, true).is_none());
    }
}
