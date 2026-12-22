//! Crash reports (Sentry) and usage events (PostHog), sent only while the
//! user allows it. See docs/TELEMETRY.md.
//!
//! No SDK: one background thread posts small JSON bodies with WinHTTP, which
//! is part of Windows, so the exe stays one small file.
//!
//! Thread safety: the UI thread only sends messages over a channel (`track`,
//! `settings_changed`, `shutdown`). The sender thread owns the queue, the
//! install id and the network. The crash hooks only read atomics and a path
//! that is fixed before they are installed.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use monitor_core::settings::{DisplayMode, Settings};
use monitor_core::telemetry::{Event, Value};
use monitor_core::wire::{self, Backoff, CrashReport, Keys, Outcome, Queue};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Diagnostics::Debug::{RtlCaptureStackBackTrace, SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetModuleInformation, K32GetProcessMemoryInfo, MODULEINFO, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, GetVersionExW, OSVERSIONINFOW, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

use super::store;
use super::util::{now_secs, w};

/// Same version the updater uses: the release tag, or Cargo.toml's.
const VERSION: &str = match option_env!("MRM_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};
const PRODUCT: &str = "mecres-resource-monitor-windows";
const LIB: &str = "mecres-rm-windows";
const SELF_USAGE_EVERY: u64 = 3600;
const QUIT_WAIT: Duration = Duration::from_secs(2);

/// Read at build time from the release workflow's secrets. Missing or empty
/// means nothing is ever sent and no thread is started.
fn keys() -> &'static Keys {
    static K: OnceLock<Keys> = OnceLock::new();
    K.get_or_init(|| Keys::from_build(option_env!("MECRES_SENTRY_DSN"), option_env!("MECRES_POSTHOG_KEY"), option_env!("MECRES_POSTHOG_HOST")))
}

enum Msg {
    Event(Event, u64),
    Log(wire::LogLine),
    Enabled(bool),
    /// The network came back or the PC woke: retry what is waiting soon.
    NetworkBack,
    Quit(Sender<()>),
}

static TX: Mutex<Option<Sender<Msg>>> = Mutex::new(None);
/// Read by the crash hooks: write nothing when the user said no.
static ENABLED: AtomicBool = AtomicBool::new(false);
static EXE_BASE: AtomicUsize = AtomicUsize::new(0);
static EXE_SIZE: AtomicUsize = AtomicUsize::new(0);
/// Null-terminated path of the file the exception hook writes.
static EXCEPTION_FILE: OnceLock<Vec<u16>> = OnceLock::new();

thread_local! {
    // UI thread only: the settings as last seen, to notice what changed.
    static LAST: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

fn crash_dir() -> Option<PathBuf> {
    let d = store::data_dir()?.join("crashes");
    fs::create_dir_all(&d).ok()?;
    Some(d)
}

fn id_file() -> Option<PathBuf> {
    store::data_dir().map(|d| d.join("telemetry_id"))
}

/// Starts the sender and the crash hooks. Call once, at startup.
pub fn start(cfg: &Settings, needs_consent: bool) {
    LAST.with(|l| *l.borrow_mut() = Some(cfg.clone()));
    if !keys().any() {
        return;
    }
    let on = cfg.may_send_data(needs_consent);
    ENABLED.store(on, Ordering::SeqCst);
    install_crash_hooks();
    let (tx, rx) = channel();
    let spawned = std::thread::Builder::new().name("report".into()).stack_size(256 * 1024).spawn(move || run(rx, on));
    if spawned.is_ok() {
        if let Ok(mut g) = TX.lock() {
            *g = Some(tx);
        }
    }
}

fn send(m: Msg) {
    if let Ok(g) = TX.lock() {
        if let Some(tx) = g.as_ref() {
            let _ = tx.send(m);
        }
    }
}

/// Queues a usage event. Values must be identifiers ("widget", "cpu"); the
/// allow-list drops anything else before it is queued.
pub fn track(name: &str, props: &[(&str, Value)]) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let ev = Event { name: name.into(), props: props.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>() };
    send(Msg::Event(ev, now_secs()));
}

/// Queues a Sentry log line. Dropped when the user has not allowed sharing;
/// the text is scrubbed here and again in the envelope builder's input.
pub fn log(level: &str, message: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if let Some(l) = wire::clean_log(level, message, now_secs()) {
        send(Msg::Log(l));
    }
}

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

pub fn kind_name(k: monitor_core::alerts::AlertKind) -> Value {
    use monitor_core::alerts::AlertKind as K;
    text(match k {
        K::Memory => "memory",
        K::Cpu => "cpu",
        K::Storage => "storage",
        K::MemorySpike => "memory_spike",
        K::CpuSpike => "cpu_spike",
        K::StorageSpike => "storage_spike",
    })
}

pub fn mode_name(m: DisplayMode) -> &'static str {
    match m {
        DisplayMode::Widget => "widget",
        DisplayMode::Taskbar => "taskbar",
        DisplayMode::Sidebar => "sidebar",
    }
}

