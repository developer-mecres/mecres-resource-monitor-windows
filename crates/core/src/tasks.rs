//! The process lists on the Memory and CPU screens, and End task / Kill
//! process / Kill process tree.
//!
//! Memory groups processes into apps (Arif, 21 Dec): a browser's many
//! helpers become one row, an app's service (running as SYSTEM) and its
//! user part become one row, and everything Windows runs for itself becomes
//! one "Windows operating system" row. CPU lists every process on its own.
//!
//! Everything here is pure; the Windows layer reads the processes and does
//! the ending. Process names and paths are shown on screen only: they are
//! never logged or sent.

use std::collections::{HashMap, HashSet};

/// One process at one moment, as the Windows layer read it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Proc {
    pub pid: u32,
    /// The parent's pid when this process started. The parent may have
    /// ended since, and its pid may now belong to another program.
    pub ppid: u32,
    /// "chrome.exe".
    pub name: String,
    /// The exe's full path. None for protected processes we can't open.
    pub path: Option<String>,
    /// When it started (any clock that only goes forward; Windows FILETIME).
    /// With the pid it tells one process from a later one that got its pid.
    pub created: Option<u64>,
    /// CPU time used so far, in seconds.
    pub cpu_secs: Option<f64>,
    /// Memory in use (working set), in bytes.
    pub mem: Option<u64>,
}

/// Folders that tell apps apart. `windows`: "C:\Windows". `programs`: the
/// places apps install to (Program Files, Program Files (x86),
/// %LOCALAPPDATA%\Programs, %LOCALAPPDATA%).
#[derive(Debug, Clone, Default)]
pub struct OsPaths {
    pub windows: String,
    pub programs: Vec<String>,
    /// Other folders of Windows' own programs (Windows Defender's), treated
    /// like the Windows folder.
    pub os_dirs: Vec<String>,
}

impl OsPaths {
    fn is_os_path(&self, path: &str) -> bool {
        (!self.windows.is_empty() && is_under(path, &self.windows)) || self.os_dirs.iter().any(|d| is_under(path, d))
    }
}

pub const OS_LABEL: &str = "Windows operating system";

/// Windows' own processes that have no readable path, or that must never be
/// ended because Windows stops or restarts when they do. Lower case.
pub const CRITICAL: [&str; 12] = [
    "system",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "system idle process",
];

/// A first folder under an install place that holds many unrelated apps,
/// so the next folder names the app: "Microsoft\Edge", "Google\Chrome".
const UMBRELLAS: [&str; 14] = [
    "microsoft",
    "google",
    "adobe",
    "common files",
    "windowsapps",
    "packages",
    "temp",
    "apps",
    "intel",
    "nvidia corporation",
    "amd",
    "apple",
    "jetbrains",
    "mozilla",
];

/// Who a process belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Owner {
    Os,
    /// The app's key: its install folder, lower case.
    App(String),
}

fn segs(p: &str) -> Vec<&str> {
    p.split(['\\', '/']).filter(|s| !s.is_empty()).collect()
}

