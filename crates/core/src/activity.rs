//! The Activity log: one JSON object per line, appended as alerts fire.
//! Reading skips broken lines so one bad write never hides the rest.

use serde::{Deserialize, Serialize};

use crate::alerts::{Alert, AlertKind};
use crate::i18n::{tr, trf};
use crate::logtext::{self, t};

pub const MAX_ENTRIES: usize = 2000;
pub const MAX_AGE_SECS: u64 = 90 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub kind: AlertKind,
    pub at: u64,
    pub title: String,
    pub details: Vec<(String, String)>,
    /// The drive ("C:") of a storage alert. Lines written before 21 Dec
    /// don't have it; `drive_of` then reads it from the details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<String>,
}

impl Entry {
    pub fn from_alert(id: u64, a: &Alert) -> Entry {
        Entry { id, kind: a.kind, at: a.at, title: a.title.clone(), details: a.details.clone(), drive: a.drive.clone() }
    }

    fn detail(&self, key: &str) -> Option<&str> {
        self.details.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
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

/// The drive of a storage alert, as "C:". Older lines have no `drive`, so
/// it's read from the "Drive" detail ("Local Disk (C:)", "Google Drive
/// (G:), 12 GB free" or plain "C:").
pub fn drive_of(e: &Entry) -> Option<String> {
    if e.kind.filter() != "storage" {
        return None;
    }
    if let Some(d) = &e.drive {
        return (!d.is_empty()).then(|| d.to_ascii_uppercase());
    }
    let v = e.detail("Drive")?;
    let b = v.as_bytes();
    // "(X:)" anywhere, else "X:" at the start.
    for i in 0..b.len().saturating_sub(3) {
        if b[i] == b'(' && b[i + 1].is_ascii_alphabetic() && b[i + 2] == b':' && b[i + 3] == b')' {
            return Some(format!("{}:", (b[i + 1] as char).to_ascii_uppercase()));
        }
    }
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || !b[2].is_ascii_alphanumeric()) {
        return Some(format!("{}:", (b[0] as char).to_ascii_uppercase()));
    }
    None
}

/// The Activity list with the kind filter and, for Storage, the drive
/// picked in the second drop-down (None = all drives).
pub fn filter_drive<'a>(entries: &'a [Entry], f: &str, drive: Option<&str>) -> Vec<&'a Entry> {
    let mut v = filter(entries, f);
    if let (true, Some(d)) = (f == "storage", drive) {
        v.retain(|e| drive_of(e).is_some_and(|x| x.eq_ignore_ascii_case(d)));
    }
    v
}

/// The drives the Storage drop-down offers after "All drives": every drive
/// on the PC now, plus any older alert's drive that's gone since. Sorted.
pub fn drive_choices(volumes: &[String], entries: &[Entry]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |d: String| {
        let d = d.to_ascii_uppercase();
        if !d.is_empty() && !out.contains(&d) {
            out.push(d);
        }
    };
    for v in volumes {
        add(v.clone());
    }
    for e in entries {
        if let Some(d) = drive_of(e) {
            add(d);
        }
    }
    out.sort();
    out
}

/// The drive drop-down shows only for Storage, and only with two or more drives.
pub fn shows_drive_picker(f: &str, choices: usize) -> bool {
    f == "storage" && choices > 1
}

/// The title without the amount, which the list shows in a column of its
/// own: "Windows page file grew by 9.8 GB in 5 minutes" is "Windows page
/// file grew" there. In the language in use. A title that isn't ours is
/// shown whole.
pub fn short_title(e: &Entry) -> String {
    let s = e.title.as_str();
    let short = match e.kind {
        AlertKind::StorageSpike => logtext::parse(t::GREW_TITLE, s).map(|a| trf("{0} grew", &[&logtext::value(a[0])])),
        AlertKind::MemorySpike => logtext::parse(t::MEM_SPIKE_TITLE, s).map(|_| tr("Free RAM fell").to_string()),
        AlertKind::Memory => logtext::parse(t::MEM_TITLE, s).map(|a| trf("Memory over your {0}% limit", &[&a[1]])),
        AlertKind::Storage => logtext::parse(t::DISK_TITLE, s).map(|a| trf("{0} is nearly full", &[&a[0]])),
        AlertKind::Cpu => logtext::parse(t::CPU_TITLE, s).map(|a| trf("CPU above {0}%", &[&a[0]])),
        AlertKind::CpuSpike => logtext::parse(t::CPU_SPIKE_TITLE, s).map(|_| tr("CPU jumped by 50 points").to_string()),
    };
    short.unwrap_or_else(|| legacy_short_title(e))
}

