//! Reads every process for the Memory and CPU screens, and carries out End
//! task, Kill process and Kill process tree. The decisions (what to group,
//! what to refuse, in which order to end) are in monitor-core's `tasks`.
//!
//! Processes are read only while the Memory or CPU screen is showing.
//! Names, paths and window titles stay on screen; they are never logged,
//! written to the Activity file or sent.

use std::collections::{HashMap, HashSet};

use monitor_core::tasks::{OsPaths, Proc, Step, Target};
use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ACCESS_DENIED, ERROR_CANCELLED, FILETIME, HANDLE, HWND, LPARAM, UNICODE_STRING,
};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TokenElevationType, TokenElevationTypeLimited, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, GetWindowsDirectoryW, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, TerminateProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    PostMessageW, GW_OWNER, SW_SHOWNORMAL, WM_CLOSE,
};

use super::iowrites::IoReader;
use super::signing::Signatures;
use super::util::{from_wide, w};

fn ticks(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// The folders that tell Windows' own programs and installed apps apart.
pub fn os_paths() -> OsPaths {
    let mut buf = [0u16; 260];
    // SAFETY: buffer length passed matches.
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let windows = if n > 0 && n < buf.len() { String::from_utf16_lossy(&buf[..n]) } else { "C:\\Windows".to_string() };
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let mut programs = Vec::new();
    for k in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(v) = env(k) {
            if !programs.contains(&v) {
                programs.push(v);
            }
        }
    }
    if let Some(l) = env("LOCALAPPDATA") {
        programs.push(format!("{l}\\Programs"));
        programs.push(l);
    }
    for k in ["APPDATA", "ProgramData"] {
        programs.extend(env(k));
    }
    let mut os_dirs = Vec::new();
    if let Some(pd) = env("ProgramData") {
        os_dirs.push(format!("{pd}\\Microsoft\\Windows Defender"));
        os_dirs.push(format!("{pd}\\Microsoft\\Windows Defender Advanced Threat Protection"));
    }
    if let Some(pf) = env("ProgramFiles") {
        os_dirs.push(format!("{pf}\\Windows Defender"));
        os_dirs.push(format!("{pf}\\Windows Defender Advanced Threat Protection"));
        // The touch keyboard.
        os_dirs.push(format!("{pf}\\Common Files\\microsoft shared\\ink"));
    }
    OsPaths { windows, programs, os_dirs }
}

pub fn cores() -> usize {
    // SAFETY: plain out-struct.
    let mut si: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut si) };
    (si.dwNumberOfProcessors as usize).max(1)
}

/// Reads processes, keeping each exe path it already read (a process's path
/// never changes), so a refresh opens no file names twice. Services and
/// other users' processes can't be opened without admin rights; Windows
/// still gives their numbers and paths another way.
pub struct ProcReader {
    paths: HashMap<(u32, u64), Option<String>>,
    os: OsPaths,
    /// Each drive's kernel name and letter, read once one is needed.
    drives: Vec<(String, String)>,
    numbers: IoReader,
    signatures: Signatures,
    users: super::users::Users,
}

impl ProcReader {
    pub fn new() -> ProcReader {
        ProcReader { paths: HashMap::new(), os: os_paths(), drives: Vec::new(), numbers: IoReader::new(), signatures: Signatures::default(), users: Default::default() }
    }

    /// Forgets the processes (when the screens close). Only who made each
    /// file stays, in memory, so opening the screen again costs nothing.
    pub fn clear(&mut self) {
        self.paths = HashMap::new();
        self.drives = Vec::new();
        self.numbers = IoReader::new();
    }

    /// Whether signatures are still being checked: read again shortly.
    pub fn checking(&self) -> bool {
        self.signatures.run()
    }

    /// Lets go of a signature check that is stuck.
    pub fn check(&self, passed: std::time::Duration) {
        self.signatures.check(passed);
    }

