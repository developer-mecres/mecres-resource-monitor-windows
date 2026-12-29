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

use monitor_core::i18n::{tr, trf};
use monitor_core::update::{self, Plan, AFTER_UPDATE_FLAG, EXE_ASSET, MAX_EXE_BYTES, MAX_LIST_BYTES, MAX_SUMS_BYTES};
use monitor_core::version::Version;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HWND};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use super::guard::Worker;
use super::report;
use super::util::{from_wide, w};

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

/// Every download gives up by itself before this.
const STUCK_SECS: u64 = update::LIST_DEADLINE_SECS + 2 * update::DOWNLOAD_DEADLINE_SECS + 120 + 3 * (CONNECT_MS as u64 / 1000);

pub struct Updater {
    hwnd: isize,
    busy: Arc<AtomicBool>,
    worker: Worker,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Updater {
    pub fn new(hwnd: HWND) -> Updater {
        let (tx, rx) = channel();
        Updater { hwnd: hwnd as isize, busy: Arc::new(AtomicBool::new(false)), worker: Worker::new("update", STUCK_SECS), tx, rx }
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    pub fn try_recv(&self) -> Option<Msg> {
        self.rx.try_recv().ok()
    }

    /// Gives up on a check or download that is stuck, so there can be a next one.
    pub fn check_stuck(&mut self, passed: std::time::Duration) -> bool {
        let stuck = self.worker.stuck(passed);
        if stuck {
            self.busy = Arc::new(AtomicBool::new(false));
            let _ = self.tx.send(Msg::Failed { manual: false, text: tr("The update didn't finish. The app will try again later.").into() });
        }
        stuck
    }

    /// Checks for an update. With `install`, an update found is also
    /// downloaded and staged. Returns false if a check is already running.
    pub fn check(&mut self, manual: bool, beta: bool, install: bool) -> bool {
        let current = current_version();
        self.spawn(move || match find(current, beta) {
            Ok(Some(plan)) if install => stage_msg(manual, &plan),
            result => Msg::Checked { manual, result },
        })
    }

    /// Downloads and stages an update the user chose to install.
    pub fn install(&mut self, plan: Plan, manual: bool) -> bool {
        self.spawn(move || stage_msg(manual, &plan))
    }

    fn spawn(&mut self, job: impl FnOnce() -> Msg + Send + 'static) -> bool {
        if self.busy.swap(true, Ordering::AcqRel) {
            return false;
        }
        let (tx, busy, hwnd) = (self.tx.clone(), self.busy.clone(), self.hwnd);
        let started = self.worker.spawn(2 * 1024 * 1024, move |pulse| {
            pulse.begin();
            let msg = job();
            pulse.rest();
            if pulse.retired() {
                return; // Given up on, and said so already.
            }
            let _ = tx.send(msg);
            busy.store(false, Ordering::Release);
            // SAFETY: posting to our own window; if it is gone the post just fails.
            unsafe { PostMessageW(hwnd as HWND, WM_UPDATE, 0, 0) };
        });
        if !started {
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
    // A Wi-Fi sign-in page or a filter's block page is a failed check.
    let text = std::str::from_utf8(&body).map_err(|_| update::list_body_error(&body))?;
    let releases = update::parse_releases(text).map_err(|_| update::list_body_error(&body))?;
    update::plan(current, &releases, beta).map_err(|e| update::plan_error_text(&e))
}

fn exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|_| tr("Couldn't find where the app is.").to_string())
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
            let t = String::from_utf8(t).map_err(|_| tr("The checksum file can't be read.").to_string())?;
            Some(update::parse_sums(&t, EXE_ASSET).ok_or(tr("The checksum file doesn't list the app."))?)
        }
        None => None,
    };
    if update::expected_hash(plan.digest, sums).is_none() {
        return Err(update::Refusal::NoAgreedChecksum.text().into());
    }
    let bytes = get(&plan.exe_url, MAX_EXE_BYTES, false)?;
    let actual = sha256(&bytes).ok_or(tr("Couldn't check the download."))?;
    // Size first (a cut-off download), then checksum, then "is a program".
    // Nothing is written to disk until this passes.
    let expected = update::install_check(&bytes, plan.exe_size, plan.digest, sums, &actual).map_err(|r| r.text().to_string())?;
    let exe = exe_path()?;
    let new = sibling(&exe, ".new");
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&new)?;
        f.write_all(&bytes)?;
        f.sync_all()
    })();
    if let Err(e) = &written {
        report::io_failed("An update couldn't be saved", e);
        let _ = std::fs::remove_file(&new);
        return Err(tr("The app's folder can't be written, so it can't update itself. Download the new version from GitHub.").into());
    }
    // Read it back: what is on disk is what gets run.
    let back = std::fs::read(&new).ok();
    if back.as_deref().and_then(sha256) != Some(expected) {
        let _ = std::fs::remove_file(&new);
        return Err(tr("The saved download doesn't match its checksum.").into());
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
    std::fs::rename(&exe, &old).map_err(|_| tr("Couldn't replace the app file.").to_string())?;
    if std::fs::rename(staged, &exe).is_err() {
        restore(&old, &exe);
        return Err(tr("Couldn't put the new version in place.").into());
    }
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(AFTER_UPDATE_FLAG).arg(std::process::id().to_string());
    if quiet {
        cmd.arg("--autostart"); // No main window, as at sign-in.
    }
    if cmd.spawn().is_err() {
        let _ = std::fs::rename(&exe, staged);
        restore(&old, &exe);
        return Err(tr("Couldn't start the new version.").into());
    }
    Ok(())
}

