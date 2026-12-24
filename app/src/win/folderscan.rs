//! Counts folder sizes for the Disks screen on a background thread, so the
//! window never freezes on a big drive. One scan at a time: starting another
//! (or leaving the screen) cancels the one running. The thread sends what
//! it knows so far a few times a second over a channel and posts a message
//! to the app's hidden window; the UI thread then shows it.
//!
//! The thread runs at background priority (low CPU and disk priority), only
//! keeps one total per folder, never follows links, and never shows Windows'
//! "insert a disk" box for a drive that went away.
//!
//! `foldercache.rs` reads the disk through the same `WinFs`. Its background
//! work is held to a quarter of one core, by resting three times as long as it
//! works, and can be paused.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use monitor_core::folders::{self, Fs, Kind, ListError, Totals};
use monitor_core::watchdog::Pulse;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX};
use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use super::guard::Worker;
use super::util::w;

pub const WM_FOLDERS: u32 = WM_APP + 6;

/// Scan numbers are unique across every scanner, so a posted message can
/// only ever match the scan it came from.
static NEXT_GEN: AtomicUsize = AtomicUsize::new(1);

/// How hard a scan may run. Changed by the UI thread while it runs.
#[derive(Default)]
pub struct Pace {
    /// Held to a quarter of one core.
    limited: AtomicBool,
    /// Waits altogether (the PC is busy). Only counts while limited.
    paused: AtomicBool,
    /// A short job that is worth doing even while paused, still limited.
    urgent: AtomicBool,
    /// Stops the read under way when it has been paused for a while, so its
    /// owner can let go of memory.
    gives_up: AtomicBool,
}

/// How long that is.
const PATIENCE: Duration = Duration::from_secs(5);

impl Pace {
    pub fn set_limited(&self, on: bool) {
        self.limited.store(on, Ordering::Relaxed);
    }
    pub fn set_paused(&self, on: bool) {
        self.paused.store(on, Ordering::Relaxed);
    }
    pub fn set_urgent(&self, on: bool) {
        self.urgent.store(on, Ordering::Relaxed);
    }
    pub fn set_gives_up(&self) {
        self.gives_up.store(true, Ordering::Relaxed);
    }
    /// Limited work has to wait now.
    pub fn waiting(&self) -> bool {
        self.paused.load(Ordering::Relaxed) && !self.urgent.load(Ordering::Relaxed)
    }
}

/// Work done before resting, and the longest stretch a rest is based on.
const SLICE: Duration = Duration::from_millis(10);
const SLICE_CAP: Duration = Duration::from_millis(100);
/// Rest this many times as long as the work: 1 part in 4 is 25%.
const REST: u32 = 3;

/// Called between files. Sleeps when a limited scan has had its share, and
/// for as long as it is paused. Cancelling or lifting the limit ends the wait.
fn breathe(pace: &Pace, cancel: &AtomicBool, slice: &Cell<Instant>) {
    if !pace.limited.load(Ordering::Relaxed) {
        return;
    }
    let worked = slice.get().elapsed();
    if worked < SLICE && !pace.waiting() {
        return;
    }
    let mut rest = worked.min(SLICE_CAP) * REST;
    let began = Instant::now();
    while !cancel.load(Ordering::Relaxed) && pace.limited.load(Ordering::Relaxed) {
        if rest.is_zero() && !pace.waiting() {
            break;
        }
        if pace.waiting() && pace.gives_up.load(Ordering::Relaxed) && began.elapsed() >= PATIENCE {
            cancel.store(true, Ordering::Relaxed);
            break;
        }
        let step = if rest.is_zero() { Duration::from_millis(200) } else { rest.min(Duration::from_millis(50)) };
        std::thread::sleep(step);
        rest = rest.saturating_sub(step);
    }
    slice.set(Instant::now());
}

/// The real disk, through FindFirstFileEx (the fast, large-fetch way).
pub(super) struct WinFs {
    pace: Arc<Pace>,
    cancel: Arc<AtomicBool>,
    slice: Cell<Instant>,
    pulse: Arc<Pulse>,
    /// How many more files to ask for their exact size. A folder's listing
    /// shows a file that's still being written at its old size.
    pub exact: Cell<u32>,
}

impl WinFs {
    pub fn new(pace: Arc<Pace>, cancel: Arc<AtomicBool>, pulse: Arc<Pulse>) -> WinFs {
        WinFs { pace, cancel, pulse, slice: Cell::new(Instant::now()), exact: Cell::new(0) }
    }

    /// Called between files, so a thread that gets this far isn't stuck.
    pub fn breathe(&self) {
        self.pulse.beat();
        if self.pulse.retired() {
            self.cancel.store(true, Ordering::Relaxed);
        }
        breathe(&self.pace, &self.cancel, &self.slice);
    }
}

