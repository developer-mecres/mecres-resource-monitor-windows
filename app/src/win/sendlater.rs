//! Sends feedback and ratings that had no answer the first time, by itself:
//! at start, when the network is back, after sleep, and otherwise after 1
//! minute, 2, 4 ... up to an hour. The rules are in `monitor_core::outtray`.
//!
//! The file (`feedback.bin`) is encrypted for the signed-in Windows user, as
//! it may hold an email address. Nothing in it is ever logged.
//!
//! Thread safety: the UI thread owns the list and the file. A worker thread
//! gets a copy, sends it and answers over a channel, so no lock is held while
//! anything is sent or written. If the app ends between the two, an item may
//! go twice; its UUID makes PostHog count it once.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monitor_core::feedback;
use monitor_core::outtray::{Item, Tray, FILE_MAX_BYTES};
use monitor_core::wire::{Backoff, Origin, Outcome, SEND_RETRY_FIRST_SECS, SEND_RETRY_MAX_SECS};

use super::guard::Worker;
use super::util::now_secs;
use super::{report, secret_store, store};

/// WinHTTP ends one request after about a minute; the thread beats between two.
const STUCK_SECS: u64 = 120;
const UNSAVED: &str = "Waiting feedback couldn't be saved";

type Post = Arc<dyn Fn(&str) -> Option<u32> + Send + Sync>;
/// The items as they were, and what is left of each.
type Round = (Vec<Item>, Vec<Item>);

struct Later {
    file: Option<PathBuf>,
    tray: Tray,
    retry: Backoff,
    worker: Worker,
    going: Option<Receiver<Round>>,
    post: Post,
}

thread_local! {
    static LATER: RefCell<Option<Later>> = const { RefCell::new(None) };
}

/// Ratings that failed after their form had closed, from their thread.
static FAILED: Mutex<Vec<Item>> = Mutex::new(Vec::new());

/// One HTTPS POST to PostHog. The status, or None when there was no answer.
pub fn post(body: &str) -> Option<u32> {
    let code = super::http::post_json(feedback::HOST, feedback::PATH, body, Duration::from_secs(12)).map(|(code, _)| code.into());
    if !matches!(code, Some(200..=299)) {
        report::failed("Feedback couldn't be sent", code.unwrap_or(0) as i32);
    }
    code
}

fn with<R>(f: impl FnOnce(&mut Later) -> R) -> R {
    LATER.with(|l| f(l.borrow_mut().get_or_insert_with(|| Later::open(store::data_dir(), Arc::new(post), now_secs()))))
}

/// Keeps an item for later. False when it can't be kept; then the form still
/// has the text. UI thread only.
pub fn keep(item: Item) -> bool {
    with(|l| l.keep(item, now_secs()))
}

/// The same from another thread, for a rating whose form is gone.
pub fn keep_from_thread(item: Item) {
    let mut f = FAILED.lock().unwrap_or_else(|e| e.into_inner());
    if f.len() < monitor_core::outtray::MAX_ITEMS {
        f.push(item);
    }
}

/// Call on every reading. Costs next to nothing when nothing waits.
pub fn check(passed: Duration) {
    let new = std::mem::take(&mut *FAILED.lock().unwrap_or_else(|e| e.into_inner()));
    with(|l| {
        let now = now_secs();
        for item in new {
            l.keep(item, now);
        }
        l.check(passed, now, report::origin());
    });
}

/// The network came back or the PC woke. UI thread only.
pub fn network_back() {
    with(|l| l.retry.soon(now_secs()));
}

impl Later {
    fn open(dir: Option<PathBuf>, post: Post, now: u64) -> Later {
        let mut l = Later {
            file: dir.map(|d| d.join("feedback.bin")),
            tray: Tray::default(),
            retry: Backoff::new(SEND_RETRY_FIRST_SECS, SEND_RETRY_MAX_SECS),
            worker: Worker::new("feedback", STUCK_SECS),
            going: None,
            post,
        };
        l.load(now);
        l
    }

