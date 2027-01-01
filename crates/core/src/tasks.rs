//! The process lists on the Memory and CPU screens, and End task / Kill
//! process / Kill process tree.
//!
//! Memory groups processes into apps (owner, 21 Dec): a browser's many
//! helpers become one row, an app's service (running as SYSTEM) and its
//! user part become one row, and everything Windows runs for itself becomes
//! one "Windows operating system" row. CPU lists every process on its own.
//! What counts as Windows is decided by signature and folder (see `origin`),
//! so other companies' services and drivers get rows of their own.
//! A background program (one with no window) goes under the app that started
//! it, even when what started it has closed since (see `starters`).
//!
//! Everything here is pure; the Windows layer reads the processes and does
//! the ending. Process names and paths are shown on screen only: they are
//! never logged or sent.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::origin::{self, Facts, Signer};

/// One process at one moment, as the Windows layer read it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Proc {
    pub pid: u32,
    /// The parent's pid when this process started. The parent may have
    /// ended since, and its pid may now belong to another program.
    pub ppid: u32,
    /// "chrome.exe".
    pub name: String,
    /// The exe's full path. None for the few that have no file (System,
    /// Registry) or whose file Windows won't name.
    pub path: Option<String>,
    /// Who signed the exe and whose it says it is. None until it's checked.
    pub facts: Option<Arc<Facts>>,
    /// For svchost.exe: the services' own files, when known.
    pub hosted: Vec<Hosted>,
    /// When it started (any clock that only goes forward; Windows FILETIME).
    /// With the pid it tells one process from a later one that got its pid.
    pub created: Option<u64>,
    /// CPU time used so far, in seconds.
    pub cpu_secs: Option<f64>,
    /// Memory in use (working set), in bytes.
    pub mem: Option<u64>,
    /// The account it runs as ("System" for Windows' own).
    pub user: Option<String>,
    /// It has, or had, a window of its own: an app someone uses, not a
    /// background program.
    pub windowed: bool,
    /// The nearest program it comes from that still runs, as (pid, start
    /// time), when `starters` remembers it.
    pub starter: Option<(u32, u64)>,
    /// The name of what started it, when that has closed.
    pub closed_starter: Option<String>,
    /// What started it closed before this app could see it.
    pub starter_unknown: bool,
    /// What a java, node or python runs: "Gradle".
    pub runs: Option<String>,
}

impl Proc {
    /// "java (Gradle)".
    fn title(&self) -> String {
        titled(exe_stem(&self.name), self.runs.as_deref())
    }
}

/// A program's name, and what it runs when that's known.
pub fn titled(name: &str, runs: Option<&str>) -> String {
    runs.map_or_else(|| name.to_string(), |r| format!("{name} ({r})"))
}

/// Where a program came from, when that isn't Windows or its own app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// Another app, by its row's name.
    By(String),
    /// Something that has closed.
    Closed(String),
    /// Something that closed before this app could see it.
    Unknown,
}

impl std::fmt::Display for Start {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Start::By(a) => f.write_str(&crate::i18n::trf("started by {0}", &[a])),
            Start::Closed(n) => f.write_str(&crate::i18n::trf("started by {0}, now closed", &[n])),
            Start::Unknown => f.write_str(crate::i18n::tr("started by a program that has closed")),
        }
    }
}

/// A service's file (its DLL) that a svchost.exe runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Hosted {
    pub path: String,
    /// None until it's checked.
    pub facts: Option<Arc<Facts>>,
}

/// Folders that tell apps apart. `windows`: "C:\Windows". `programs`: the
/// places apps install to (Program Files, Program Files (x86),
/// %LOCALAPPDATA%\Programs, %LOCALAPPDATA%, %APPDATA%, %ProgramData%).
#[derive(Debug, Clone, Default)]
pub struct OsPaths {
    pub windows: String,
    pub programs: Vec<String>,
    /// Other folders of Windows' own programs (Windows Defender's), treated
    /// like the Windows folder.
    pub os_dirs: Vec<String>,
}

impl OsPaths {
    /// Whether a file here would be part of Windows if its signature says so:
    /// only these files are worth checking.
    pub fn claims_os(&self, path: &str) -> bool {
        (!self.windows.is_empty() && is_under(path, &self.windows))
            || self.os_dirs.iter().any(|d| is_under(path, d))
            || self.package_of(path).is_some_and(|folder| folder.to_lowercase().ends_with(origin::WINDOWS_PACKAGES))
    }

    /// Whether this is where Microsoft installs WebView2, the part of Edge
    /// that shows web pages inside other programs. Only administrators can
    /// put files there. Its signature is worth checking too.
    pub fn claims_web_view(&self, path: &str) -> bool {
        let installed = |b: &&String| segs(b).last().is_some_and(|l| l.to_lowercase().starts_with("program files"));
        parts(path).last().is_some_and(|n| n.eq_ignore_ascii_case("msedgewebview2.exe"))
            && self.programs.iter().filter(installed).any(|b| is_under(path, &format!("{b}\\Microsoft\\EdgeWebView\\Application")))
    }

    /// The Store package folder an exe under Program Files\WindowsApps is in.
    /// Users can't write there.
    fn package_of<'a>(&self, path: &'a str) -> Option<&'a str> {
        self.programs.iter().filter(|b| is_under(path, b)).find_map(|b| {
            let (parts, base) = (segs(path), segs(b));
            let n = base.len();
            let installed = base.last()?.to_lowercase().starts_with("program files");
            (installed && parts.len() > n + 2 && parts[n].eq_ignore_ascii_case("windowsapps")).then(|| parts[n + 1])
        })
    }

    /// Whether the file is somewhere only Windows and administrators can put
    /// files, and not among other companies' drivers.
    fn is_protected(&self, path: &str) -> bool {
        if !self.claims_os(path) {
            return false;
        }
        let rel = self.in_windows(path);
        !rel.is_some_and(|r| origin::is_loose(&r) || r.to_lowercase().starts_with("system32\\driverstore\\"))
    }

    /// The path below the Windows folder.
    fn in_windows(&self, path: &str) -> Option<String> {
        (!self.windows.is_empty() && is_under(path, &self.windows)).then(|| segs(path)[segs(&self.windows).len()..].join("\\"))
    }
}

pub const OS_LABEL: &str = crate::i18n::n_("Windows operating system");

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
    /// The app's key: its install folder, Store package or maker, lower case.
    App(String),
}

fn parts(p: &str) -> impl Iterator<Item = &str> {
    p.split(['\\', '/']).filter(|s| !s.is_empty())
}

fn segs(p: &str) -> Vec<&str> {
    parts(p).collect()
}