    /// Every process now. `want_paths`: also the exe path (the Memory
    /// screen groups by it; the CPU screen doesn't need it).
    pub fn read(&mut self, want_paths: bool) -> Vec<Proc> {
        let mut out = Vec::new();
        let mut keep: HashSet<(u32, u64)> = HashSet::new();
        // SAFETY: documented Toolhelp walk; every handle opened is closed.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap as isize == -1 {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snap, &mut e) != 0;
            while ok {
                let pid = e.th32ProcessID;
                let mut p = Proc { pid, ppid: e.th32ParentProcessID, name: from_wide(&e.szExeFile), ..Default::default() };
                if pid != 0 {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !h.is_null() {
                        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
                        let (mut c, mut x, mut k, mut u) = (z, z, z, z);
                        if GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) != 0 {
                            p.created = Some(ticks(c));
                            p.cpu_secs = Some((ticks(k) + ticks(u)) as f64 / 1e7);
                        }
                        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                        if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
                            p.mem = Some(pmc.WorkingSetSize as u64);
                        }
                        if want_paths {
                            p.path = match p.created {
                                Some(t) => {
                                    keep.insert((pid, t));
                                    self.paths.entry((pid, t)).or_insert_with(|| image_path(h)).clone()
                                }
                                None => image_path(h),
                            };
                        }
                        CloseHandle(h);
                    }
                }
                out.push(p);
                ok = Process32NextW(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        self.fill_gaps(&mut out, want_paths, &mut keep);
        self.users.fill(&mut out);
        if want_paths {
            self.add_facts(&mut out);
            // Ended processes leave the cache.
            self.paths.retain(|k, _| keep.contains(k));
        }
        out
    }
}

impl ProcReader {
    /// Numbers and paths of the processes we may not open.
    fn fill_gaps(&mut self, procs: &mut [Proc], want_paths: bool, keep: &mut HashSet<(u32, u64)>) {
        if !procs.iter().any(|p| p.pid != 0 && (p.created.is_none() || p.mem.is_none() || p.cpu_secs.is_none())) {
            return;
        }
        let all = self.numbers.numbers();
        for p in procs.iter_mut().filter(|p| p.pid != 0) {
            let Some(n) = all.get(&p.pid) else { continue };
            if p.created.is_some_and(|c| c != n.created) {
                continue; // The pid changed hands between the two readings.
            }
            let opened = p.created.is_some();
            p.created = Some(n.created);
            p.cpu_secs = p.cpu_secs.or(Some(n.cpu_secs));
            p.mem = p.mem.or(Some(n.mem));
            if want_paths && !opened {
                let key = (p.pid, n.created);
                keep.insert(key);
                if !self.paths.contains_key(&key) {
                    let path = kernel_path(p.pid).and_then(|k| {
                        if self.drives.is_empty() {
                            self.drives = drives();
                        }
                        monitor_core::origin::dos_path(&k, &self.drives)
                    });
                    self.paths.insert(key, path);
                }
                p.path = self.paths[&key].clone();
            }
        }
    }

    /// Who made each exe, as far as it's known by now.
    fn add_facts(&self, procs: &mut [Proc]) {
        for p in procs {
            let Some(path) = &p.path else { continue };
            let created = p.created.unwrap_or(0);
            let claims = self.os.claims_os(path);
            p.facts = self.signatures.facts(path, created, claims);
            if claims && p.name.eq_ignore_ascii_case("svchost.exe") {
                p.hosted = self.signatures.hosted(p.pid, created, |d| self.os.claims_os(d));
            }
        }
    }
}

