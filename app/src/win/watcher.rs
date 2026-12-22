//! Folder watcher: one background thread per fixed drive, using
//! ReadDirectoryChangesW (no admin needed). It works out how many bytes each
//! file grew by and sends `Growth` records to the UI thread over a channel.
//!
//! Threading: the only shared state is the channel and, per drive, a
//! `Mutex<Option<isize>>` holding the directory handle. The watcher thread
//! closes its handle while holding that lock; the UI thread only calls
//! CancelIoEx while holding the same lock. So the UI thread can never touch
//! a handle that was already closed and reused.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use monitor_core::spike::Growth;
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

use super::util::{now_secs, w};

/// Most files tracked per drive. Past this the map is cleared; the cost is
/// that the next write to each file counts from zero once.
const MAX_TRACKED: usize = 200_000;
/// 64 KB is the largest buffer Windows accepts for network-safe use and
/// holds a few thousand events between reads.
const BUF_WORDS: usize = 16 * 1024;

pub enum WatchMsg {
    Growth(Growth),
    /// The watcher for this drive ended (drive removed, access lost).
    Stopped(String),
}

pub struct Watch {
    pub volume: String,
    handle: Arc<Mutex<Option<isize>>>,
}

impl Watch {
    /// Raw handle value, for RegisterDeviceNotification on the UI thread.
    pub fn raw(&self) -> Option<isize> {
        *self.handle.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Ask the thread to stop (for "Safely remove" or exit). Safe to call
    /// more than once and after the thread has already ended.
    pub fn cancel(&self) {
        let g = self.handle.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(h) = *g {
            // SAFETY: the handle is still open because the watcher only
            // closes it while holding this same lock.
            unsafe { CancelIoEx(h as HANDLE, std::ptr::null()) };
        }
    }
}

pub fn start(volume: &str, tx: Sender<WatchMsg>) -> Option<Watch> {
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
    let spawned = std::thread::Builder::new()
        .name(format!("watch-{vol}"))
        .stack_size(256 * 1024)
        .spawn(move || run(vol, root, shared, tx));
    if spawned.is_err() {
        let mut g = handle.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(h) = g.take() {
            // SAFETY: we opened it and no thread uses it.
            unsafe { CloseHandle(h as HANDLE) };
        }
        return None;
    }
    Some(Watch { volume: volume.to_string(), handle })
}

fn run(volume: String, root: String, handle: Arc<Mutex<Option<isize>>>, tx: Sender<WatchMsg>) {
    let mut buf = vec![0u32; BUF_WORDS];
    let mut sizes: HashMap<String, u64> = HashMap::new();
    let mut renamed_from: Option<u64> = None;
    let h = match *handle.lock().unwrap_or_else(|p| p.into_inner()) {
        Some(h) => h as HANDLE,
        None => return,
    };
    loop {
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
        if ok == 0 {
            break; // Cancelled, drive gone or access lost.
        }
        if got == 0 {
            // Windows dropped events because they came too fast. Sizes we
            // knew may now be stale, so start over rather than miscount.
            sizes.clear();
            continue;
        }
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
            let rel = String::from_utf16_lossy(name);
            let full = format!("{root}{rel}");
            handle_event(rec.Action, &full, &volume, now, &mut sizes, &mut renamed_from, &tx);
            if rec.NextEntryOffset == 0 {
                break;
            }
            off += rec.NextEntryOffset as usize;
        }
        if sizes.len() > MAX_TRACKED {
            sizes.clear();
        }
    }
    let mut g = handle.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(h) = g.take() {
        // SAFETY: we hold the lock, so no CancelIoEx can race this close.
        unsafe { CloseHandle(h as HANDLE) };
    }
    drop(g);
    let _ = tx.send(WatchMsg::Stopped(volume));
}

fn handle_event(
    action: u32,
    full: &str,
    volume: &str,
    now: u64,
    sizes: &mut HashMap<String, u64>,
    renamed_from: &mut Option<u64>,
    tx: &Sender<WatchMsg>,
) {
    let key = full.to_lowercase();
    match action {
        FILE_ACTION_REMOVED => {
            sizes.remove(&key);
        }
        FILE_ACTION_RENAMED_OLD_NAME => {
            *renamed_from = sizes.remove(&key);
        }
        FILE_ACTION_RENAMED_NEW_NAME => {
            // A rename moves bytes, it doesn't add them (for example a
            // browser renaming .crdownload to the final name).
            if let Some(s) = renamed_from.take() {
                sizes.insert(key, s);
            } else if let Some(s) = file_size(full) {
                sizes.insert(key, s);
            }
        }
        FILE_ACTION_ADDED | FILE_ACTION_MODIFIED => {
            let Some(size) = file_size(full) else { return };
            // A file seen for the first time on MODIFIED: we don't know its
            // old size, so we only start counting from now.
            let before = match sizes.get(&key) {
                Some(b) => *b,
                None if action == FILE_ACTION_ADDED => 0,
                None => size,
            };
            sizes.insert(key, size);
            if size > before {
                let folder = Path::new(full)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("{volume}\\"));
                let _ = tx.send(WatchMsg::Growth(Growth {
                    at: now,
                    volume: volume.to_string(),
                    folder,
                    bytes: size - before,
                    app: None, // Naming the app needs admin mode (not built yet).
                }));
            }
        }
        _ => {}
    }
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