/// Whether `path` is inside `dir` (whole folder names, case ignored).
pub fn is_under(path: &str, dir: &str) -> bool {
    // Called many times for every process, so it makes no lists.
    let mut a = parts(path);
    let mut b = parts(dir).peekable();
    b.peek().is_some() && b.all(|y| a.next().is_some_and(|x| x.eq_ignore_ascii_case(y))) && a.next().is_some()
}

/// The app folder of an exe outside Windows, as (key, display name). The key
/// leaves out which install place it's in, so the 32-bit and 64-bit parts of
/// one app ("Program Files\Dell", "Program Files (x86)\Dell") share a row.
fn app_folder(path: &str, paths: &OsPaths) -> (String, String) {
    let parts = segs(path);
    // The longest place wins: %LOCALAPPDATA%\Programs over %LOCALAPPDATA%.
    let base = paths.programs.iter().filter(|b| is_under(path, b)).map(|b| segs(b).len()).max();
    // parts[n] is the first folder under the base; the exe is the last part.
    // An exe right in the base is named by its folder below.
    if let Some(n) = base.filter(|n| parts.len() >= n + 2) {
        let mut take = n + 1;
        if UMBRELLAS.contains(&parts[n].to_lowercase().as_str()) && parts.len() >= n + 3 {
            take = n + 2;
            // A Store app, or its data folder: the version is no part of it.
            if let Some((key, name)) = origin::package(parts[n + 1]) {
                return (format!("package:{key}"), name);
            }
        }
        return (parts[n..take].join("\\").to_lowercase(), parts[take - 1].to_string());
    }
    // Anywhere else: the exe's own folder.
    let dir = &parts[..parts.len().saturating_sub(1)];
    let name = dir.last().copied().unwrap_or("");
    (dir.join("\\").to_lowercase(), name.to_string())
}

/// The row of a file in Windows' folders that isn't Windows' own (a driver's
/// program, a vendor's service): its maker's, or else its own.
fn maker(path: &str, facts: &Facts) -> (String, String) {
    let name = match &facts.signer {
        Some(Signer::Other(n)) if !n.is_empty() => n.as_str(),
        _ => facts.company.as_str(),
    };
    let key = origin::company_key(name);
    // Only Microsoft's signature makes a file Microsoft's, and this has none.
    if key.is_empty() || origin::is_microsoft(name) {
        return by_name(path);
    }
    (format!("{MAKER}{key}"), origin::company_label(name))
}

/// A row for one exe alone.
fn by_name(path: &str) -> (String, String) {
    let file = segs(path).last().copied().unwrap_or("");
    (format!("exe:{}", path.to_lowercase()), exe_stem(file).to_string())
}

const MAKER: &str = "maker:";

fn exe_stem(name: &str) -> &str {
    let n = name.len();
    // `get` and not slicing: a name can end in letters of several bytes.
    match (n > 4).then(|| name.get(n - 4..)).flatten() {
        Some(ext) if ext.eq_ignore_ascii_case(".exe") => &name[..n - 4],
        _ => name,
    }
}

/// Windows' critical processes. A program elsewhere that merely calls itself
/// lsass.exe is not one of them.
fn is_critical(p: &Proc, paths: &OsPaths) -> bool {
    p.pid == 0
        || p.pid == 4
        || (CRITICAL.contains(&p.name.to_lowercase().as_str()) && real_path(p).is_none_or(|x| paths.is_protected(x)))
}

fn real_path(p: &Proc) -> Option<&str> {
    p.path.as_deref().filter(|x| parts(x).next().is_some())
}

/// Microsoft's own WebView2, proven by its place and signature. It never
/// runs for itself, so it belongs to whatever started it, Windows included
/// (the search box). A program that only has the name keeps its own row.
fn is_web_view(p: &Proc, paths: &OsPaths) -> bool {
    let signer = p.facts.as_deref().and_then(|f| f.signer.as_ref());
    matches!(signer, Some(Signer::Windows | Signer::Microsoft)) && real_path(p).is_some_and(|x| paths.claims_web_view(x))
}