/// The same for a title made by an older version, in English.
fn legacy_short_title(e: &Entry) -> String {
    let t = e.title.as_str();
    let cut = |at: &str| t.find(at).map(|i| t[..i].to_string());
    match e.kind {
        AlertKind::StorageSpike => t.rfind(" grew by ").map(|i| format!("{} grew", &t[..i])),
        AlertKind::MemorySpike => cut(" by "),
        AlertKind::Memory => t.find("over your").map(|i| format!("Memory {}", &t[i..])),
        AlertKind::Storage => t.rfind(" is ").filter(|_| t.ends_with(" full")).map(|i| format!("{} is nearly full", &t[..i])),
        AlertKind::Cpu => cut(" for "),
        AlertKind::CpuSpike => cut(" and stayed"),
    }
    .unwrap_or_else(|| t.to_string())
}

/// The line under an alert in the list: what or who was behind it, in the
/// language in use.
pub fn reason(e: &Entry) -> String {
    const KEYS: [&str; 8] = ["Because of", "Grew most", "Used most", "Uses most", "Written by", "Likely written by", "Folder", "Cause"];
    let rows = KEYS.iter().filter_map(|k| e.detail(k).map(|v| (*k, v))).filter(|(_, v)| !v.is_empty() && *v != t::UNKNOWN_APP);
    match (rows.into_iter().next(), e.kind) {
        (Some((k, v)), _) => logtext::value_of(k, v),
        (None, AlertKind::Storage) => e.detail("Free").map(|f| trf("{0} free", &[&logtext::value(f)])).unwrap_or_default(),
        (None, AlertKind::Memory | AlertKind::MemorySpike) => e
            .detail("Free RAM")
            .or(e.detail("Free RAM now"))
            .map(|f| trf("{0} of memory was free", &[&logtext::value(f)]))
            .unwrap_or_default(),
        (None, AlertKind::StorageSpike) => tr("Cause not found").into(),
        _ => String::new(),
    }
}

/// What a suggestion's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    OpenMemory,
    OpenCpu,
    OpenDisks,
    OpenNetwork,
    RestartAsAdmin,
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::OpenMemory => tr("Open the Memory screen"),
            Action::OpenCpu => tr("Open the CPU screen"),
            Action::OpenDisks => tr("Open the Disks screen"),
            Action::OpenNetwork => tr("Open the Network screen"),
            Action::RestartAsAdmin => tr("Restart as administrator"),
        }
    }
}

/// The advice under an alert's details on the Activity screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub text: String,
    /// At most two buttons.
    pub actions: Vec<Action>,
}

/// The owner's words (21 Dec), with the repository link filled in.
pub fn admin_text(repo: &str) -> String {
    trf(
        "If you want to see which folder grew, or which app caused it, run this app as administrator. This app never changes any setting on your computer. Its source code is public at {0} and is scanned with Semgrep before every release.",
        &[&repo],
    )
}

/// Whether a storage alert is missing the folder or the app behind it.
pub fn lacks_source(e: &Entry) -> bool {
    match e.kind {
        // A drive-full alert names neither.
        AlertKind::Storage => true,
        AlertKind::StorageSpike => {
            // The page file: both what grew and why are known.
            if e.detail("Because of").is_some() {
                return false;
            }
            let folder = e.detail("Grew most").is_some() || e.detail("Folder").is_some_and(|f| !f.is_empty() && !f.starts_with("Couldn't"));
            let app = e
                .details
                .iter()
                .any(|(k, v)| (k == "Written by" || k == "Likely written by") && !v.is_empty() && v != t::UNKNOWN_APP);
            !(folder && app)
        }
        _ => false,
    }
}