    fn load(&mut self, now: u64) {
        let Some(p) = &self.file else { return };
        let bytes = match fs::metadata(p) {
            Err(_) => return,
            Ok(m) if !m.is_file() || m.len() > FILE_MAX_BYTES + 4096 => None,
            Ok(_) => fs::read(p).ok(),
        };
        match bytes.and_then(|b| secret_store::unprotect(&b)).and_then(|t| Tray::decode(&t)) {
            Some(t) => {
                self.tray = t;
                if self.tray.expire(now) || self.tray.is_empty() {
                    self.save();
                }
            }
            None => {
                report::failed("Waiting feedback was damaged and was deleted", 0);
                self.delete();
            }
        }
    }

    fn delete(&self) {
        let Some(p) = &self.file else { return };
        if let Err(e) = fs::remove_file(p) {
            if e.kind() != std::io::ErrorKind::NotFound {
                report::io_failed("Waiting feedback couldn't be deleted", &e);
            }
        }
    }

    fn save(&self) -> bool {
        if self.tray.is_empty() {
            self.delete();
            return true;
        }
        let Some(p) = &self.file else { return false };
        match secret_store::protect(&self.tray.encode()) {
            Some(b) => store::write_atomic(p, &b, UNSAVED),
            None => {
                report::failed(UNSAVED, 0);
                false
            }
        }
    }

    fn keep(&mut self, item: Item, now: u64) -> bool {
        self.tray.expire(now);
        if !self.tray.add(item.clone()) {
            return false;
        }
        if !self.save() {
            self.tray.remove(&item);
            return false;
        }
        // It has just failed, so not again at once.
        if self.retry.ready(now) {
            self.retry.failed(now);
        }
        true
    }

    fn check(&mut self, passed: Duration, now: u64, origin: Origin) {
        if let Some((before, after)) = self.going.as_ref().and_then(|r| r.try_recv().ok()) {
            self.going = None;
            if after.iter().all(Item::done) {
                self.retry.succeeded();
            } else {
                self.retry.failed(now);
            }
            if self.tray.sent(&before, &after) {
                self.save();
            }
        }
        if self.worker.stuck(passed) {
            self.going = None; // Its answer no longer counts.
            self.retry.failed(now);
        }
        if self.going.is_some() || self.tray.is_empty() || !self.retry.ready(now) {
            return;
        }
        if self.tray.expire(now) {
            self.save();
        }
        self.start(now, origin);
    }