/// A file with a Windows name in a Windows folder that couldn't be proven to
/// be Windows' (say, a damaged signature catalogue). It isn't shown as
/// Windows, but this app won't end it either.
fn is_doubtful(p: &Proc, paths: &OsPaths) -> bool {
    let unproven = !matches!(p.facts.as_deref().and_then(|f| f.signer.as_ref()), None | Some(Signer::Windows | Signer::Microsoft));
    unproven && origin::is_known_name(&p.name) && real_path(p).is_some_and(|x| paths.is_protected(x))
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

/// Like `parents`, and where the parent has closed, the nearest program
/// before it that still runs.
fn sources(procs: &[Proc]) -> Vec<Option<usize>> {
    let mut up = parents(procs);
    if procs.iter().any(|p| p.starter.is_some()) {
        let by_id: HashMap<(u32, u64), usize> = procs.iter().enumerate().filter_map(|(i, p)| Some(((p.pid, p.created?), i))).collect();
        for (i, p) in procs.iter().enumerate() {
            up[i] = up[i].or_else(|| p.starter.and_then(|s| by_id.get(&s).copied()).filter(|j| *j != i));
        }
    }
    up
}

/// What started each process, by pid, for the box over a row.
pub fn starter_names(procs: &[Proc]) -> HashMap<u32, String> {
    let parent = parents(procs);
    procs
        .iter()
        .zip(&parent)
        .filter_map(|(p, up)| {
            let text = match (up, &p.closed_starter) {
                (Some(j), _) => exe_stem(&procs[*j].name).to_string(),
                (None, Some(n)) => crate::i18n::trf("{0}, now closed", &[&exe_stem(n)]),
                (None, None) if p.starter_unknown => crate::i18n::tr("a program that has closed").to_string(),
                // Known by its settings only (see `inherited`).
                (None, None) => {
                    let app = p.starter.and_then(|s| procs.iter().find(|q| q.pid == s.0 && q.created == Some(s.1)))?;
                    crate::i18n::trf("{0}, through a program that has closed", &[&exe_stem(&app.name)])
                }
            };
            Some((p.pid, text))
        })
        .collect()
}

/// Whose a process is by its own file, before looking at what started it.
enum Own {
    Os,
    App(String, String),
    /// Joins the app that started it; with no such app it's Windows (None)
    /// or a row of its own.
    Follow(Option<(String, String)>),
}

fn own(p: &Proc, paths: &OsPaths) -> Own {
    let Some(path) = real_path(p) else {
        // No file name at all, which only Windows' own kernel processes and
        // now and then a protected one have. The name has to be known.
        return if is_critical(p, paths) {
            Own::Os
        } else if origin::is_known_name(&p.name) {
            Own::Follow(None)
        } else {
            Own::Follow(Some(by_name(&p.name)))
        };
    };
    if !paths.claims_os(path) {
        let (key, name) = app_folder(path, paths);
        return Own::App(key, name);
    }
    let windows = |p: &Proc| {
        if let Some((k, n)) = hosted_app(p, paths) {
            Own::App(k, n)
        } else if origin::never_an_apps(&p.name) || is_critical(p, paths) {
            Own::Os
        } else {
            Own::Follow(None)
        }
    };
    // Not checked yet: Windows until shown otherwise, for the moment it takes.
    let Some(facts) = p.facts.as_deref() else { return windows(p) };
    match &facts.signer {
        None => windows(p),
        Some(Signer::Windows | Signer::Microsoft) => {
            if paths.in_windows(path).is_some_and(|r| origin::is_loose(&r)) {
                // A copy of a Windows program somewhere anyone can write.
                Own::Follow(Some(by_name(path)))
            } else {
                windows(p)
            }
        }
        Some(Signer::Unknown) if paths.is_protected(path) && origin::is_known_name(&p.name) => windows(p),
        Some(_) => {
            let (key, name) = maker(path, facts);
            Own::App(key, name)
        }
    }
}

/// The app whose service this svchost.exe runs: only when every service in
/// it is that app's.
fn hosted_app(p: &Proc, paths: &OsPaths) -> Option<(String, String)> {
    if !p.name.eq_ignore_ascii_case("svchost.exe") {
        return None;
    }
    let mut found: Option<(String, String)> = None;
    for h in &p.hosted {
        let app = if !paths.claims_os(&h.path) {
            app_folder(&h.path, paths)
        } else {
            match h.facts.as_deref() {
                Some(f) if !matches!(f.signer, None | Some(Signer::Windows | Signer::Microsoft | Signer::Unknown)) => maker(&h.path, f),
                _ => return None,
            }
        };
        if found.as_ref().is_some_and(|f| f.0 != app.0) {
            return None;
        }
        found = Some(app);
    }
    found
}

/// Where each process belongs, in the same order as `procs`.
///
/// - A file is Windows' when it's in Windows' folders and signed as part of
///   Windows (or by Microsoft). Explorer is part of Windows here, as it is in
///   Task Manager's "Windows processes".
/// - Another company's file in those folders (a driver's service) belongs to
///   that company: to its app when exactly one is running, else a row of its
///   own.
/// - A svchost.exe that runs only one app's services belongs to that app.
/// - An exe elsewhere belongs to its install folder (see `app_folder`), so
///   an app's SYSTEM service and its user part share a row.
/// - A Windows helper started by an app (conhost, cmd) and a process with no
///   readable path join the app that started them.
/// - Microsoft's WebView2 joins what started it, Windows' own programs too.
/// - So does an app's own process when neither it nor the rest of its app
///   around it has a window: a build tool or script host works for the app
///   that started it. With a window it keeps its row.
pub fn classify(procs: &[Proc], paths: &OsPaths) -> Vec<Owner> {
    resolve(procs, paths).owners
}

struct Resolved {
    owners: Vec<Owner>,
    /// Each app's name by its key.
    names: HashMap<String, String>,
    /// Whether the process is another app's by its file, and only here
    /// because this app started it.
    joined: Vec<bool>,
    /// For the first process of an app in its row: where it came from (with
    /// the other app's key). None for those the app started itself.
    starts: Vec<Option<Option<Start>>>,
}

fn resolve(procs: &[Proc], paths: &OsPaths) -> Resolved {
    let mut base: Vec<Own> = procs.iter().map(|p| own(p, paths)).collect();

    // A maker's lone services join its app, when only one app is its.
    let mut by_maker: HashMap<String, HashSet<String>> = HashMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    for (p, o) in procs.iter().zip(&base) {
        if let (Own::App(key, name), Some(f)) = (o, p.facts.as_deref()) {
            let company = origin::company_key(&f.company);
            if !key.starts_with(MAKER) && !key.starts_with("exe:") && !company.is_empty() {
                by_maker.entry(company).or_default().insert(key.clone());
                names.insert(key.clone(), name.clone());
            }
        }
    }
    for o in &mut base {
        let Own::App(key, _) = o else { continue };
        let Some(apps) = key.strip_prefix(MAKER).and_then(|c| by_maker.get(c)) else { continue };
        if let (1, Some(app)) = (apps.len(), apps.iter().next()) {
            *o = Own::App(app.clone(), names[app].clone());
        }
    }

    let mut names: HashMap<String, String> = HashMap::new();
    let up = sources(procs);
    let key = |i: usize| match &base[i] {
        Own::App(k, _) => Some(k.as_str()),
        _ => None,
    };
    // An app with a window keeps the parts of it that lead to that window.
    let web: Vec<bool> = procs.iter().map(|p| is_web_view(p, paths)).collect();
    // A WebView2's window is a part of the other program's.
    let shows = |i: usize| procs[i].windowed && !web[i];
    let mut stays: Vec<bool> = procs.iter().enumerate().map(|(i, p)| shows(i) || is_doubtful(p, paths)).collect();
    for start in (0..procs.len()).filter(|i| shows(*i)) {
        let mut i = start;
        while let Some(j) = up[i].filter(|j| key(*j).is_some() && key(*j) == key(start) && !stays[*j]) {
            stays[j] = true;
            i = j;
        }
    }
    let mut joined = vec![false; procs.len()];
    let owners: Vec<Owner> = (0..procs.len())
        .map(|start| {
            // Walk up through background programs to the app they work for.
            // Windows, a missing parent or a loop (pid reuse can make one)
            // ends the walk.
            let mut seen = HashSet::new();
            let mut i = start;
            let mut app: Option<(&String, &String)> = None;
            let mut from_web = false;
            while seen.insert(i) {
                match &base[i] {
                    Own::App(k, n) => {
                        app = Some((k, n));
                        if stays[i] {
                            break;
                        }
                    }
                    Own::Os if from_web => return Owner::Os,
                    Own::Os => break,
                    Own::Follow(_) => {}
                }
                from_web = web[i];
                let Some(j) = up[i] else { break };
                i = j;
            }
            let app = app.or(match &base[start] {
                Own::Follow(Some((k, n))) => Some((k, n)),
                _ => None,
            });
            match app {
                Some((k, n)) => {
                    joined[start] = key(start).is_some_and(|own| own != k);
                    names.entry(k.clone()).or_insert_with(|| n.clone());
                    Owner::App(k.clone())
                }
                None => Owner::Os,
            }
        })
        .collect();
    let starts = (0..procs.len()).map(|i| start_of(i, procs, &base, &owners, &up)).collect();
    Resolved { owners, names, joined, starts }
}

/// See `Resolved::starts`.
fn start_of(start: usize, procs: &[Proc], base: &[Own], owners: &[Owner], up: &[Option<usize>]) -> Option<Option<Start>> {
    // Windows' own starters (Explorer, for what the user opens) say nothing.
    let closed = |i: usize| match &procs[i].closed_starter {
        Some(n) if origin::never_an_apps(n) || n.eq_ignore_ascii_case(&procs[start].name) => None,
        Some(n) => Some(Start::Closed(exe_stem(n).to_string())),
        None => (up[i].is_none() && procs[i].starter_unknown).then_some(Start::Unknown),
    };
    if owners[start] == Owner::Os {
        return Some(None);
    }
    let mut seen = HashSet::new();
    let mut i = start;
    while seen.insert(i) {
        let Some(j) = up[i] else { return Some(closed(i)) };
        match &owners[j] {
            o if *o == owners[start] => return None,
            Owner::App(k) => return Some(Some(Start::By(k.clone()))),
            Owner::Os if matches!(base[j], Own::Os) => return Some(closed(i)),
            Owner::Os => i = j, // A command window: who opened it?
        }
    }
    Some(None)
}

/// One process in a group.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub pid: u32,
    pub name: String,
    pub created: Option<u64>,
    pub mem: Option<u64>,
    pub user: Option<String>,
    /// What a java, node or python runs.
    pub runs: Option<String>,
    /// Another app's program that this app started.
    pub joined: bool,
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
    /// Where the app came from, when that's worth telling.
    pub start: Option<Start>,
}

