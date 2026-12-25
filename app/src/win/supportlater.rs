//! Keeps the support request that couldn't be sent and sends it when the
//! service answers again. The rules are in monitor_core::supportwait.
//!
//! It is in `support-waiting.bin` in the app's data folder, encrypted for this
//! Windows user, and deleted once it arrived. UI thread only; the sending is
//! on a watched thread (docs/WATCHDOG.md) that owns nothing but a copy.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

use monitor_core::support::Created;
use monitor_core::supportwait::{self as wait, Next, Waiting};
use monitor_core::wire::{Backoff, SEND_RETRY_FIRST_SECS, SEND_RETRY_MAX_SECS};

use super::guard::Worker;
use super::util::now_secs;
use super::{http, report, secret_store, store};

const STUCK_SECS: u64 = 90;
const UNSAVED: &str = "A waiting support message couldn't be saved";

type Post = Arc<dyn Fn(&str) -> Option<(u16, String)> + Send + Sync>;

/// Something to tell the person.
#[derive(Debug, PartialEq)]
pub enum News {
    /// It arrived: the ticket, the message and the email.
    Sent(Created, String, String),
    /// It won't go by itself any more.
    Held,
}

struct Later {
    file: Option<PathBuf>,
    waiting: Option<Waiting>,
    retry: Backoff,
    worker: Worker,
    /// The answer for the request with this id.
    going: Option<(String, Receiver<Next>)>,
    post: Post,
}

thread_local! {
    static LATER: RefCell<Option<Later>> = const { RefCell::new(None) };
}

/// One request to the support service. None: no answer.
pub fn post(body: &str) -> Option<(u16, String)> {
    let host = monitor_core::support::RELAY_BASE.trim_start_matches("https://");
    http::post_json(host, "/v1/support", body, Duration::from_secs(15))
}

fn with<R>(f: impl FnOnce(&mut Later) -> R) -> R {
    LATER.with(|l| f(l.borrow_mut().get_or_insert_with(|| Later::open(store::data_dir(), Arc::new(post), now_secs()))))
}

/// Keeps a request the person sent. False when it can't be kept (one already
/// waits, the disk is full, or it is too old): the form then keeps the text.
pub fn keep(w: Waiting) -> bool {
    with(|l| l.keep(w, now_secs()))
}

/// The message and email that didn't get through, for the form.
pub fn take_held() -> Option<(String, String)> {
    with(Later::take_held)
}

/// "Clear my support data" takes this back too.
pub fn forget() {
    with(Later::forget)
}

pub fn network_back() {
    with(|l| l.retry.soon(now_secs()));
}

/// Called on every reading.
pub fn check(passed: Duration) -> Option<News> {
    with(|l| l.check(passed, now_secs()))
}

impl Later {
    fn open(dir: Option<PathBuf>, post: Post, now: u64) -> Later {
        let mut l = Later {
            file: dir.map(|d| d.join("support-waiting.bin")),
            waiting: None,
            retry: Backoff::new(SEND_RETRY_FIRST_SECS, SEND_RETRY_MAX_SECS),
            worker: Worker::new("waiting support message", STUCK_SECS),
            going: None,
            post,
        };
        let Some(Ok(m)) = l.file.as_ref().map(fs::metadata) else { return l };
        let text = if m.is_file() && m.len() <= wait::FILE_MAX_BYTES { l.file.as_ref().and_then(|p| fs::read(p).ok()) } else { None };
        l.waiting = text.and_then(|b| secret_store::unprotect(&b)).and_then(|t| Waiting::decode(&t));
        if l.waiting.is_none() {
            report::failed("A waiting support message was damaged and was deleted", 0);
        }
        if l.waiting.as_ref().is_none_or(|w| w.expired(now)) {
            l.forget();
        }
        l
    }

    fn save(&self) -> bool {
        let (Some(p), Some(w)) = (&self.file, &self.waiting) else { return false };
        match secret_store::protect(&w.encode()) {
            Some(b) => store::write_atomic(p, &b, UNSAVED),
            None => {
                report::failed(UNSAVED, 0);
                false
            }
        }
    }

    fn keep(&mut self, w: Waiting, now: u64) -> bool {
        if self.waiting.is_some() || !w.may_send(now) {
            return false;
        }
        self.waiting = Some(w);
        if !self.save() {
            self.waiting = None;
            return false;
        }
        self.retry.failed(now); // It just did.
        true
    }

    fn take_held(&mut self) -> Option<(String, String)> {
        let w = self.waiting.take_if(|w| w.held)?;
        self.forget();
        Some((w.message, w.email))
    }

    fn forget(&mut self) {
        self.waiting = None;
        self.going = None;
        self.retry.succeeded();
        let Some(p) = &self.file else { return };
        if let Err(e) = fs::remove_file(p) {
            if e.kind() != std::io::ErrorKind::NotFound {
                report::io_failed("A waiting support message couldn't be deleted", &e);
            }
        }
    }

    fn hold(&mut self) -> Option<News> {
        self.waiting.as_mut()?.held = true;
        self.save();
        Some(News::Held)
    }

