//! Writes a small file when the app crashes or hangs, for the next start to
//! send (see docs/TELEMETRY.md). Nothing is sent at that moment.
//!
//! Thread safety: the hooks can run on any thread at any time. They only read
//! atomics and two values that are fixed before the hooks are installed.

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

use monitor_core::wire::{self, CrashReport};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Diagnostics::Debug::{RtlCaptureStackBackTrace, SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, MODULEINFO};
use windows_sys::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::outbox::crash_dir;
use super::report::VERSION;
use super::store;
use super::util::now_secs;

/// Write nothing when the user said no.
static ENABLED: AtomicBool = AtomicBool::new(false);
static EXE_BASE: AtomicUsize = AtomicUsize::new(0);
static EXE_SIZE: AtomicUsize = AtomicUsize::new(0);
/// Null-terminated path of the file the exception hook writes.
static EXCEPTION_FILE: OnceLock<Vec<u16>> = OnceLock::new();
static OS_VERSION: OnceLock<String> = OnceLock::new();

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

pub fn os_version() -> String {
    OS_VERSION
        .get_or_init(|| {
            // SAFETY: plain out-struct; the manifest declares Windows 10+, so the
            // real version is reported.
            unsafe {
                let mut v: OSVERSIONINFOW = std::mem::zeroed();
                v.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
                if GetVersionExW(&mut v) == 0 {
                    return String::new();
                }
                format!("{}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber)
            }
        })
        .clone()
}

pub fn install() {
    // SAFETY: our own exe's module; plain out-struct.
    unsafe {
        let base = GetModuleHandleW(std::ptr::null());
        let mut mi: MODULEINFO = std::mem::zeroed();
        if K32GetModuleInformation(GetCurrentProcess(), base, &mut mi, std::mem::size_of::<MODULEINFO>() as u32) != 0 {
            EXE_BASE.store(mi.lpBaseOfDll as usize, Ordering::SeqCst);
            EXE_SIZE.store(mi.SizeOfImage as usize, Ordering::SeqCst);
        }
    }
    let _ = os_version(); // Worked out now, so the exception hook only reads it.
    if let Some(d) = crash_dir(store::data_dir()) {
        let mut p: Vec<u16> = d.join("exception.json").as_os_str().encode_wide_vec();
        p.push(0);
        let _ = EXCEPTION_FILE.set(p);
    }
    std::panic::set_hook(Box::new(|info| {
        if !ENABLED.load(Ordering::SeqCst) {
            return;
        }
        let payload = info.payload();
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        write("panic", &msg, info.location().map(|l| wire::clean_location(l.file(), l.line())));
    }));
    // SAFETY: installs our filter; it only reads statics and writes a file.
    unsafe { SetUnhandledExceptionFilter(Some(on_exception)) };
}

/// Writes a crash file. `kind`: "panic" or "hang".
pub fn write(kind: &str, message: &str, location: Option<String>) {
    let report = CrashReport {
        kind: kind.into(),
        message: wire::scrub(message),
        location,
        code: None,
        offset: None,
        frames: frames(),
        release: VERSION.into(),
        os_version: os_version(),
        at: now_secs(),
    };
    let Some(d) = crash_dir(store::data_dir()) else { return };
    let name = format!("{kind}-{}-{}.json", report.at, std::process::id());
    let tmp = d.join(format!("{name}.tmp"));
    if fs::write(&tmp, report.to_json()).is_ok() {
        let _ = fs::rename(&tmp, d.join(name));
    }
}

trait EncodeWideVec {
    fn encode_wide_vec(&self) -> Vec<u16>;
}

impl EncodeWideVec for std::ffi::OsStr {
    fn encode_wide_vec(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().collect()
    }
}

fn offset_of(addr: usize) -> Option<usize> {
    let base = EXE_BASE.load(Ordering::Relaxed);
    let size = EXE_SIZE.load(Ordering::Relaxed);
    (base != 0 && addr >= base && addr < base + size).then(|| addr - base)
}

fn frames() -> Vec<String> {
    let mut buf = [std::ptr::null_mut(); wire::FRAMES_MAX];
    // SAFETY: fixed buffer of the size passed.
    let n = unsafe { RtlCaptureStackBackTrace(2, buf.len() as u32, buf.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    buf[..n.min(buf.len())].iter().map(|p| offset_of(*p as usize).map(|o| format!("0x{o:x}")).unwrap_or_else(|| "other".into())).collect()
}

/// Writes bytes into a fixed buffer without allocating (safe in a crash).
struct Buf {
    b: [u8; 2048],
    n: usize,
}

impl Buf {
    fn s(&mut self, s: &str) {
        for &c in s.as_bytes() {
            if self.n < self.b.len() {
                self.b[self.n] = c;
                self.n += 1;
            }
        }
    }
    fn hex(&mut self, v: u64) {
        self.s("0x");
        let mut started = false;
        for i in (0..16).rev() {
            let d = ((v >> (i * 4)) & 15) as usize;
            if d != 0 || started || i == 0 {
                started = true;
                self.s(&"0123456789abcdef"[d..d + 1]);
            }
        }
    }
    fn dec(&mut self, mut v: u64) {
        let mut tmp = [0u8; 20];
        let mut i = tmp.len();
        loop {
            i -= 1;
            tmp[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for &c in &tmp[i..] {
            self.s(core::str::from_utf8(&[c]).unwrap_or("0"));
        }
    }
    fn addr(&mut self, a: usize) {
        self.s("\"");
        match offset_of(a) {
            Some(o) => self.hex(o as u64),
            None => self.s("other"),
        }
        self.s("\"");
    }
}

/// Last chance for a Windows exception: write a crash file, then let
/// Windows carry on as usual (Windows Error Reporting still runs).
unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    const CONTINUE_SEARCH: i32 = 0;
    if !ENABLED.load(Ordering::SeqCst) || info.is_null() || (*info).ExceptionRecord.is_null() {
        return CONTINUE_SEARCH;
    }
    let Some(path) = EXCEPTION_FILE.get() else { return CONTINUE_SEARCH };
    let rec = &*(*info).ExceptionRecord;
    let mut b = Buf { b: [0; 2048], n: 0 };
    b.s("{\"kind\":\"exception\",\"message\":\"\",\"location\":null,\"code\":\"");
    b.hex(rec.ExceptionCode as u32 as u64);
    b.s("\",\"offset\":");
    b.addr(rec.ExceptionAddress as usize);
    b.s(",\"frames\":[");
    let mut st = [std::ptr::null_mut(); wire::FRAMES_MAX];
    let n = RtlCaptureStackBackTrace(1, st.len() as u32, st.as_mut_ptr(), std::ptr::null_mut()) as usize;
    for (i, p) in st[..n.min(st.len())].iter().enumerate() {
        if i > 0 {
            b.s(",");
        }
        b.addr(*p as usize);
    }
    b.s("],\"release\":\"");
    b.s(VERSION);
    b.s("\",\"os_version\":\"");
    b.s(OS_VERSION.get().map(String::as_str).unwrap_or(""));
    b.s("\",\"at\":");
    let mut ft = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut ft);
    let t = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) / 10_000_000;
    b.dec(t.saturating_sub(11_644_473_600));
    b.s("}");
    let h = CreateFileW(path.as_ptr(), GENERIC_WRITE, 0, std::ptr::null(), CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut());
    if h != INVALID_HANDLE_VALUE {
        let mut written = 0u32;
        WriteFile(h, b.b.as_ptr(), b.n as u32, &mut written, std::ptr::null_mut());
        CloseHandle(h);
    }
    CONTINUE_SEARCH
}
