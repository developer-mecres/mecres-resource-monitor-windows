//! The thread that sends usage events (PostHog), log lines and crash files
//! (Sentry). `report.rs` is what the rest of the app calls.
//!
//! Thread safety: everything here belongs to the one sender thread. Its keys,
//! folder and way of posting are handed to it, so tests run the same code
//! with a folder and a server of their own and nothing leaves the PC.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use monitor_core::telemetry::{Event, Value};
use monitor_core::watchdog::Pulse;
use monitor_core::wire::{self, Backoff, CrashReport, Keys, Origin, Outcome, Queue};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

use super::crashlog::os_version;
use super::util::now_secs;

const LIB: &str = "mecres-rm-windows";
pub const PRODUCT: &str = "mecres-resource-monitor-windows";
const SELF_USAGE_EVERY: u64 = 3600;
pub const QUIT_WAIT: Duration = Duration::from_secs(2);
const SEND_WAIT: Duration = Duration::from_secs(15);

pub enum Msg {
    Event(Event, u64),
    Log(wire::LogLine),
    Enabled(bool),
    /// The network came back or the PC woke: retry what is waiting soon.
    NetworkBack,
    Quit(Sender<()>),
}

/// (host, path, headers, body, longest wait) to the HTTP status, or None when
/// there was no answer.
pub type Post = Box<dyn Fn(&str, &str, &[&str], &[u8], Duration) -> Option<u32> + Send>;

pub struct Outbox {
    pub keys: Keys,
    /// The app's data folder.
    pub dir: Option<PathBuf>,
    pub version: &'static str,
    pub origin: Origin,
    pub post: Post,
}

pub fn crash_dir(data: Option<PathBuf>) -> Option<PathBuf> {
    let d = data?.join("crashes");
    fs::create_dir_all(&d).ok()?;
    Some(d)
}