/// Whether `path` is inside `dir` (whole folder names, case ignored).
pub fn is_under(path: &str, dir: &str) -> bool {
    let a = segs(path);
    let b = segs(dir);
    !b.is_empty() && a.len() > b.len() && a.iter().zip(&b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// The app folder of an exe outside Windows, as (key, display name).
fn app_folder(path: &str, paths: &OsPaths) -> (String, String) {
    let parts = segs(path);
    let mut bases: Vec<&String> = paths.programs.iter().filter(|b| !segs(b).is_empty()).collect();
    // The longest place first, so %LOCALAPPDATA%\Programs wins over %LOCALAPPDATA%.
    bases.sort_by_key(|b| std::cmp::Reverse(segs(b).len()));
    for b in bases {
        if !is_under(path, b) {
            continue;
        }
        let n = segs(b).len();
        // parts[n] is the first folder under the base; the exe is the last part.
        if parts.len() < n + 2 {
            break; // The exe sits right in the base: use its folder below.
        }
        let mut take = n + 1;
        if UMBRELLAS.contains(&parts[n].to_lowercase().as_str()) && parts.len() >= n + 3 {
            take = n + 2;
        }
        let key = parts[..take].join("\\").to_lowercase();
        return (key, parts[take - 1].to_string());
    }
    // Anywhere else: the exe's own folder.
    let dir = &parts[..parts.len().saturating_sub(1)];
    let name = dir.last().copied().unwrap_or("");
    (dir.join("\\").to_lowercase(), name.to_string())
}

fn exe_stem(name: &str) -> &str {
    let n = name.len();
    // `get` and not slicing: a name can end in letters of several bytes.
    match (n > 4).then(|| name.get(n - 4..)).flatten() {
        Some(ext) if ext.eq_ignore_ascii_case(".exe") => &name[..n - 4],
        _ => name,
    }
}

fn is_critical(p: &Proc) -> bool {
    p.pid == 0 || p.pid == 4 || CRITICAL.contains(&p.name.to_lowercase().as_str())
}

/// Index of each process's parent, when the parent is still the process
/// that started it: a parent that started after its child is a later
/// program that got the old pid, so it's no parent at all.
fn parents(procs: &[Proc]) -> Vec<Option<usize>> {
    let by_pid: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    procs
        .iter()
        .map(|p| {
            if p.ppid == 0 || p.ppid == p.pid {
                return None;
            }
            let &j = by_pid.get(&p.ppid)?;
            match (procs[j].created, p.created) {
                (Some(pc), Some(cc)) if pc > cc => None,
                _ => Some(j),
            }
        })
        .collect()
}

/// Where each process belongs, in the same order as `procs`.
///
/// - Windows' critical processes, and any exe under the Windows folder
///   (svchost, dwm, explorer, RuntimeBroker...), are the OS. Explorer is
///   part of Windows here, as it is in Task Manager's "Windows processes".
/// - An exe elsewhere belongs to its install folder (see `app_folder`), so
///   an app's SYSTEM service and its user part share a row.
/// - A Windows-folder helper started by an app (conhost, cmd) and a process
///   whose path can't be read both join their parent's app; with no app
///   parent they are the OS.
pub fn classify(procs: &[Proc], paths: &OsPaths) -> Vec<Owner> {
    #[derive(Clone)]
    enum Own {
        Final(Owner),
        /// Under the Windows folder, or no path: follow the parent.
        Follow,
    }
    let base: Vec<Own> = procs
        .iter()
        .map(|p| {
            if is_critical(p) {
                return Own::Final(Owner::Os);
            }
            match &p.path {
                Some(path) if paths.is_os_path(path) => Own::Follow,
                Some(path) if !segs(path).is_empty() => Own::Final(Owner::App(app_folder(path, paths).0)),
                _ => Own::Follow,
            }
        })
        .collect();
    let parent = parents(procs);
    let mut done: Vec<Option<Owner>> = vec![None; procs.len()];
    for start in 0..procs.len() {
        if done[start].is_some() {
            continue;
        }
        // Walk up until an owner is known; a loop (pid reuse can make one)
        // or a missing parent ends the walk as the OS.
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut i = start;
        let owner = loop {
            if let Some(o) = &done[i] {
                break o.clone();
            }
            if !seen.insert(i) {
                break Owner::Os;
            }
            chain.push(i);
            if let Own::Final(o) = &base[i] {
                break o.clone();
            }
            match parent[i] {
                Some(j) => i = j,
                None => break Owner::Os,
            }
        };
        for c in chain {
            done[c] = Some(owner.clone());
        }
    }
    done.into_iter().map(|o| o.unwrap_or(Owner::Os)).collect()
}

/// One process in a group.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub pid: u32,
    pub name: String,
    pub created: Option<u64>,
    pub mem: Option<u64>,
}

/// One row of the Memory list.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// Stable between readings, to keep a row expanded or selected.
    pub key: String,
    pub label: String,
    pub os: bool,
    /// Biggest first.
    pub members: Vec<Member>,
    /// Bytes, of the members Windows let us read.
    pub mem: u64,
}

/// The Memory list: apps by memory, biggest first.
pub fn group_memory(procs: &[Proc], paths: &OsPaths) -> Vec<Group> {
    let owners = classify(procs, paths);
    let mut groups: Vec<Group> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut folder_name: HashMap<String, String> = HashMap::new();
    for (p, o) in procs.iter().zip(&owners) {
        if p.pid == 0 {
            continue; // Idle time, not a program.
        }
        let (key, os) = match o {
            Owner::Os => ("os".to_string(), true),
            Owner::App(k) => (format!("app:{k}"), false),
        };
        if !os && !folder_name.contains_key(&key) {
            if let Some(path) = &p.path {
                let (k, name) = app_folder(path, paths);
                if format!("app:{k}") == key {
                    folder_name.insert(key.clone(), name);
                }
            }
        }
        let i = *at.entry(key.clone()).or_insert_with(|| {
            groups.push(Group { key: key.clone(), label: String::new(), os, members: Vec::new(), mem: 0 });
            groups.len() - 1
        });
        let g = &mut groups[i];
        g.mem += p.mem.unwrap_or(0);
        g.members.push(Member { pid: p.pid, name: p.name.clone(), created: p.created, mem: p.mem });
    }
    for g in &mut groups {
        g.members.sort_by(|a, b| b.mem.unwrap_or(0).cmp(&a.mem.unwrap_or(0)).then(a.pid.cmp(&b.pid)));
        g.label = if g.os {
            OS_LABEL.to_string()
        } else {
            let first = g.members.first().map(|m| m.name.as_str()).unwrap_or("");
            let same = g.members.iter().all(|m| m.name.eq_ignore_ascii_case(first));
            match (same, folder_name.get(&g.key)) {
                (false, Some(f)) if !f.is_empty() => f.clone(),
                _ => exe_stem(first).to_string(),
            }
        };
    }
    groups.sort_by(|a, b| b.mem.cmp(&a.mem).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())));
    groups
}