/// Puts the old exe back under its own name. If the rename fails, a copy
/// does, so the app is never left with only "<exe>.old" on disk (which the
/// Run entry and shortcuts wouldn't find).
fn restore(old: &Path, exe: &Path) {
    if std::fs::rename(old, exe).is_err() && !exe.exists() {
        if let Err(e) = std::fs::copy(old, exe) {
            report::io_failed("The old version couldn't be put back", &e);
        }
    }
}

/// Run first thing at start-up. When started by an update, waits (up to 20 s)
/// for the old copy to quit, so the single-instance check passes. Returns
/// true after an update. Leftovers are removed by `remove_leftovers`, only
/// once this copy is the one that runs.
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
    pid.is_some()
}

/// Removes "<exe>.old" and "<exe>.new" left by an earlier update or an
/// interrupted download. Call only after the single-instance check: a second
/// copy started while the first is about to swap must not delete the
/// download the first one just checked.
pub fn remove_leftovers() {
    if let Ok(exe) = exe_path() {
        let _ = std::fs::remove_file(sibling(&exe, ".old"));
        let _ = std::fs::remove_file(sibling(&exe, ".new"));
    }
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

/// How long connecting may take. GitHub's downloads come from four addresses,
/// and one may not be reachable from here. Windows gives up on an address
/// after about 21 s and then takes the next, but only within this time: with
/// 15 s it never got to the second one.
const CONNECT_MS: i32 = 90_000;

/// HTTPS GET of a github.com address, at most `max` bytes. Redirects are
/// followed only to HTTPS addresses (WinHTTP's default) and the answer is
/// used only if it ends on one of GitHub's own hosts. Every step has a
/// timeout and the whole request a deadline, so this never hangs; any
/// failure is returned as words, never a panic. Runs on the worker thread.
fn get(url: &str, max: u64, api: bool) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or(tr("Not an https address."))?;
    let (host, path) = rest.split_once('/').ok_or(tr("Bad address."))?;
    if host != "api.github.com" && host != "github.com" {
        return Err(tr("Updates come only from GitHub.").into());
    }
    let deadline = std::time::Duration::from_secs(if api { update::LIST_DEADLINE_SECS } else { update::DOWNLOAD_DEADLINE_SECS });
    let started = std::time::Instant::now();
    // SAFETY: reads the calling thread's last error.
    let failed = || update::net_error_text(unsafe { GetLastError() });
    let stopped = || tr("The download stopped. The app will try again later.").to_string();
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
            return Err(failed());
        }
        // Name lookup, connect, send, and each wait for data.
        WinHttpSetTimeouts(session.0, 15_000, CONNECT_MS, 30_000, 60_000);
        for protocols in [WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2] {
            let p: u32 = protocols;
            if WinHttpSetOption(session.0, WINHTTP_OPTION_SECURE_PROTOCOLS, &p as *const u32 as *const _, 4) != 0 {
                break;
            }
        }
        let conn = H(WinHttpConnect(session.0, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if conn.0.is_null() {
            return Err(failed());
        }
        let req = H(WinHttpOpenRequest(conn.0, verb.as_ptr(), path_w.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err(failed());
        }
        let hlen = (headers.len() - 1) as u32;
        if WinHttpSendRequest(req.0, headers.as_ptr(), hlen, std::ptr::null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0
        {
            return Err(failed());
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
            404 => return Err(tr("GitHub says the releases can't be found. The repository may still be private.").into()),
            403 | 429 => return Err(tr("GitHub is limiting requests right now. The app will try again later.").into()),
            407 => return Err(tr("The proxy asks for a sign-in, so GitHub can't be reached. The app will try again later.").into()),
            _ => return Err(trf("GitHub answered with error {0}.", &[&code])),
        }
        // After redirects, the answer must come from GitHub itself. A Wi-Fi
        // sign-in page or a company filter that redirected us is a failed
        // check, not an update.
        match final_host(req.0) {
            Some(h) if update::allowed_final_host(api, &h) => {}
            _ => return Err(tr("The network sent the app to another site instead of GitHub (a Wi-Fi sign-in page or a filter). Nothing was installed.").into()),
        }
        let mut announced: u32 = 0;
        let mut size: u32 = 4;
        let length = (WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut announced as *mut u32 as *mut _,
            &mut size,
            std::ptr::null_mut(),
        ) != 0)
            .then_some(announced as u64);
        if length.is_some_and(|n| n > max) {
            return Err(tr("The download is bigger than expected, so it was stopped.").into());
        }
        let mut out: Vec<u8> = Vec::new();
        loop {
            if started.elapsed() > deadline {
                return Err(tr("The connection is too slow to finish. The app will try again later.").into());
            }
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail) == 0 {
                return Err(stopped());
            }
            if avail == 0 {
                break;
            }
            if out.len() as u64 + avail as u64 > max {
                return Err(tr("The download is bigger than expected, so it was stopped.").into());
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut _, avail, &mut read) == 0 {
                return Err(stopped());
            }
            out.truncate(start + (read.min(avail)) as usize);
        }
        // The connection closed early: some bytes are missing.
        if !update::body_complete(length, out.len() as u64) {
            return Err(stopped());
        }
        Ok(out)
    }
}