pub fn app_opened(cfg: &Settings, first_run: bool) {
    track("app_opened", &[("mode", text(mode_name(cfg.display_mode))), ("channel", text(if cfg.beta { "beta" } else { "stable" }))]);
    log("info", if first_run { "app opened for the first time" } else { "app opened" });
    if first_run {
        track("display_mode_chosen", &[("mode", text(mode_name(cfg.display_mode)))]);
    }
}

/// Call after every settings change: turns sending on or off and records
/// which choices changed (never any names or paths).
pub fn settings_changed(cfg: &Settings, needs_consent: bool) {
    if !keys().any() {
        return;
    }
    let on = cfg.may_send_data(needs_consent);
    if on != ENABLED.load(Ordering::SeqCst) {
        ENABLED.store(on, Ordering::SeqCst);
        send(Msg::Enabled(on));
    }
    let old = LAST.with(|l| l.borrow_mut().replace(cfg.clone()));
    let Some(old) = old else { return };
    if old.display_mode != cfg.display_mode {
        track("display_mode_chosen", &[("mode", text(mode_name(cfg.display_mode)))]);
    }
    if old.refresh_secs != cfg.refresh_secs {
        track("refresh_rate_set", &[("refresh_secs", Value::Num(cfg.refresh_secs as f64))]);
    }
    let switches = [
        ("memory", old.mem_alert, cfg.mem_alert),
        ("cpu", old.cpu_alert, cfg.cpu_alert),
        ("storage", old.disk_alert, cfg.disk_alert),
        ("storage_spike", old.storage_spike, cfg.storage_spike),
        ("memory_spike", old.mem_spike, cfg.mem_spike),
        ("cpu_spike", old.cpu_spike, cfg.cpu_spike),
        ("notifications", old.notifications, cfg.notifications),
    ];
    for (name, was, now) in switches {
        if was != now {
            track("alert_switch_changed", &[("alert", text(name)), ("enabled", Value::Bool(now))]);
        }
    }
}

/// The network came back (or the PC woke from sleep): waiting events and
/// crash reports are retried within half a minute instead of at the end of
/// their backoff.
pub fn network_back() {
    if ENABLED.load(Ordering::Relaxed) {
        send(Msg::NetworkBack);
    }
}