impl Outbox {
    fn id_file(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join("telemetry_id"))
    }

    /// Works until the app quits, or until another thread took over.
    pub fn run(self, rx: Receiver<Msg>, mut on: bool, pulse: &Pulse) {
        let mut q = Queue::new(now_secs());
        let mut usage = SelfUsage::new();
        // Crash files waiting because the last try had no network.
        let mut crashes = Backoff::new(wire::CRASH_RETRY_FIRST_SECS, wire::CRASH_RETRY_MAX_SECS);
        let mut crashes_waiting = false;
        let try_crashes = |b: &mut Backoff, waiting: &mut bool| {
            *waiting = !self.send_crashes(pulse);
            if *waiting {
                b.failed(now_secs());
            } else {
                b.succeeded();
            }
        };
        let mut logs: Vec<wire::LogLine> = Vec::new();
        pulse.begin();
        if on {
            try_crashes(&mut crashes, &mut crashes_waiting);
        }
        loop {
            if pulse.retired() {
                return;
            }
            pulse.rest();
            let msg = rx.recv_timeout(Duration::from_secs(15));
            pulse.begin();
            match msg {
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
                        self.forget(&mut q);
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
                        self.send_batch(&mut q, QUIT_WAIT);
                        self.send_logs(&mut logs, QUIT_WAIT);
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
                self.send_batch(&mut q, SEND_WAIT);
            }
            if on && crashes_waiting && crashes.ready(now) {
                try_crashes(&mut crashes, &mut crashes_waiting);
            }
            if on && !logs.is_empty() && (logs.len() >= 20 || now.saturating_sub(logs[0].at) >= wire::SEND_EVERY_SECS) {
                self.send_logs(&mut logs, SEND_WAIT);
            }
        }
    }

    /// Sends queued log lines to Sentry; keeps them for a retry when offline.
    fn send_logs(&self, logs: &mut Vec<wire::LogLine>, timeout: Duration) {
        let Some(dsn) = self.keys.sentry.as_ref() else {
            logs.clear();
            return;
        };
        if logs.is_empty() {
            return;
        }
        let now = now_secs();
        let env = wire::sentry_log_envelope(logs, &wire::event_id(random16()), now, PRODUCT, self.version, self.origin);
        let auth = format!("X-Sentry-Auth: {}", dsn.auth_header(self.version));
        let status = (self.post)(&dsn.host, &dsn.envelope_path(), &["Content-Type: application/x-sentry-envelope", &auth], env.as_bytes(), timeout);
        if wire::outcome(status) != Outcome::Retry {
            logs.clear();
        }
    }

    /// The user turned sharing off: drop the queue, waiting crash reports and
    /// the install id, so nothing from before can be sent or linked later.
    fn forget(&self, q: &mut Queue) {
        q.clear();
        if let Some(d) = crash_dir(self.dir.clone()) {
            if let Ok(rd) = fs::read_dir(&d) {
                for e in rd.flatten() {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        if let Some(f) = self.id_file() {
            let _ = fs::remove_file(f);
        }
    }

    fn install_id(&self) -> Option<String> {
        let f = self.id_file()?;
        if let Ok(t) = fs::read_to_string(&f) {
            if wire::valid_install_id(&t) {
                return Some(t.trim().to_string());
            }
        }
        let id = wire::uuid_v4(random16());
        fs::write(&f, &id).ok()?;
        Some(id)
    }

    fn send_batch(&self, q: &mut Queue, timeout: Duration) {
        let Some(key) = self.keys.posthog_key.as_deref() else {
            q.clear();
            return;
        };
        let Some(id) = self.install_id() else {
            // The data folder can't be written: wait like a failed send rather
            // than trying to write the id file again on every message.
            q.failed(now_secs());
            return;
        };
        let batch = q.take_batch(now_secs());
        if batch.is_empty() {
            return;
        }
        let common = wire::Common { distinct_id: id, lib: LIB.into(), version: self.version.into(), os: "Windows".into(), os_version: os_version(), origin: self.origin };
        let body = wire::posthog_batch(key, &common, &batch);
        let status = (self.post)(&self.keys.posthog_host, "/batch/", &["Content-Type: application/json"], body.as_bytes(), timeout);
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
    fn send_crashes(&self, pulse: &Pulse) -> bool {
        let Some(d) = crash_dir(self.dir.clone()) else { return true };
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
        let Some(dsn) = self.keys.sentry.as_ref() else { return true };
        for (name, _) in files.iter().filter(|(n, _)| !gone.contains(n)) {
            if pulse.retired() {
                return true;
            }
            pulse.beat();
            let path = d.join(name);
            let Some(report) = fs::read_to_string(&path).ok().and_then(|t| CrashReport::from_json(&t)) else {
                let _ = fs::remove_file(&path); // Unreadable: never retried.
                continue;
            };
            let env = wire::sentry_envelope(&report, &wire::event_id(random16()), now, PRODUCT, self.origin);
            let auth = format!("X-Sentry-Auth: {}", dsn.auth_header(self.version));
            let status = (self.post)(&dsn.host, &dsn.envelope_path(), &["Content-Type: application/x-sentry-envelope", &auth], env.as_bytes(), SEND_WAIT);
            match wire::outcome(status) {
                Outcome::Sent | Outcome::Drop => {
                    let _ = fs::remove_file(&path);
                }
                Outcome::Retry => return false, // Offline: kept, tried again with backoff.
            }
        }
        true
    }
}

/// 16 unpredictable bytes. std's hasher keys come from the OS random
/// source (ProcessPrng), so no extra DLL is needed.
pub fn random16() -> [u8; 16] {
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


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::sync::{Arc, Mutex};

    const DSN: &str = "https://abc123@o1.ingest.sentry.io/42";

    struct Sent {
        host: String,
        path: String,
        body: String,
    }

    type Log = Arc<Mutex<Vec<Sent>>>;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mrm-outbox-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// The real sender with a server of our own that gives `status`.
    fn outbox(dir: &std::path::Path, status: Option<u32>) -> (Outbox, Log) {
        let log = Log::default();
        let l = log.clone();
        let post: Post = Box::new(move |host, path, _, body, _| {
            l.lock().unwrap().push(Sent { host: host.into(), path: path.into(), body: String::from_utf8(body.to_vec()).unwrap() });
            status
        });
        let keys = Keys::from_build(Some(DSN), Some("phc_test"), Some("https://eu.i.posthog.com"));
        (Outbox { keys, dir: Some(dir.into()), version: "2026.12.24", origin: Origin::Test, post }, log)
    }

    fn opened() -> Msg {
        Msg::Event(Event { name: "app_opened".into(), props: BTreeMap::from([("mode".into(), Value::Text("widget".into()))]) }, now_secs())
    }

    fn warned() -> Msg {
        Msg::Log(wire::clean_log("warn", "The usage history can't be saved", now_secs()).unwrap())
    }

    /// Runs the thread's whole life on these messages, then quits.
    fn live(o: Outbox, on: bool, msgs: Vec<Msg>) {
        let (tx, rx) = channel();
        for m in msgs {
            tx.send(m).unwrap();
        }
        let (ack, done) = channel();
        tx.send(Msg::Quit(ack)).unwrap();
        o.run(rx, on, &Pulse::default());
        done.recv().unwrap();
    }

    fn crash_file(dir: &std::path::Path) -> PathBuf {
        let r = CrashReport {
            kind: "hang".into(),
            message: "The window stopped responding".into(),
            location: None,
            code: None,
            offset: None,
            frames: vec![],
            release: "2026.12.24".into(),
            os_version: "10.0.26300".into(),
            at: now_secs(),
        };
        let f = crash_dir(Some(dir.into())).unwrap().join("hang-1.json");
        fs::write(&f, r.to_json()).unwrap();
        f
    }

    #[test]
    fn events_logs_and_crashes_reach_their_server_marked_as_a_test() {
        let dir = temp("all");
        let f = crash_file(&dir);
        let (o, log) = outbox(&dir, Some(200));
        live(o, true, vec![opened(), warned()]);
        assert!(!f.exists(), "sent, so deleted");
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 3);
        let find = |part: &str| log.iter().find(|s| s.body.contains(part)).unwrap_or_else(|| panic!("{part} not sent"));
        for part in ["The window stopped responding", "The usage history can't be saved"] {
            let s = find(part);
            assert_eq!((s.host.as_str(), s.path.as_str()), ("o1.ingest.sentry.io", "/api/42/envelope/"));
        }
        let s = find("app_opened");
        assert_eq!((s.host.as_str(), s.path.as_str()), ("eu.i.posthog.com", "/batch/"));
        assert!(log.iter().all(|s| s.body.contains("\"test\"") && !s.body.contains("production")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_leaves_the_pc_when_sharing_is_off_or_turned_off() {
        let dir = temp("off");
        let (o, log) = outbox(&dir, Some(200));
        live(o, false, vec![opened(), warned()]);
        assert!(log.lock().unwrap().is_empty());
        let (o, log) = outbox(&dir, None); // Offline at first.
        let f = crash_file(&dir);
        live(o, true, vec![opened(), warned(), Msg::Enabled(false)]);
        assert!(!f.exists() && !dir.join("telemetry_id").exists());
        assert!(log.lock().unwrap().iter().all(|s| !s.body.contains("app_opened")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_crash_report_waits_for_the_network_but_not_for_a_refusal() {
        for (status, kept) in [(None, true), (Some(503), true), (Some(429), true), (Some(400), false), (Some(200), false)] {
            let dir = temp("retry");
            let f = crash_file(&dir);
            let (o, _) = outbox(&dir, status);
            assert_eq!(o.send_crashes(&Pulse::default()), !kept);
            assert_eq!(f.exists(), kept, "{status:?}");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_replaced_sender_sends_nothing_more() {
        let dir = temp("retired");
        let f = crash_file(&dir);
        let (o, log) = outbox(&dir, Some(200));
        let (tx, rx) = channel();
        tx.send(opened()).unwrap();
        let pulse = Pulse::default();
        pulse.retire();
        o.run(rx, true, &pulse);
        assert!(f.exists() && log.lock().unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Sends one of each to the real servers, marked "test". Needs the two
    /// keys in the environment, so it only runs when asked for:
    /// `cargo test -p mecres-resource-monitor live_ -- --ignored`
    #[test]
    #[ignore]
    fn live_sentry_and_posthog_accept_what_we_send() {
        let var = |k: &str| std::env::var(k).ok();
        let keys = Keys::from_build(var("MECRES_SENTRY_DSN").as_deref(), var("MECRES_POSTHOG_KEY").as_deref(), var("MECRES_POSTHOG_HOST").as_deref());
        assert!(keys.sentry.is_some() && keys.posthog_key.is_some(), "set MECRES_SENTRY_DSN and MECRES_POSTHOG_KEY");
        let dir = temp("live");
        crash_file(&dir);
        let codes = Arc::new(Mutex::new(Vec::new()));
        let c = codes.clone();
        let post: Post = Box::new(move |host, path, headers, body, wait| {
            let code = super::super::http::post(host, path, headers, body, wait).map(|x| x.0 as u32);
            c.lock().unwrap().push(code);
            code
        });
        let o = Outbox { keys, dir: Some(dir.clone()), version: "2026.12.24", origin: Origin::Test, post };
        live(o, true, vec![opened(), warned()]);
        assert_eq!(*codes.lock().unwrap(), [Some(200); 3]);
        fs::remove_dir_all(dir).unwrap();
    }
}