/// The kernel's name for a process's exe. Works for every process without
/// opening it, so without admin rights too.
fn kernel_path(pid: u32) -> Option<String> {
    /// SystemProcessIdInformation.
    const PROCESS_ID_INFORMATION: i32 = 88;
    #[repr(C)]
    struct Query {
        pid: usize,
        name: UNICODE_STRING,
    }
    for chars in [1024usize, 32_767] {
        let mut buf = vec![0u16; chars];
        let mut q = Query { pid: pid as usize, name: UNICODE_STRING { Length: 0, MaximumLength: (chars * 2) as u16, Buffer: buf.as_mut_ptr() } };
        // SAFETY: the buffer and its size in bytes match, and it outlives the call.
        let status = unsafe {
            NtQuerySystemInformation(PROCESS_ID_INFORMATION, &mut q as *mut Query as *mut _, std::mem::size_of::<Query>() as u32, std::ptr::null_mut())
        };
        if status >= 0 {
            let n = (q.name.Length as usize / 2).min(chars);
            return (n > 0).then(|| String::from_utf16_lossy(&buf[..n]));
        }
    }
    None
}

/// Each drive letter with its kernel name: ("\Device\HarddiskVolume3", "C:").
fn drives() -> Vec<(String, String)> {
    ('A'..='Z')
        .filter_map(|c| {
            let drive = format!("{c}:");
            let name = w(&drive);
            let mut buf = [0u16; 512];
            // SAFETY: buffer length passed matches.
            let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
            (n > 0).then(|| (from_wide(&buf), drive))
        })
        .collect()
}

/// When a process started (0 if Windows won't say) and its exe's path, if
/// it can be read at all. Works for processes we may not open.
pub fn exe_of(pid: u32) -> (u64, Option<String>) {
    let mut created = 0;
    let mut path = None;
    // SAFETY: documented calls; the handle is closed.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !h.is_null() {
            let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut c, mut x, mut k, mut u) = (z, z, z, z);
            if GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) != 0 {
                created = ticks(c);
            }
            path = image_path(h);
            CloseHandle(h);
        }
    }
    let path = path.or_else(|| kernel_path(pid).and_then(|k| monitor_core::origin::dos_path(&k, &drives())));
    (created, path)
}

/// The full path of a process's exe.
unsafe fn image_path(h: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) == 0 {
        // Long paths: one more try with the largest size Windows allows.
        buf = vec![0u16; 32_768];
        len = buf.len() as u32;
        if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) == 0 {
            return None;
        }
    }
    let s = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    (!s.is_empty()).then_some(s)
}

/// A visible top-level window with a title.
#[derive(Debug, Clone)]
pub struct Win {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
}

/// The windows of these processes that may hold unsaved work: visible,
/// top-level (no owner), with a title. Reading another process's title this
/// way never waits on that process, so a hung app can't hang this one.
/// The processes are never this app, so no title read here sends a message.
pub fn windows_of(pids: &HashSet<u32>) -> Vec<Win> {
    struct Data<'a> {
        pids: &'a HashSet<u32>,
        out: Vec<Win>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let d = &mut *(lp as *mut Data);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if !d.pids.contains(&pid) || IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        // GetWindowTextW reads another process's title without sending it a
        // message (GetWindowTextLength may send one, and a hung app would
        // hang us), so read into a fixed buffer.
        let mut buf = [0u16; 512];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got > 0 {
            d.out.push(Win { hwnd: hwnd as isize, pid, title: String::from_utf16_lossy(&buf[..got as usize]) });
        }
        if d.out.len() >= 200 {
            return 0; // Plenty for the warning.
        }
        1
    }
    let mut d = Data { pids, out: Vec::new() };
    // SAFETY: the callback runs only during the call and writes into `d`.
    unsafe { EnumWindows(Some(cb), &mut d as *mut Data as LPARAM) };
    d.out
}

/// How End task / Kill went.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Processes asked to close their windows.
    pub closed: usize,
    pub ended: usize,
    /// Already gone, or the pid now belongs to another program.
    pub gone: usize,
    /// Windows needs administrator rights for these.
    pub denied: Vec<String>,
    pub failed: Vec<String>,
}

/// Whether `h` is still the process we listed: same start time (or, if
/// that couldn't be read then, the same exe name).
unsafe fn same(h: HANDLE, t: &Target) -> bool {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut x, mut k, mut u) = (z, z, z, z);
    let now = (GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) != 0).then(|| ticks(c));
    match (t.created, now) {
        (Some(a), Some(b)) => a == b,
        (None, _) => image_path(h).is_some_and(|p| p.rsplit(['\\', '/']).next().is_some_and(|n| n.eq_ignore_ascii_case(&t.name))),
        (Some(_), None) => false,
    }
}