impl Fs for WinFs {
    fn visit(&self, path: &str, f: &mut dyn FnMut(&str, Kind) -> bool) -> Result<(), ListError> {
        // "\\?\" lifts the 260-character path limit.
        let pattern = w(&format!("\\\\?\\{}", folders::join(path, "*")));
        self.breathe();
        // SAFETY: documented find loop; the handle is closed on every path.
        unsafe {
            let mut d: WIN32_FIND_DATAW = std::mem::zeroed();
            let h = FindFirstFileExW(pattern.as_ptr(), FindExInfoBasic, &mut d as *mut _ as *mut _, FindExSearchNameMatch, std::ptr::null(), FIND_FIRST_EX_LARGE_FETCH);
            if h == INVALID_HANDLE_VALUE || h.is_null() {
                return match GetLastError() {
                    // A drive's top folder with nothing in it.
                    ERROR_FILE_NOT_FOUND => Ok(()),
                    ERROR_ACCESS_DENIED => Err(ListError::Denied),
                    _ => Err(ListError::Other),
                };
            }
            loop {
                let end = d.cFileName.iter().position(|c| *c == 0).unwrap_or(d.cFileName.len());
                let name = &d.cFileName[..end];
                let dots = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
                if !dots {
                    let a = d.dwFileAttributes;
                    let kind = if a & FILE_ATTRIBUTE_DIRECTORY != 0 {
                        // A folder whose list is still in the cloud is left
                        // alone too: opening it would download the list.
                        if a & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN) != 0 { Kind::Link } else { Kind::Dir }
                    } else if a & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_OFFLINE) != 0 {
                        // A cloud file that isn't on this PC (OneDrive "online
                        // only"): it takes no space here.
                        Kind::File(0)
                    } else {
                        let listed = ((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64;
                        let left = self.exact.get();
                        self.exact.set(left.saturating_sub(1));
                        let now = if left > 0 { super::watcher::file_size(&folders::join(path, &String::from_utf16_lossy(name))) } else { None };
                        Kind::File(now.unwrap_or(listed))
                    };
                    if !f(&String::from_utf16_lossy(name), kind) {
                        break;
                    }
                }
                self.breathe();
                if FindNextFileW(h, &mut d) == 0 {
                    let e = GetLastError();
                    FindClose(h);
                    return if e == ERROR_NO_MORE_FILES { Ok(()) } else { Err(ListError::Other) };
                }
            }
            FindClose(h);
            Ok(())
        }
    }
}

/// The longest Windows can take for one folder or file.
pub(super) const STUCK_SECS: u64 = 60;

pub struct Scanner {
    cancel: Option<Arc<AtomicBool>>,
    rx: Option<Receiver<Totals>>,
    worker: Worker,
    /// What the scan last said.
    last: Option<Totals>,
    /// Which scan the posted messages belong to.
    pub gen: usize,
}

impl Scanner {
    pub fn new() -> Scanner {
        Scanner { cancel: None, rx: None, worker: Worker::new("folder size", STUCK_SECS), last: None, gen: 0 }
    }

    /// Starts counting `path`, cancelling any scan already running.
    pub fn start(&mut self, notify: HWND, path: &str) {
        self.stop();
        self.gen = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        let pace = Arc::new(Pace::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let gen = self.gen;
        let c = cancel.clone();
        let root = path.to_string();
        let notify = notify as isize;
        self.last = Some(Totals { path: root.clone(), ..Default::default() });
        let spawned = self.worker.spawn(256 * 1024, move |pulse| {
            pulse.begin();
            // SAFETY: settings for this thread only.
            unsafe {
                SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, std::ptr::null_mut());
                SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
            }
            let start = Instant::now();
            let mut last = start.checked_sub(Duration::from_secs(1)).unwrap_or(start);
            let mut send = |t: &Totals| {
                // A few updates a second is plenty to watch it count.
                if t.finished || last == start || last.elapsed() >= Duration::from_millis(300) {
                    last = Instant::now();
                    if tx.send(t.clone()).is_ok() {
                        // SAFETY: posting to the app's own window; a window that's
                        // gone just makes the post fail.
                        unsafe { PostMessageW(notify as HWND, WM_FOLDERS, gen, 0) };
                    }
                }
            };
            let fs = WinFs::new(pace, c.clone(), pulse.clone());
            folders::scan(&fs, &root, &c, 2000, &mut send);
            pulse.rest();
        });
        if spawned {
            self.cancel = Some(cancel);
            self.rx = Some(rx);
        }
    }

    /// Stops the scan running, if any. Its thread ends at the next file.
    pub fn stop(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.rx = None;
    }

