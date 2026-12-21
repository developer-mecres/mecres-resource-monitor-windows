//! Reads every process for the Memory and CPU screens, and carries out End
//! task, Kill process and Kill process tree. The decisions (what to group,
//! what to refuse, in which order to end) are in monitor-core's `tasks`.
//!
//! Processes are read only while the Memory or CPU screen is showing.
//! Names, paths and window titles stay on screen; they are never logged,
//! written to the Activity file or sent.

use std::collections::{HashMap, HashSet};

use monitor_core::tasks::{OsPaths, Proc, Step, Target};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ACCESS_DENIED, ERROR_CANCELLED, FILETIME, HANDLE, HWND, LPARAM,
};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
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
    let mut os_dirs = Vec::new();
    if let Some(pd) = env("ProgramData") {
        os_dirs.push(format!("{pd}\\Microsoft\\Windows Defender"));
        os_dirs.push(format!("{pd}\\Microsoft\\Windows Defender Advanced Threat Protection"));
    }
    if let Some(pf) = env("ProgramFiles") {
        os_dirs.push(format!("{pf}\\Windows Defender"));
        os_dirs.push(format!("{pf}\\Windows Defender Advanced Threat Protection"));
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
/// never changes), so a refresh opens no file names twice.
pub struct ProcReader {
    paths: HashMap<(u32, u64), Option<String>>,
}

impl ProcReader {
    pub fn new() -> ProcReader {
        ProcReader { paths: HashMap::new() }
    }

    /// Forgets everything (when the screens close), so nothing is kept.
    pub fn clear(&mut self) {
        self.paths = HashMap::new();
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
        if want_paths {
            // Ended processes leave the cache.
            self.paths.retain(|k, _| keep.contains(k));
        }
        out
    }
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
