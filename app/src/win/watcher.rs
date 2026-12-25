//! Folder watcher: one background thread per fixed drive, using
//! ReadDirectoryChangesW (no admin needed). It works out how many bytes each
//! file grew by and sends `Growth` records to the UI thread over a channel.
//!
//! Threading: the only shared state is the channel and, per drive, a
//! `Mutex<Option<isize>>` holding the directory handle. The watcher thread
//! closes its handle while holding that lock; the UI thread only calls
//! CancelIoEx while holding the same lock. So the UI thread can never touch
//! a handle that was already closed and reused.
//!
//! Waiting for the next change is resting; only looking at the files that
//! changed is work that can get stuck (docs/WATCHDOG.md).
//!
//! Between two reads the thread rests a moment, so changes arrive in batches
//! and a file written a hundred times is looked at once (see
//! monitor_core::filechanges). Windows collects them meanwhile. When many
//! come at once it doesn't rest, so that room can't run out.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monitor_core::filechanges::{Change, Changes};
use monitor_core::spike::Growth;
use monitor_core::watchdog::Pulse;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileAttributesExW, GetFileExInfoStandard, ReadDirectoryChangesW,
    FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME,
    FILE_ACTION_RENAMED_OLD_NAME, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    WIN32_FILE_ATTRIBUTE_DATA,
};
use windows_sys::Win32::System::IO::CancelIoEx;

use super::guard::Worker;
use super::util::{now_secs, w};

/// 128 KB holds about a thousand changes between two reads. Only fixed
/// drives are watched; on a network drive Windows allows 64 KB at most.
const BUF_WORDS: usize = 32 * 1024;
/// The rest between two reads.
const GATHER: Duration = Duration::from_millis(250);
/// No rest after a read that filled more of the buffer than this.
const BUSY: usize = BUF_WORDS; // Bytes, so a quarter of it.

pub enum WatchMsg {
    Growth(Growth),
    /// The watcher with this number ended (drive removed, access lost).
    Stopped(u64),
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The longest looking at one changed file can take.
const STUCK_SECS: u64 = 60;

/// A drive being watched. Dropping it ends its thread.
pub struct Watch {
    pub volume: String,
    pub id: u64,
    handle: Arc<Mutex<Option<isize>>>,
    stop: Arc<AtomicBool>,
    /// Ends the thread's rest at once.
    wake: Sender<()>,
    worker: Option<Worker>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(w) = self.worker.as_mut() {
            w.retire();
        }
        self.cancel();
    }
}

impl Watch {
    /// Raw handle value, for RegisterDeviceNotification on the UI thread.
    pub fn raw(&self) -> Option<isize> {
        *self.handle.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Ask the thread to stop (for "Safely remove" or exit). Safe to call
    /// more than once and after the thread has already ended.
    pub fn cancel(&self) {
        // For a thread that is just between two waits.
        self.stop.store(true, Ordering::Release);
        let _ = self.wake.send(());
        let g = self.handle.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(h) = *g {
            // SAFETY: the handle is still open because the watcher only
            // closes it while holding this same lock.
            unsafe { CancelIoEx(h as HANDLE, std::ptr::null()) };
        }
    }
}

/// Checks on the thread. When it hangs for good, gives back what the drive's
/// next watch should be started with.
pub fn stuck(watch: &mut Watch, passed: std::time::Duration) -> Option<Worker> {
    if watch.worker.as_mut()?.stuck(passed) { watch.worker.take() } else { None }
}

pub fn worker() -> Worker {
    Worker::new("folder watcher", STUCK_SECS)
}

pub fn start(volume: &str, tx: Sender<WatchMsg>, mut worker: Worker) -> Option<Watch> {
    let root = format!("{volume}\\");
    let wroot = w(&root);
    // SAFETY: valid string; flags as documented for directory handles.
    let h = unsafe {
        CreateFileW(
            wroot.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return None;
    }
    let handle = Arc::new(Mutex::new(Some(h as isize)));
    let shared = handle.clone();
    let vol = volume.to_string();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let (wake, woken) = channel();
    if !worker.spawn(256 * 1024, move |pulse| run(id, vol, root, shared, tx, (&s, &woken), &pulse)) {
        let mut g = handle.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(h) = g.take() {
            // SAFETY: we opened it and no thread uses it.
            unsafe { CloseHandle(h as HANDLE) };
        }
        return None;
    }
    Some(Watch { volume: volume.to_string(), id, handle, stop, wake, worker: Some(worker) })
}

fn run(id: u64, volume: String, root: String, handle: Arc<Mutex<Option<isize>>>, tx: Sender<WatchMsg>, (stop, woken): (&AtomicBool, &Receiver<()>), pulse: &Pulse) {
    let mut buf = vec![0u32; BUF_WORDS];
    let mut changes = Changes::new();
    let mut busy = true; // The first read tells Windows to start collecting.
    let h = match *handle.lock().unwrap_or_else(|p| p.into_inner()) {
        Some(h) => h as HANDLE,
        None => return,
    };
    while !stop.load(Ordering::Acquire) {
        pulse.rest();
        if !busy && woken.recv_timeout(GATHER) != Err(RecvTimeoutError::Timeout) {
            break; // Told to stop, or nobody holds this watch any more.
        }
        let mut got = 0u32;
        // SAFETY: buffer is DWORD aligned (Vec<u32>) and its byte length is
        // passed. Synchronous call: no OVERLAPPED.
        let ok = unsafe {
            ReadDirectoryChangesW(
                h,
                buf.as_mut_ptr() as *mut _,
                (buf.len() * 4) as u32,
                1,
                FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_FILE_NAME,
                &mut got,
                std::ptr::null_mut(),
                None,
            )
        };
        pulse.begin();
        if ok == 0 {
            break; // Cancelled, drive gone or access lost.
        }
        if got == 0 {
            // Windows dropped events because they came too fast. Sizes we
            // knew may now be stale, so start over rather than miscount.
            changes.lost_some();
            busy = true;
            continue;
        }
        busy = got as usize > BUSY;
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got as usize) };
        let now = now_secs();
        let mut off = 0usize;
        while off + std::mem::size_of::<FILE_NOTIFY_INFORMATION>() <= bytes.len() {
            // SAFETY: Windows writes DWORD-aligned records inside `got` bytes;
            // we check the name stays inside the buffer before reading it.
            let rec = unsafe { &*(bytes.as_ptr().add(off) as *const FILE_NOTIFY_INFORMATION) };
            let name_len = rec.FileNameLength as usize / 2;
            let name_start = off + std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
            if name_start + name_len * 2 > bytes.len() {
                break;
            }
            let name = unsafe {
                std::slice::from_raw_parts(bytes.as_ptr().add(name_start) as *const u16, name_len)
            };
            pulse.beat();
            if pulse.retired() {
                break; // Another watch counts these files now.
            }
            if let Some(change) = change(rec.Action) {
                changes.note(change, name, || file_size(&format!("{root}{}", String::from_utf16_lossy(name))));
            }
            if rec.NextEntryOffset == 0 {
                break;
            }
            off += rec.NextEntryOffset as usize;
        }
        for (folder, bytes) in changes.end_batch() {
            let folder = format!("{root}{}", String::from_utf16_lossy(&folder));
            // App: naming it for certain needs admin mode (not built yet).
            let _ = tx.send(WatchMsg::Growth(Growth { at: now, volume: volume.clone(), folder, bytes, app: None }));
        }
    }
    let mut g = handle.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(h) = g.take() {
        // SAFETY: we hold the lock, so no CancelIoEx can race this close.
        unsafe { CloseHandle(h as HANDLE) };
    }
    drop(g);
    let _ = tx.send(WatchMsg::Stopped(id));
}

