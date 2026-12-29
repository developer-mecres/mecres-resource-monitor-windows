//! The sidebar's hover cards for one part of it. The text is in the card's
//! own format: a heading (one of `procs::HEADINGS`, translated), "  name
//! value" rows and "\t" details.
//!
//! Storage comes from the folder cache on disk, so hovering never reads the
//! drive itself. Names stay on screen; they are never logged or sent.

use monitor_core::format;
use monitor_core::i18n::tr;
use monitor_core::foldercache::{self as fc, Tree};

use super::store;

/// Which part of the sidebar the pointer rests on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Topic {
    /// An empty spot, or any other readout: CPU and memory together.
    #[default]
    All,
    Cpu,
    Memory,
    Network,
    Storage,
}

/// Folders under an install place that are one maker's many programs.
const UMBRELLAS: [&str; 10] = ["microsoft", "google", "adobe", "common files", "jetbrains", "mozilla", "intel", "nvidia corporation", "amd", "apple"];
/// Under the user's app data: not installed software.
const NOT_SOFTWARE: [&str; 5] = ["temp", "programs", "packages", "crashdumps", "d3dscache"];

pub fn list(title: &str, rows: &[(String, String, Option<String>)], empty: &str) -> String {
    let mut s = format!("{title}\n");
    if rows.is_empty() {
        s.push_str(&format!("  {empty}\n"));
    }
    for (name, value, detail) in rows {
        s.push_str(&format!("  {name}  {value}\n"));
        if let Some(d) = detail {
            s.push_str(&format!("\t{d}\n"));
        }
    }
    s
}

/// The biggest of (path, bytes).
fn biggest(mut v: Vec<(String, u64)>, n: usize) -> Vec<(String, u64)> {
    v.retain(|x| x.1 > 0);
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.truncate(n);
    v
}

/// The folders directly inside `dir`, as (path, bytes).
fn children(tree: &Tree, dir: &str) -> Vec<(String, u64)> {
    tree.view(dir, 0, None)
        .map(|t| t.folders.iter().map(|f| (format!("{dir}\\{}", f.name), f.bytes)).collect())
        .unwrap_or_default()
}

/// Each program's own folder under the install places.
fn programs(tree: &Tree, places: &[(String, bool)]) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for (place, app_data) in places {
        for (path, bytes) in children(tree, place) {
            let name = path.rsplit('\\').next().unwrap_or("").to_lowercase();
            if *app_data && NOT_SOFTWARE.contains(&name.as_str()) {
                continue;
            }
            let inside = if UMBRELLAS.contains(&name.as_str()) { children(tree, &path) } else { Vec::new() };
            if inside.is_empty() {
                out.push((path, bytes));
            } else {
                out.extend(inside);
            }
        }
    }
    out
}

fn row(path: &str, bytes: u64) -> (String, String, Option<String>) {
    let name = path.rsplit('\\').next().unwrap_or(path).to_string();
    (name, format::bytes(bytes), Some(path.to_string()))
}

/// The top software folders, then Downloads and Documents.
pub fn storage() -> String {
    let var = |v: &str| std::env::var(v).ok().filter(|s| !s.is_empty());
    let drive = var("SystemDrive").unwrap_or_else(|| "C:".into());
    let letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
    let tree = store::data_dir()
        .and_then(|d| std::fs::read(d.join(format!("folders-{letter}.bin"))).ok())
        .and_then(|b| fc::decode(&b))
        .map(|(_, t)| t);
    let Some(tree) = tree else {
        return list(tr("Top installed software"), &[], tr("Still measuring folder sizes. Try again in a few minutes."));
    };
    let mut places = Vec::new();
    for (v, under, app_data) in [("ProgramFiles", "", false), ("ProgramFiles(x86)", "", false), ("LOCALAPPDATA", "\\Programs", false), ("LOCALAPPDATA", "", true), ("APPDATA", "", true)] {
        if let Some(p) = var(v) {
            places.push((format!("{p}{under}"), app_data));
        }
    }
    let top: Vec<_> = biggest(programs(&tree, &places), 5).iter().map(|(p, b)| row(p, *b)).collect();
    let mut s = list(tr("Top installed software"), &top, tr("Nothing measured yet."));
    if let Some(home) = var("USERPROFILE") {
        let mine: Vec<_> = children(&tree, &home)
            .into_iter()
            .filter(|(p, _)| ["\\downloads", "\\documents"].iter().any(|e| p.to_lowercase().ends_with(e)))
            .map(|(p, b)| row(&p, b))
            .collect();
        if !mine.is_empty() {
            s.push('\n');
            s.push_str(&list(tr("Top folders of yours"), &mine, ""));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biggest_skips_empty_folders() {
        let v = vec![("a".into(), 1), ("b".into(), 0), ("c".into(), 9), ("d".into(), 5)];
        let got: Vec<String> = biggest(v, 2).into_iter().map(|x| x.0).collect();
        assert_eq!(got, ["c", "d"]);
    }

    #[test]
    fn rows_are_in_the_card_format() {
        let s = list("Top network", &[("chrome".into(), "3 connections".into(), None)], "None.");
        assert_eq!(s, "Top network\n  chrome  3 connections\n");
        assert!(list("Top network", &[], "None.").contains("  None."));
    }
}
