//! Reads who made each running program, for the process lists: its signature
//! (in the file, or in Windows' signature catalogues) and the company in its
//! version details. What that means is decided in monitor-core's `origin`.
//!
//! All of it runs on one below-normal thread that ends when it has nothing
//! left to check, so it uses at most one processor and the window never
//! waits. Nothing goes over the network: revocation isn't checked and only
//! local certificates are used. Results are kept in memory only, for as long
//! as the file keeps its size and date; paths are never logged or sent.
//!
//! Only files in Windows' own folders have their signature checked, because
//! only those would otherwise be taken for Windows. For the rest the version
//! details are enough, so no big app is ever read in full.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use monitor_core::origin::{self, Cert, Facts, Signer};
use monitor_core::tasks::Hosted;
use windows_sys::Win32::Foundation::{CloseHandle, FreeLibrary, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Cryptography::Catalog::{
    CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2, CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext, CATALOG_INFO,
};
use windows_sys::Win32::Security::Cryptography::{
    CertGetEnhancedKeyUsage, CertGetNameStringW, CertVerifyCertificateChainPolicy, CERT_CHAIN_CONTEXT, CERT_CHAIN_POLICY_MICROSOFT_ROOT,
    CERT_CHAIN_POLICY_PARA, CERT_CHAIN_POLICY_STATUS, CERT_CONTEXT, CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG, CERT_NAME_ATTR_TYPE,
    CERT_NAME_SIMPLE_DISPLAY_TYPE, CTL_USAGE, MICROSOFT_ROOT_CERT_CHAIN_POLICY_CHECK_APPLICATION_ROOT_FLAG,
};
use windows_sys::Win32::Security::WinTrust::{
    WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2,
    WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE,
    WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::LibraryLoader::{
    FindResourceW, LoadLibraryExW, LoadResource, LockResource, SizeofResource, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, ENUM_SERVICE_STATUS_PROCESSW, SC_ENUM_PROCESS_INFO, SC_MANAGER_CONNECT,
    SC_MANAGER_ENUMERATE_SERVICE, SERVICE_ACTIVE, SERVICE_WIN32,
};
use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

use monitor_core::watchdog::Pulse;

use super::guard::Worker;
use super::util::{from_wide, w};

/// Files remembered at most; far more than any PC runs at once.
const MAX_FILES: usize = 4000;
const GENERIC_READ: u32 = 0x8000_0000;

struct Seen {
    size: u64,
    modified: u64,
    /// When it was checked, as a FILETIME: a process that started later may
    /// run a newer file at the same path.
    at: u64,
    facts: Arc<Facts>,
}

enum Job {
    /// Path, and whether it has to prove it's Windows'.
    File(String, bool),
    Services,
}

#[derive(Default)]
struct Shared {
    /// By lower-case path.
    files: HashMap<String, Seen>,
    queue: VecDeque<Job>,
    /// Lower-case paths in the queue or being checked.
    waiting: HashSet<String>,
    services_waiting: bool,
    running: bool,
    /// The file being checked now, by lower-case path.
    doing: Option<String>,
    /// The service files each svchost.exe runs, by pid.
    services: HashMap<u32, Vec<String>>,
    /// When that was read, as a FILETIME.
    services_at: u64,
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Now, as a FILETIME.
fn now() -> u64 {
    filetime(SystemTime::now())
}

pub(super) fn filetime(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64 / 100 + 116_444_736_000_000_000).unwrap_or(0)
}

/// The longest checking one file can take: a very big one on a slow drive.
const STUCK_SECS: u64 = 120;

pub struct Signatures {
    shared: Arc<Mutex<Shared>>,
    worker: RefCell<Worker>,
}

impl Default for Signatures {
    fn default() -> Signatures {
        Signatures { shared: Default::default(), worker: RefCell::new(Worker::new("signature", STUCK_SECS)) }
    }
}

impl Signatures {
    /// What is known about a running exe, and a request to check it if
    /// needed. `created`: when its process started. `prove`: it's in one of
    /// Windows' folders, so its signature matters.
    pub fn facts(&self, path: &str, created: u64, prove: bool) -> Option<Arc<Facts>> {
        let key = path.to_lowercase();
        let mut s = lock(&self.shared);
        let known = s.files.get(&key).map(|f| (f.facts.clone(), f.at >= created));
        let unproven = prove && known.as_ref().is_some_and(|(f, _)| f.signer.is_none());
        if (unproven || !matches!(known, Some((_, true)))) && s.waiting.insert(key) {
            s.queue.push_back(Job::File(path.to_string(), prove));
        }
        known.map(|k| k.0)
    }

    /// The services' files that a svchost.exe runs. Empty until known, and
    /// when any of them has no file on record.
    pub fn hosted(&self, pid: u32, created: u64, claims_os: impl Fn(&str) -> bool) -> Vec<Hosted> {
        let dlls = {
            let mut s = lock(&self.shared);
            if s.services_at < created || s.services_at == 0 {
                if !s.services_waiting {
                    s.services_waiting = true;
                    s.queue.push_front(Job::Services);
                }
                return Vec::new();
            }
            s.services.get(&pid).cloned().unwrap_or_default()
        };
        dlls.into_iter()
            .map(|path| {
                let facts = self.facts(&path, 0, claims_os(&path));
                Hosted { path, facts }
            })
            .collect()
    }

    /// Lets go of a thread that is stuck. The file it was at counts as
    /// "unknown", so it isn't waited for again; `run` goes on with the rest.
    pub fn check(&self, passed: std::time::Duration) {
        if self.worker.borrow_mut().stuck(passed) {
            give_up(&mut lock(&self.shared));
        }
    }

    /// Checks what was asked for, on its own thread. Returns whether any
    /// answers are still to come.
    pub fn run(&self) -> bool {
        let mut s = lock(&self.shared);
        if s.queue.is_empty() || s.running {
            return s.running;
        }
        s.running = true;
        drop(s); // Starting a thread can report a failure, which takes another lock.
        let shared = self.shared.clone();
        let started = self.worker.borrow_mut().spawn(512 * 1024, move |pulse| work(&shared, &pulse));
        if !started {
            lock(&self.shared).running = false;
        }
        started
    }
}

fn give_up(s: &mut Shared) {
    s.running = false;
    match s.doing.take() {
        Some(key) => {
            s.waiting.remove(&key);
            let facts = Arc::new(Facts { signer: Some(Signer::Unknown), company: String::new() });
            s.files.insert(key, Seen { size: 0, modified: 0, at: now(), facts });
        }
        None if s.services_waiting => {
            s.services_waiting = false;
            s.services_at = now();
        }
        None => {}
    }
}

fn work(shared: &Mutex<Shared>, pulse: &Pulse) {
    // SAFETY: this thread's own priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    let mut checker = None;
    loop {
        let job = {
            pulse.begin();
            let mut s = lock(shared);
            if pulse.retired() {
                return; // Another thread does this now.
            }
            s.doing = None;
            match s.queue.pop_front() {
                Some(j) => {
                    if let Job::File(p, _) = &j {
                        s.doing = Some(p.to_lowercase());
                    }
                    j
                }
                None => {
                    s.running = false;
                    pulse.rest();
                    return;
                }
            }
        };
        match job {
            Job::Services => {
                let at = now();
                let found = service_files();
                let mut s = lock(shared);
                if pulse.retired() {
                    return;
                }
                s.services = found;
                s.services_at = at;
                s.services_waiting = false;
            }
            Job::File(path, prove) => {
                let key = path.to_lowercase();
                let at = now();
                // A file on another PC could keep us waiting: left alone.
                let meta = if path.starts_with("\\\\") { None } else { std::fs::metadata(&path).ok() };
                let size = meta.as_ref().map_or(0, |m| m.len());
                let modified = meta.as_ref().and_then(|m| m.modified().ok()).map_or(0, filetime);
                let same = lock(shared).files.get(&key).filter(|f| meta.is_some() && f.size == size && f.modified == modified && (!prove || f.facts.signer.is_some())).map(|f| f.facts.clone());
                let facts = same.unwrap_or_else(|| {
                    // Nothing on another PC is opened, not even to check it.
                    let signer = prove.then(|| match path.starts_with("\\\\") {
                        true => Signer::Unknown,
                        false => checker.get_or_insert_with(Checker::new).signer(&path),
                    });
                    let company = if meta.is_some() { company(&path) } else { String::new() };
                    Arc::new(Facts { signer, company })
                });
                let mut s = lock(shared);
                if pulse.retired() {
                    return;
                }
                if s.files.len() >= MAX_FILES {
                    s.files.clear();
                }
                s.waiting.remove(&key);
                s.files.insert(key, Seen { size, modified, at, facts });
            }
        }
    }
}

/// Checks signatures. Holds Windows' catalogue lists open while it works.
struct Checker {
    /// By hash kind: SHA-256 first, SHA-1 for old catalogues.
    catalogs: Vec<isize>,
    /// Windows' own kernel32.dll checks out. When it doesn't, the check is
    /// what's broken, and "no signature" would be wrong for every file.
    works: bool,
}

impl Checker {
    fn new() -> Checker {
        let mut catalogs = Vec::new();
        for kind in ["SHA256", "SHA1"] {
            let mut h = 0isize;
            let kind = w(kind);
            // SAFETY: out-handle, released in Drop; the string outlives the call.
            if unsafe { CryptCATAdminAcquireContext2(&mut h, null(), kind.as_ptr(), null(), 0) } != 0 {
                catalogs.push(h);
            }
        }
        let mut c = Checker { catalogs, works: true };
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        c.works = c.signer(&format!("{root}\\System32\\kernel32.dll")) == Signer::Windows;
        c
    }

    fn signer(&self, path: &str) -> Signer {
        let p: Vec<u16> = std::ffi::OsStr::new(path).encode_wide().chain([0]).collect();
        // SAFETY: opened for reading, shared with everyone; closed below.
        let file = unsafe {
            CreateFileW(p.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, null(), OPEN_EXISTING, 0, null_mut())
        };
        if file == INVALID_HANDLE_VALUE {
            return Signer::Unknown;
        }
        // SAFETY: `file` is open and `p` is null-terminated through both calls.
        let cert = unsafe { in_file(&p, file).or_else(|| self.in_catalog(&p, file)) };
        // SAFETY: opened above.
        unsafe { CloseHandle(file) };
        match cert {
            Some(c) => origin::signer(&c),
            None if self.works => Signer::Unsigned,
            None => Signer::Unknown,
        }
    }

    /// Most of Windows' own files are signed by a catalogue that lists their hash.
    unsafe fn in_catalog(&self, path: &[u16], file: HANDLE) -> Option<Cert> {
        for &admin in &self.catalogs {
            let mut hash = [0u8; 64];
            let mut len = hash.len() as u32;
            if CryptCATAdminCalcHashFromFileHandle2(admin, file, &mut len, hash.as_mut_ptr(), 0) == 0 {
                continue;
            }
            let tag = w(&hash[..len as usize].iter().map(|b| format!("{b:02X}")).collect::<String>());
            let mut found = None;
            let mut cat = 0isize;
            loop {
                // Frees the one before; 0 when there are no more.
                cat = CryptCATAdminEnumCatalogFromHash(admin, hash.as_ptr(), len, 0, &mut cat);
                if cat == 0 {
                    break;
                }
                let mut info: CATALOG_INFO = std::mem::zeroed();
                info.cbStruct = std::mem::size_of::<CATALOG_INFO>() as u32;
                if CryptCATCatalogInfoFromContext(cat, &mut info, 0) == 0 {
                    continue;
                }
                let mut c: WINTRUST_CATALOG_INFO = std::mem::zeroed();
                c.cbStruct = std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32;
                c.pcwszCatalogFilePath = info.wszCatalogFile.as_ptr();
                c.pcwszMemberTag = tag.as_ptr();
                c.pcwszMemberFilePath = path.as_ptr();
                c.hMemberFile = file;
                c.pbCalculatedFileHash = hash.as_mut_ptr();
                c.cbCalculatedFileHash = len;
                c.hCatAdmin = admin;
                found = verify(WTD_CHOICE_CATALOG, WINTRUST_DATA_0 { pCatalog: &mut c });
                if found.is_some() {
                    CryptCATAdminReleaseCatalogContext(admin, cat, 0);
                    break;
                }
            }
            if found.is_some() {
                return found;
            }
        }
        None
    }
}

impl Drop for Checker {
    fn drop(&mut self) {
        for &h in &self.catalogs {
            // SAFETY: acquired in `new`, released once.
            unsafe { CryptCATAdminReleaseContext(h, 0) };
        }
    }
}

/// The signature inside the file itself.
unsafe fn in_file(path: &[u16], file: HANDLE) -> Option<Cert> {
    let mut f: WINTRUST_FILE_INFO = std::mem::zeroed();
    f.cbStruct = std::mem::size_of::<WINTRUST_FILE_INFO>() as u32;
    f.pcwszFilePath = path.as_ptr();
    f.hFile = file;
    verify(WTD_CHOICE_FILE, WINTRUST_DATA_0 { pFile: &mut f })
}

/// Checks one signature, and returns its certificate when it's valid.
unsafe fn verify(choice: u32, what: WINTRUST_DATA_0) -> Option<Cert> {
    let mut d: WINTRUST_DATA = std::mem::zeroed();
    d.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
    d.dwUIChoice = WTD_UI_NONE;
    d.fdwRevocationChecks = WTD_REVOKE_NONE;
    d.dwUnionChoice = choice;
    d.Anonymous = what;
    d.dwStateAction = WTD_STATEACTION_VERIFY;
    d.dwProvFlags = WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let ok = WinVerifyTrust(null_mut(), &mut action, &mut d as *mut _ as *mut c_void) == 0;
    let cert = if ok { signing_cert(d.hWVTStateData) } else { None };
    d.dwStateAction = WTD_STATEACTION_CLOSE;
    WinVerifyTrust(null_mut(), &mut action, &mut d as *mut _ as *mut c_void);
    cert
}

/// The signer's certificate, from a check that succeeded and is still open.
unsafe fn signing_cert(state: HANDLE) -> Option<Cert> {
    let data = WTHelperProvDataFromStateData(state);
    if data.is_null() {
        return None;
    }
    let signer = WTHelperGetProvSignerFromChain(data, 0, 0, 0);
    if signer.is_null() {
        return None;
    }
    let first = WTHelperGetProvCertFromChain(signer, 0);
    if first.is_null() || (*first).pCert.is_null() {
        return None;
    }
    let cert = (*first).pCert;
    let mut name = cert_name(cert, CERT_NAME_ATTR_TYPE, c"2.5.4.10".as_ptr() as *const c_void); // Organisation.
    if name.is_empty() {
        name = cert_name(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, null());
    }
    Some(Cert { ms_root: under_microsoft((*signer).pChainContext), usages: usages(cert), name })
}

unsafe fn under_microsoft(chain: *const CERT_CHAIN_CONTEXT) -> bool {
    if chain.is_null() {
        return false;
    }
    [0, MICROSOFT_ROOT_CERT_CHAIN_POLICY_CHECK_APPLICATION_ROOT_FLAG].iter().any(|&flags| {
        let mut para: CERT_CHAIN_POLICY_PARA = std::mem::zeroed();
        para.cbSize = std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() as u32;
        para.dwFlags = flags;
        let mut status: CERT_CHAIN_POLICY_STATUS = std::mem::zeroed();
        status.cbSize = std::mem::size_of::<CERT_CHAIN_POLICY_STATUS>() as u32;
        CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_MICROSOFT_ROOT, chain, &para, &mut status) != 0 && status.dwError == 0
    })
}

unsafe fn cert_name(cert: *const CERT_CONTEXT, kind: u32, para: *const c_void) -> String {
    let mut buf = [0u16; 256];
    CertGetNameStringW(cert, kind, 0, para, buf.as_mut_ptr(), buf.len() as u32);
    from_wide(&buf)
}

unsafe fn usages(cert: *const CERT_CONTEXT) -> Vec<String> {
    let mut len = 0u32;
    if CertGetEnhancedKeyUsage(cert, CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG, null_mut(), &mut len) == 0 || len == 0 {
        return Vec::new();
    }
    // u64 words keep it aligned for the pointers inside.
    let mut buf = vec![0u64; (len as usize).max(std::mem::size_of::<CTL_USAGE>()).div_ceil(8)];
    let u = buf.as_mut_ptr() as *mut CTL_USAGE;
    if CertGetEnhancedKeyUsage(cert, CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG, u, &mut len) == 0 {
        return Vec::new();
    }
    let (n, list) = ((*u).cUsageIdentifier as usize, (*u).rgpszUsageIdentifier);
    (0..n).map(|i| std::ffi::CStr::from_ptr(*list.add(i) as *const _).to_string_lossy().into_owned()).collect()
}

/// The company in a file's version details. The file is mapped as data:
/// none of its code runs, and only the pages needed are read.
fn company(path: &str) -> String {
    /// Every exe's version details are resource number 1.
    const VERSION_ID: *const u16 = std::ptr::without_provenance(1);
    const RT_VERSION: *const u16 = std::ptr::without_provenance(16);
    let p = w(path);
    // SAFETY: the resource pointer is used only while the module is mapped,
    // and only for the size Windows gives.
    unsafe {
        let m = LoadLibraryExW(p.as_ptr(), null_mut(), LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE);
        if m.is_null() {
            return String::new();
        }
        let mut out = String::new();
        let r = FindResourceW(m, VERSION_ID, RT_VERSION);
        if !r.is_null() {
            let size = SizeofResource(m, r) as usize;
            let data = LoadResource(m, r);
            let at = if data.is_null() { null_mut() } else { LockResource(data) };
            if !at.is_null() && size > 0 {
                out = origin::version_company(std::slice::from_raw_parts(at as *const u8, size));
            }
        }
        FreeLibrary(m);
        out
    }
}

/// The DLLs of the services running in each svchost.exe. Needs no admin rights.
fn service_files() -> HashMap<u32, Vec<String>> {
    let mut out: HashMap<u32, Option<Vec<String>>> = HashMap::new();
    // SAFETY: documented two-step read into an aligned buffer; the names it
    // points to are inside that buffer.
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
        if scm.is_null() {
            return HashMap::new();
        }
        let mut buf: Vec<u64> = vec![0; 16 * 1024];
        for _ in 0..4 {
            let (mut need, mut count, mut resume) = (0u32, 0u32, 0u32);
            let bytes = (buf.len() * 8) as u32;
            let ok = EnumServicesStatusExW(
                scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_ACTIVE, buf.as_mut_ptr() as *mut u8, bytes, &mut need, &mut count, &mut resume, null(),
            );
            if ok == 0 {
                if need == 0 {
                    break;
                }
                buf = vec![0; (bytes + need) as usize / 8 + 1024];
                continue;
            }
            let list = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
            for e in list {
                let pid = e.ServiceStatusProcess.dwProcessId;
                if pid == 0 || e.lpServiceName.is_null() {
                    continue;
                }
                let mut n = 0;
                while n < 256 && *e.lpServiceName.add(n) != 0 {
                    n += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(e.lpServiceName, n));
                let entry = out.entry(pid).or_insert_with(|| Some(Vec::new()));
                match (service_dll(&name), entry) {
                    (Some(d), Some(v)) => v.push(d),
                    // One service without a known file: no telling whose it is.
                    (None, entry) => *entry = None,
                    _ => {}
                }
            }
            break;
        }
        CloseServiceHandle(scm);
    }
    out.into_iter().filter_map(|(pid, v)| v.map(|v| (pid, v))).collect()
}

