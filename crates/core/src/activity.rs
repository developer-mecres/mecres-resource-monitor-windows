//! The Activity log: one JSON object per line, appended as alerts fire.
//! Reading skips broken lines so one bad write never hides the rest.

use serde::{Deserialize, Serialize};

use crate::alerts::{Alert, AlertKind};

pub const MAX_ENTRIES: usize = 2000;
pub const MAX_AGE_SECS: u64 = 90 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub kind: AlertKind,
    pub at: u64,
    pub title: String,
    pub details: Vec<(String, String)>,
}

impl Entry {
    pub fn from_alert(id: u64, a: &Alert) -> Entry {
        Entry { id, kind: a.kind, at: a.at, title: a.title.clone(), details: a.details.clone() }
    }

    pub fn to_line(&self) -> String {
        // serde_json never emits raw newlines inside strings, so one entry is
        // always exactly one line.
        let mut s = serde_json::to_string(self).unwrap_or_default();
        s.push('\n');
        s
    }
}

/// Parse the whole log, newest first, skipping lines that don't parse.
pub fn parse(text: &str) -> Vec<Entry> {
    let mut v: Vec<Entry> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    v.sort_by(|a, b| b.at.cmp(&a.at).then(b.id.cmp(&a.id)));
    v
}

/// Entries dated further ahead than this are from a clock that was wrong.
pub const MAX_FUTURE_SECS: u64 = 24 * 3600;
/// A storage-full alert for the same drive inside this window is not shown
/// again, so a drive that stays full doesn't alert at every sign-in.
pub const STORAGE_REPEAT_SECS: u64 = 24 * 3600;

/// Apply retention: at most MAX_ENTRIES, none older than MAX_AGE_SECS, and
/// none dated more than a day ahead (they would sit at the top forever).
/// Input and output are newest first.
pub fn trim(mut entries: Vec<Entry>, now: u64) -> Vec<Entry> {
    let oldest = now.saturating_sub(MAX_AGE_SECS);
    let newest = now.saturating_add(MAX_FUTURE_SECS);
    entries.retain(|e| e.at >= oldest && e.at <= newest);
    entries.truncate(MAX_ENTRIES);
    entries
}

/// Serialize newest-first entries back to a file body (oldest line first).
pub fn serialize(entries: &[Entry]) -> String {
    entries.iter().rev().map(|e| e.to_line()).collect()
}

/// Filter for the Activity screen: "all", "storage", "memory" or "cpu".
pub fn filter<'a>(entries: &'a [Entry], f: &str) -> Vec<&'a Entry> {
    entries.iter().filter(|e| f == "all" || e.kind.filter() == f).collect()
}

/// True when this alert repeats a storage-full alert for the same drive
/// from the last day. Other kinds already have their own cool-down.
pub fn is_repeat(entries: &[Entry], a: &Alert) -> bool {
    if a.kind != AlertKind::Storage {
        return false;
    }
    let drive = |d: &[(String, String)]| d.iter().find(|(k, _)| k == "Drive").map(|(_, v)| v.clone());
    let Some(this) = drive(&a.details) else { return false };
    let from = a.at.saturating_sub(STORAGE_REPEAT_SECS);
    entries
        .iter()
        .any(|e| e.kind == AlertKind::Storage && e.at >= from && e.at <= a.at && drive(&e.details).as_deref() == Some(this.as_str()))
}

pub fn next_id(entries: &[Entry]) -> u64 {
    entries.iter().map(|e| e.id).max().map_or(1, |m| m + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: u64, kind: AlertKind, at: u64) -> Entry {
        Entry { id, kind, at, title: format!("t{id}"), details: vec![("k".into(), "v\nwith newline".into())] }
    }

    #[test]
    fn newest_first_and_broken_lines_skipped() {
        let body = format!(
            "{}{{broken\n{}\n{}",
            e(1, AlertKind::Memory, 10).to_line(),
            "not json at all",
            e(2, AlertKind::Cpu, 20).to_line()
        );
        let v = parse(&body);
        assert_eq!(v.iter().map(|x| x.id).collect::<Vec<_>>(), vec![2, 1]);
    }

    #[test]
    fn one_entry_one_line() {
        assert_eq!(e(1, AlertKind::Memory, 1).to_line().matches('\n').count(), 1);
    }

    #[test]
    fn future_entries_dropped() {
        let now = 1_000_000;
        let v = vec![e(2, AlertKind::Cpu, now + MAX_FUTURE_SECS + 1), e(1, AlertKind::Cpu, now - 5)];
        let t = trim(v, now);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].id, 1);
        let far = vec![e(3, AlertKind::Cpu, u64::MAX)];
        assert!(trim(far, now).is_empty());
    }

    #[test]
    fn storage_repeat_within_a_day() {
        let full = |at: u64, drive: &str| Alert {
            kind: AlertKind::Storage,
            at,
            title: "x".into(),
            details: vec![("Drive".into(), drive.into())],
        };
        let log = vec![Entry::from_alert(1, &full(1000, "C:"))];
        assert!(is_repeat(&log, &full(5000, "C:")));
        assert!(!is_repeat(&log, &full(5000, "D:")));
        assert!(!is_repeat(&log, &full(1000 + STORAGE_REPEAT_SECS + 1, "C:")));
        let cpu = Alert { kind: AlertKind::Cpu, ..full(5000, "C:") };
        assert!(!is_repeat(&log, &cpu));
    }

    #[test]
    fn retention() {
        let now = MAX_AGE_SECS + 1000;
        let mut v: Vec<Entry> = (0..2100).map(|i| e(i, AlertKind::Cpu, now - i)).collect();
        v.push(e(9999, AlertKind::Cpu, 10)); // older than 90 days
        v.sort_by_key(|e| std::cmp::Reverse(e.at));
        let t = trim(v, now);
        assert_eq!(t.len(), MAX_ENTRIES);
        assert!(t.iter().all(|x| x.id != 9999));
    }

    #[test]
    fn filters_have_no_network() {
        let v = vec![e(1, AlertKind::StorageSpike, 1), e(2, AlertKind::MemorySpike, 2), e(3, AlertKind::Cpu, 3)];
        assert_eq!(filter(&v, "storage").len(), 1);
        assert_eq!(filter(&v, "memory").len(), 1);
        assert_eq!(filter(&v, "cpu").len(), 1);
        assert_eq!(filter(&v, "all").len(), 3);
        assert_eq!(filter(&v, "network").len(), 0);
    }

    #[test]
    fn serialize_round_trip() {
        let v = vec![e(2, AlertKind::Cpu, 20), e(1, AlertKind::Memory, 10)];
        assert_eq!(parse(&serialize(&v)), v);
        assert_eq!(next_id(&v), 3);
        assert_eq!(next_id(&[]), 1);
    }
}
