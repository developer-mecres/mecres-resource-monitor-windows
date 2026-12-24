//! Brings stuck background work back. See docs/WATCHDOG.md.
//!
//! Each background module holds a `Worker`: its thread, its pulse and the
//! rules for when it counts as stuck. The app checks every worker on each
//! reading. A stuck thread nearly always waits for a disk or a network drive
//! that stopped answering, so Windows is first asked to cancel that one wait:
//! the call fails, the module skips it and carries on. If that doesn't help,
//! the thread is retired and the module starts a new one.
//!
//! The window's own thread can't look after itself, so one small thread asks
//! it for a sign of life every few seconds. A window that stays silent is
//! recorded for the next crash report and the app starts again.
//!
//! Thread safety: a worker has one owner. The window guard shares only
//! atomics with the rest of the app.

use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use monitor_core::watchdog::{Minder, Pulse, Verdict};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenThread, TerminateProcess, THREAD_TERMINATE};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow, SendMessageTimeoutW, SMTO_NORMAL, WM_NULL};

use super::report;

/// A background module's thread, as its owner sees it.
pub struct Worker {
    /// Shown in the log line, so never a path or a name from the PC.
    name: &'static str,
    minder: Minder,
    now: Option<(Arc<Pulse>, JoinHandle<()>)>,
}

impl Worker {
    /// `limit_secs`: the longest one healthy step of this module can take.
    pub fn new(name: &'static str, limit_secs: u64) -> Worker {
        Worker { name, minder: Minder::new(limit_secs * 1000), now: None }
    }

    /// Starts the module's thread. False when Windows can't make one; that is
    /// reported here.
    pub fn spawn(&mut self, stack: usize, work: impl FnOnce(Arc<Pulse>) + Send + 'static) -> bool {
        let pulse = Arc::new(Pulse::default());
        let p = pulse.clone();
        match std::thread::Builder::new().name(self.name.into()).stack_size(stack).spawn(move || work(p)) {
            Ok(t) => {
                self.now = Some((pulse, t));
                true
            }
            Err(_) => {
                self.now = None;
                report::log("error", &format!("The {} thread couldn't start", self.name));
                false
            }
        }
    }

    /// Call regularly, with the time since the last call. True: the thread
    /// was given up, and the owner has to start the module again.
    pub fn stuck(&mut self, passed: Duration) -> bool {
        let Some((pulse, thread)) = &self.now else { return false };
        if thread.is_finished() {
            self.now = None; // It ended, whatever it said last: nothing to wait for.
            return false;
        }
        match self.minder.check(pulse, passed.as_millis() as u64) {
            Verdict::Fine => false,
            Verdict::Nudge => {
                report::log("warn", &format!("The {} work was stuck and was interrupted", self.name));
                interrupt(thread.as_raw_handle());
                false
            }
            Verdict::Replace => {
                report::log("error", &format!("The {} work was stuck and was started again", self.name));
                self.retire();
                true
            }
        }
    }

    /// Tells the thread to change nothing more, and lets go of it.
    pub fn retire(&mut self) {
        if let Some((pulse, _)) = self.now.take() {
            pulse.retire();
        }
    }
}

/// Makes the disk or network call a thread waits for fail now.
fn interrupt(thread: *mut std::ffi::c_void) {
    // SAFETY: a live thread handle; does nothing when the thread isn't
    // waiting for a call that can be cancelled.
    unsafe { CancelSynchronousIo(thread as HANDLE) };
}

/// The time between two checks.
pub struct Clock(Instant);

impl Clock {
    pub fn new() -> Clock {
        Clock(Instant::now())
    }

    pub fn passed(&mut self) -> Duration {
        let now = Instant::now();
        now.saturating_duration_since(std::mem::replace(&mut self.0, now))
    }
}

// ---- The window's own thread ----

/// How often the window is asked, and how long it has to answer.
const ASK_EVERY: Duration = Duration::from_secs(15);
const ANSWER_MS: u32 = 5000;
/// Silent for this long: interrupted; for twice as long: started again.
const WINDOW_LIMIT_MS: u64 = 60_000;
/// A copy that hangs sooner than this after its start isn't started again,
/// so a hang at every start can't go round in circles.
const SETTLED: Duration = Duration::from_secs(600);

/// Open while the window waits for something only the user can end, such as
/// Windows' own "Do you want to allow this app" question.
static AWAY: AtomicU32 = AtomicU32::new(0);