/// Carries out the steps. Each process is checked right before it's ended,
/// so a pid that another program got in the meantime is never hit.
pub fn execute(steps: &[Step], targets: &[Target], wins: &[Win]) -> Outcome {
    let mut o = Outcome::default();
    let by_pid: HashMap<u32, &Target> = targets.iter().map(|t| (t.pid, t)).collect();
    let self_pid = std::process::id();
    for step in steps {
        let (pid, terminate) = match step {
            Step::Terminate(p) => (*p, true),
            Step::Close(p) => (*p, false),
        };
        let Some(t) = by_pid.get(&pid) else { continue };
        if pid == self_pid || pid == 0 || pid == 4 {
            continue; // Never, whatever the plan says.
        }
        // SAFETY: handles opened here are closed here; windows are checked
        // to still belong to the process right before the post.
        unsafe {
            let access = if terminate { PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION } else { PROCESS_QUERY_LIMITED_INFORMATION };
            let h = OpenProcess(access, 0, pid);
            if h.is_null() {
                if GetLastError() == ERROR_ACCESS_DENIED {
                    o.denied.push(t.name.clone());
                } else {
                    o.gone += 1;
                }
                continue;
            }
            if !same(h, t) {
                CloseHandle(h);
                o.gone += 1;
                continue;
            }
            if terminate {
                if TerminateProcess(h, 1) != 0 {
                    o.ended += 1;
                } else if GetLastError() == ERROR_ACCESS_DENIED {
                    o.denied.push(t.name.clone());
                } else {
                    o.failed.push(t.name.clone());
                }
            } else {
                let mut posted = 0;
                let mut blocked = false;
                for wn in wins.iter().filter(|x| x.pid == pid) {
                    let hw = wn.hwnd as HWND;
                    let mut owner = 0u32;
                    GetWindowThreadProcessId(hw, &mut owner);
                    if IsWindow(hw) == 0 || owner != pid {
                        continue;
                    }
                    // Like Task Manager's End task: the app may still ask to save.
                    if PostMessageW(hw, WM_CLOSE, 0, 0) != 0 {
                        posted += 1;
                    } else {
                        // An app running as administrator ignores us.
                        blocked = true;
                    }
                }
                if posted > 0 {
                    o.closed += 1;
                } else if blocked {
                    o.denied.push(t.name.clone());
                } else {
                    o.gone += 1;
                }
            }
            CloseHandle(h);
        }
    }
    o
}

/// Whether this copy of the app runs as administrator.
pub fn is_elevated() -> bool {
    // SAFETY: our own process token, read-only; closed after use.
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, &mut e as *mut _ as *mut _, std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len) != 0;
        CloseHandle(tok);
        ok && e.TokenIsElevated != 0
    }
}

/// Whether the person signed in is an administrator running this copy
/// without those rights (so Windows' prompt would just ask "Yes?").
pub fn can_elevate() -> bool {
    // SAFETY: our own process token, read-only; closed after use.
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut kind: i32 = 0;
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenElevationType, &mut kind as *mut _ as *mut _, 4, &mut len) != 0;
        CloseHandle(tok);
        ok && kind == TokenElevationTypeLimited
    }
}

#[derive(Debug, PartialEq)]
pub enum Elevate {
    /// The new copy is starting; this one should quit now.
    Started,
    /// The user said no to Windows' prompt: stay as we are.
    Cancelled,
    Failed,
}