    fn start(&mut self, now: u64, origin: Origin) {
        let before = self.tray.items().to_vec();
        if before.is_empty() {
            return;
        }
        let (tx, rx) = channel();
        let post = self.post.clone();
        let started = self.worker.spawn(128 * 1024, move |pulse| {
            pulse.begin();
            let mut after = before.clone();
            for item in &mut after {
                let o = item.send(origin, &|body| {
                    pulse.beat();
                    if pulse.retired() { None } else { post(body) }
                });
                // Offline: the others would fail too.
                if o == Outcome::Retry {
                    break;
                }
            }
            pulse.rest();
            let _ = tx.send((before, after));
        });
        if started {
            self.going = Some(rx);
        } else {
            self.retry.failed(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monitor_core::feedback::{Feedback, Rating, CATEGORIES};
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mrm-later-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A server of our own: its status (0 = no answer) and what it got.
    struct Server {
        status: AtomicU32,
        got: Mutex<Vec<String>>,
    }

    fn open(d: &std::path::Path, s: &Arc<Server>, now: u64) -> Later {
        let s = s.clone();
        let post = move |b: &str| {
            s.got.lock().unwrap().push(b.to_string());
            Some(s.status.load(Ordering::SeqCst)).filter(|c| *c != 0)
        };
        Later::open(Some(d.into()), Arc::new(post), now)
    }

    fn server(status: u32) -> Arc<Server> {
        Arc::new(Server { status: AtomicU32::new(status), got: Mutex::default() })
    }

    fn item(n: usize, now: u64) -> Item {
        let id = format!("00000000-0000-4000-8000-{n:012}");
        Item {
            at: now,
            app: "2026.12.25".into(),
            os: "Windows 11 26300".into(),
            feedback: Some(Feedback { category: CATEGORIES[0], message: "my private words".into(), email: "me@example.com".into() }),
            feedback_id: Some(format!("fb-{id}")),
            rating: Some((Rating::Up, format!("rt-{id}"))),
        }
    }

    /// Checks until the round that was started has been taken in.
    fn round(l: &mut Later, now: u64) {
        for _ in 0..500 {
            l.check(Duration::ZERO, now, Origin::Test);
            if l.going.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer");
    }

    #[test]
    fn kept_over_a_restart_and_sent_once_when_online() {
        let (d, s, now) = (temp("restart"), server(0), 1_800_000_000);
        let mut l = open(&d, &s, now);
        assert!(l.keep(item(1, now), now));
        let raw = fs::read(d.join("feedback.bin")).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"my private"), "encrypted");
        drop(l);

        let mut l = open(&d, &s, now + 60);
        round(&mut l, now + 60);
        assert_eq!(s.got.lock().unwrap().len(), 1, "tried at start");
        l.check(Duration::ZERO, now + 61, Origin::Test);
        assert!(l.going.is_none(), "still offline: waits");

        s.status.store(200, Ordering::SeqCst);
        l.retry.soon(now + 61); // The network is back.
        l.check(Duration::ZERO, now + 62, Origin::Test);
        assert!(l.going.is_none());
        round(&mut l, now + 100);
        assert_eq!(s.got.lock().unwrap().len(), 3, "the feedback, then its rating");
        assert!(l.tray.is_empty() && !d.join("feedback.bin").exists());
        for i in 1..50 {
            l.check(Duration::ZERO, now + 100 + i * 4000, Origin::Test);
        }
        assert_eq!(s.got.lock().unwrap().len(), 3);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_day_offline_is_about_thirty_tries() {
        let (d, s, now) = (temp("day"), server(0), 1_800_000_000);
        let mut l = open(&d, &s, now);
        l.keep(item(1, now), now);
        l.keep(item(2, now), now);
        for t in (0..86_400).step_by(30) {
            round(&mut l, now + t);
        }
        let n = s.got.lock().unwrap().len();
        assert!((20..=32).contains(&n), "{n}");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn refused_or_too_old_is_deleted() {
        let (d, s, now) = (temp("refused"), server(400), 1_800_000_000);
        let mut l = open(&d, &s, now);
        l.keep(item(1, now), now);
        round(&mut l, now + 60);
        round(&mut l, now + 600); // Its rating, on its own.
        assert!(l.tray.is_empty() && !d.join("feedback.bin").exists());
        l.keep(item(2, now), now + 600);
        let l = open(&d, &s, now + 8 * 86_400);
        assert!(l.tray.is_empty() && !d.join("feedback.bin").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_damaged_file_is_deleted_and_a_full_disk_says_no() {
        let (d, s, now) = (temp("bad"), server(200), 1_800_000_000);
        for bad in [vec![], b"{}".to_vec(), vec![7; 200 * 1024], secret_store::protect("{}").unwrap()] {
            fs::write(d.join("feedback.bin"), bad).unwrap();
            assert!(open(&d, &s, now).tray.is_empty());
            assert!(!d.join("feedback.bin").exists());
        }
        let mut l = open(&d.join("no such folder"), &s, now);
        assert!(!l.keep(item(1, now), now), "the form keeps the text");
        assert!(l.tray.is_empty(), "not sent behind the person's back");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_stuck_send_is_replaced_and_nothing_is_lost() {
        let (d, now) = (temp("stuck"), 1_800_000_000);
        let (free, wait) = channel::<()>();
        let wait = Mutex::new(wait);
        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        let post: Post = Arc::new(move |_| {
            if c.fetch_add(1, Ordering::SeqCst) == 0 {
                let _ = wait.lock().unwrap().recv(); // Hangs.
            }
            Some(200)
        });
        let mut l = Later::open(Some(d.clone()), post, now);
        l.keep(item(1, now), now);
        l.check(Duration::ZERO, now + 60, Origin::Test);
        while calls.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        for _ in 0..12 {
            l.check(Duration::from_secs(30), now + 61, Origin::Test);
        }
        assert!(l.going.is_none(), "given up");
        assert_eq!(l.tray.items().len(), 1);
        round(&mut l, now + 7200);
        assert!(l.tray.is_empty());
        free.send(()).unwrap();
        fs::remove_dir_all(d).unwrap();
    }
}