/// One row of the CPU list.
#[derive(Debug, Clone, PartialEq)]
pub struct CpuRow {
    pub pid: u32,
    pub name: String,
    pub created: Option<u64>,
    /// Share of the whole machine, 0 to 100. None for the first reading of
    /// a process, or one Windows won't let us read.
    pub pct: Option<f64>,
}

/// Processes at or under this share are hidden unless "Show all processes" is ticked.
pub const CPU_MIN_PCT: f64 = 1.0;

/// The CPU list: every process on its own (no grouping), busiest first,
/// from two readings `elapsed_secs` apart on `cores` logical processors.
/// With `show_all` off, only processes above 1% are listed.
pub fn cpu_rows(before: &[Proc], now: &[Proc], elapsed_secs: f64, cores: usize, show_all: bool) -> Vec<CpuRow> {
    let prev: HashMap<u32, &Proc> = before.iter().map(|p| (p.pid, p)).collect();
    let total = elapsed_secs * cores as f64;
    let mut rows: Vec<CpuRow> = now
        .iter()
        .filter(|p| p.pid != 0)
        .map(|p| {
            let pct = (|| {
                if total.is_nan() || total <= 0.0 {
                    return None;
                }
                let was = prev.get(&p.pid)?;
                // The same process, not a new one that got the pid.
                let same = match (was.created, p.created) {
                    (Some(a), Some(b)) => a == b,
                    _ => was.name.eq_ignore_ascii_case(&p.name),
                };
                if !same {
                    return None;
                }
                let used = (p.cpu_secs? - was.cpu_secs?).max(0.0);
                Some((used * 100.0 / total).clamp(0.0, 100.0))
            })();
            CpuRow { pid: p.pid, name: p.name.clone(), created: p.created, pct }
        })
        .collect();
    rows = visible_cpu(rows, show_all);
    rows.sort_by(|a, b| {
        let (x, y) = (a.pct.unwrap_or(-1.0), b.pct.unwrap_or(-1.0));
        y.total_cmp(&x).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then(a.pid.cmp(&b.pid))
    });
    rows
}

/// The rows "Show all processes" lets through: all of them when ticked,
/// else only those above 1%.
pub fn visible_cpu(rows: Vec<CpuRow>, show_all: bool) -> Vec<CpuRow> {
    if show_all {
        return rows;
    }
    rows.into_iter().filter(|r| r.pct.is_some_and(|v| v > CPU_MIN_PCT)).collect()
}

/// CPU on that screen is shown in whole numbers (Arif, 21 Dec).
pub fn cpu_text(pct: Option<f64>) -> String {
    match pct {
        Some(v) => format!("{:.0}%", v.clamp(0.0, 100.0)),
        None => "-".to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillAction {
    /// Ask its windows to close, as Task Manager's End task does; a
    /// process with no window is ended.
    EndTask,
    /// End the process at once (Del).
    Kill,
    /// End the process and every process it started (Shift+Del).
    KillTree,
}

impl KillAction {
    pub fn label(self) -> &'static str {
        match self {
            KillAction::EndTask => "End task",
            KillAction::Kill => "Kill process",
            KillAction::KillTree => "Kill process tree",
        }
    }
}

/// The shortcut keys on the CPU and Memory screens: Del kills, Shift+Del
/// kills the tree. Ctrl or Alt with Del is left to Windows.
pub fn shortcut(delete: bool, shift: bool, ctrl_or_alt: bool) -> Option<KillAction> {
    match (delete, shift, ctrl_or_alt) {
        (true, false, false) => Some(KillAction::Kill),
        (true, true, false) => Some(KillAction::KillTree),
        _ => None,
    }
}

/// A process to end, with its start time so a reused pid is never hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub pid: u32,
    pub name: String,
    pub created: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Windows itself (critical, or in the "Windows operating system" row).
    Windows(String),
    /// This app.
    Itself,
    /// Not running any more.
    Gone,
}

pub fn refusal_text(r: &Refusal) -> String {
    match r {
        Refusal::Windows(name) => format!(
            "{name} is part of Windows. Ending it could make Windows stop working or restart, so this app won't end it."
        ),
        Refusal::Itself => "To close Mecres Resource Monitor, right-click its tray icon and pick Exit.".to_string(),
        Refusal::Gone => "That process isn't running any more.".to_string(),
    }
}

