//! Crash reports (Sentry) and usage events (PostHog), sent only while the
//! user allows it. See docs/TELEMETRY.md.
//!
//! No SDK: one background thread (`outbox.rs`) posts small JSON bodies with
//! WinHTTP, which is part of Windows, so the exe stays one small file.
//! `crashlog.rs` writes the crash files.
//!
//! Thread safety: any thread may call `track` and `log`; they only pass a
//! message on. The lock around the channel is held just for that, never while
//! something is sent, so it can't be waited for long or in a circle.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use monitor_core::settings::{DisplayMode, Settings};
use monitor_core::telemetry::{Event, Value};
use monitor_core::wire::{self, Keys, Origin};

use super::guard::Worker;
pub use super::outbox::random16;
use super::outbox::{Msg, Outbox, QUIT_WAIT};
use super::util::now_secs;
use super::{crashlog, sendlater, store, supportlater};

/// Set by the release workflow (the tag) and the Store build.
const RELEASE: Option<&str> = option_env!("MRM_VERSION");
/// Same version the updater uses: the release tag, or Cargo.toml's.
pub const VERSION: &str = match RELEASE {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};
/// Sending gives up by itself after about a minute for each file or batch.
const STUCK_SECS: u64 = 300;

/// Read at build time: the release workflow's secrets, or for a local build
/// the file in the home folder (build_keys.rs). Missing or empty means nothing
/// is ever sent and no thread is started.
fn keys() -> &'static Keys {
    static K: OnceLock<Keys> = OnceLock::new();
    K.get_or_init(|| Keys::from_build(option_env!("MECRES_SENTRY_DSN"), option_env!("MECRES_POSTHOG_KEY"), option_env!("MECRES_POSTHOG_HOST")))
}

/// A real user, or us: our own devices and every copy that isn't a release.
pub fn origin() -> Origin {
    static O: OnceLock<Origin> = OnceLock::new();
    *O.get_or_init(|| Origin::of(RELEASE.is_some_and(|v| !v.is_empty()) && !cfg!(debug_assertions), std::env::var(wire::INTERNAL_VAR).ok().as_deref()))
}

struct Line {
    tx: Sender<Msg>,
    worker: Worker,
}

static LINE: Mutex<Option<Line>> = Mutex::new(None);

fn line() -> MutexGuard<'static, Option<Line>> {
    LINE.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    // UI thread only: the settings as last seen, to notice what changed.
    static LAST: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

/// The real thing: the app's keys, folder and network.
fn outbox() -> Outbox {
    Outbox {
        keys: keys().clone(),
        dir: store::data_dir(),
        version: VERSION,
        origin: origin(),
        post: Box::new(|host, path, headers, body, wait| super::http::post(host, path, headers, body, wait).map(|(code, _)| code as u32)),
    }
}

/// Starts a sender thread and gives back the way to reach it.
fn open_line(mut worker: Worker, on: bool) -> Option<Line> {
    let (tx, rx) = channel();
    worker.spawn(256 * 1024, move |pulse| outbox().run(rx, on, &pulse)).then_some(Line { tx, worker })
}

/// Starts the sender and the crash hooks. Call once, at startup.
pub fn start(cfg: &Settings, needs_consent: bool) {
    LAST.with(|l| *l.borrow_mut() = Some(cfg.clone()));
    if !keys().any() {
        return;
    }
    let on = cfg.may_send_data(needs_consent);
    crashlog::set_enabled(on);
    crashlog::install();
    let l = open_line(Worker::new("report", STUCK_SECS), on);
    *line() = l;
    let early: Vec<String> = FAILED.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(w, c)| failure_text(w, *c)).collect();
    for text in early {
        log("warn", &text);
    }
}

/// Starts the sender again if it is stuck. What it had queued is lost, except
/// for what `unsent.json` holds; crash files are kept. Call on every reading.
pub fn check(passed: Duration) {
    // Taken out first: starting a thread and logging both use the line.
    let Some(mut l) = line().take() else { return };
    let stuck = l.worker.stuck(passed);
    let l = if stuck { open_line(l.worker, crashlog::enabled()) } else { Some(l) };
    *line() = l;
    if stuck {
        log("error", "The report work was stuck and was started again");
    }
}

/// The window hung. Written to a crash file, for the next start to send.
pub fn hang(what: &str) {
    if keys().any() && crashlog::enabled() {
        crashlog::write("hang", what, None);
    }
}

/// What failed so far: each kind of failure is reported once per run, so a
/// full disk doesn't fill Sentry.
static FAILED: Mutex<BTreeMap<&'static str, i32>> = Mutex::new(BTreeMap::new());

fn failure_text(what: &str, code: i32) -> String {
    if code == 0 { what.to_string() } else { format!("{what} (code {code})") }
}

/// Reports a failure the app could go on without. `what` is fixed text,
/// never a name or a path from the PC. `code`: Windows' or the server's, or 0.
/// One that happens before `start` is kept until then.
pub fn failed(what: &'static str, code: i32) {
    let new = FAILED.lock().unwrap_or_else(|e| e.into_inner()).insert(what, code).is_none();
    if new {
        log("warn", &failure_text(what, code));
    }
}

/// The same for a failed file operation.
pub fn io_failed(what: &'static str, e: &std::io::Error) {
    failed(what, e.raw_os_error().unwrap_or(0));
}

fn send(m: Msg) {
    if let Some(l) = line().as_ref() {
        let _ = l.tx.send(m);
    }
}

/// Queues a usage event. Values must be identifiers ("widget", "cpu"); the
/// allow-list drops anything else before it is queued.
pub fn track(name: &str, props: &[(&str, Value)]) {
    if !crashlog::enabled() {
        return;
    }
    let ev = Event { name: name.into(), props: props.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>() };
    send(Msg::Event(ev, now_secs()));
}

/// Queues a Sentry log line. Dropped when the user has not allowed sharing;
/// the text is scrubbed here and again in the envelope builder's input.
pub fn log(level: &str, message: &str) {
    if !crashlog::enabled() {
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
    if on != crashlog::enabled() {
        crashlog::set_enabled(on);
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

/// The network came back (or the PC woke from sleep): waiting events, crash
/// reports and feedback are retried within half a minute instead of at the
/// end of their backoff. UI thread only.
pub fn network_back() {
    supportlater::network_back();
    sendlater::network_back(); // The person pressed Send: not tied to sharing.
    if crashlog::enabled() {
        send(Msg::NetworkBack);
    }
}

/// Saves what is queued and sends it if sending was working, waiting at most
/// 2 seconds. Safe to call twice.
pub fn shutdown() {
    track("session_ended", &[]);
    let l = line().take();
    if let Some(Line { tx, .. }) = l {
        let (ack_tx, ack_rx) = channel();
        if tx.send(Msg::Quit(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(QUIT_WAIT + Duration::from_millis(500));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_kept_once_and_says_nothing_private() {
        for _ in 0..3 {
            io_failed("A test file couldn't be saved", &std::io::Error::from_raw_os_error(112));
        }
        let f = FAILED.lock().unwrap();
        assert_eq!(f.get("A test file couldn't be saved"), Some(&112));
        let line = wire::clean_log("warn", &failure_text("A test file couldn't be saved", 112), 1).unwrap();
        assert_eq!(line.message, "A test file couldn't be saved (code 112)");
        assert_eq!(failure_text("x", 0), "x");
    }

    /// A copy built on someone's PC (as these tests are) is never a real user.
    #[test]
    fn a_test_build_is_not_a_real_user() {
        assert!(!origin().is_real_user());
    }
}
