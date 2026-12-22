//! Which folders grew, for a "C: grew by 1.1 GB" alert. The folder cache
//! measures the folders that changed and compares them with the sizes it had;
//! this picks the few that explain the growth and says how much is left over.

use std::collections::HashMap;

use crate::activity::Entry;
use crate::folders::parent;
use crate::format;

/// Folders named in one alert.
const MAX_NAMED: usize = 3;
/// A folder is worth naming from this share of the drive's growth.
const MIN_SHARE: f64 = 0.10;
/// A folder is left out for the folders inside it when they hold this share
/// of its growth. Also the share one folder needs to be named in the title.
const COVERS: f64 = 0.70;
/// Sizes compared with a time this much before the alert's window say so.
const SLACK_SECS: u64 = 60;

/// Growth by folder, as measured.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Growth {
    /// The folders that grew most, largest first; none is inside another.
    pub top: Vec<(String, u64)>,
    /// Growth in folders too small to name.
    pub other: u64,
    /// Growth no folder explains.
    pub unexplained: u64,
    /// The sizes compared with were read this long before the window began.
    pub older_by: u64,
    /// Some of the drive hasn't been counted yet.
    pub partial: bool,
}

/// `changes` holds each measured folder and how much its own size changed
/// (without the folders inside it). `grew` is what the drive lost.
pub fn attribute(root: &str, changes: &[(String, i64)], grew: u64) -> Growth {
    let mut net: HashMap<String, i64> = HashMap::new();
    let mut own_root = 0i64;
    for (path, d) in changes {
        if path == root {
            own_root = own_root.saturating_add(*d);
        }
        let mut at = Some(path.clone());
        while let Some(p) = at {
            at = parent(&p);
            let v = net.entry(p).or_default();
            *v = v.saturating_add(*d);
        }
    }
    let total = net.get(root).copied().unwrap_or(0).max(0) as u64;
    let mut kids: HashMap<String, Vec<(&String, u64)>> = HashMap::new();
    let least = (grew as f64 * MIN_SHARE) as i64;
    for (p, d) in net.iter().filter(|(_, d)| **d >= least.max(1)) {
        if let Some(up) = parent(p) {
            kids.entry(up).or_default().push((p, *d as u64));
        }
    }
    let mut top: Vec<(String, u64)> = Vec::new();
    if own_root >= least.max(1) {
        top.push((root.to_string(), own_root as u64)); // Files at the drive's top.
    }
    let mut look: Vec<(&String, u64)> = kids.get(root).cloned().unwrap_or_default();
    while let Some((p, d)) = look.pop() {
        let inside = kids.get(p).map(Vec::as_slice).unwrap_or(&[]);
        let covered: u64 = inside.iter().map(|(_, b)| *b).sum();
        if covered as f64 >= d as f64 * COVERS {
            look.extend_from_slice(inside);
        } else {
            top.push((p.clone(), d));
        }
    }
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(MAX_NAMED);
    let named: u64 = top.iter().map(|(_, b)| *b).sum();
    Growth { other: total.saturating_sub(named), unexplained: grew.saturating_sub(total.max(named)), top, older_by: 0, partial: false }
}

/// Growth of a folder whose inner folders aren't measured one by one, shared
/// out by the files made in them during the window (`made`: folder and size
/// of each). What they don't explain stays with the folder itself.
pub fn refine(folder: &str, delta: i64, made: &[(String, u64)]) -> Vec<(String, i64)> {
    let inside = format!("{}\\", folder.trim_end_matches('\\'));
    let mut by: HashMap<&str, u64> = HashMap::new();
    for (p, b) in made.iter().filter(|(p, _)| p.starts_with(&inside)) {
        let v = by.entry(p).or_default();
        *v = v.saturating_add(*b);
    }
    let sum = by.values().fold(0u64, |a, b| a.saturating_add(*b));
    if delta <= 0 || sum == 0 {
        return vec![(folder.to_string(), delta)];
    }
    // More was made than the folder grew: other files were deleted.
    let share = (delta as f64 / sum as f64).min(1.0);
    let mut out: Vec<(String, i64)> = by.into_iter().map(|(p, b)| (p.to_string(), (b as f64 * share) as i64)).collect();
    let left = delta - out.iter().map(|(_, b)| *b).sum::<i64>();
    out.push((folder.to_string(), left));
    out
}

fn last_part(path: &str) -> &str {
    path.trim_end_matches('\\').rsplit('\\').next().unwrap_or(path)
}

/// The folder in the alert is a real folder, not just "C:".
fn names_a_folder(v: &str) -> bool {
    !v.starts_with("Couldn't") && v.trim_end_matches('\\').contains('\\')
}

