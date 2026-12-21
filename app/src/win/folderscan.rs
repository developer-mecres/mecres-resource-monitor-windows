//! Counts folder sizes for the Disks screen on a background thread, so the
//! window never freezes on a big drive. One scan at a time: starting another
//! (or leaving the screen) cancels the one running. The thread sends what
//! it knows so far a few times a second over a channel and posts a message
//! to the app's hidden window; the UI thread then shows it.
//!
//! The thread runs at background priority (low CPU and disk priority), only
//! keeps one total per folder, never follows links, and never shows Windows'
//! "insert a disk" box for a drive that went away.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use monitor_core::folders::{self, Fs, Kind, ListError, Totals};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HWND, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX};
use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use super::util::w;

pub const WM_FOLDERS: u32 = WM_APP + 6;

/// The real disk, through FindFirstFileEx (the fast, large-fetch way).
struct WinFs;

impl Fs for WinFs {
    fn visit(&self, path: &str, f: &mut dyn FnMut(&str, Kind) -> bool) -> Result<(), ListError> {
        // "\\?\" lifts the 260-character path limit.
        let pattern = w(&format!("\\\\?\\{}", folders::join(path, "*")));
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
                        if a & FILE_ATTRIBUTE_REPARSE_POINT != 0 { Kind::Link } else { Kind::Dir }
                    } else if a & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_OFFLINE) != 0 {
                        // A cloud file that isn't on this PC (OneDrive "online
                        // only"): it takes no space here.
                        Kind::File(0)
                    } else {
                        Kind::File(((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64)
                    };
                    if !f(&String::from_utf16_lossy(name), kind) {
                        break;
                    }
                }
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

pub struct Scanner {
    cancel: Option<Arc<AtomicBool>>,
    rx: Option<Receiver<Totals>>,
    /// Which scan the posted messages belong to.
    pub gen: usize,
    pub path: Option<String>,
}

impl Scanner {
    pub fn new() -> Scanner {
        Scanner { cancel: None, rx: None, gen: 0, path: None }
    }

    /// Starts counting `path`, cancelling any scan already running.
    pub fn start(&mut self, notify: HWND, path: &str) {
        self.stop();
        self.gen = self.gen.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let gen = self.gen;
        let c = cancel.clone();
        let root = path.to_string();
        let notify = notify as isize;
        let spawned = std::thread::Builder::new().name("folder sizes".into()).stack_size(256 * 1024).spawn(move || {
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
            folders::scan(&WinFs, &root, &c, 2000, &mut send);
        });
        if spawned.is_ok() {
            self.cancel = Some(cancel);
            self.rx = Some(rx);
            self.path = Some(path.to_string());
        }
    }

    /// Stops the scan running, if any. Its thread ends at the next file.
    pub fn stop(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.rx = None;
        self.path = None;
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
        newest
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