fn change(action: u32) -> Option<Change> {
    Some(match action {
        FILE_ACTION_ADDED => Change::Added,
        FILE_ACTION_MODIFIED => Change::Modified,
        FILE_ACTION_REMOVED => Change::Removed,
        FILE_ACTION_RENAMED_OLD_NAME => Change::RenamedFrom,
        FILE_ACTION_RENAMED_NEW_NAME => Change::RenamedTo,
        _ => return None,
    })
}

/// Size of a regular file, or None for folders, links and files we can't read.
pub(super) fn file_size(path: &str) -> Option<u64> {
    // Long paths: the \\?\ prefix lifts the 260-character limit.
    let p = if path.len() >= 248 { w(&format!("\\\\?\\{path}")) } else { w(path) };
    let mut d: WIN32_FILE_ATTRIBUTE_DATA = unsafe { std::mem::zeroed() };
    // SAFETY: valid string and out-struct of the matching type.
    let ok = unsafe { GetFileAttributesExW(p.as_ptr(), GetFileExInfoStandard, &mut d as *mut _ as *mut _) };
    if ok == 0 || d.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return None;
    }
    Some(((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Instant;

    /// Watches this PC's real temp drive: a file written in many small pieces
    /// is counted right, and ending the watch doesn't wait for its rest.
    #[test]
    fn counts_a_file_written_in_pieces_and_stops_at_once() {
        let dir = std::env::temp_dir().join(format!("mrm-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let drive = dir.to_string_lossy()[..2].to_string();
        let (tx, rx) = channel();
        let w = start(&drive, tx, worker()).expect("watching");
        std::thread::sleep(Duration::from_millis(300));
        let mut f = std::fs::File::create(dir.join("pieces.bin")).unwrap();
        for _ in 0..200 {
            f.write_all(&[1u8; 10_000]).unwrap();
            f.flush().unwrap();
        }
        f.sync_all().unwrap();
        drop(f);
        let mine = dir.file_name().unwrap().to_string_lossy().to_string();
        let (mut sum, from) = (0, Instant::now());
        while sum < 2_000_000 && from.elapsed() < Duration::from_secs(10) {
            if let Ok(WatchMsg::Growth(g)) = rx.recv_timeout(Duration::from_millis(200)) {
                sum += if g.folder.ends_with(&mine) { g.bytes } else { 0 };
            }
        }
        assert_eq!(sum, 2_000_000);
        let from = Instant::now();
        w.cancel();
        while !matches!(rx.recv_timeout(Duration::from_secs(5)).expect("it ends"), WatchMsg::Stopped(_)) {}
        assert!(from.elapsed() < Duration::from_secs(2), "{:?}", from.elapsed());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