impl Growth {
    /// One short line for the notification: "Mostly Downloads (640 MB)."
    pub fn line(&self) -> Option<String> {
        let (p, b) = self.top.first()?;
        Some(format!("{} {} ({}).", if self.top.len() > 1 { "Most in" } else { "In" }, last_part(p), format::bytes(*b)))
    }

    /// Adds the findings to a saved alert. `grew` is the alert's own number.
    pub fn add_to(&self, e: &mut Entry, grew: u64) {
        if let Some((p, b)) = self.top.first() {
            let specific = e.details.iter().any(|(k, v)| k == "Folder" && names_a_folder(v));
            if !specific {
                e.details.retain(|(k, _)| k != "Folder" && k != "Why");
                if *b as f64 >= grew as f64 * COVERS && names_a_folder(p) {
                    if let Some(i) = e.title.rfind(" grew by ") {
                        e.title = format!("{}{}", last_part(p), &e.title[i..]);
                    }
                }
            }
        }
        let mut rows: Vec<(String, String)> = Vec::new();
        for (i, (p, b)) in self.top.iter().enumerate() {
            rows.push((if i == 0 { "Grew most" } else { "Also grew" }.into(), format!("{p}, by {}", format::bytes(*b))));
        }
        // Below a twentieth of the growth isn't worth a line.
        let small = grew / 20;
        if self.other > small {
            rows.push(("Other folders".into(), format!("{} in all", format::bytes(self.other))));
        }
        if self.unexplained > small {
            let why = if self.partial {
                "this drive's folders haven't all been counted yet"
            } else {
                "it can be in folders this app can't read, or in Windows' own files, such as restore points"
            };
            rows.push(("Not explained".into(), format!("{}: {why}", format::bytes(self.unexplained))));
        }
        if self.older_by > SLACK_SECS && !self.top.is_empty() {
            rows.push(("Note".into(), format!("Folder sizes are compared with up to {} before that time, so they can include earlier growth", minutes(self.older_by))));
        }
        e.details.splice(0..0, rows);
    }
}

