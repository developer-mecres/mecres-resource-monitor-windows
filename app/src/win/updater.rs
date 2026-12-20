//! Auto update from GitHub Releases.
//!
//! Network work runs on one short-lived worker thread at a time; it shares
//! nothing with the UI thread except a busy flag and a channel. Results come
//! back as messages, and the UI thread is woken with WM_UPDATE. The file swap
//! and restart run on the UI thread with no app state borrowed.
//!
//! Safety of the download: only this repo's release address is fetched
//! (checked in monitor_core::update), over HTTPS with TLS 1.2 or newer, with
//! size limits, and the exe is installed only if its SHA-256 matches the
//! release's checksum (GitHub's asset digest and/or SHA256SUMS.txt, which
//! must agree when both exist) and it starts with "MZ".

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use monitor_core::update::{self, Plan, AFTER_UPDATE_FLAG, EXE_ASSET, MAX_EXE_BYTES, MAX_LIST_BYTES, MAX_SUMS_BYTES};
use monitor_core::version::Version;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use super::util::w;

/// Posted to the hidden main window when the worker has a result.
pub const WM_UPDATE: u32 = WM_APP + 7;

/// The running version: the release tag when built by the release workflow
/// (MRM_VERSION), otherwise the version in Cargo.toml.
pub fn current_version() -> Version {
    let s = option_env!("MRM_VERSION").filter(|v| !v.is_empty()).unwrap_or(env!("CARGO_PKG_VERSION"));
    Version::parse(s).unwrap_or(Version { year: 2026, month: 12, day: 19, build: 0 })
}

pub enum Msg {
    /// A check ended. Ok(None): up to date. Ok(Some): an update the user can install.
    Checked { manual: bool, result: Result<Option<Plan>, String> },
    /// The new exe is downloaded, checked and saved next to the running one.
    Staged { version: Version, path: PathBuf },
    /// A download or check of the download failed.
    Failed { manual: bool, text: String },
}

pub struct Updater {
    hwnd: isize,
    busy: Arc<AtomicBool>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Updater {
    pub fn new(hwnd: HWND) -> Updater {
        let (tx, rx) = channel();
        Updater { hwnd: hwnd as isize, busy: Arc::new(AtomicBool::new(false)), tx, rx }
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    pub fn try_recv(&self) -> Option<Msg> {
        self.rx.try_recv().ok()
    }

    /// Checks for an update. With `install`, an update found is also
    /// downloaded and staged. Returns false if a check is already running.
    pub fn check(&self, manual: bool, beta: bool, install: bool) -> bool {
        let current = current_version();
        self.spawn(move || match find(current, beta) {
            Ok(Some(plan)) if install => stage_msg(manual, &plan),
            result => Msg::Checked { manual, result },
        })
    }

    /// Downloads and stages an update the user chose to install.
    pub fn install(&self, plan: Plan, manual: bool) -> bool {
        self.spawn(move || stage_msg(manual, &plan))
    }

    fn spawn(&self, job: impl FnOnce() -> Msg + Send + 'static) -> bool {
        if self.busy.swap(true, Ordering::AcqRel) {
            return false;
        }
        let (tx, busy, hwnd) = (self.tx.clone(), self.busy.clone(), self.hwnd);
        let started = std::thread::Builder::new().name("updater".into()).spawn(move || {
            let msg = job();
            let _ = tx.send(msg);
            busy.store(false, Ordering::Release);
            // SAFETY: posting to our own window; if it is gone the post just fails.
            unsafe { PostMessageW(hwnd as HWND, WM_UPDATE, 0, 0) };
        });
        if started.is_err() {
            self.busy.store(false, Ordering::Release);
            return false;
        }
        true
    }
}

fn stage_msg(manual: bool, plan: &Plan) -> Msg {
    match stage(plan) {
        Ok(path) => Msg::Staged { version: plan.version, path },
        Err(text) => Msg::Failed { manual, text },
    }
}

fn find(current: Version, beta: bool) -> Result<Option<Plan>, String> {
    let body = get(&update::releases_api_url(), MAX_LIST_BYTES, true)?;
    let text = String::from_utf8(body).map_err(|_| "Couldn't read the list of releases.".to_string())?;
    let releases = update::parse_releases(&text).map_err(|e| update::plan_error_text(&e))?;
    update::plan(current, &releases, beta).map_err(|e| update::plan_error_text(&e))
}

fn exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|_| "Couldn't find where the app is.".to_string())
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Downloads, checks and saves the new exe as "<exe>.new". Never touches the
/// running exe.
fn stage(plan: &Plan) -> Result<PathBuf, String> {
    let sums = match &plan.sums_url {
        Some(u) => {
            let t = get(u, MAX_SUMS_BYTES, false)?;
            let t = String::from_utf8(t).map_err(|_| "The checksum file can't be read.".to_string())?;
            Some(update::parse_sums(&t, EXE_ASSET).ok_or("The checksum file doesn't list the app.")?)
        }
        None => None,
    };
    let expected = update::expected_hash(plan.digest, sums).ok_or("The release's checksums don't agree, so it isn't installed.")?;
    let bytes = get(&plan.exe_url, MAX_EXE_BYTES, false)?;
    let actual = sha256(&bytes).ok_or("Couldn't check the download.")?;
    update::verify_download(bytes.len() as u64, plan.exe_size, &actual, &expected, bytes.starts_with(b"MZ"))
        .map_err(str::to_string)?;
    let exe = exe_path()?;
    let new = sibling(&exe, ".new");
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&new)?;
        f.write_all(&bytes)?;
        f.sync_all()
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
        return Err("The app's folder can't be written, so it can't update itself. Download the new version from GitHub.".into());
    }
    // Read it back: what is on disk is what gets run.
    let back = std::fs::read(&new).map_err(|_| "Couldn't read the download back.".to_string())?;
    if sha256(&back) != Some(expected) {
        let _ = std::fs::remove_file(&new);
        return Err("The saved download doesn't match its checksum.".into());
    }
    Ok(new)
}