fn service_dll(name: &str) -> Option<String> {
    // A user's own copy of a service ("CDPUserSvc_5a2b1") is set up under the plain name.
    let plain = name.rsplit_once('_').filter(|(_, id)| id.len() >= 4 && id.chars().all(|c| c.is_ascii_hexdigit())).map(|(n, _)| n);
    [Some(name), plain].into_iter().flatten().find_map(|n| {
        let key = format!("SYSTEM\\CurrentControlSet\\Services\\{n}");
        machine_text(&format!("{key}\\Parameters"), "ServiceDll").or_else(|| machine_text(&key, "ServiceDll"))
    })
}

/// A text value under HKEY_LOCAL_MACHINE, with %SystemRoot% and the like filled in.
fn machine_text(key: &str, value: &str) -> Option<String> {
    let (k, v) = (w(key), w(value));
    let mut buf = [0u16; 1024];
    let mut len = std::mem::size_of_val(&buf) as u32;
    // SAFETY: the buffer and its size in bytes match.
    let r = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, null_mut(), buf.as_mut_ptr() as *mut c_void, &mut len)
    };
    Some(from_wide(&buf)).filter(|s| r == 0 && !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a real Windows: its own files prove themselves, ours can't.
    #[test]
    fn real_signatures() {
        let c = Checker::new();
        assert!(c.works, "kernel32.dll is signed as part of Windows");
        let root = std::env::var("SystemRoot").unwrap();
        for f in ["explorer.exe", "System32\\svchost.exe", "System32\\cmd.exe"] {
            assert_eq!(c.signer(&format!("{root}\\{f}")), Signer::Windows, "{f}");
        }
        let me = std::env::current_exe().unwrap();
        assert_eq!(c.signer(&me.to_string_lossy()), Signer::Unsigned);
        assert_eq!(c.signer("C:\\no\\such\\file.exe"), Signer::Unknown);
        assert_eq!(company(&format!("{root}\\explorer.exe")), "Microsoft Corporation");
        assert_eq!(company("C:\\no\\such\\file.exe"), "");
        // One changed byte in a copy, and it's no longer Windows'.
        let copy = std::env::temp_dir().join(format!("mecres-sign-test-{}.exe", std::process::id()));
        let mut bytes = std::fs::read(format!("{root}\\System32\\cmd.exe")).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 1;
        std::fs::write(&copy, bytes).unwrap();
        let s = c.signer(&copy.to_string_lossy());
        let _ = std::fs::remove_file(&copy);
        assert_eq!(s, Signer::Unsigned);
    }

    #[test]
    fn service_hosts_have_files() {
        let s = service_files();
        assert!(s.len() > 5, "{}", s.len());
        assert!(s.values().flatten().any(|d| d.to_lowercase().contains("\\system32\\")), "names are filled in");
    }

    #[test]
    fn a_file_that_hangs_is_unknown_and_not_asked_for_again() {
        let mut s = Shared { running: true, doing: Some("x:\\a.exe".into()), ..Default::default() };
        s.waiting.insert("x:\\a.exe".into());
        s.queue.push_back(Job::Services);
        give_up(&mut s);
        assert!(!s.running && s.doing.is_none() && s.waiting.is_empty());
        assert_eq!(s.files["x:\\a.exe"].facts.signer, Some(Signer::Unknown));
        assert_eq!(s.queue.len(), 1, "the rest is still to do");
        // The list of services hung.
        let mut s = Shared { running: true, services_waiting: true, ..Default::default() };
        give_up(&mut s);
        assert!(!s.services_waiting && s.services_at > 0);
    }

    #[test]
    fn a_replaced_thread_changes_nothing() {
        let (shared, pulse) = (Mutex::new(Shared { running: true, ..Default::default() }), Pulse::default());
        lock(&shared).queue.push_back(Job::Services);
        pulse.retire();
        work(&shared, &pulse);
        let s = lock(&shared);
        assert!(s.running && s.queue.len() == 1 && s.services_at == 0);
    }
}