/// What to end, children before parents. `roots` are the pids of the
/// selected row (one process, or a group's processes). Refuses the whole
/// action when any of it is Windows or this app.
pub fn plan(action: KillAction, roots: &[u32], procs: &[Proc], paths: &OsPaths, self_pid: u32) -> Result<Vec<Target>, Refusal> {
    let owners = classify(procs, paths);
    let by_pid: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let mut start: Vec<usize> = Vec::new();
    for pid in roots {
        if let Some(&i) = by_pid.get(pid) {
            if !start.contains(&i) {
                start.push(i);
            }
        }
    }
    if start.is_empty() {
        return Err(Refusal::Gone);
    }
    let order: Vec<usize> = if action == KillAction::KillTree {
        let parent = parents(procs);
        let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
        for (c, p) in parent.iter().enumerate() {
            if let Some(p) = p {
                kids.entry(*p).or_default().push(c);
            }
        }
        // Depth-first, each process after all of its descendants.
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for &r in &start {
            let mut stack = vec![(r, false)];
            while let Some((i, expanded)) = stack.pop() {
                if expanded {
                    out.push(i);
                    continue;
                }
                if !seen.insert(i) {
                    continue;
                }
                stack.push((i, true));
                for &k in kids.get(&i).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if !seen.contains(&k) {
                        stack.push((k, false));
                    }
                }
            }
        }
        out
    } else {
        start
    };
    for &i in &order {
        let p = &procs[i];
        if p.pid == self_pid {
            return Err(Refusal::Itself);
        }
        if is_critical(p) || owners[i] == Owner::Os {
            return Err(Refusal::Windows(p.name.clone()));
        }
    }
    Ok(order.into_iter().map(|i| Target { pid: procs[i].pid, name: procs[i].name.clone(), created: procs[i].created }).collect())
}

/// One step of End task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Ask this process's windows to close (WM_CLOSE).
    Close(u32),
    /// End this process.
    Terminate(u32),
}

/// End task: processes with a window are asked to close (they can still
/// ask to save); when none of them has a window, they are ended. Kill and
/// Kill process tree always end.
pub fn steps(action: KillAction, targets: &[Target], with_windows: &HashSet<u32>) -> Vec<Step> {
    let any_window = targets.iter().any(|t| with_windows.contains(&t.pid));
    targets
        .iter()
        .filter_map(|t| match action {
            KillAction::EndTask if any_window => with_windows.contains(&t.pid).then_some(Step::Close(t.pid)),
            _ => Some(Step::Terminate(t.pid)),
        })
        .collect()
}

/// The warning shown before ending: which windows may lose unsaved work,
/// as "Window title - process name" lines (Arif, 21 Dec).
pub fn warning(action: KillAction, targets: &[Target], windows: &[(String, String)]) -> (String, String) {
    const MAX_LINES: usize = 12;
    let what = match targets {
        [one] => one.name.clone(),
        many => format!("{} processes", many.len()),
    };
    let main = format!("{} {what}?", action.label());
    let mut body = String::new();
    if windows.is_empty() {
        body.push_str("Unsaved work in it may be lost.");
    } else {
        body.push_str("All unsaved work may be lost in:\n");
        let mut seen = HashSet::new();
        let lines: Vec<String> = windows
            .iter()
            .map(|(t, n)| format!("{} - {}", one_line(t), n))
            .filter(|l| seen.insert(l.clone()))
            .collect();
        for l in lines.iter().take(MAX_LINES) {
            body.push_str(l);
            body.push('\n');
        }
        if lines.len() > MAX_LINES {
            body.push_str(&format!("and {} more windows\n", lines.len() - MAX_LINES));
        }
    }
    if action == KillAction::KillTree && targets.len() > 1 {
        body.push_str(&format!("\nThis ends {} processes.", targets.len()));
    }
    (main, body.trim_end().to_string())
}