/// The suggestion for an alert. `elevated`: the app runs as administrator.
pub fn suggestion(e: &Entry, elevated: bool, repo: &str) -> Suggestion {
    suggestion_for(e.kind.filter(), e.kind == AlertKind::Storage, lacks_source(e), elevated, repo)
}

/// What the Network tab says where the others show an alert: there are no
/// network alerts, and how to see each app's part.
pub fn network_help(elevated: bool) -> Suggestion {
    let mut text = String::from(tr("There are no network alerts. The Network screen shows who uses the network now."));
    text.push_str("\r\n");
    let mut actions = vec![Action::OpenNetwork];
    if elevated {
        text.push_str(tr("Windows doesn't count every kind of traffic per app (some video calls and games, and very short connections). That part is under \"Everything else\"."));
    } else {
        text.push_str(tr("To see how much each app uses from now on, run this app as administrator: Windows lets only administrators measure that."));
        actions.push(Action::RestartAsAdmin);
    }
    Suggestion { text, actions }
}

/// The same, from the filter key ("storage", "memory", "cpu", or anything
/// else such as "network" from data this version can't have written).
pub fn suggestion_for(key: &str, drive_full: bool, lacks: bool, elevated: bool, repo: &str) -> Suggestion {
    let mut actions = Vec::new();
    let mut text = String::new();
    match key {
        "storage" => {
            if drive_full {
                text.push_str(tr("To find what fills the drive, open the Disks screen and click the drive: its folders are listed largest first."));
                actions.push(Action::OpenDisks);
            } else {
                text.push_str(tr("To see what is filling the drive now, open the Disks screen and click the drive."));
                actions.push(Action::OpenDisks);
            }
            if lacks && !elevated {
                text.push_str("\r\n\r\n");
                text.push_str(&admin_text(repo));
                actions.push(Action::RestartAsAdmin);
            }
        }
        "memory" => {
            text.push_str(tr("The Memory screen lists the apps using the most memory right now. Closing or restarting the biggest one frees its memory; save your work in it first."));
            actions.push(Action::OpenMemory);
        }
        "cpu" => {
            text.push_str(tr("The CPU screen lists the apps keeping the processor busy right now. If one stays high while you aren't using it, closing or restarting it usually helps."));
            actions.push(Action::OpenCpu);
        }
        _ => {
            text.push_str(tr("This app doesn't alert on network use, so there's nothing to do here."));
        }
    }
    Suggestion { text, actions }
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
        Entry { id, kind, at, title: format!("t{id}"), details: vec![("k".into(), "v\nwith newline".into())], drive: None }
    }

    fn storage(id: u64, drive: Option<&str>, detail: &str) -> Entry {
        Entry {
            id,
            kind: AlertKind::Storage,
            at: id,
            title: "full".into(),
            details: vec![("Drive".into(), detail.into())],
            drive: drive.map(String::from),
        }
    }

    const REPO: &str = "https://github.com/developer-mecres/mecres-resource-monitor-windows";

    #[test]
    fn drive_from_field_or_old_details() {
        assert_eq!(drive_of(&storage(1, Some("c:"), "")).as_deref(), Some("C:"));
        assert_eq!(drive_of(&storage(1, None, "Local Disk (C:)")).as_deref(), Some("C:"));
        assert_eq!(drive_of(&storage(1, None, "Google Drive (g:), 12 GB free")).as_deref(), Some("G:"));
        assert_eq!(drive_of(&storage(1, None, "D:")).as_deref(), Some("D:"));
        assert_eq!(drive_of(&storage(1, None, "D:, 3 GB free")).as_deref(), Some("D:"));
        assert_eq!(drive_of(&storage(1, None, "Backup")), None);
        assert_eq!(drive_of(&storage(1, None, "")), None);
        assert_eq!(drive_of(&storage(1, None, "(")), None);
        assert_eq!(drive_of(&storage(1, None, "Data2:")), None);
        // Not a storage alert: no drive.
        let mut m = storage(1, Some("C:"), "C:");
        m.kind = AlertKind::Memory;
        assert_eq!(drive_of(&m), None);
    }

    #[test]
    fn old_lines_without_drive_still_parse_and_new_lines_round_trip() {
        let old = r#"{"id":5,"kind":"storage","at":9,"title":"x","details":[["Drive","Data (E:)"]]}"#;
        let v = parse(old);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].drive, None);
        assert_eq!(drive_of(&v[0]).as_deref(), Some("E:"));
        let new = storage(2, Some("C:"), "Local Disk (C:)");
        assert!(new.to_line().contains("\"drive\":\"C:\""));
        assert_eq!(parse(&new.to_line()), vec![new]);
        // A non-storage entry writes no drive field at all.
        assert!(!e(1, AlertKind::Cpu, 1).to_line().contains("drive"));
        // Data from a network alert (a kind this version never wrote) is skipped.
        assert!(parse(r#"{"id":1,"kind":"network","at":1,"title":"x","details":[]}"#).is_empty());
    }

    #[test]
    fn storage_drive_filter() {
        let mut spike = storage(3, Some("D:"), "");
        spike.kind = AlertKind::StorageSpike;
        let v = vec![storage(1, Some("C:"), ""), storage(2, None, "Data (D:)"), spike, e(4, AlertKind::Cpu, 4)];
        assert_eq!(filter_drive(&v, "storage", None).len(), 3);
        assert_eq!(filter_drive(&v, "storage", Some("d:")).iter().map(|x| x.id).collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(filter_drive(&v, "storage", Some("Z:")).len(), 0);
        // The drive is ignored for other filters.
        assert_eq!(filter_drive(&v, "cpu", Some("C:")).len(), 1);
        assert_eq!(filter_drive(&v, "all", Some("C:")).len(), 4);
        let choices = drive_choices(&["c:".into(), "E:".into()], &v);
        assert_eq!(choices, vec!["C:", "D:", "E:"]);
        assert!(shows_drive_picker("storage", 2));
        assert!(!shows_drive_picker("storage", 1));
        assert!(!shows_drive_picker("all", 5));
        assert_eq!(drive_choices(&[], &[]), Vec::<String>::new());
    }

    #[test]
    fn the_network_tab_offers_admin_only_when_needed() {
        let s = network_help(false);
        assert!(s.text.contains("run this app as administrator"));
        assert_eq!(s.actions, [Action::OpenNetwork, Action::RestartAsAdmin]);
        let s = network_help(true);
        assert!(!s.text.contains("administrator") && s.text.contains("Everything else"));
        assert_eq!(s.actions, [Action::OpenNetwork]);
    }

    #[test]
    fn storage_suggestion_mentions_admin_only_when_needed() {
        let full = storage(1, Some("C:"), "");
        let s = suggestion(&full, false, REPO);
        assert!(s.text.contains("run this app as administrator"));
        assert!(s.text.contains(REPO));
        assert!(s.text.contains("Semgrep"));
        assert!(s.text.contains("never changes any setting"));
        assert_eq!(s.actions, vec![Action::OpenDisks, Action::RestartAsAdmin]);
        let s = suggestion(&full, true, REPO);
        assert!(!s.text.contains("administrator"));
        assert_eq!(s.actions, vec![Action::OpenDisks]);
        // A spike that named both the folder and the app needs no admin.
        let mut spike = storage(2, Some("C:"), "");
        spike.kind = AlertKind::StorageSpike;
        spike.details = vec![("Folder".into(), "C:\\Users\\a\\Downloads".into()), ("Written by".into(), "chrome.exe".into())];
        assert!(!lacks_source(&spike));
        assert!(!suggestion(&spike, false, REPO).text.contains("administrator"));
        spike.details[1] = ("Likely written by".into(), "Unknown app".into());
        assert!(lacks_source(&spike));
        spike.details = vec![("Folder".into(), "Couldn't name the folder".into()), ("Written by".into(), "x.exe".into())];
        assert!(lacks_source(&spike));
        assert!(suggestion(&spike, false, REPO).actions.contains(&Action::RestartAsAdmin));
    }

    #[test]
    fn the_list_has_short_titles() {
        let t = |kind, title: &str| short_title(&Entry { title: title.into(), ..e(1, kind, 1) });
        use AlertKind::*;
        assert_eq!(t(StorageSpike, "Windows page file grew by 9.8 GB in 5 minutes"), "Windows page file grew");
        assert_eq!(t(MemorySpike, "Free RAM fell by 3.4 GB in 1 minute"), "Free RAM fell");
        assert_eq!(t(Memory, "Memory use is 84%, over your 80% limit"), "Memory over your 80% limit");
        assert_eq!(t(Storage, "OS (C:) is 91% full"), "OS (C:) is nearly full");
        assert_eq!(t(Cpu, "CPU above 90% for 1 minute"), "CPU above 90%");
        assert_eq!(t(CpuSpike, "CPU jumped by 50 points and stayed up"), "CPU jumped by 50 points");
        assert_eq!(t(StorageSpike, "edited by hand"), "edited by hand");
    }

    #[test]
    fn the_list_says_who_was_behind_an_alert() {
        let with = |kind, rows: &[(&str, &str)]| {
            let details = rows.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            reason(&Entry { kind, details, ..e(1, kind, 1) })
        };
        use AlertKind::*;
        assert_eq!(with(StorageSpike, &[("Cause", "Windows page file"), ("Because of", "Likely a.exe")]), "Likely a.exe");
        assert_eq!(with(StorageSpike, &[("Folder", "C:\\x"), ("Written by", "Unknown app")]), "C:\\x");
        assert_eq!(with(StorageSpike, &[]), "Cause not found");
        assert_eq!(with(MemorySpike, &[("Grew most", "a.exe, +3.0 GB"), ("Free RAM now", "1.0 GB")]), "a.exe, +3.0 GB");
        assert_eq!(with(Memory, &[("Free RAM", "1.0 GB")]), "1.0 GB of memory was free");
        assert_eq!(with(Storage, &[("Free", "9.0 GB")]), "9.0 GB free");
        assert_eq!(with(Cpu, &[("Now", "96%")]), "");
    }

    #[test]
    fn memory_cpu_and_network_suggestions() {
        let m = suggestion(&e(1, AlertKind::Memory, 1), false, REPO);
        assert!(m.text.contains("Memory screen") && m.text.contains("frees"));
        assert_eq!(m.actions, vec![Action::OpenMemory]);
        assert_eq!(suggestion(&e(1, AlertKind::MemorySpike, 1), false, REPO).actions, vec![Action::OpenMemory]);
        let c = suggestion(&e(1, AlertKind::Cpu, 1), false, REPO);
        assert!(c.text.contains("CPU screen"));
        assert_eq!(c.actions, vec![Action::OpenCpu]);
        assert_eq!(suggestion(&e(1, AlertKind::CpuSpike, 1), true, REPO).actions, vec![Action::OpenCpu]);
        // Never the admin text outside storage.
        for k in [AlertKind::Memory, AlertKind::Cpu, AlertKind::MemorySpike, AlertKind::CpuSpike] {
            assert!(!suggestion(&e(1, k, 1), false, REPO).text.contains("administrator"));
        }
        let n = suggestion_for("network", false, true, false, REPO);
        assert!(n.text.contains("network"));
        assert!(n.actions.is_empty());
        for a in [Action::OpenMemory, Action::OpenCpu, Action::OpenDisks, Action::RestartAsAdmin] {
            assert!(!a.label().is_empty());
        }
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
            drive: None,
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