/// Swaps in the staged exe and starts it. On success the caller must quit
/// at once; on failure the old exe is put back and still running.
pub fn swap_and_restart(staged: &Path, quiet: bool) -> Result<(), String> {
    let exe = exe_path()?;
    let old = sibling(&exe, ".old");
    let _ = std::fs::remove_file(&old);
    // Windows lets a running exe be renamed, not overwritten.
    std::fs::rename(&exe, &old).map_err(|_| "Couldn't replace the app file.".to_string())?;
    if std::fs::rename(staged, &exe).is_err() {
        let _ = std::fs::rename(&old, &exe);
        return Err("Couldn't put the new version in place.".into());
    }
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(AFTER_UPDATE_FLAG).arg(std::process::id().to_string());
    if quiet {
        cmd.arg("--autostart"); // No main window, as at sign-in.
    }
    if cmd.spawn().is_err() {
        let _ = std::fs::rename(&exe, staged);
        let _ = std::fs::rename(&old, &exe);
        return Err("Couldn't start the new version.".into());
    }
    Ok(())
}

/// Run first thing at start-up. When started by an update, waits (up to 20 s)
/// for the old copy to quit, so the single-instance check passes. Then
/// removes leftovers of an earlier update. Returns true after an update.
pub fn after_start() -> bool {
    let args: Vec<String> = std::env::args().collect();
    let pid = update::after_update_pid(&args);
    if let Some(pid) = pid {
        // SAFETY: plain handle use; a missing process gives a null handle.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                WaitForSingleObject(h, 20_000);
                CloseHandle(h);
            }
        }
    }
    if let Ok(exe) = exe_path() {
        let _ = std::fs::remove_file(sibling(&exe, ".old"));
        let _ = std::fs::remove_file(sibling(&exe, ".new"));
    }
    pid.is_some()
}

pub fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let len = u32::try_from(data.len()).ok()?;
    let mut out = [0u8; 32];
    // SAFETY: input and output buffers with their lengths; the SHA-256
    // pseudo-handle needs no setup (Windows 10 and later).
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), len, out.as_mut_ptr(), 32) };
    (st >= 0).then_some(out)
}