/// Sends what is queued, waiting at most 2 seconds. Safe to call twice.
pub fn shutdown() {
    track("session_ended", &[]);
    let tx = TX.lock().ok().and_then(|mut g| g.take());
    if let Some(tx) = tx {
        let (ack_tx, ack_rx) = channel();
        if tx.send(Msg::Quit(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(QUIT_WAIT + Duration::from_millis(500));
        }
    }
}

// ---- The sender thread ----

fn run(rx: Receiver<Msg>, mut on: bool) {
    let mut q = Queue::new(now_secs());
    let mut usage = SelfUsage::new();
    // Crash files waiting because the last try had no network.
    let mut crashes = Backoff::new(wire::CRASH_RETRY_FIRST_SECS, wire::CRASH_RETRY_MAX_SECS);
    let mut crashes_waiting = false;
    let try_crashes = |b: &mut Backoff, waiting: &mut bool| {
        *waiting = !send_crashes();
        if *waiting {
            b.failed(now_secs());
        } else {
            b.succeeded();
        }
    };
    let mut logs: Vec<wire::LogLine> = Vec::new();
    if on {
        try_crashes(&mut crashes, &mut crashes_waiting);
    }
    loop {
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Msg::Event(e, at)) => {
                if on {
                    q.push(&e, at);
                }
            }
            Ok(Msg::Log(l)) => {
                if on {
                    if logs.len() >= wire::LOG_QUEUE_CAP {
                        logs.remove(0);
                    }
                    logs.push(l);
                }
            }
            Ok(Msg::Enabled(now_on)) => {
                if now_on && !on {
                    try_crashes(&mut crashes, &mut crashes_waiting);
                }
                if !now_on {
                    forget(&mut q);
                    crashes_waiting = false;
                    crashes.succeeded();
                    logs.clear();
                }
                on = now_on;
            }
            Ok(Msg::NetworkBack) => {
                let now = now_secs();
                q.retry_soon(now);
                crashes.soon(now);
            }
            Ok(Msg::Quit(ack)) => {
                // One last send, only if sending was working: quitting while
                // offline doesn't wait on a send that will fail.
                if on && q.send_at_quit() {
                    send_batch(&mut q, QUIT_WAIT);
                    send_logs(&mut logs, QUIT_WAIT);
                }
                let _ = ack.send(());
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = now_secs();
        if on {
            if let Some(props) = usage.due(now) {
                q.push(&Event { name: "self_usage".into(), props }, now);
            }
        }
        if on && q.due(now) {
            send_batch(&mut q, Duration::from_secs(15));
        }
        if on && crashes_waiting && crashes.ready(now) {
            try_crashes(&mut crashes, &mut crashes_waiting);
        }
        if on && !logs.is_empty() && (logs.len() >= 20 || now.saturating_sub(logs[0].at) >= wire::SEND_EVERY_SECS) {
            send_logs(&mut logs, Duration::from_secs(15));
        }
    }
}

/// Sends queued log lines to Sentry; keeps them for a retry when offline.
fn send_logs(logs: &mut Vec<wire::LogLine>, timeout: Duration) {
    let Some(dsn) = keys().sentry.as_ref() else {
        logs.clear();
        return;
    };
    if logs.is_empty() {
        return;
    }
    let now = now_secs();
    let env = wire::sentry_log_envelope(logs, &wire::event_id(random16()), now, PRODUCT, VERSION);
    let auth = format!("X-Sentry-Auth: {}", dsn.auth_header(VERSION));
    let status = post(&dsn.host, &dsn.envelope_path(), &["Content-Type: application/x-sentry-envelope", &auth], env.as_bytes(), timeout);
    if wire::outcome(status) != Outcome::Retry {
        logs.clear();
    }
}

/// The user turned sharing off: drop the queue, waiting crash reports and
/// the install id, so nothing from before can be sent or linked later.
fn forget(q: &mut Queue) {
    q.clear();
    if let Some(d) = crash_dir() {
        if let Ok(rd) = fs::read_dir(&d) {
            for e in rd.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }
    }
    if let Some(f) = id_file() {
        let _ = fs::remove_file(f);
    }
}

fn install_id() -> Option<String> {
    let f = id_file()?;
    if let Ok(t) = fs::read_to_string(&f) {
        if wire::valid_install_id(&t) {
            return Some(t.trim().to_string());
        }
    }
    let id = wire::uuid_v4(random16());
    fs::write(&f, &id).ok()?;
    Some(id)
}

fn send_batch(q: &mut Queue, timeout: Duration) {
    let Some(key) = keys().posthog_key.as_deref() else {
        q.clear();
        return;
    };
    let Some(id) = install_id() else {
        // The data folder can't be written: wait like a failed send rather
        // than trying to write the id file again on every message.
        q.failed(now_secs());
        return;
    };
    let batch = q.take_batch(now_secs());
    if batch.is_empty() {
        return;
    }
    let common = wire::Common { distinct_id: id, lib: LIB.into(), version: VERSION.into(), os: "Windows".into(), os_version: os_version() };
    let body = wire::posthog_batch(key, &common, &batch);
    let status = post(&keys().posthog_host, "/batch/", &["Content-Type: application/json"], body.as_bytes(), timeout);
    if wire::outcome(status) == Outcome::Retry {
        // Offline, timed out, 429 or 5xx: keep it and wait 1 min, 2, 4...
        q.put_back(batch);
        q.failed(now_secs());
    } else {
        q.sent();
    }
}

/// Sends waiting crash files. False when some are left for a later try
/// because there was no answer (offline) or the server asked to wait.
fn send_crashes() -> bool {
    let Some(d) = crash_dir() else { return true };
    let Ok(rd) = fs::read_dir(&d) else { return true };
    let now = now_secs();
    let files: Vec<(String, u64)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = e.metadata().ok()?;
            if !meta.is_file() || meta.len() > wire::CRASH_FILE_MAX_BYTES {
                // Not one the app wrote: never read into memory or retried.
                let _ = fs::remove_file(e.path());
                return None;
            }
            let at = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            Some((name, at))
        })
        .collect();
    let gone = wire::crashes_to_delete(&files, now);
    for name in &gone {
        let _ = fs::remove_file(d.join(name));
    }
    let Some(dsn) = keys().sentry.as_ref() else { return true };
    for (name, _) in files.iter().filter(|(n, _)| !gone.contains(n)) {
        let path = d.join(name);
        let Some(report) = fs::read_to_string(&path).ok().and_then(|t| CrashReport::from_json(&t)) else {
            let _ = fs::remove_file(&path); // Unreadable: never retried.
            continue;
        };
        let env = wire::sentry_envelope(&report, &wire::event_id(random16()), now, PRODUCT);
        let auth = format!("X-Sentry-Auth: {}", dsn.auth_header(VERSION));
        let status = post(&dsn.host, &dsn.envelope_path(), &["Content-Type: application/x-sentry-envelope", &auth], env.as_bytes(), Duration::from_secs(15));
        match wire::outcome(status) {
            Outcome::Sent | Outcome::Drop => {
                let _ = fs::remove_file(&path);
            }
            Outcome::Retry => return false, // Offline: kept, tried again with backoff.
        }
    }
    true
}