/// Starts this exe again as administrator (Windows asks the user). Only on
/// the user's click. The new copy waits for this one to quit.
pub fn restart_as_admin(owner: HWND) -> Elevate {
    let Some(exe) = super::system::exe_path() else { return Elevate::Failed };
    let verb = w("runas");
    let file = w(&exe);
    let args = w(&format!("{} {}", monitor_core::update::AFTER_RESTART_FLAG, std::process::id()));
    let _away = super::guard::Away::new(); // Windows asks the user first.
    // SAFETY: every string lives until the call returns; SEE_MASK_NOASYNC
    // makes the call finish before it returns.
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOASYNC;
        sei.hwnd = owner;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = args.as_ptr();
        sei.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut sei) != 0 {
            Elevate::Started
        } else if GetLastError() == ERROR_CANCELLED {
            Elevate::Cancelled
        } else {
            Elevate::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monitor_core::tasks::group_memory;

    fn settled() -> (ProcReader, Vec<Proc>) {
        let mut r = ProcReader::new();
        let mut v = r.read(true);
        for _ in 0..600 {
            if !r.checking() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        for _ in 0..600 {
            v = r.read(true);
            if !r.checking() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        (r, v)
    }

    /// On a real Windows, without admin rights: every process has numbers,
    /// Windows' core is one row, and this test program isn't in it.
    #[test]
    fn real_processes_are_told_apart() {
        let (_, v) = settled();
        // A few may end while we read; without this there'd be a hundred.
        let missing = v.iter().filter(|p| p.pid != 0 && p.created.is_none()).count();
        assert!(missing * 20 < v.len(), "{missing} of {}", v.len());
        let services = v.iter().find(|p| p.name.eq_ignore_ascii_case("services.exe")).expect("services.exe runs");
        assert!(services.path.as_ref().is_some_and(|p| p.to_lowercase().ends_with("\\system32\\services.exe")), "{:?}", services.path);
        assert!(services.mem.is_some_and(|m| m > 0));
        let g = group_memory(&v, &os_paths());
        let os = g.iter().find(|x| x.os).expect("a Windows row");
        for n in ["services.exe", "svchost.exe", "csrss.exe", "lsass.exe"] {
            assert!(os.members.iter().any(|m| m.name.eq_ignore_ascii_case(n)), "{n}");
        }
        assert!(!os.members.iter().any(|m| m.pid == std::process::id()));
    }

    /// Prints the rows for this PC: cargo test real_rows -- --ignored --nocapture
    #[test]
    #[ignore = "prints this PC's processes, for checking by eye"]
    fn real_rows() {
        let t = std::time::Instant::now();
        let mut r = ProcReader::new();
        let first = r.read(true);
        println!("first read {:?}, {} processes", t.elapsed(), first.len());
        let before: Vec<Proc> = first.iter().cloned().map(|p| Proc { facts: None, hosted: Vec::new(), ..p }).collect();
        println!("rows before checks: {}", group_memory(&before, &os_paths()).len());
        while r.checking() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        r.read(true);
        while r.checking() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        println!("all checked after {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let v = r.read(true);
        println!("later read {:?}", t.elapsed());
        let t = std::time::Instant::now();
        r.numbers.numbers();
        println!("numbers read {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let mut again = v.clone();
        r.add_facts(&mut again);
        println!("facts read {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let g = group_memory(&v, &os_paths());
        println!("grouping {:?}", t.elapsed());
        for x in &g {
            let mut names: Vec<&str> = x.members.iter().map(|m| m.name.as_str()).collect();
            names.sort();
            names.dedup();
            println!("[{}] {} ({}, {} MB): {}", x.key, x.label, x.members.len(), x.mem >> 20, names.join(", "));
        }
        for p in v.iter().filter(|p| p.path.as_ref().is_some_and(|x| os_paths().claims_os(x))) {
            let s = p.facts.as_ref().and_then(|f| f.signer.clone());
            if s != Some(monitor_core::origin::Signer::Windows) {
                println!("not Windows: {} {:?} {:?}", p.name, p.path, p.facts);
            }
            for h in &p.hosted {
                if h.facts.as_ref().and_then(|f| f.signer.clone()) != Some(monitor_core::origin::Signer::Windows) {
                    println!("hosted, not Windows: {} {:?}", p.pid, h);
                }
            }
        }
    }
}
