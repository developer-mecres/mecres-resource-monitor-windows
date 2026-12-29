//! The top processes shown when the pointer rests on the widget, the strip
//! or the tray icon. Processes with the same name (a browser's many helper
//! processes) are added together, as most people think of them as one app.
//!
//! Process names are shown on screen only. They are never logged or sent.

use std::collections::HashMap;

/// One process at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcSample {
    pub pid: u32,
    pub name: String,
    /// CPU time used so far, in seconds. None when Windows won't say.
    pub cpu_secs: Option<f64>,
    /// Memory in use (working set), in bytes. None when Windows won't say.
    pub mem: Option<u64>,
}

/// One row of the tooltip.
#[derive(Debug, Clone, PartialEq)]
pub struct Top {
    pub name: String,
    /// The biggest of those processes, to name its publisher and path.
    pub pid: u32,
    /// How many processes share the name.
    pub count: usize,
    /// For the CPU list, percent of the whole machine (as Task Manager shows
    /// it); for the memory list, bytes.
    pub value: f64,
}

fn grouped<F: Fn(&ProcSample) -> Option<f64>>(procs: &[ProcSample], f: F) -> Vec<Top> {
    // count, total, name, then the biggest member's value and pid.
    let mut by: HashMap<String, (usize, f64, String, f64, u32)> = HashMap::new();
    for p in procs {
        let Some(v) = f(p) else { continue };
        let key = p.name.to_lowercase();
        let e = by.entry(key).or_insert((0, 0.0, p.name.clone(), v, p.pid));
        e.0 += 1;
        e.1 += v;
        if v > e.3 {
            (e.3, e.4) = (v, p.pid);
        }
    }
    let mut out: Vec<Top> = by.into_values().map(|(count, value, name, _, pid)| Top { name, pid, count, value }).collect();
    // Biggest first; equal values by name so the order doesn't jump.
    out.sort_by(|a, b| b.value.total_cmp(&a.value).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// The `n` names using the most memory now.
pub fn top_memory(now: &[ProcSample], n: usize) -> Vec<Top> {
    let mut v = grouped(now, |p| p.mem.map(|m| m as f64));
    v.retain(|t| t.value > 0.0);
    v.truncate(n);
    v
}

/// The `n` names using the most CPU between two samples `elapsed_secs`
/// apart, on a machine with `cores` logical processors. A process seen in
/// only one sample (started or ended between them) is left out, and so is
/// a pid reused by another program.
pub fn top_cpu(before: &[ProcSample], now: &[ProcSample], elapsed_secs: f64, cores: usize, n: usize) -> Vec<Top> {
    if elapsed_secs <= 0.0 || cores == 0 {
        return Vec::new();
    }
    let prev: HashMap<u32, (&str, f64)> =
        before.iter().filter_map(|p| p.cpu_secs.map(|c| (p.pid, (p.name.as_str(), c)))).collect();
    let total = elapsed_secs * cores as f64;
    let mut v = grouped(now, |p| {
        let (name, was) = prev.get(&p.pid)?;
        if !name.eq_ignore_ascii_case(&p.name) {
            return None;
        }
        let used = (p.cpu_secs? - was).max(0.0);
        Some((used / total * 100.0).min(100.0))
    });
    // Under half a percent rounds to nothing and only adds noise.
    v.retain(|t| t.value >= 0.5);
    v.truncate(n);
    v
}

/// The hover cards' headings. A card's text marks nothing, so a line is a
/// heading when it is one of these, in the language in use.
pub const HEADINGS: &[&str] = &[
    crate::i18n::n_("Top CPU"),
    crate::i18n::n_("Top memory"),
    crate::i18n::n_("Top memory, apps"),
    crate::i18n::n_("Top network"),
    crate::i18n::n_("Top installed software"),
    crate::i18n::n_("Top folders of yours"),
];

/// Whether a hover card's line is a heading.
pub fn is_heading(line: &str) -> bool {
    HEADINGS.iter().any(|h| crate::i18n::tr(h) == line)
}

/// The tooltip text: top 3 by CPU and top 5 by memory. `detail` gives the
/// lines shown under a process (its publisher and path); each is marked with
/// a leading tab.
pub fn tooltip(cpu: Option<&[Top]>, mem: &[Top], hidden: usize, detail: impl Fn(u32) -> Vec<String>) -> String {
    let under = |s: &mut String, pid: u32| {
        for line in detail(pid) {
            s.push_str(&format!("\t{line}\n"));
        }
    };
    use crate::i18n::{tr, trn};
    let mut s = format!("{}\n", tr("Top CPU"));
    match cpu {
        None => s.push_str(&format!("  {}\n", tr("Measuring..."))),
        Some([]) => s.push_str(&format!("  {}\n", tr("Nothing busy"))),
        Some(list) => {
            for t in list {
                s.push_str(&format!("  {}  {}\n", label(t), crate::format::percent(t.value)));
                under(&mut s, t.pid);
            }
        }
    }
    s.push_str(&format!("\n{}\n", tr("Top memory")));
    if mem.is_empty() {
        s.push_str(&format!("  {}\n", tr("Not available")));
    }
    for t in mem {
        s.push_str(&format!("  {}  {}\n", label(t), crate::format::bytes(t.value as u64)));
        under(&mut s, t.pid);
    }
    if hidden > 0 {
        s.push('\n');
        s.push_str(&trn(
            "{0} system process can't be read without admin rights.",
            "{0} system processes can't be read without admin rights.",
            hidden as u64,
        ));
    }
    s.trim_end().to_string()
}

fn label(t: &Top) -> String {
    if t.count > 1 {
        format!("{} ({})", t.name, t.count)
    } else {
        t.name.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, name: &str, cpu: f64, mem: u64) -> ProcSample {
        ProcSample { pid, name: name.into(), cpu_secs: Some(cpu), mem: Some(mem) }
    }

    #[test]
    fn memory_groups_by_name_and_keeps_five() {
        let now = vec![
            p(1, "chrome.exe", 0.0, 300), p(2, "Chrome.exe", 0.0, 400), p(3, "code.exe", 0.0, 500),
            p(4, "a", 0.0, 10), p(5, "b", 0.0, 20), p(6, "c", 0.0, 30), p(7, "d", 0.0, 40),
            ProcSample { pid: 8, name: "System".into(), cpu_secs: None, mem: None },
        ];
        let t = top_memory(&now, 5);
        assert_eq!(t.len(), 5);
        assert_eq!((t[0].name.as_str(), t[0].count, t[0].value), ("chrome.exe", 2, 700.0));
        assert_eq!(t[0].pid, 2, "the biggest of the two");
        assert_eq!(t[1].name, "code.exe");
        assert!(!t.iter().any(|x| x.name == "System"));
    }

    #[test]
    fn cpu_is_share_of_the_whole_machine() {
        let before = vec![p(1, "game.exe", 10.0, 0), p(2, "idle.exe", 5.0, 0), p(3, "x.exe", 1.0, 0)];
        let now = vec![p(1, "game.exe", 12.0, 0), p(2, "idle.exe", 5.0, 0), p(3, "x.exe", 1.4, 0)];
        // 2 s of CPU over 1 s on 4 cores = 50%.
        let t = top_cpu(&before, &now, 1.0, 4, 3);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].name, "game.exe");
        assert!((t[0].value - 50.0).abs() < 1e-9);
        assert!((t[1].value - 10.0).abs() < 1e-9);
    }

    #[test]
    fn cpu_skips_new_reused_and_unreadable_processes() {
        let before = vec![p(1, "old.exe", 1.0, 0), p(2, "keep.exe", 1.0, 0)];
        let now = vec![
            p(1, "new.exe", 9.0, 0), // pid reused
            p(2, "keep.exe", 2.0, 0),
            p(3, "started.exe", 5.0, 0),
            ProcSample { pid: 4, name: "csrss.exe".into(), cpu_secs: None, mem: None },
        ];
        let t = top_cpu(&before, &now, 1.0, 1, 3);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].name, "keep.exe");
        assert!(top_cpu(&before, &now, 0.0, 1, 3).is_empty());
        assert!(top_cpu(&before, &now, 1.0, 0, 3).is_empty());
    }

    #[test]
    fn cpu_time_going_backwards_counts_as_zero() {
        let t = top_cpu(&[p(1, "a", 5.0, 0)], &[p(1, "a", 4.0, 0)], 1.0, 1, 3);
        assert!(t.is_empty());
    }

    #[test]
    fn tooltip_text() {
        let mem = vec![Top { name: "chrome.exe".into(), pid: 7, count: 3, value: 2.0 * 1024.0 * 1024.0 * 1024.0 }];
        let s = tooltip(None, &mem, 4, |_| Vec::new());
        assert!(s.starts_with("Top CPU\n  Measuring..."));
        assert!(s.contains("chrome.exe (3)"));
        assert!(s.contains("4 system processes"));
        let cpu = vec![Top { name: "game.exe".into(), pid: 9, count: 1, value: 42.0 }];
        let s = tooltip(Some(&cpu), &[], 0, |pid| vec![format!("Publisher of {pid}")]);
        assert!(s.contains("game.exe  42%\n\tPublisher of 9\n"));
        assert!(s.contains("Not available"));
        assert!(tooltip(Some(&[]), &mem, 0, |_| Vec::new()).contains("Nothing busy"));
    }
}