/// HTTPS POST to `host` (no scheme). Returns the HTTP status, or None when
/// there was no answer. Never follows redirects.
fn post(host: &str, path: &str, headers: &[&str], body: &[u8], timeout: Duration) -> Option<u32> {
    let (name, port) = match host.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (host, 443u16),
    };
    let agent = w(&format!("MecresResourceMonitor/{VERSION}"));
    let wname = w(name);
    let wpath = w(path);
    let verb = w("POST");
    let hdr = w(&headers.join("\r\n"));
    let ms = timeout.as_millis().min(60_000) as i32;
    // SAFETY: every handle is checked and closed; buffers outlive the calls.
    unsafe {
        let session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session, ms, ms, ms, ms);
        let never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        WinHttpSetOption(session, WINHTTP_OPTION_REDIRECT_POLICY, &never as *const u32 as *const _, 4);
        let mut status = None;
        let conn = WinHttpConnect(session, wname.as_ptr(), port, 0);
        if !conn.is_null() {
            let req = WinHttpOpenRequest(conn, verb.as_ptr(), wpath.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
            if !req.is_null() {
                let sent = WinHttpSendRequest(req, hdr.as_ptr(), u32::MAX, body.as_ptr() as *const _, body.len() as u32, body.len() as u32, 0);
                if sent != 0 && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0 {
                    let mut code: u32 = 0;
                    let mut len: u32 = 4;
                    if WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut code as *mut u32 as *mut _, &mut len, std::ptr::null_mut()) != 0 {
                        status = Some(code);
                    }
                }
                WinHttpCloseHandle(req);
            }
            WinHttpCloseHandle(conn);
        }
        WinHttpCloseHandle(session);
        status
    }
}

/// 16 unpredictable bytes. std's hasher keys come from the OS random
/// source (ProcessPrng), so no extra DLL is needed.
fn random16() -> [u8; 16] {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = [0u8; 16];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(now_secs());
        h.write_usize(i);
        h.write_u32(std::process::id());
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    out
}

static OS_VERSION: OnceLock<String> = OnceLock::new();

fn os_version() -> String {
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

/// The app's own memory and CPU use, once an hour.
struct SelfUsage {
    next: u64,
    last_cpu: Option<(u64, u64)>,
    cores: u64,
}

impl SelfUsage {
    fn new() -> SelfUsage {
        // SAFETY: plain out-struct.
        let cores = unsafe {
            let mut si: SYSTEM_INFO = std::mem::zeroed();
            GetSystemInfo(&mut si);
            si.dwNumberOfProcessors.max(1) as u64
        };
        let now = now_secs();
        let mut s = SelfUsage { next: now + SELF_USAGE_EVERY, last_cpu: None, cores };
        s.last_cpu = cpu_time_100ns().map(|c| (c, now));
        s
    }

    fn due(&mut self, now: u64) -> Option<BTreeMap<String, Value>> {
        if now < self.next {
            return None;
        }
        self.next = now + SELF_USAGE_EVERY;
        let mut p = BTreeMap::new();
        // SAFETY: our own process; plain out-struct.
        unsafe {
            let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) != 0 {
                p.insert("self_mem_mb".into(), Value::Num(round1(m.WorkingSetSize as f64 / 1_048_576.0)));
            }
        }
        if let (Some(cpu), Some((last, at))) = (cpu_time_100ns(), self.last_cpu) {
            let wall = now.saturating_sub(at).max(1) as f64 * 10_000_000.0 * self.cores as f64;
            p.insert("self_cpu_pct".into(), Value::Num(round1(cpu.saturating_sub(last) as f64 * 100.0 / wall)));
            self.last_cpu = Some((cpu, now));
        }
        Some(p)
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn cpu_time_100ns() -> Option<u64> {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    // SAFETY: our own process; plain out-structs.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    let ft = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    (ok != 0).then(|| ft(k) + ft(u))
}

// ---- Crash hooks ----

fn install_crash_hooks() {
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
    if let Some(d) = crash_dir() {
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
        let report = CrashReport {
            kind: "panic".into(),
            message: wire::scrub(&msg),
            location: info.location().map(|l| wire::clean_location(l.file(), l.line())),
            code: None,
            offset: None,
            frames: frames(),
            release: VERSION.into(),
            os_version: os_version(),
            at: now_secs(),
        };
        if let Some(d) = crash_dir() {
            let name = format!("panic-{}-{}.json", report.at, std::process::id());
            let tmp = d.join(format!("{name}.tmp"));
            if fs::write(&tmp, report.to_json()).is_ok() {
                let _ = fs::rename(&tmp, d.join(name));
            }
        }
    }));
    // SAFETY: installs our filter; it only reads statics and writes a file.
    unsafe { SetUnhandledExceptionFilter(Some(on_exception)) };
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