pub struct Away(());

impl Away {
    pub fn new() -> Away {
        AWAY.fetch_add(1, Ordering::SeqCst);
        Away(())
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        AWAY.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What the window guard does with the outside world. Tests put in their own.
trait Window {
    /// None: the window is gone.
    fn answers(&self) -> Option<bool>;
    fn interrupt(&self);
    /// Starts the app again. Doesn't return when it works.
    fn start_again(&self);
}

/// Watches until the window is gone. `wait` sleeps and returns how long it
/// really took.
fn watch(w: &dyn Window, settled: Duration, wait: &mut dyn FnMut() -> Duration) {
    let (pulse, mut minder) = (Pulse::default(), Minder::new(WINDOW_LIMIT_MS));
    let mut up = Duration::ZERO;
    pulse.begin();
    loop {
        let passed = wait();
        up += passed;
        match w.answers() {
            None => return,
            Some(true) => pulse.beat(),
            Some(false) if AWAY.load(Ordering::SeqCst) > 0 => pulse.beat(),
            Some(false) => {}
        }
        match minder.check(&pulse, passed.as_millis() as u64) {
            Verdict::Fine => {}
            Verdict::Nudge => {
                report::log("warn", "The window was stuck and was interrupted");
                w.interrupt();
            }
            Verdict::Replace => {
                report::hang("The window stopped responding");
                if up >= settled {
                    w.start_again();
                }
            }
        }
    }
}

struct MainWindow(isize);

impl Window for MainWindow {
    fn answers(&self) -> Option<bool> {
        let hwnd = self.0 as HWND;
        // SAFETY: a message with no content to a window handle that is only
        // compared by Windows; a window that's gone just fails.
        unsafe {
            if IsWindow(hwnd) == 0 {
                return None;
            }
            Some(SendMessageTimeoutW(hwnd, WM_NULL, 0, 0, SMTO_NORMAL, ANSWER_MS, std::ptr::null_mut()) != 0)
        }
    }

    fn interrupt(&self) {
        // SAFETY: our own window's thread; the handle is checked and closed.
        unsafe {
            let id = GetWindowThreadProcessId(self.0 as HWND, std::ptr::null_mut());
            let h = OpenThread(THREAD_TERMINATE, 0, id);
            if !h.is_null() {
                interrupt(h);
                CloseHandle(h);
            }
        }
    }

    fn start_again(&self) {
        let Some(exe) = super::system::exe_path() else { return };
        let started = std::process::Command::new(exe)
            .arg(monitor_core::update::AFTER_RESTART_FLAG)
            .arg(std::process::id().to_string())
            .arg("--autostart") // No main window, as at sign-in.
            .spawn();
        if started.is_ok() {
            // SAFETY: ends this process at once. A normal exit would wait for
            // the thread that hangs.
            unsafe { TerminateProcess(GetCurrentProcess(), 1) };
        }
    }
}

/// Starts looking after the app's main window. Call once.
pub fn watch_window(hwnd: HWND) {
    let w = MainWindow(hwnd as isize);
    let started = std::thread::Builder::new().name("window guard".into()).stack_size(128 * 1024).spawn(move || {
        let mut clock = Clock::new();
        watch(&w, SETTLED, &mut || {
            std::thread::sleep(ASK_EVERY);
            clock.passed()
        });
    });
    if started.is_err() {
        report::log("error", "The window guard thread couldn't start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::mpsc::channel;

    const SEC: Duration = Duration::from_secs(1);

    #[test]
    fn a_stuck_thread_is_given_up_and_a_new_one_works() {
        let mut w = Worker::new("test", 5);
        let (hold, wait) = channel::<()>();
        let (tell, told) = channel();
        assert!(w.spawn(64 * 1024, move |p| {
            p.begin();
            tell.send(false).unwrap();
            let _ = wait.recv(); // Hangs.
            tell.send(p.retired()).unwrap();
        }));
        assert!(!told.recv().unwrap());
        let n = (1..100).find(|_| w.stuck(SEC)).unwrap();
        assert!((10..=12).contains(&n), "after {n} s");
        assert!(w.now.is_none());
        // The old thread comes back later, and knows it was replaced.
        drop(hold);
        assert!(told.recv().unwrap());
        let (tx, rx) = channel();
        assert!(w.spawn(64 * 1024, move |p| tx.send(p.retired()).unwrap()));
        assert!(!rx.recv().unwrap());
        assert!((0..100).all(|_| !w.stuck(SEC)));
    }

    #[test]
    fn a_thread_that_ended_is_never_stuck() {
        let mut w = Worker::new("test", 5);
        assert!(w.spawn(64 * 1024, |p| p.begin())); // Ends without a word.
        while w.now.as_ref().is_some_and(|(_, t)| !t.is_finished()) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!((0..100).all(|_| !w.stuck(SEC)));
        assert!(w.now.is_none());
    }

    /// The first remedy, on a real wait: a read from a pipe nobody writes to.
    #[test]
    fn a_wait_that_never_ends_is_interrupted() {
        use std::io::Read;
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Pipes::CreatePipe;
        let (mut r, mut wr): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: two out-handles, owned by the files below.
        assert!(unsafe { CreatePipe(&mut r, &mut wr, std::ptr::null(), 0) } != 0);
        let (mut r, _keep) = unsafe { (std::fs::File::from_raw_handle(r), std::fs::File::from_raw_handle(wr)) };
        let mut w = Worker::new("test", 5);
        let (tx, rx) = channel();
        w.spawn(64 * 1024, move |p| {
            p.begin();
            let failed = r.read(&mut [0u8; 8]).is_err();
            p.rest();
            tx.send((failed, p.retired())).unwrap();
        });
        // Real time passes too, so the thread has reached its wait.
        let end = Instant::now() + Duration::from_secs(20);
        let got = loop {
            assert!(!w.stuck(SEC / 4), "should have been interrupted, not replaced");
            if let Ok(x) = rx.recv_timeout(Duration::from_millis(20)) {
                break x;
            }
            assert!(Instant::now() < end);
        };
        assert_eq!(got, (true, false));
    }

    struct Fake {
        /// Answers until this many seconds, and again from the second number.
        silent: (u64, u64),
        gone: u64,
        now: Cell<u64>,
        nudges: Cell<u32>,
        restarts: Cell<u32>,
    }

    impl Window for Fake {
        fn answers(&self) -> Option<bool> {
            let t = self.now.get();
            (t < self.gone).then_some(!(self.silent.0..self.silent.1).contains(&t))
        }
        fn interrupt(&self) {
            self.nudges.set(self.nudges.get() + 1);
        }
        fn start_again(&self) {
            self.restarts.set(self.restarts.get() + 1);
            self.now.set(self.gone);
        }
    }

    fn run(silent: (u64, u64), step: u64) -> (u32, u32) {
        let f = Fake { silent, gone: 5000, now: Cell::new(0), nudges: Cell::new(0), restarts: Cell::new(0) };
        watch(&f, SETTLED, &mut || {
            f.now.set(f.now.get() + step);
            Duration::from_secs(step)
        });
        (f.nudges.get(), f.restarts.get())
    }

    /// One test: `AWAY` is shared by the whole process.
    #[test]
    fn the_window_is_watched() {
        assert_eq!(run((0, 0), 15), (0, 0), "a healthy window is left alone");
        assert_eq!(run((1000, 1045), 15), (0, 0), "a short wait is left alone");
        assert_eq!(run((1000, 1080), 15), (1, 0), "an interruption that helps is enough");
        assert_eq!(run((1000, 5000), 15), (1, 1), "a hang starts the app again");
        assert_eq!(run((60, 200), 15), (1, 0), "a hang right after the start doesn't");
        let away = Away::new();
        assert_eq!(run((1000, 5000), 15), (0, 0), "waiting for the user isn't a hang");
        drop(away);
        assert_eq!(AWAY.load(Ordering::SeqCst), 0);
    }

    /// A real window on this thread that stops handling messages.
    #[test]
    fn a_real_window_answers_only_while_its_thread_runs() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let class = super::super::util::w("STATIC");
        // SAFETY: a hidden window of our own, on this thread, destroyed below.
        unsafe {
            let hwnd = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), WS_POPUP, 0, 0, 10, 10,
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            assert!(!hwnd.is_null());
            let h = hwnd as isize;
            let ask = || std::thread::spawn(move || MainWindow(h).answers());
            let t = ask();
            while !t.is_finished() {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(t.join().unwrap(), Some(true));
            assert_eq!(ask().join().unwrap(), Some(false)); // Nobody handles messages now.
            DestroyWindow(hwnd);
            assert_eq!(ask().join().unwrap(), None);
        }
    }
}