    fn check(&mut self, passed: Duration, now: u64) -> Option<News> {
        if self.worker.stuck(passed) && self.going.take().is_some() {
            self.retry.failed(now);
        }
        let id = self.waiting.as_ref().filter(|w| !w.held)?.id.clone();
        if let Some((sent, rx)) = &self.going {
            let next = rx.try_recv().ok()?;
            let mine = *sent == id;
            self.going = None;
            match next {
                _ if !mine => {}
                Next::Arrived(c) => {
                    let w = self.waiting.take()?;
                    self.forget();
                    return Some(News::Sent(c, w.message, w.email));
                }
                Next::Refused => return self.hold(),
                Next::Again(secs) => {
                    self.retry.failed(now);
                    self.retry.not_before(now + secs, now);
                }
            }
        }
        let w = self.waiting.as_ref()?;
        if !w.may_send(now) {
            return self.hold();
        }
        if self.retry.ready(now) {
            self.start(w.id.clone(), w.body(), now);
        }
        None
    }

    fn start(&mut self, id: String, body: String, now: u64) {
        let (tx, rx) = channel();
        let post = self.post.clone();
        let started = self.worker.spawn(256 * 1024, move |pulse| {
            pulse.begin();
            let answer = post(&body);
            pulse.rest();
            let _ = tx.send(wait::next(answer.as_ref().map(|(s, b)| (*s, b.as_str()))));
        });
        if started {
            self.going = Some((id, rx));
        } else {
            self.retry.failed(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const NOW: u64 = 1_800_000_000;
    const OK: &str = r#"{"ok":true,"ticket_id":"t","number":7,"token":"k","created_at":""}"#;

    struct Service {
        answer: Mutex<Option<(u16, String)>>,
        got: Mutex<Vec<String>>,
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mrm-supportlater-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn service() -> Arc<Service> {
        Arc::new(Service { answer: Mutex::new(None), got: Mutex::default() })
    }

    fn open(d: &std::path::Path, s: &Arc<Service>, now: u64) -> Later {
        let s = s.clone();
        Later::open(Some(d.into()), Arc::new(move |b: &str| {
            s.got.lock().unwrap().push(b.into());
            s.answer.lock().unwrap().clone()
        }), now)
    }

    fn request() -> Waiting {
        Waiting {
            at: NOW,
            id: "00000000-0000-4000-8000-000000000001".into(),
            message: "my private words".into(),
            email: "me@example.com".into(),
            app: "2026.12.25".into(),
            os: "Windows 11".into(),
            held: false,
        }
    }

    /// Checks until the request that is out has its answer.
    fn round(l: &mut Later, now: u64) -> Option<News> {
        for _ in 0..500 {
            let n = l.check(Duration::ZERO, now);
            if n.is_some() || l.going.is_none() {
                return n;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer");
    }

    #[test]
    fn kept_over_a_restart_and_arrives_once() {
        let (d, s) = (temp("restart"), service());
        let mut l = open(&d, &s, NOW);
        assert!(l.keep(request(), NOW));
        assert!(!l.keep(request(), NOW), "one at a time");
        let raw = fs::read(d.join("support-waiting.bin")).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"my private"), "encrypted");
        assert_eq!(round(&mut l, NOW + 5), None);
        assert!(s.got.lock().unwrap().is_empty(), "waits a minute first");

        let mut l = open(&d, &s, NOW + 100);
        assert_eq!(round(&mut l, NOW + 100), None);
        *s.answer.lock().unwrap() = Some((201, OK.into()));
        let news = round(&mut l, NOW + 200);
        assert!(matches!(&news, Some(News::Sent(c, m, e)) if c.number == 7 && m == "my private words" && e == "me@example.com"), "{news:?}");
        assert!(!d.join("support-waiting.bin").exists());
        assert_eq!(round(&mut l, NOW + 90_000), None);
        let got = s.got.lock().unwrap().clone();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], got[1], "the same id both times");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn after_twenty_hours_the_text_goes_back_to_the_form() {
        let (d, s) = (temp("old"), service());
        open(&d, &s, NOW).keep(request(), NOW);
        let mut l = open(&d, &s, NOW + wait::RESEND_SECS);
        assert_eq!(round(&mut l, NOW + wait::RESEND_SECS), Some(News::Held));
        assert_eq!(round(&mut l, NOW + wait::RESEND_SECS + 9000), None, "said once");
        assert!(s.got.lock().unwrap().is_empty(), "never a second ticket");
        let mut l = open(&d, &s, NOW + wait::RESEND_SECS + 9000);
        assert_eq!(l.take_held(), Some(("my private words".into(), "me@example.com".into())));
        assert!(l.take_held().is_none() && !d.join("support-waiting.bin").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn refused_or_damaged_or_no_disk() {
        let (d, s) = (temp("bad"), service());
        *s.answer.lock().unwrap() = Some((400, "{}".into()));
        let mut l = open(&d, &s, NOW);
        l.keep(request(), NOW);
        assert_eq!(round(&mut l, NOW + 60), Some(News::Held));
        assert!(open(&d, &s, NOW + wait::KEEP_SECS + 1).waiting.is_none(), "not kept for good");
        fs::write(d.join("support-waiting.bin"), b"junk").unwrap();
        assert!(open(&d, &s, NOW).waiting.is_none() && !d.join("support-waiting.bin").exists());
        assert!(!open(&d.join("none"), &s, NOW).keep(request(), NOW), "the form keeps the text");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn cleared_while_it_is_out_its_answer_is_ignored() {
        let (d, s) = (temp("clear"), service());
        *s.answer.lock().unwrap() = Some((201, OK.into()));
        let mut l = open(&d, &s, NOW);
        l.keep(request(), NOW);
        l.check(Duration::ZERO, NOW + 60);
        assert!(l.going.is_some());
        l.forget();
        assert_eq!(round(&mut l, NOW + 61), None);
        assert!(!d.join("support-waiting.bin").exists());
        fs::remove_dir_all(d).unwrap();
    }
}