    /// The newest totals for the current scan, if new ones came in.
    pub fn poll(&mut self, gen: usize) -> Option<Totals> {
        if gen != self.gen {
            return None; // From a scan that was cancelled.
        }
        let rx = self.rx.as_ref()?;
        let mut newest = None;
        while let Ok(t) = rx.try_recv() {
            newest = Some(t);
        }
        if newest.as_ref().is_some_and(|t| t.finished) {
            self.cancel = None;
            self.rx = None;
        }
        if newest.is_some() {
            self.last.clone_from(&newest);
        }
        newest
    }

    /// Ends a scan that is stuck for good. Gives back what it had counted. When
    /// that is nothing, the folder counts as one that can't be read.
    pub fn check(&mut self, passed: Duration) -> Option<Totals> {
        if !self.worker.stuck(passed) || !self.running() {
            return None;
        }
        self.stop();
        let mut t = self.last.take()?;
        t.finished = true;
        t.root_failed = t.folders.is_empty();
        Some(t)
    }

    pub fn running(&self) -> bool {
        self.rx.is_some()
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetThreadTimes;

    /// CPU time this thread has used.
    fn thread_cpu() -> Duration {
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [a, b, c, d] = &mut t;
        // SAFETY: four valid out-pointers for the current thread.
        unsafe { GetThreadTimes(GetCurrentThread(), a, b, c, d) };
        let ft = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        Duration::from_nanos((ft(&t[2]) + ft(&t[3])) * 100)
    }

    #[test]
    fn a_limited_scan_uses_at_most_a_quarter_of_a_core() {
        let pace = Pace::default();
        pace.limited.store(true, Ordering::Relaxed);
        let cancel = AtomicBool::new(false);
        let (start, cpu) = (Instant::now(), thread_cpu());
        let slice = Cell::new(start);
        let mut n = 0u64;
        while start.elapsed() < Duration::from_secs(3) {
            n = std::hint::black_box(n.wrapping_add(1));
            breathe(&pace, &cancel, &slice);
        }
        let share = (thread_cpu() - cpu).as_secs_f64() / start.elapsed().as_secs_f64();
        println!("limited: {:.1}% of one core", share * 100.0);
        assert!(share < 0.30, "used {share}");
    }

    #[test]
    fn pause_holds_a_limited_scan_until_the_limit_is_lifted() {
        let pace = Arc::new(Pace::default());
        pace.limited.store(true, Ordering::Relaxed);
        pace.paused.store(true, Ordering::Relaxed);
        let p = pace.clone();
        let t = std::thread::spawn(move || {
            let start = Instant::now();
            breathe(&p, &AtomicBool::new(false), &Cell::new(start));
            start.elapsed()
        });
        std::thread::sleep(Duration::from_millis(500));
        pace.limited.store(false, Ordering::Relaxed);
        assert!(t.join().unwrap() >= Duration::from_millis(450));
    }

    /// By hand: MRM_SCAN_DIR=C:\some\folder cargo test measure_real -- --ignored --nocapture
    #[test]
    #[ignore]
    fn measure_real_scan() {
        let root = std::env::var("MRM_SCAN_DIR").expect("MRM_SCAN_DIR");
        for limited in [false, false, true] {
            let pace = Arc::new(Pace::default());
            pace.limited.store(limited, Ordering::Relaxed);
            let cancel = Arc::new(AtomicBool::new(false));
            let fs = WinFs::new(pace, cancel.clone(), Arc::default());
            let (start, cpu) = (Instant::now(), thread_cpu());
            let t = folders::scan(&fs, &root, &cancel, 2000, &mut |_| {}).unwrap();
            let (wall, used) = (start.elapsed(), thread_cpu() - cpu);
            let files: u64 = t.folders.iter().map(|f| f.files).sum();
            println!("limited={limited} files={files} wall={wall:?} cpu={used:?} share={:.1}%", used.as_secs_f64() / wall.as_secs_f64() * 100.0);
        }
    }

    #[test]
    fn a_replaced_thread_stops_reading() {
        let (pulse, cancel) = (Arc::new(Pulse::default()), Arc::new(AtomicBool::new(false)));
        let fs = WinFs::new(Arc::default(), cancel.clone(), pulse.clone());
        fs.breathe();
        assert!(!cancel.load(Ordering::Relaxed));
        pulse.retire();
        fs.breathe();
        assert!(cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn a_scan_that_hangs_ends_with_what_it_had() {
        let mut s = Scanner::new();
        let (hold, wait) = channel::<()>();
        let (_tx, rx) = channel();
        s.worker.spawn(64 * 1024, move |p| {
            p.begin();
            let _ = wait.recv();
        });
        std::thread::sleep(Duration::from_millis(50));
        s.rx = Some(rx);
        s.last = Some(Totals { path: "C:\\".into(), loose_bytes: 5, ..Default::default() });
        let t = (0..1000).find_map(|_| s.check(Duration::from_secs(1))).unwrap();
        assert!(t.finished && t.root_failed && t.loose_bytes == 5);
        assert!(!s.running());
        drop(hold);
    }
}