/// Closes a WinHTTP handle when dropped.
struct H(*mut core::ffi::c_void);
impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a handle we opened and close once.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// HTTPS GET of a github.com address, at most `max` bytes. Redirects are
/// followed only to HTTPS addresses (WinHTTP's default).
fn get(url: &str, max: u64, api: bool) -> Result<Vec<u8>, String> {
    let offline = || "Couldn't reach GitHub. Check the internet connection.".to_string();
    let rest = url.strip_prefix("https://").ok_or("Not an https address.")?;
    let (host, path) = rest.split_once('/').ok_or("Bad address.")?;
    if host != "api.github.com" && host != "github.com" {
        return Err("Updates come only from GitHub.".into());
    }
    let ua = w(&format!("MecresResourceMonitor/{}", current_version()));
    let host_w = w(host);
    let path_w = w(&format!("/{path}"));
    let verb = w("GET");
    let headers = w(if api {
        "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
    } else {
        "Accept: application/octet-stream\r\n"
    });
    // SAFETY: every pointer is a live, null-terminated buffer or null, as
    // WinHTTP documents; handles are closed by H in reverse order.
    unsafe {
        let mut session = H(WinHttpOpen(ua.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0));
        if session.0.is_null() {
            // Windows before 8.1 doesn't know AUTOMATIC_PROXY.
            session = H(WinHttpOpen(ua.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, std::ptr::null(), std::ptr::null(), 0));
        }
        if session.0.is_null() {
            return Err(offline());
        }
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 60_000);
        for protocols in [WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2] {
            let p: u32 = protocols;
            if WinHttpSetOption(session.0, WINHTTP_OPTION_SECURE_PROTOCOLS, &p as *const u32 as *const _, 4) != 0 {
                break;
            }
        }
        let conn = H(WinHttpConnect(session.0, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if conn.0.is_null() {
            return Err(offline());
        }
        let req = H(WinHttpOpenRequest(conn.0, verb.as_ptr(), path_w.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err(offline());
        }
        let hlen = (headers.len() - 1) as u32;
        if WinHttpSendRequest(req.0, headers.as_ptr(), hlen, std::ptr::null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0
        {
            return Err(offline());
        }
        let mut code: u32 = 0;
        let mut size: u32 = 4;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut code as *mut u32 as *mut _,
            &mut size,
            std::ptr::null_mut(),
        );
        match code {
            200 => {}
            404 => return Err("GitHub says the releases can't be found. The repository may still be private.".into()),
            403 | 429 => return Err("GitHub is limiting requests right now. The app will try again later.".into()),
            _ => return Err(format!("GitHub answered with error {code}.")),
        }
        let mut out: Vec<u8> = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail) == 0 {
                return Err("The download stopped. The app will try again later.".into());
            }
            if avail == 0 {
                break;
            }
            if out.len() as u64 + avail as u64 > max {
                return Err("The download is bigger than expected, so it was stopped.".into());
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut _, avail, &mut read) == 0 {
                return Err("The download stopped. The app will try again later.".into());
            }
            out.truncate(start + read as usize);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_values() {
        let abc = sha256(b"abc").unwrap();
        assert_eq!(update::to_hex(&abc), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let empty = sha256(b"").unwrap();
        assert_eq!(update::to_hex(&empty), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }

    #[test]
    fn leftover_names_sit_next_to_the_exe() {
        let exe = Path::new(r"C:\Apps\MecresResourceMonitor.exe");
        assert_eq!(sibling(exe, ".new"), PathBuf::from(r"C:\Apps\MecresResourceMonitor.exe.new"));
        assert_eq!(sibling(exe, ".old"), PathBuf::from(r"C:\Apps\MecresResourceMonitor.exe.old"));
    }

    #[test]
    fn only_github_is_fetched() {
        assert!(get("http://github.com/x", 10, false).is_err());
        assert!(get("https://example.com/x", 10, false).unwrap_err().contains("only from GitHub"));
        assert!(get("https://github.com.evil.com/x", 10, false).is_err());
    }

    #[test]
    fn version_is_parseable() {
        assert!(current_version() >= Version::parse("2026.12.19").unwrap());
    }

    #[test]
    fn busy_flag_blocks_a_second_job() {
        let u = Updater::new(std::ptr::null_mut());
        let (go_tx, go_rx) = channel::<()>();
        assert!(u.spawn(move || {
            let _ = go_rx.recv();
            Msg::Failed { manual: false, text: String::new() }
        }));
        assert!(u.busy());
        assert!(!u.spawn(|| Msg::Failed { manual: false, text: String::new() }));
        go_tx.send(()).unwrap();
        let start = std::time::Instant::now();
        while u.busy() && start.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!u.busy());
        assert!(matches!(u.try_recv(), Some(Msg::Failed { .. })));
    }
}