/// A window title on one line, at most 80 characters.
fn one_line(t: &str) -> String {
    let flat: String = t.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let flat = flat.trim();
    if flat.chars().count() > 80 {
        format!("{}...", flat.chars().take(77).collect::<String>())
    } else {
        flat.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = "C:\\Windows";
    fn paths() -> OsPaths {
        OsPaths {
            windows: W.into(),
            programs: vec![
                "C:\\Program Files".into(),
                "C:\\Program Files (x86)".into(),
                "C:\\Users\\arif\\AppData\\Local".into(),
                "C:\\Users\\arif\\AppData\\Local\\Programs".into(),
            ],
            os_dirs: vec!["C:\\ProgramData\\Microsoft\\Windows Defender".into()],
        }
    }

    fn p(pid: u32, ppid: u32, name: &str, path: Option<&str>, mem: u64) -> Proc {
        Proc { pid, ppid, name: name.into(), path: path.map(String::from), created: Some(pid as u64), cpu_secs: Some(0.0), mem: Some(mem) }
    }

    fn os_base() -> Vec<Proc> {
        vec![
            Proc { pid: 0, name: "System Idle Process".into(), ..Default::default() },
            Proc { pid: 4, name: "System".into(), mem: Some(100), created: Some(1), ..Default::default() },
            Proc { pid: 120, ppid: 4, name: "Registry".into(), mem: Some(50), created: Some(2), ..Default::default() },
            Proc { pid: 500, ppid: 4, name: "smss.exe".into(), created: Some(3), ..Default::default() },
            Proc { pid: 600, ppid: 590, name: "csrss.exe".into(), created: Some(4), ..Default::default() },
            Proc { pid: 700, ppid: 590, name: "wininit.exe".into(), created: Some(5), ..Default::default() },
            p(800, 700, "services.exe", None, 0),
            p(900, 800, "svchost.exe", Some("C:\\Windows\\System32\\svchost.exe"), 30),
            p(901, 800, "svchost.exe", Some("C:\\WINDOWS\\system32\\svchost.exe"), 40),
            p(950, 900, "dwm.exe", Some("C:\\Windows\\System32\\dwm.exe"), 60),
            p(1000, 9999, "explorer.exe", Some("C:\\Windows\\explorer.exe"), 120),
            // Defender is protected: no path, started by services.
            p(1100, 800, "MsMpEng.exe", None, 200),
            // Or with a path in its own folder.
            p(1101, 800, "NisSrv.exe", Some("C:\\ProgramData\\Microsoft\\Windows Defender\\Platform\\4.18\\NisSrv.exe"), 10),
        ]
    }

    fn label_of(g: &[Group], pid: u32) -> &str {
        &g.iter().find(|x| x.members.iter().any(|m| m.pid == pid)).unwrap().label
    }

    #[test]
    fn windows_processes_are_one_row() {
        let g = group_memory(&os_base(), &paths());
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].label, OS_LABEL);
        assert!(g[0].os);
        // pid 0 is idle time, not listed.
        assert_eq!(g[0].members.len(), os_base().len() - 1);
        assert_eq!(g[0].mem, 100 + 50 + 30 + 40 + 60 + 120 + 200 + 10);
    }

    #[test]
    fn a_browser_with_dozens_of_children_is_one_row() {
        let mut v = os_base();
        let chrome = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
        v.push(p(2000, 1000, "chrome.exe", Some(chrome), 300));
        for i in 0..40 {
            v.push(p(2001 + i, 2000, "chrome.exe", Some(chrome), 10));
        }
        // A crash helper with another name, same install folder.
        v.push(p(2100, 2000, "chrome_crashpad_handler.exe", Some("C:\\Program Files\\Google\\Chrome\\Application\\crashpad.exe"), 5));
        let g = group_memory(&v, &paths());
        let c = g.iter().find(|x| x.key.contains("chrome")).unwrap();
        assert_eq!(c.members.len(), 42);
        assert_eq!(c.mem, 300 + 400 + 5);
        // Two exe names: the row is named after the folder ("Chrome"), not "Google".
        assert_eq!(c.label, "Chrome");
        assert_eq!(c.members[0].pid, 2000, "biggest first");
        assert_eq!(g[0].key, c.key, "the browser uses the most memory here");
        // Edge is under Microsoft too, but is its own app.
        let mut v2 = v.clone();
        v2.push(p(3000, 1000, "msedge.exe", Some("C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"), 50));
        v2.push(p(3001, 3000, "msedgewebview2.exe", Some("C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\x.exe"), 5));
        let g2 = group_memory(&v2, &paths());
        assert_eq!(label_of(&g2, 3000), "msedge");
        assert_eq!(label_of(&g2, 3001), "msedgewebview2");
    }

    #[test]
    fn a_service_and_its_user_app_are_one_row() {
        let mut v = os_base();
        v.push(p(4000, 800, "TeamViewer_Service.exe", Some("C:\\Program Files\\TeamViewer\\TeamViewer_Service.exe"), 20));
        v.push(p(4001, 1000, "TeamViewer.exe", Some("C:\\Program Files\\TeamViewer\\TeamViewer.exe"), 80));
        v.push(p(4002, 4001, "tv_x64.exe", Some("C:\\Program Files\\TeamViewer\\x64\\tv_x64.exe"), 5));
        v.push(p(4100, 800, "LMIGuardianSvc.exe", Some("C:\\Program Files (x86)\\LogMeIn\\x64\\LMIGuardianSvc.exe"), 10));
        v.push(p(4101, 1000, "LogMeIn.exe", Some("C:\\Program Files (x86)\\LogMeIn\\x64\\LogMeIn.exe"), 10));
        v.push(p(4200, 800, "g2mcomm.exe", Some("C:\\Program Files (x86)\\GoToMyPC\\g2mcomm.exe"), 7));
        v.push(p(4201, 1000, "g2svc.exe", Some("C:\\Program Files (x86)\\GoToMyPC\\g2svc.exe"), 3));
        let g = group_memory(&v, &paths());
        let tv = g.iter().find(|x| x.label == "TeamViewer").unwrap();
        assert_eq!(tv.members.len(), 3);
        assert_eq!(tv.mem, 105);
        assert!(!tv.os);
        assert_eq!(label_of(&g, 4100), label_of(&g, 4101));
        assert_eq!(label_of(&g, 4200), "GoToMyPC");
        assert_eq!(label_of(&g, 4201), "GoToMyPC");
    }

    #[test]
    fn local_app_data_programs_and_odd_places() {
        let mut v = os_base();
        v.push(p(5000, 1000, "Code.exe", Some("C:\\Users\\arif\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe"), 90));
        v.push(p(5001, 5000, "Code.exe", Some("C:\\Users\\arif\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe"), 90));
        v.push(p(5100, 1000, "Teams.exe", Some("C:\\Users\\arif\\AppData\\Local\\Microsoft\\Teams\\current\\Teams.exe"), 50));
        v.push(p(5200, 1000, "tool.exe", Some("D:\\Tools\\tool.exe"), 5));
        v.push(p(5300, 1000, "setup.exe", Some("C:\\setup.exe"), 5));
        v.push(p(5400, 1000, "loose.exe", Some("C:\\Program Files\\loose.exe"), 5));
        let g = group_memory(&v, &paths());
        assert_eq!(label_of(&g, 5000), "Code");
        assert_eq!(g.iter().find(|x| x.label == "Code").unwrap().members.len(), 2);
        assert_eq!(label_of(&g, 5100), "Teams");
        assert_eq!(label_of(&g, 5200), "tool");
        assert_eq!(label_of(&g, 5300), "setup");
        assert_eq!(label_of(&g, 5400), "loose");
        assert_ne!(label_of(&g, 5300), OS_LABEL);
    }

    #[test]
    fn unreadable_processes_follow_their_parent() {
        let mut v = os_base();
        let app = "C:\\Program Files\\Game\\game.exe";
        v.push(p(6000, 1000, "game.exe", Some(app), 500));
        // Anti-cheat helper we can't open, started by the game: the game's.
        v.push(p(6001, 6000, "anticheat.exe", None, 0));
        // A grandchild with no path either.
        v.push(p(6002, 6001, "helper.exe", None, 0));
        // conhost under the Windows folder, started by the game: the game's.
        v.push(p(6003, 6000, "conhost.exe", Some("C:\\Windows\\System32\\conhost.exe"), 3));
        // An unreadable process whose parent ended: Windows' row.
        v.push(p(6100, 31337, "mystery.exe", None, 0));
        // cmd started from Explorer: Windows' row (Explorer is Windows).
        v.push(p(6200, 1000, "cmd.exe", Some("C:\\Windows\\System32\\cmd.exe"), 2));
        let g = group_memory(&v, &paths());
        let game = g.iter().find(|x| x.label == "Game").unwrap();
        let pids: Vec<u32> = game.members.iter().map(|m| m.pid).collect();
        for want in [6000, 6001, 6002, 6003] {
            assert!(pids.contains(&want), "{want} in the game's row");
        }
        assert_eq!(label_of(&g, 6100), OS_LABEL);
        assert_eq!(label_of(&g, 6200), OS_LABEL);
    }

    #[test]
    fn a_reused_parent_pid_is_not_a_parent() {
        let app = "C:\\Program Files\\Game\\game.exe";
        let mut child = p(7001, 7000, "helper.exe", None, 0);
        child.created = Some(10);
        // pid 7000 now belongs to a game that started after the helper.
        let mut later = p(7000, 1000, "game.exe", Some(app), 9);
        later.created = Some(20);
        let mut v = os_base();
        v.push(later);
        v.push(child);
        let g = group_memory(&v, &paths());
        assert_eq!(label_of(&g, 7001), OS_LABEL);
        let plan = plan(KillAction::KillTree, &[7000], &v, &paths(), 1);
        assert_eq!(plan.unwrap().iter().map(|t| t.pid).collect::<Vec<_>>(), vec![7000], "the helper isn't its child");
    }

    #[test]
    fn parent_cycles_end() {
        // Pid reuse can make a loop with no start times to break it.
        let mut a = p(8000, 8001, "a.exe", None, 1);
        let mut b = p(8001, 8000, "b.exe", None, 1);
        a.created = None;
        b.created = None;
        let mut self_loop = p(8002, 8002, "c.exe", None, 1);
        self_loop.created = None;
        let v = vec![a, b, self_loop];
        let o = classify(&v, &paths());
        assert_eq!(o, vec![Owner::Os, Owner::Os, Owner::Os]);
        let g = group_memory(&v, &paths());
        assert_eq!(g.len(), 1);
        // A tree kill of a loop visits each once and stops.
        let mut app_a = v.clone();
        app_a[0].path = Some("D:\\x\\a.exe".into());
        app_a[1].path = Some("D:\\x\\b.exe".into());
        let t = plan(KillAction::KillTree, &[8000], &app_a, &paths(), 1).unwrap();
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn empty_and_odd_input() {
        assert!(group_memory(&[], &paths()).is_empty());
        assert!(classify(&[], &OsPaths::default()).is_empty());
        // No known folders at all: every readable app is its own folder.
        let v = vec![p(10, 4, "x.exe", Some("E:\\x.exe"), 1), p(11, 4, "y.exe", Some(""), 1)];
        let g = group_memory(&v, &OsPaths::default());
        assert_eq!(g.len(), 2);
        assert!(!is_under("C:\\Windows", "C:\\Windows"));
        assert!(is_under("c:/windows/x.exe", "C:\\Windows"));
        assert!(!is_under("C:\\WindowsApps\\x.exe", "C:\\Windows"));
        assert!(!is_under("C:\\x.exe", ""));
    }

    #[test]
    fn same_name_label_and_mixed_label() {
        let v = vec![
            p(10, 1, "Slack.exe", Some("C:\\Users\\arif\\AppData\\Local\\slack\\app-4.1\\slack.exe"), 5),
            p(11, 10, "slack.exe", Some("C:\\Users\\arif\\AppData\\Local\\slack\\app-4.1\\slack.exe"), 5),
        ];
        let g = group_memory(&v, &paths());
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].label, "Slack");
        assert_eq!(exe_stem("a.EXE"), "a");
        assert_eq!(exe_stem(".exe"), ".exe");
        assert_eq!(exe_stem("System"), "System");
        // Names ending in letters of several bytes don't panic.
        assert_eq!(exe_stem("\u{e9}\u{20ac}"), "\u{e9}\u{20ac}");
        assert_eq!(exe_stem("\u{65e5}\u{672c}.exe"), "\u{65e5}\u{672c}");
    }

    fn cpu(pid: u32, name: &str, created: u64, secs: f64) -> Proc {
        Proc { pid, name: name.into(), created: Some(created), cpu_secs: Some(secs), ..Default::default() }
    }

    #[test]
    fn cpu_list_is_not_grouped_and_hides_quiet_processes() {
        let before = vec![cpu(1, "chrome.exe", 1, 10.0), cpu(2, "chrome.exe", 2, 10.0), cpu(3, "idle.exe", 3, 1.0), cpu(4, "low.exe", 4, 1.0)];
        let now = vec![cpu(1, "chrome.exe", 1, 12.0), cpu(2, "chrome.exe", 2, 10.4), cpu(3, "idle.exe", 3, 1.0), cpu(4, "low.exe", 4, 1.02)];
        // 1 s on 4 cores.
        let r = cpu_rows(&before, &now, 1.0, 4, false);
        assert_eq!(r.iter().map(|x| x.pid).collect::<Vec<_>>(), vec![1, 2], "two chrome rows, not one");
        assert!((r[0].pct.unwrap() - 50.0).abs() < 1e-9);
        assert!((r[1].pct.unwrap() - 10.0).abs() < 1e-9);
        let all = cpu_rows(&before, &now, 1.0, 4, true);
        assert_eq!(all.len(), 4);
        // Unticking "Show all processes" filters the same rows, in order.
        assert_eq!(visible_cpu(all.clone(), false), r);
        assert_eq!(visible_cpu(all.clone(), true), all);
        assert_eq!(all.last().unwrap().pid, 3, "0% last");
        // Exactly 1% is not "more than 1%".
        let r = cpu_rows(&[cpu(9, "a", 9, 0.0)], &[cpu(9, "a", 9, 1.0)], 25.0, 4, false);
        assert!(r.is_empty());
    }

    #[test]
    fn cpu_list_skips_reused_pids_and_bad_input() {
        let before = vec![cpu(1, "old.exe", 1, 1.0)];
        let now = vec![cpu(1, "new.exe", 50, 9.0), Proc { pid: 2, name: "csrss.exe".into(), ..Default::default() }];
        let all = cpu_rows(&before, &now, 1.0, 1, true);
        assert!(all.iter().all(|r| r.pct.is_none()));
        assert_eq!(all.len(), 2);
        assert!(cpu_rows(&before, &now, 1.0, 1, false).is_empty());
        assert!(cpu_rows(&before, &before, 0.0, 1, false).is_empty());
        assert!(cpu_rows(&before, &before, f64::NAN, 1, false).is_empty());
        assert!(cpu_rows(&before, &before, 1.0, 0, false).is_empty());
        // Time going backwards counts as zero; more than the machine is 100.
        let r = cpu_rows(&[cpu(5, "a", 5, 9.0)], &[cpu(5, "a", 5, 1.0)], 1.0, 1, true);
        assert_eq!(r[0].pct, Some(0.0));
        let r = cpu_rows(&[cpu(5, "a", 5, 0.0)], &[cpu(5, "a", 5, 99.0)], 1.0, 1, true);
        assert_eq!(r[0].pct, Some(100.0));
        // Without start times, the name decides.
        let mut x = cpu(6, "a", 0, 0.0);
        x.created = None;
        let mut y = cpu(6, "A", 0, 0.5);
        y.created = None;
        assert_eq!(cpu_rows(&[x], &[y], 1.0, 1, false)[0].pct, Some(50.0));
    }

    #[test]
    fn whole_number_cpu() {
        assert_eq!(cpu_text(Some(12.6)), "13%");
        assert_eq!(cpu_text(Some(0.2)), "0%");
        assert_eq!(cpu_text(Some(250.0)), "100%");
        assert_eq!(cpu_text(None), "-");
    }

    #[test]
    fn shortcuts() {
        assert_eq!(shortcut(true, false, false), Some(KillAction::Kill));
        assert_eq!(shortcut(true, true, false), Some(KillAction::KillTree));
        assert_eq!(shortcut(true, false, true), None, "Ctrl+Alt+Del is Windows'");
        assert_eq!(shortcut(false, true, false), None);
    }

    fn app_tree() -> Vec<Proc> {
        let app = "C:\\Program Files\\App\\app.exe";
        let mut v = os_base();
        v.push(p(100, 1000, "app.exe", Some(app), 1));
        v.push(p(101, 100, "app.exe", Some(app), 1));
        v.push(p(102, 101, "app.exe", Some(app), 1));
        v.push(p(103, 100, "worker.exe", Some(app), 1));
        v
    }

    #[test]
    fn tree_kill_goes_children_first() {
        let v = app_tree();
        let t = plan(KillAction::KillTree, &[100], &v, &paths(), 1).unwrap();
        let order: Vec<u32> = t.iter().map(|x| x.pid).collect();
        assert_eq!(order.len(), 4);
        assert_eq!(*order.last().unwrap(), 100, "the root last");
        let pos = |pid: u32| order.iter().position(|x| *x == pid).unwrap();
        assert!(pos(102) < pos(101), "grandchild before child");
        assert!(pos(101) < pos(100));
        assert_eq!(t[0].created, Some(t[0].pid as u64));
        // Kill only the one.
        let one = plan(KillAction::Kill, &[101], &v, &paths(), 1).unwrap();
        assert_eq!(one.iter().map(|x| x.pid).collect::<Vec<_>>(), vec![101]);
        // A group (several roots) with overlap is listed once each.
        let g = plan(KillAction::KillTree, &[100, 101, 100], &v, &paths(), 1).unwrap();
        assert_eq!(g.len(), 4);
    }

    #[test]
    fn windows_and_this_app_are_refused() {
        let v = app_tree();
        for pid in [0u32, 4, 120, 500, 600, 700, 800, 900, 950, 1000, 1100, 1101] {
            let r = plan(KillAction::Kill, &[pid], &v, &paths(), 1);
            if pid == 0 {
                // Not in the list (idle is skipped by nobody here, but it's critical).
                assert!(matches!(r, Err(Refusal::Windows(_))), "{pid}");
            } else {
                assert!(matches!(r, Err(Refusal::Windows(_))), "{pid} must be refused");
            }
        }
        assert_eq!(plan(KillAction::Kill, &[101], &v, &paths(), 101), Err(Refusal::Itself));
        // A tree that reaches this app is refused as a whole.
        assert_eq!(plan(KillAction::KillTree, &[100], &v, &paths(), 103), Err(Refusal::Itself));
        assert_eq!(plan(KillAction::Kill, &[424242], &v, &paths(), 1), Err(Refusal::Gone));
        assert_eq!(plan(KillAction::Kill, &[], &v, &paths(), 1), Err(Refusal::Gone));
        // Killing Explorer's tree would take Windows' row with it.
        assert!(matches!(plan(KillAction::KillTree, &[1000], &v, &paths(), 1), Err(Refusal::Windows(_))));
        for r in [Refusal::Windows("csrss.exe".into()), Refusal::Itself, Refusal::Gone] {
            assert!(!refusal_text(&r).is_empty());
        }
        assert!(refusal_text(&Refusal::Windows("lsass.exe".into())).contains("lsass.exe"));
    }

    #[test]
    fn end_task_closes_windows_first() {
        let t = vec![
            Target { pid: 1, name: "a".into(), created: None },
            Target { pid: 2, name: "a".into(), created: None },
        ];
        let w: HashSet<u32> = [2].into_iter().collect();
        assert_eq!(steps(KillAction::EndTask, &t, &w), vec![Step::Close(2)]);
        assert_eq!(steps(KillAction::EndTask, &t, &HashSet::new()), vec![Step::Terminate(1), Step::Terminate(2)]);
        assert_eq!(steps(KillAction::Kill, &t, &w), vec![Step::Terminate(1), Step::Terminate(2)]);
        assert_eq!(steps(KillAction::KillTree, &t, &w).len(), 2);
    }

    #[test]
    fn warning_lists_windows() {
        let t = vec![Target { pid: 1, name: "WINWORD.EXE".into(), created: None }];
        let w = vec![
            ("Report.docx - Word".to_string(), "WINWORD.EXE".to_string()),
            ("Report.docx - Word".to_string(), "WINWORD.EXE".to_string()),
            ("Letter\r\nline two".to_string(), "WINWORD.EXE".to_string()),
        ];
        let (main, body) = warning(KillAction::Kill, &t, &w);
        assert_eq!(main, "Kill process WINWORD.EXE?");
        assert!(body.starts_with("All unsaved work may be lost in:\n"));
        assert!(body.contains("Report.docx - Word - WINWORD.EXE"));
        assert_eq!(body.matches("Report.docx").count(), 1, "duplicates once");
        assert!(body.contains("Letter  line two - WINWORD.EXE"), "one line each");
        let (_, none) = warning(KillAction::EndTask, &t, &[]);
        assert!(none.contains("may be lost"));
        let many: Vec<(String, String)> = (0..20).map(|i| (format!("Doc {i}"), "x.exe".to_string())).collect();
        let t3: Vec<Target> = (0..3).map(|i| Target { pid: i, name: "x".into(), created: None }).collect();
        let (main, body) = warning(KillAction::KillTree, &t3, &many);
        assert_eq!(main, "Kill process tree 3 processes?");
        assert!(body.contains("and 8 more windows"));
        assert!(body.contains("This ends 3 processes."));
        let long = "x".repeat(300);
        let (_, b) = warning(KillAction::Kill, &t, &[(long, "y".into())]);
        assert!(b.lines().all(|l| l.chars().count() < 100));
    }
}