fn minutes(secs: u64) -> String {
    match secs.div_ceil(60) {
        1 => "1 minute".into(),
        m => format!("{m} minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::AlertKind;

    const MB: u64 = 1 << 20;

    fn g(changes: &[(&str, i64)], grew: u64) -> Growth {
        let v: Vec<(String, i64)> = changes.iter().map(|(p, m)| (p.to_string(), m * MB as i64)).collect();
        attribute("C:\\", &v, grew * MB)
    }

    fn top(g: &Growth) -> Vec<(&str, u64)> {
        g.top.iter().map(|(p, b)| (p.as_str(), b / MB)).collect()
    }

    fn entry() -> Entry {
        Entry {
            id: 1,
            kind: AlertKind::StorageSpike,
            at: 9,
            title: "C: grew by 1.0 GB in 5 minutes".into(),
            details: vec![("Folder".into(), "C:".into()), ("Grew by".into(), "1.0 GB".into())],
            drive: Some("C:".into()),
        }
    }

    #[test]
    fn one_deep_folder_is_named_without_its_parents() {
        let r = g(&[("C:\\Users\\a\\Downloads\\big", 1000), ("C:\\Windows\\Logs", 5)], 1010);
        assert_eq!(top(&r), vec![("C:\\Users\\a\\Downloads\\big", 1000)]);
        assert_eq!((r.other / MB, r.unexplained / MB), (5, 5));
    }

    #[test]
    fn a_parent_is_named_when_its_growth_is_spread_out() {
        // Twenty folders of 50 MB each: none explains it, "pkgs" does.
        let many: Vec<(String, i64)> = (0..20).map(|i| (format!("C:\\dev\\pkgs\\p{i}"), 50 * MB as i64)).collect();
        let r = attribute("C:\\", &many, 1000 * MB);
        assert_eq!(top(&r), vec![("C:\\dev\\pkgs", 1000)]);
        assert_eq!((r.other, r.unexplained), (0, 0));
    }

    #[test]
    fn several_folders_are_listed_once_each_largest_first() {
        let r = g(&[("C:\\a\\x", 300), ("C:\\a\\y", 250), ("C:\\b", 400), ("C:\\c\\d", 150), ("C:\\e", 20)], 1200);
        assert_eq!(top(&r), vec![("C:\\b", 400), ("C:\\a\\x", 300), ("C:\\a\\y", 250)]);
        assert_eq!((r.other / MB, r.unexplained / MB), (170, 80));
        for (p, _) in &r.top {
            assert!(!r.top.iter().any(|(q, _)| q != p && q.starts_with(&format!("{p}\\"))));
        }
    }

    #[test]
    fn space_freed_or_moved_is_not_growth() {
        // Moved from b to a: the drive didn't grow by it.
        let r = g(&[("C:\\u\\a", 500), ("C:\\u\\b", -500), ("C:\\n", 100)], 100);
        assert_eq!(top(&r), vec![("C:\\n", 100)]);
        let r = g(&[("C:\\a", -300)], 1000);
        assert!(r.top.is_empty());
        assert_eq!(r.unexplained, 1000 * MB);
        assert_eq!(g(&[], 1000).unexplained, 1000 * MB);
    }

    #[test]
    fn deep_folders_are_named_from_the_files_made_in_them() {
        let made = |v: &[(&str, u64)]| v.iter().map(|(p, m)| (p.to_string(), m * MB)).collect::<Vec<_>>();
        let leaf = "C:\\1\\2\\3\\4\\5";
        let deep = "C:\\1\\2\\3\\4\\5\\target\\release";
        let parts = refine(leaf, 1000 * MB as i64, &made(&[(deep, 500), (deep, 450), ("C:\\1\\2\\3\\4\\55", 900)]));
        assert_eq!(parts.iter().map(|(_, b)| b).sum::<i64>(), 1000 * MB as i64);
        assert_eq!(top(&attribute("C:\\", &parts, 1000 * MB)), vec![(deep, 950)]);
        // More made than it grew by: never more than the growth.
        let parts = refine(leaf, 100 * MB as i64, &made(&[(deep, 300)]));
        assert_eq!(parts.iter().map(|(_, b)| b).sum::<i64>(), 100 * MB as i64);
        assert_eq!(refine(leaf, 7, &[]), vec![(leaf.to_string(), 7)]);
        assert_eq!(refine(leaf, -7, &made(&[(deep, 1)])), vec![(leaf.to_string(), -7)]);
    }

    #[test]
    fn files_at_the_top_of_the_drive() {
        let r = g(&[("C:\\", 900), ("C:\\a", 100)], 1000);
        assert_eq!(top(&r), vec![("C:\\", 900), ("C:\\a", 100)]);
        let mut e = entry();
        r.add_to(&mut e, 1000 * MB);
        assert!(e.title.starts_with("C: grew"), "the drive's top isn't a folder name");
    }

    #[test]
    fn the_saved_alert_names_folders_and_the_unexplained_part() {
        let mut r = g(&[("C:\\Users\\a\\Downloads", 640), ("C:\\Temp", 200)], 1024);
        r.older_by = 240;
        let mut e = entry();
        r.add_to(&mut e, 1024 * MB);
        assert_eq!(e.title, "C: grew by 1.0 GB in 5 minutes", "no single folder explains it");
        let has = |k: &str, v: &str| assert!(e.details.iter().any(|(a, b)| a == k && b.contains(v)), "{k}: {v} in {:?}", e.details);
        has("Grew most", "C:\\Users\\a\\Downloads, by 640 MB");
        has("Also grew", "C:\\Temp, by 200 MB");
        has("Not explained", "184 MB");
        has("Note", "4 minutes");
        assert!(!e.details.iter().any(|(k, _)| k == "Folder"));
        assert_eq!(r.line().unwrap(), "Most in Downloads (640 MB).");
        // It is still there after a restart.
        assert_eq!(crate::activity::parse(&e.to_line()), vec![e.clone()]);
        assert!(!crate::activity::lacks_source(&Entry { details: [e.details, vec![("Written by".into(), "x".into())]].concat(), ..entry() }));
    }

    #[test]
    fn the_title_names_the_folder_that_explains_it() {
        let mut e = entry();
        g(&[("C:\\Users\\a\\Downloads", 1000)], 1024).add_to(&mut e, 1024 * MB);
        assert_eq!(e.title, "Downloads grew by 1.0 GB in 5 minutes");
        // A folder the watcher already named stays in the title.
        let mut e = entry();
        e.details[0].1 = "C:\\Games".into();
        e.title = "Games grew by 1.0 GB in 5 minutes".into();
        g(&[("C:\\Games\\one", 1000)], 1024).add_to(&mut e, 1024 * MB);
        assert!(e.title.starts_with("Games") && e.details.iter().any(|(k, _)| k == "Folder"));
    }

    #[test]
    fn nothing_found_keeps_the_text_and_says_how_much_is_unexplained() {
        let mut e = entry();
        let mut r = g(&[], 1024);
        r.partial = true;
        r.add_to(&mut e, 1024 * MB);
        assert_eq!(e.details[0], ("Not explained".to_string(), "1.0 GB: this drive's folders haven't all been counted yet".to_string()));
        assert_eq!(e.details[1].0, "Folder");
        assert_eq!(r.line(), None);
    }
}