/// The Memory list: apps by memory, biggest first.
pub fn group_memory(procs: &[Proc], paths: &OsPaths) -> Vec<Group> {
    let Resolved { owners, names, joined, starts } = resolve(procs, paths);
    let mut groups: Vec<Group> = Vec::new();
    let mut from: Vec<Vec<&Option<Start>>> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (n, (p, o)) in procs.iter().zip(&owners).enumerate() {
        if p.pid == 0 {
            continue; // Idle time, not a program.
        }
        let (key, os) = match o {
            Owner::Os => ("os".to_string(), true),
            Owner::App(k) => (format!("app:{k}"), false),
        };
        let i = *at.entry(key.clone()).or_insert_with(|| {
            groups.push(Group { key: key.clone(), label: String::new(), os, members: Vec::new(), mem: 0, start: None });
            from.push(Vec::new());
            groups.len() - 1
        });
        let g = &mut groups[i];
        g.mem += p.mem.unwrap_or(0);
        g.members.push(Member { pid: p.pid, name: p.name.clone(), created: p.created, mem: p.mem, user: p.user.clone(), runs: p.runs.clone(), joined: joined[n] });
        from[i].extend(starts[n].as_ref());
    }
    for g in &mut groups {
        g.members.sort_by(|a, b| b.mem.unwrap_or(0).cmp(&a.mem.unwrap_or(0)).then(a.pid.cmp(&b.pid)));
        g.label = if g.os {
            crate::i18n::tr(OS_LABEL).to_string()
        } else {
            // What the app started doesn't change its name.
            let mut own = g.members.iter().filter(|m| !m.joined);
            let first = own.next().or(g.members.first());
            let (name, runs) = first.map_or(("", None), |m| (m.name.as_str(), m.runs.as_deref()));
            let same = own.clone().all(|m| m.name.eq_ignore_ascii_case(name));
            let runs = runs.filter(|r| own.all(|m| m.runs.as_deref() == Some(r)));
            let key = g.key.strip_prefix("app:").unwrap_or(&g.key);
            match names.get(key) {
                // A maker's row is always named after the maker: "RtkAudUService64" says little.
                Some(f) if !f.is_empty() && (!same || key.starts_with(MAKER)) => f.clone(),
                _ => titled(exe_stem(name), runs),
            }
        };
    }
    for (i, from) in from.iter().enumerate() {
        // Told only when it's true of the whole row.
        let Some(first) = from.first().filter(|f| from.iter().all(|x| x == *f)) else { continue };
        groups[i].start = match first {
            Some(Start::By(k)) => at.get(&format!("app:{k}")).map(|j| Start::By(groups[*j].label.clone())),
            other => (*other).clone(),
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
    pub user: Option<String>,
}

/// Whether a list holds processes of more than one account: only then is
/// there a point in a User column.
pub fn many_users<'a>(users: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    let mut seen = users.into_iter().flatten();
    let Some(first) = seen.next() else { return false };
    seen.any(|u| u != first)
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
            CpuRow { pid: p.pid, name: p.name.clone(), created: p.created, pct, user: p.user.clone() }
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

/// CPU on that screen is shown in whole numbers (owner, 21 Dec).
pub fn cpu_text(pct: Option<f64>) -> String {
    match pct {
        Some(v) => crate::i18n::trf("{0}%", &[&format!("{:.0}", v.clamp(0.0, 100.0))]),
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
        use crate::i18n::tr;
        match self {
            KillAction::EndTask => tr("End task"),
            KillAction::Kill => tr("Kill process"),
            KillAction::KillTree => tr("Kill process tree"),
        }
    }

    /// The heading when the action is refused: "Can't end task".
    pub fn refused(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            KillAction::EndTask => tr("Can't end task"),
            KillAction::Kill => tr("Can't kill process"),
            KillAction::KillTree => tr("Can't kill process tree"),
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
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Target {
    pub pid: u32,
    pub name: String,
    pub created: Option<u64>,
    /// Another program ("java (Gradle)") that the app being ended started.
    pub background: Option<String>,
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
        Refusal::Windows(name) => crate::i18n::trf(
            "{0} is part of Windows. Ending it could make Windows stop working or restart, so this app won't end it.",
            &[name],
        ),
        Refusal::Itself => crate::i18n::tr("To close Mecres Resource Monitor, right-click its tray icon and pick Exit.").to_string(),
        Refusal::Gone => crate::i18n::tr("That process isn't running any more.").to_string(),
    }
}

/// What to end, children before parents. `roots` are the pids of the
/// selected row (one process, or a group's processes). Refuses the whole
/// action when any of it is Windows or this app.
pub fn plan(action: KillAction, roots: &[u32], procs: &[Proc], paths: &OsPaths, self_pid: u32) -> Result<Vec<Target>, Refusal> {
    let Resolved { owners, joined, .. } = resolve(procs, paths);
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
        if is_critical(p, paths) || owners[i] == Owner::Os || is_doubtful(p, paths) {
            return Err(Refusal::Windows(p.name.clone()));
        }
    }
    let target = |i: usize| {
        let p = &procs[i];
        Target { pid: p.pid, name: p.name.clone(), created: p.created, background: joined[i].then(|| p.title()) }
    };
    Ok(order.into_iter().map(target).collect())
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
/// as "Window title - process name" lines (owner, 21 Dec).
pub fn warning(action: KillAction, targets: &[Target], windows: &[(String, String)]) -> (String, String) {
    use crate::i18n::{tr, trf, trn};
    const MAX_LINES: usize = 12;
    let what = match targets {
        [one] => one.name.clone(),
        many => trn("{0} process", "{0} processes", many.len() as u64),
    };
    let main = match action {
        KillAction::EndTask => trf("End task {0}?", &[&what]),
        KillAction::Kill => trf("Kill process {0}?", &[&what]),
        KillAction::KillTree => trf("Kill process tree {0}?", &[&what]),
    };
    let mut body = String::new();
    if windows.is_empty() {
        body.push_str(tr("Unsaved work in it may be lost."));
    } else {
        body.push_str(tr("All unsaved work may be lost in:"));
        body.push('\n');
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
            body.push_str(&trn("and {0} more window", "and {0} more windows", (lines.len() - MAX_LINES) as u64));
            body.push('\n');
        }
    }
    // End task only closes the windows, when there are any.
    let ends_all = action != KillAction::EndTask || windows.is_empty();
    let background = counted(targets.iter().filter_map(|t| t.background.as_deref()));
    if ends_all && !background.is_empty() && targets.iter().any(|t| t.background.is_none()) {
        body.push_str("\n\n");
        body.push_str(tr("This also ends the programs it started:"));
        body.push('\n');
        for l in background.iter().take(MAX_LINES) {
            body.push_str(l);
            body.push('\n');
        }
        if background.len() > MAX_LINES {
            body.push_str(&trn("and {0} more", "and {0} more", (background.len() - MAX_LINES) as u64));
            body.push('\n');
        }
    }
    if action == KillAction::KillTree && targets.len() > 1 {
        body.push('\n');
        body.push_str(&trn("This ends {0} process.", "This ends {0} processes.", targets.len() as u64));
    }
    (main, body.trim_end().to_string())
}

/// Each name once, with how often it's there: "node (3)".
fn counted<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<(&str, usize)> = Vec::new();
    for n in names {
        match out.iter_mut().find(|x| x.0 == n) {
            Some(x) => x.1 += 1,
            None => out.push((n, 1)),
        }
    }
    out.into_iter().map(|(n, c)| if c > 1 { crate::i18n::trn_args("{1}, {0} process", "{1}, {0} processes", c as u64, &[&c, &n]) } else { n.to_string() }).collect()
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
                "C:\\Users\\alex\\AppData\\Local".into(),
                "C:\\Users\\alex\\AppData\\Local\\Programs".into(),
            ],
            os_dirs: vec!["C:\\ProgramData\\Microsoft\\Windows Defender".into()],
        }
    }

    /// The process with its file checked.
    fn signed(mut p: Proc, signer: Option<Signer>, company: &str) -> Proc {
        p.facts = Some(Arc::new(Facts { signer, company: company.into() }));
        p
    }

    fn p(pid: u32, ppid: u32, name: &str, path: Option<&str>, mem: u64) -> Proc {
        Proc { pid, ppid, name: name.into(), path: path.map(String::from), created: Some(pid as u64), cpu_secs: Some(0.0), mem: Some(mem), ..Default::default() }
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
    fn a_web_view_goes_under_what_started_it() {
        const WEB: &str = "C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\159.0\\msedgewebview2.exe";
        let web = |pid: u32, ppid: u32, path: &str, signer: Option<Signer>| {
            let mut x = p(pid, ppid, "msedgewebview2.exe", Some(path), 50);
            x.facts = Some(Arc::new(Facts { signer, company: "Microsoft Corporation".into() }));
            x
        };
        let ms = || Some(Signer::Microsoft);
        let mut v = os_base();
        v.push(p(3000, 900, "SearchHost.exe", Some("C:\\Windows\\SystemApps\\Search\\SearchHost.exe"), 5));
        v.push(web(3001, 3000, WEB, ms()));
        v.push(web(3002, 3001, WEB, ms()));
        v.push(p(3010, 1000, "google.exe", Some("C:\\Program Files\\Google\\Google\\google.exe"), 5));
        v.push(web(3011, 3010, WEB, ms()));
        // Its window is Google's.
        v.last_mut().unwrap().windowed = true;
        v.push(web(3012, 3011, WEB, ms()));
        // Started by something that has closed.
        v.push(web(3020, 77, WEB, ms()));
        // Not proven: not checked yet, not signed, someone else's, another folder.
        v.push(web(3030, 3000, WEB, None));
        v.push(web(3031, 3000, WEB, Some(Signer::Unsigned)));
        v.push(web(3032, 3000, WEB, Some(Signer::Other("Evil Ltd".into()))));
        for (pid, dir) in [(3033, "D:\\x"), (3034, "C:\\Users\\me\\AppData\\Local\\Microsoft\\EdgeWebView\\Application\\1")] {
            v.push(web(pid, 3000, &format!("{dir}\\msedgewebview2.exe"), ms()));
        }
        // Another program of Microsoft's that Windows started keeps its row.
        let mut edge = p(3040, 3000, "msedge.exe", Some("C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"), 5);
        edge.facts = Some(Arc::new(Facts { signer: ms(), company: "Microsoft Corporation".into() }));
        v.push(edge);
        let o = classify(&v, &paths());
        let of = |pid: u32| &o[v.iter().position(|x| x.pid == pid).unwrap()];
        for pid in [3000, 3001, 3002] {
            assert_eq!(*of(pid), Owner::Os, "{pid}");
        }
        for pid in [3011, 3012] {
            assert_eq!(of(pid), of(3010), "{pid}");
        }
        for pid in [3020, 3030, 3031, 3032, 3033, 3034, 3040] {
            assert_ne!(*of(pid), Owner::Os, "{pid}");
        }
        assert_eq!(starter_names(&v)[&3001], "SearchHost");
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
        v2.push(p(3001, 1000, "msedgewebview2.exe", Some("C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\x.exe"), 5));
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
        v.push(p(5000, 1000, "Code.exe", Some("C:\\Users\\alex\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe"), 90));
        v.push(p(5001, 5000, "Code.exe", Some("C:\\Users\\alex\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe"), 90));
        v.push(p(5100, 1000, "Teams.exe", Some("C:\\Users\\alex\\AppData\\Local\\Microsoft\\Teams\\current\\Teams.exe"), 50));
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
        // An unreadable process whose parent ended and whose name isn't one of
        // Windows': a row of its own.
        v.push(p(6100, 31337, "mystery.exe", None, 0));
        // cmd started from Explorer: Windows' row (Explorer is Windows).
        v.push(p(6200, 1000, "cmd.exe", Some("C:\\Windows\\System32\\cmd.exe"), 2));
        let g = group_memory(&v, &paths());
        let game = g.iter().find(|x| x.label == "Game").unwrap();
        let pids: Vec<u32> = game.members.iter().map(|m| m.pid).collect();
        for want in [6000, 6001, 6002, 6003] {
            assert!(pids.contains(&want), "{want} in the game's row");
        }
        assert_eq!(label_of(&g, 6100), "mystery");
        assert_eq!(label_of(&g, 6200), OS_LABEL);
    }

    #[test]
    fn vendors_in_windows_folders_are_not_windows() {
        let store = "C:\\Windows\\System32\\DriverStore\\FileRepository";
        let mut v = os_base();
        let amd = |n: &str| format!("{store}\\u0203756.inf_amd64_da08\\B026419\\{n}");
        v.push(signed(p(3000, 800, "atiesrxx.exe", Some(&amd("atiesrxx.exe")), 10), Some(Signer::Hardware), "AMD, Inc."));
        v.push(signed(p(3001, 3000, "atieclxx.exe", Some(&amd("atieclxx.exe")), 10), Some(Signer::Hardware), "AMD"));
        let rtk = format!("{store}\\realtekservice.inf\\RtkAudUService64.exe");
        v.push(signed(p(3100, 800, "RtkAudUService64.exe", Some(&rtk), 5), Some(Signer::Hardware), "Realtek Semiconductor Corp."));
        // Its own certificate says more than the version details.
        v.push(signed(p(3200, 800, "agent.exe", Some("C:\\Windows\\LTSvc\\agent.exe"), 5), Some(Signer::Other("ConnectWise, LLC".into())), "Microsoft"));
        // Unsigned, and claims to be Microsoft: named by its exe only.
        v.push(signed(p(3300, 800, "odd.exe", Some("C:\\Windows\\System32\\odd.exe"), 5), Some(Signer::Unsigned), "Microsoft Corporation"));
        // Windows' own driver program stays Windows'.
        v.push(signed(p(3400, 800, "inbox.exe", Some(&format!("{store}\\inbox.inf\\inbox.exe")), 5), Some(Signer::Windows), "Microsoft Corporation"));
        let g = group_memory(&v, &paths());
        assert_eq!(label_of(&g, 3000), "AMD");
        assert_eq!(label_of(&g, 3001), "AMD");
        assert_eq!(label_of(&g, 3100), "Realtek Semiconductor");
        assert_eq!(label_of(&g, 3200), "ConnectWise");
        assert_eq!(label_of(&g, 3300), "odd");
        assert_eq!(label_of(&g, 3400), OS_LABEL);
        // They can be ended like any app; Windows itself still can't.
        assert!(plan(KillAction::Kill, &[3100], &v, &paths(), 1).is_ok());
        // With the maker's one app running, its driver services join it.
        v.push(signed(p(3500, 1000, "Radeon.exe", Some("C:\\Program Files\\WindowsApps\\AMDInc.Radeon_10.2_x64__0a9344xs7nr4m\\Radeon.exe"), 50), None, "AMD, Inc."));
        let g = group_memory(&v, &paths());
        assert_eq!(label_of(&g, 3000), "Radeon");
        assert_eq!(label_of(&g, 3500), "Radeon");
        // Two apps of that maker: no telling which, so it keeps its own row.
        v.push(signed(p(3501, 1000, "Ryzen.exe", Some("C:\\Program Files\\Ryzen Master\\Ryzen.exe"), 50), None, "AMD"));
        assert_eq!(label_of(&group_memory(&v, &paths()), 3000), "AMD");
    }

    #[test]
    fn a_windows_name_is_not_enough() {
        let mut v = os_base();
        // The right name in the wrong place.
        v.push(p(3000, 1000, "svchost.exe", Some("C:\\Users\\alex\\AppData\\Roaming\\x\\svchost.exe"), 5));
        v.push(p(3001, 1000, "lsass.exe", Some("D:\\x\\lsass.exe"), 5));
        // The right name and folder, without Windows' signature.
        v.push(signed(p(3002, 800, "svchost.exe", Some("C:\\Windows\\System32\\svchost.exe"), 5), Some(Signer::Unsigned), "Microsoft Corporation"));
        // A signed copy in a folder anyone can write to.
        v.push(signed(p(3003, 800, "cmd.exe", Some("C:\\Windows\\Temp\\cmd.exe"), 5), Some(Signer::Windows), "Microsoft Corporation"));
        let o = classify(&v, &paths());
        for (x, who) in v.iter().zip(&o).filter(|(x, _)| x.pid >= 3000) {
            assert_ne!(*who, Owner::Os, "{} {:?}", x.name, x.path);
        }
        // The impostors can be ended; the doubtful file in System32 is left alone.
        assert!(plan(KillAction::Kill, &[3001], &v, &paths(), 1).is_ok());
        assert!(matches!(plan(KillAction::Kill, &[3002], &v, &paths(), 1), Err(Refusal::Windows(_))));
    }

    #[test]
    fn files_windows_wont_let_us_check() {
        let w = |n: &str| format!("C:\\Windows\\System32\\{n}");
        let v = vec![
            signed(p(10, 4, "svchost.exe", Some(&w("svchost.exe")), 1), Some(Signer::Unknown), ""),
            signed(p(11, 4, "other.exe", Some(&w("other.exe")), 1), Some(Signer::Unknown), ""),
            signed(p(12, 4, "svchost.exe", Some("C:\\Windows\\Temp\\svchost.exe"), 1), Some(Signer::Unknown), ""),
        ];
        let o = classify(&v, &paths());
        assert_eq!(o[0], Owner::Os, "known name in a protected folder");
        assert_ne!(o[1], Owner::Os);
        assert_ne!(o[2], Owner::Os);
    }

    #[test]
    fn service_hosts_belong_to_their_service() {
        let host = |pid: u32, dlls: &[(&str, Option<Signer>)]| {
            let mut x = signed(p(pid, 800, "svchost.exe", Some("C:\\Windows\\System32\\svchost.exe"), 5), Some(Signer::Windows), "Microsoft Corporation");
            x.hosted = dlls
                .iter()
                .map(|(d, s)| Hosted { path: d.to_string(), facts: s.clone().map(|s| Arc::new(Facts { signer: Some(s), company: "Contoso".into() })) })
                .collect();
            x
        };
        let win = ("C:\\Windows\\System32\\dhcpcore.dll", Some(Signer::Windows));
        let app = ("C:\\Program Files\\Contoso\\svc.dll", None);
        let v = vec![
            host(20, std::slice::from_ref(&win)),
            host(21, std::slice::from_ref(&app)),
            host(22, &[app.clone(), win.clone()]),
            host(23, &[("C:\\Windows\\System32\\contoso.dll", Some(Signer::Hardware))]),
            host(24, &[("C:\\Windows\\System32\\new.dll", None)]),
            host(25, &[]),
        ];
        let o = classify(&v, &paths());
        assert_eq!(o[1], Owner::App("contoso".into()));
        assert_eq!(o[3], Owner::App("maker:contoso".into()));
        for i in [0, 2, 4, 5] {
            assert_eq!(o[i], Owner::Os, "{i}");
        }
    }

    #[test]
    fn one_app_in_two_install_places_and_store_apps() {
        let mut v = os_base();
        v.push(p(3000, 800, "Dell.TechHub.exe", Some("C:\\Program Files\\Dell\\TechHub\\Dell.TechHub.exe"), 5));
        v.push(p(3001, 800, "ServiceShell.exe", Some("C:\\Program Files (x86)\\Dell\\UpdateService\\ServiceShell.exe"), 5));
        let store = "C:\\Program Files\\WindowsApps\\Claude_19.3_x64__pzs8sxrjxfjjc\\app";
        v.push(p(3100, 1000, "claude.exe", Some(&format!("{store}\\claude.exe")), 50));
        v.push(p(3101, 800, "cowork-svc.exe", Some(&format!("{store}\\resources\\cowork-svc.exe")), 5));
        v.push(p(3102, 1000, "host.exe", Some("C:\\Users\\alex\\AppData\\Local\\Packages\\Claude_pzs8sxrjxfjjc\\LocalCache\\host.exe"), 5));
        // A Windows package counts as Windows only with Windows' signature.
        let widgets = "C:\\Program Files\\WindowsApps\\MicrosoftWindows.Client.WebExperience_5_x64__cw5n1h2txyewy\\WidgetBoard.exe";
        v.push(signed(p(3200, 800, "WidgetBoard.exe", Some(widgets), 5), Some(Signer::Windows), "Microsoft Corporation"));
        v.push(signed(p(3201, 800, "WidgetBoard.exe", Some(widgets), 5), Some(Signer::Unsigned), ""));
        let g = group_memory(&v, &paths());
        assert_eq!(label_of(&g, 3000), "Dell");
        assert_eq!(label_of(&g, 3001), "Dell");
        for pid in [3100, 3101, 3102] {
            assert_eq!(label_of(&g, pid), "Claude");
        }
        assert_eq!(label_of(&g, 3200), OS_LABEL);
        assert_eq!(label_of(&g, 3201), "WidgetBoard");
    }

    #[test]
    fn explorer_restarted_by_an_app_stays_windows() {
        let mut v = os_base();
        v.push(p(3000, 1000, "setup.exe", Some("C:\\Program Files\\Tool\\setup.exe"), 5));
        v.push(p(3001, 3000, "explorer.exe", Some("C:\\Windows\\explorer.exe"), 5));
        v.push(p(3002, 3001, "notepad.exe", Some("C:\\Windows\\System32\\notepad.exe"), 5));
        let g = group_memory(&v, &paths());
        assert_eq!(label_of(&g, 3001), OS_LABEL);
        assert_eq!(label_of(&g, 3002), OS_LABEL);
        assert!(matches!(plan(KillAction::Kill, &[3001], &v, &paths(), 1), Err(Refusal::Windows(_))));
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
        assert_eq!(label_of(&g, 7001), "helper", "not the game's");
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
        let g = group_memory(&v, &paths());
        assert_eq!(g.len(), 3, "three unknown programs, each its own row");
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
            p(10, 1, "Slack.exe", Some("C:\\Users\\alex\\AppData\\Local\\slack\\app-4.1\\slack.exe"), 5),
            p(11, 10, "slack.exe", Some("C:\\Users\\alex\\AppData\\Local\\slack\\app-4.1\\slack.exe"), 5),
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

    // ---- Background programs and who started them ----

    const CLAUDE: &str = "C:\\Program Files\\WindowsApps\\Claude_1.0.0.0_x64__pzs8sxrjxfjjc\\app\\Claude.exe";
    const JAVA: &str = "C:\\Program Files\\Java\\jdk\\bin\\java.exe";

    fn windowed(mut p: Proc) -> Proc {
        p.windowed = true;
        p
    }

    /// Claude (with a window) runs a command that starts node; another
    /// command started Gradle and has closed.
    fn started_by_claude() -> Vec<Proc> {
        let mut v = os_base();
        v.push(windowed(p(3000, 1000, "Claude.exe", Some(CLAUDE), 500)));
        v.push(p(3001, 3000, "Claude.exe", Some(CLAUDE), 100));
        v.push(p(3010, 3001, "cmd.exe", Some("C:\\Windows\\System32\\cmd.exe"), 5));
        v.push(p(3011, 3010, "node.exe", Some("C:\\Program Files\\nodejs\\node.exe"), 50));
        let mut java = p(3021, 3020, "java.exe", Some(JAVA), 900);
        java.starter = Some((3001, 3001));
        java.closed_starter = Some("cmd.exe".into());
        java.runs = Some("Gradle".into());
        v.push(java);
        v
    }

    #[test]
    fn background_programs_join_the_app_that_started_them() {
        let v = started_by_claude();
        let g = group_memory(&v, &paths());
        for pid in [3000, 3001, 3010, 3011, 3021] {
            assert_eq!(label_of(&g, pid), "Claude", "{pid}");
        }
        let row = g.iter().find(|x| x.label == "Claude").unwrap();
        assert_eq!(row.start, None, "opened from Explorer");
        let joined: Vec<u32> = row.members.iter().filter(|m| m.joined).map(|m| m.pid).collect();
        assert_eq!(joined, [3021, 3011]);
        let names = starter_names(&v);
        assert_eq!(names[&3021], "cmd, now closed");
        assert_eq!(names[&3011], "cmd");
        assert_eq!(names.get(&0), None);
    }

    #[test]
    fn programs_with_a_window_keep_their_row() {
        let mut v = started_by_claude();
        // An emulator: its launcher has no window, the program it runs has,
        // and a helper of its own has none.
        let dir = |n: &str| format!("C:\\Android\\sdk\\emulator\\{n}");
        v.push(p(3030, 3001, "emulator.exe", Some(&dir("emulator.exe")), 5));
        v.push(windowed(p(3031, 3030, "qemu.exe", Some(&dir("qemu.exe")), 2000)));
        v.push(p(3032, 3030, "netsim.exe", Some(&dir("netsim.exe")), 5));
        v.push(p(3033, 3031, "adb.exe", Some("C:\\Android\\sdk\\platform-tools\\adb.exe"), 5));
        // A browser opened from Claude.
        let chrome = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
        v.push(windowed(p(3040, 3000, "chrome.exe", Some(chrome), 300)));
        v.push(p(3041, 3040, "chrome.exe", Some(chrome), 300));
        let g = group_memory(&v, &paths());
        let emulator = g.iter().find(|x| x.members.iter().any(|m| m.pid == 3031)).unwrap();
        let mut pids: Vec<u32> = emulator.members.iter().map(|m| m.pid).collect();
        pids.sort();
        assert_eq!(pids, [3030, 3031, 3032, 3033]);
        assert_eq!(emulator.start, Some(Start::By("Claude".into())));
        let browser = g.iter().find(|x| x.label == "chrome").unwrap();
        assert_eq!((browser.members.len(), browser.start.clone()), (2, Some(Start::By("Claude".into()))));
        assert_eq!(browser.start.as_ref().unwrap().to_string(), "started by Claude");
    }

    #[test]
    fn a_closed_starter_is_told_and_never_guessed() {
        let mut v = os_base();
        let mut a = p(4000, 3999, "java.exe", Some(JAVA), 9);
        a.runs = Some("Gradle".into());
        a.starter_unknown = true;
        v.push(a.clone());
        let row = |v: &[Proc]| group_memory(v, &paths()).into_iter().find(|x| x.members.iter().any(|m| m.pid == 4000)).unwrap();
        let g = row(&v);
        assert_eq!((g.label.as_str(), g.start), ("java (Gradle)", Some(Start::Unknown)));
        assert_eq!(starter_names(&v)[&4000], "a program that has closed");
        // A command opened from Explorer started it and closed.
        a.starter_unknown = false;
        a.closed_starter = Some("cmd.exe".into());
        a.starter = Some((1000, 1000));
        *v.last_mut().unwrap() = a.clone();
        assert_eq!(row(&v).start.unwrap().to_string(), "started by cmd, now closed");
        a.closed_starter = None;
        *v.last_mut().unwrap() = a.clone();
        assert_eq!(starter_names(&v)[&4000], "explorer, through a program that has closed");
        // Explorer itself, or the program starting itself again: nothing to tell.
        for n in ["explorer.exe", "java.exe"] {
            a.closed_starter = Some(n.into());
            *v.last_mut().unwrap() = a.clone();
            assert_eq!(row(&v).start, None, "{n}");
        }
        // Two of them that came from different places: the row says neither.
        let mut b = p(4001, 3998, "java.exe", Some(JAVA), 9);
        b.starter_unknown = true;
        v.push(b);
        let g = row(&v);
        assert_eq!((g.label.as_str(), g.start), ("java", None));
    }

    /// Services and what Windows starts are nobody's background programs,
    /// and Windows' own processes never go under an app this way.
    #[test]
    fn windows_ends_the_way_up() {
        let mut v = os_base();
        v.push(p(5000, 800, "AcmeSvc.exe", Some("C:\\Program Files\\Acme\\AcmeSvc.exe"), 9));
        v.push(p(5001, 5000, "node.exe", Some("C:\\Program Files\\nodejs\\node.exe"), 9));
        v.push(p(5002, 5000, "svchost.exe", Some("C:\\Windows\\System32\\svchost.exe"), 9));
        let g = group_memory(&v, &paths());
        assert_eq!(label_of(&g, 5000), "AcmeSvc");
        assert_eq!(label_of(&g, 5001), "AcmeSvc");
        assert_eq!(label_of(&g, 5002), OS_LABEL);
        assert!(g.iter().all(|x| x.start.is_none()));
    }

    #[test]
    fn starter_loops_end() {
        let mut a = p(6000, 6001, "a.exe", Some("D:\\a\\a.exe"), 1);
        let mut b = p(6001, 6000, "b.exe", Some("D:\\b\\b.exe"), 1);
        (a.created, b.created) = (Some(5), Some(5));
        a.starter = Some((6001, 5));
        b.starter = Some((6000, 5));
        let mut c = p(6002, 0, "c.exe", Some("D:\\c\\c.exe"), 1);
        c.starter = Some((6002, 6002));
        let g = group_memory(&[a, b, c], &paths());
        assert_eq!(g.iter().map(|x| x.members.len()).sum::<usize>(), 3);
    }

    #[test]
    fn ending_an_app_names_the_programs_that_go_with_it() {
        let mut v = started_by_claude();
        v.push(p(3012, 3010, "node.exe", Some("C:\\Program Files\\nodejs\\node.exe"), 50));
        let row = group_memory(&v, &paths()).into_iter().find(|x| x.label == "Claude").unwrap();
        let pids: Vec<u32> = row.members.iter().map(|m| m.pid).collect();
        let t = plan(KillAction::Kill, &pids, &v, &paths(), 1).unwrap();
        assert_eq!(t.len(), pids.len());
        let win = [("Chat".to_string(), "Claude.exe".to_string())];
        let (_, body) = warning(KillAction::Kill, &t, &win);
        assert!(body.contains("also ends the programs it started:\njava (Gradle)\nnode, 2 processes"), "{body}");
        // End task only closes the window; with no window it ends them all.
        assert!(!warning(KillAction::EndTask, &t, &win).1.contains("also ends"));
        assert!(warning(KillAction::EndTask, &t, &[]).1.contains("java (Gradle)"));
        // Picked on its own there's nothing more to warn about.
        let one = plan(KillAction::Kill, &[3021], &v, &paths(), 1).unwrap();
        assert!(!warning(KillAction::Kill, &one, &[]).1.contains("also ends"));
        // This app is never ended as part of another one's row.
        assert_eq!(plan(KillAction::Kill, &pids, &v, &paths(), 3011), Err(Refusal::Itself));
    }

    #[test]
    fn end_task_closes_windows_first() {
        let t = vec![
            Target { pid: 1, name: "a".into(), ..Default::default() },
            Target { pid: 2, name: "a".into(), ..Default::default() },
        ];
        let w: HashSet<u32> = [2].into_iter().collect();
        assert_eq!(steps(KillAction::EndTask, &t, &w), vec![Step::Close(2)]);
        assert_eq!(steps(KillAction::EndTask, &t, &HashSet::new()), vec![Step::Terminate(1), Step::Terminate(2)]);
        assert_eq!(steps(KillAction::Kill, &t, &w), vec![Step::Terminate(1), Step::Terminate(2)]);
        assert_eq!(steps(KillAction::KillTree, &t, &w).len(), 2);
    }

    #[test]
    fn warning_lists_windows() {
        let t = vec![Target { pid: 1, name: "WINWORD.EXE".into(), created: None, background: None }];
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
        let t3: Vec<Target> = (0..3).map(|i| Target { pid: i, name: "x".into(), ..Default::default() }).collect();
        let (main, body) = warning(KillAction::KillTree, &t3, &many);
        assert_eq!(main, "Kill process tree 3 processes?");
        assert!(body.contains("and 8 more windows"));
        assert!(body.contains("This ends 3 processes."));
        let long = "x".repeat(300);
        let (_, b) = warning(KillAction::Kill, &t, &[(long, "y".into())]);
        assert!(b.lines().all(|l| l.chars().count() < 100));
    }
}

#[cfg(test)]
mod user_tests {
    use super::many_users;

    #[test]
    fn column_only_for_more_than_one_user() {
        assert!(!many_users([None, None]));
        assert!(!many_users([Some("a"), None, Some("a")]));
        assert!(many_users([Some("a"), Some("System")]));
    }
}