/// The host the request ended on, after any redirects.
///
/// # Safety
/// `req` is an open WinHTTP request handle.
unsafe fn final_host(req: *mut core::ffi::c_void) -> Option<String> {
    let mut len: u32 = 0;
    // First call gives the size in bytes.
    WinHttpQueryOption(req, WINHTTP_OPTION_URL, std::ptr::null_mut(), &mut len);
    if len == 0 || len > 64 * 1024 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
    let mut got = (buf.len() * 2) as u32;
    if WinHttpQueryOption(req, WINHTTP_OPTION_URL, buf.as_mut_ptr() as *mut _, &mut got) == 0 {
        return None;
    }
    let url = from_wide(&buf);
    update::https_host(&url).map(str::to_string)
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
        let exe = Path::new(r"C:\Apps\Mecres.Resource.Monitor.exe");
        assert_eq!(sibling(exe, ".new"), PathBuf::from(r"C:\Apps\Mecres.Resource.Monitor.exe.new"));
        assert_eq!(sibling(exe, ".old"), PathBuf::from(r"C:\Apps\Mecres.Resource.Monitor.exe.old"));
    }

    #[test]
    fn only_github_is_fetched() {
        assert!(get("http://github.com/x", 10, false).is_err());
        assert!(get("https://example.com/x", 10, false).unwrap_err().contains("only from GitHub"));
        assert!(get("https://github.com.evil.com/x", 10, false).is_err());
    }

    /// Against the real newest release: found, downloaded, checked and saved
    /// next to this test's exe, as an older copy would do it. Run by hand
    /// after publishing a release:
    /// cargo test -p mecres-resource-monitor newest_release -- --ignored --nocapture
    #[test]
    #[ignore = "downloads the newest release from GitHub"]
    fn newest_release_can_be_installed() {
        let old = Version::parse("2026.12.19").unwrap();
        let plan = find(old, false).unwrap().expect("a release newer than the first version");
        println!("newest: {}, {} bytes", plan.version, plan.exe_size);
        let new = stage(&plan).unwrap();
        let bytes = std::fs::read(&new).unwrap();
        std::fs::remove_file(&new).unwrap();
        assert_eq!(bytes.len() as u64, plan.exe_size);
        assert_eq!(sha256(&bytes), plan.digest, "GitHub's own digest");
        // The version it calls itself, or it would update again and again.
        let name = plan.version.to_string().trim_end_matches(".0").to_string();
        assert!(bytes.windows(name.len()).any(|w| w == name.as_bytes()), "{name} is in the exe");
        assert!(find(plan.version, false).unwrap().is_none(), "nothing newer than the newest");
    }

    #[test]
    fn restore_puts_the_old_exe_back() {
        let dir = std::env::temp_dir().join(format!("mrm-restore-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let exe = dir.join("App.exe");
        let old = sibling(&exe, ".old");
        let _ = std::fs::remove_file(&exe);
        std::fs::write(&old, b"MZ old").unwrap();
        restore(&old, &exe);
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ old");
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_is_parseable() {
        assert!(current_version() >= Version::parse("2026.12.19").unwrap());
    }

    #[test]
    fn busy_flag_blocks_a_second_job() {
        let mut u = Updater::new(std::ptr::null_mut());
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

    #[test]
    fn a_stuck_download_is_given_up_and_the_next_one_works() {
        let mut u = Updater::new(std::ptr::null_mut());
        let (hold, wait) = channel::<()>();
        assert!(u.spawn(move || {
            let _ = wait.recv();
            Msg::Failed { manual: true, text: "too late".into() }
        }));
        std::thread::sleep(std::time::Duration::from_millis(50));
        let step = std::time::Duration::from_secs(30);
        let secs = (1..1000).find(|_| u.check_stuck(step)).unwrap() * 30;
        assert!(secs as u64 >= 2 * STUCK_SECS);
        assert!(!u.busy());
        assert!(matches!(u.try_recv(), Some(Msg::Failed { manual: false, .. })));
        let (tx, rx) = channel();
        assert!(u.spawn(move || {
            tx.send(()).unwrap();
            Msg::Failed { manual: false, text: "second".into() }
        }));
        rx.recv().unwrap();
        // The first one comes back, and is not listened to any more.
        drop(hold);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(matches!(u.try_recv(), Some(Msg::Failed { text, .. }) if text == "second"));
        assert!(u.try_recv().is_none() && !u.busy());
    }
}
