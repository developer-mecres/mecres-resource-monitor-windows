//! Auto update from GitHub Releases: which release to install, where its exe
//! may come from, the SHA-256 it must have, and when to check next.
//!
//! Pure logic only. The Windows layer does the HTTPS calls, the hashing and
//! the file swap, and asks this module every question that has a rule.

use crate::version::{choose_update, Release, Version};
use crate::i18n::{tr, trf};

/// The GitHub repository releases come from. Nothing else is trusted.
pub const REPO: &str = "developer-mecres/mecres-resource-monitor-windows";
/// The release asset that is the app itself.
pub const EXE_ASSET: &str = "Mecres.Resource.Monitor.exe";
/// The release asset with "<sha256>  <file name>" lines.
pub const SUMS_ASSET: &str = "SHA256SUMS.txt";
/// A larger download is refused (the exe is under 1 MB today).
pub const MAX_EXE_BYTES: u64 = 32 * 1024 * 1024;
/// A larger checksum file is refused.
pub const MAX_SUMS_BYTES: u64 = 64 * 1024;
/// A larger release list is refused.
pub const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;

/// First automatic check after the app starts, so start-up stays quick.
pub const FIRST_CHECK_SECS: u64 = 2 * 60;
/// Then once a day.
pub const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;
/// After a failed check: 1 h, 2 h, 4 h ... up to a day.
pub const RETRY_FIRST_SECS: u64 = 60 * 60;
/// After waking from sleep, or when the network comes back, an overdue
/// check waits this long, so Wi-Fi has time to reconnect first.
pub const RESUME_DELAY_SECS: u64 = 60;
/// A "Check now" that fails keeps the next automatic check at least this far
/// away, so the two don't run back to back.
pub const MANUAL_FAIL_GAP_SECS: u64 = 10 * 60;
/// Longest a whole request may take, on top of WinHTTP's per-step
/// timeouts, so a connection that trickles a byte a minute can't keep the
/// worker (and the "Checking..." state) busy for hours.
pub const LIST_DEADLINE_SECS: u64 = 90;
pub const DOWNLOAD_DEADLINE_SECS: u64 = 15 * 60;

/// The GitHub API address for the release list.
pub fn releases_api_url() -> String {
    format!("https://api.github.com/repos/{REPO}/releases?per_page=30")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// GitHub's own "sha256:<hex>" for the asset, when it gives one.
    pub digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub prerelease: bool,
    pub draft: bool,
    pub assets: Vec<Asset>,
}

/// What the app needs to download and check one update.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub version: Version,
    pub tag: String,
    pub prerelease: bool,
    pub exe_url: String,
    pub exe_size: u64,
    /// SHA-256 that GitHub reports for the exe, if any.
    pub digest: Option<[u8; 32]>,
    /// Address of SHA256SUMS.txt in the same release, if present.
    pub sums_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlanError {
    /// The release list couldn't be read.
    BadList,
    /// The newest release has no exe, or its address isn't this repo's.
    NoExe(String),
    /// The exe is bigger than MAX_EXE_BYTES or has no size.
    BadSize(String),
    /// The release has no checksum at all (neither GitHub's nor SHA256SUMS.txt).
    NoChecksum(String),
}

/// Parses the JSON from GET /repos/{owner}/{repo}/releases.
pub fn parse_releases(json: &str) -> Result<Vec<ReleaseInfo>, PlanError> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|_| PlanError::BadList)?;
    let list = v.as_array().ok_or(PlanError::BadList)?;
    let mut out = Vec::new();
    for r in list {
        let Some(tag) = r.get("tag_name").and_then(|t| t.as_str()) else { continue };
        let assets = r
            .get("assets")
            .and_then(|a| a.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        Some(Asset {
                            name: x.get("name")?.as_str()?.to_string(),
                            url: x.get("browser_download_url")?.as_str()?.to_string(),
                            size: x.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                            digest: x.get("digest").and_then(|d| d.as_str()).map(str::to_string),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(ReleaseInfo {
            tag: tag.to_string(),
            prerelease: r.get("prerelease").and_then(|p| p.as_bool()).unwrap_or(false),
            draft: r.get("draft").and_then(|p| p.as_bool()).unwrap_or(false),
            assets,
        });
    }
    Ok(out)
}

/// The update to install, Ok(None) when up to date. Beta users also get
/// pre-releases. Turning beta off never goes back to an older version.
pub fn plan(current: Version, releases: &[ReleaseInfo], beta: bool) -> Result<Option<Plan>, PlanError> {
    let light: Vec<Release> =
        releases.iter().map(|r| Release { tag: r.tag.clone(), prerelease: r.prerelease, draft: r.draft }).collect();
    let Some(pick) = choose_update(current, &light, beta) else { return Ok(None) };
    let Some(r) = releases.iter().find(|r| r.tag == pick.tag && r.draft == pick.draft && r.prerelease == pick.prerelease) else {
        return Ok(None);
    };
    let version = Version::parse(&r.tag).ok_or(PlanError::BadList)?;
    let exe = r
        .assets
        .iter()
        // The first release had the name in small letters.
        .find(|a| a.name.eq_ignore_ascii_case(EXE_ASSET) && is_release_download(&a.url, &r.tag, &a.name))
        .ok_or_else(|| PlanError::NoExe(r.tag.clone()))?;
    if exe.size == 0 || exe.size > MAX_EXE_BYTES {
        return Err(PlanError::BadSize(r.tag.clone()));
    }
    let digest = exe.digest.as_deref().and_then(parse_digest);
    let sums_url = r
        .assets
        .iter()
        .find(|a| a.name == SUMS_ASSET && is_release_download(&a.url, &r.tag, SUMS_ASSET) && a.size <= MAX_SUMS_BYTES)
        .map(|a| a.url.clone());
    if digest.is_none() && sums_url.is_none() {
        return Err(PlanError::NoChecksum(r.tag.clone()));
    }
    Ok(Some(Plan {
        version,
        tag: r.tag.clone(),
        prerelease: r.prerelease,
        exe_url: exe.url.clone(),
        exe_size: exe.size,
        digest,
        sums_url,
    }))
}

/// True only for this repo's own release download address for that tag and
/// file: https://github.com/<REPO>/releases/download/<tag>/<file>.
/// GitHub then redirects to its download host over HTTPS.
pub fn is_release_download(url: &str, tag: &str, file: &str) -> bool {
    if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) || tag.contains("..") {
        return false;
    }
    url == format!("https://github.com/{REPO}/releases/download/{tag}/{file}")
}

/// "sha256:<64 hex>" as GitHub writes it.
pub fn parse_digest(s: &str) -> Option<[u8; 32]> {
    parse_hex32(s.strip_prefix("sha256:")?)
}

pub fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    // from_str_radix alone would also take a "+" sign.
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

pub fn to_hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// The hash for `file` in a SHA256SUMS.txt ("<hex>  name" or "<hex> *name").
/// None if the file isn't listed or is listed twice with different hashes.
pub fn parse_sums(text: &str, file: &str) -> Option<[u8; 32]> {
    let mut found: Option<[u8; 32]> = None;
    for line in text.lines() {
        let line = line.trim();
        let Some((hex, rest)) = line.split_once(char::is_whitespace) else { continue };
        let name = rest.trim_start().trim_start_matches('*');
        if !name.eq_ignore_ascii_case(file) {
            continue;
        }
        let h = parse_hex32(hex)?;
        match found {
            Some(prev) if prev != h => return None,
            _ => found = Some(h),
        }
    }
    found
}

/// The hash the download must have. When both GitHub's digest and the sums
/// file give one, they must agree, or nothing is installed.
pub fn expected_hash(digest: Option<[u8; 32]>, sums: Option<[u8; 32]>) -> Option<[u8; 32]> {
    match (digest, sums) {
        (Some(a), Some(b)) => (a == b).then_some(a),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }
}

/// Checks a downloaded exe before it can replace the running one.
pub fn verify_download(bytes_len: u64, expected_len: u64, actual: &[u8; 32], expected: &[u8; 32], starts_with_mz: bool) -> Result<(), &'static str> {
    if bytes_len != expected_len {
        return Err(tr("The download is the wrong size."));
    }
    if actual != expected {
        return Err(tr("The download doesn't match its checksum."));
    }
    if !starts_with_mz {
        return Err(tr("The download isn't a Windows program."));
    }
    Ok(())
}

/// Why a downloaded file is not installed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Refusal {
    /// Nothing arrived.
    Empty,
    /// More than MAX_EXE_BYTES.
    TooBig,
    /// Fewer (cut off) or more bytes than the release says.
    WrongSize,
    /// The release has no checksum, or its two checksums disagree.
    NoAgreedChecksum,
    /// The bytes don't have the checksum.
    HashMismatch,
    /// A web page (a captive portal or a block page), or anything else that
    /// isn't a Windows program.
    NotAProgram,
}

impl Refusal {
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Empty => tr("The download was empty. The app will try again later."),
            Refusal::TooBig => tr("The download is bigger than expected, so it was stopped."),
            Refusal::WrongSize => tr("The download is the wrong size (it may have been cut off). The app will try again later."),
            Refusal::NoAgreedChecksum => tr("The release's checksums don't agree, so it isn't installed."),
            Refusal::HashMismatch => tr("The download doesn't match its checksum."),
            Refusal::NotAProgram => tr("The download isn't a Windows program."),
        }
    }
}

/// The one decision on whether downloaded bytes may replace the running
/// app. `actual` is the SHA-256 of `body`. Returns the hash it must have on
/// disk too. Checked in this order, so a cut-off download is always refused
/// before anything else looks at it.
pub fn install_check(body: &[u8], expected_size: u64, digest: Option<[u8; 32]>, sums: Option<[u8; 32]>, actual: &[u8; 32]) -> Result<[u8; 32], Refusal> {
    let len = body.len() as u64;
    if len == 0 {
        return Err(Refusal::Empty);
    }
    if len > MAX_EXE_BYTES {
        return Err(Refusal::TooBig);
    }
    if expected_size == 0 || len != expected_size {
        return Err(Refusal::WrongSize);
    }
    let expected = expected_hash(digest, sums).ok_or(Refusal::NoAgreedChecksum)?;
    if *actual != expected {
        return Err(Refusal::HashMismatch);
    }
    if !body.starts_with(b"MZ") {
        return Err(Refusal::NotAProgram);
    }
    Ok(expected)
}

/// True when every byte the server announced arrived. With no
/// Content-Length (chunked) only the caller's own checks can tell.
pub fn body_complete(content_length: Option<u64>, received: u64) -> bool {
    content_length.is_none_or(|n| n == received)
}

/// A body that is a web page rather than JSON or a program: what a captive
/// portal (hotel or airport Wi-Fi sign-in) or a company filter sends.
pub fn looks_like_html(body: &[u8]) -> bool {
    let start: Vec<u8> = body.iter().copied().skip_while(|b| b.is_ascii_whitespace() || *b == 0xEF || *b == 0xBB || *b == 0xBF).take(15).collect();
    let lower = start.to_ascii_lowercase();
    lower.starts_with(b"<!doctype") || lower.starts_with(b"<html") || lower.starts_with(b"<head") || lower.starts_with(b"<body") || lower.starts_with(b"<?xml")
}

/// What to say about a release list that couldn't be used.
pub fn list_body_error(body: &[u8]) -> String {
    if looks_like_html(body) {
        tr("The network answered with a web page instead of GitHub. If this Wi-Fi needs you to sign in, open a browser first.").into()
    } else {
        plan_error_text(&PlanError::BadList)
    }
}

/// Where a request may end up after redirects. The release list comes only
/// from api.github.com; an asset starts at github.com and GitHub sends it
/// from its own download hosts. Anything else (a captive portal, a filter's
/// block page) is a failed check, even over HTTPS.
pub fn allowed_final_host(api: bool, host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if api {
        return host == "api.github.com";
    }
    // GitHub has moved release downloads between its githubusercontent.com
    // hosts before (objects., release-assets.); any of them is accepted so
    // updates don't stop when it moves again. The SHA-256 check is what
    // guards the file itself.
    host == "github.com" || (host.ends_with(".githubusercontent.com") && host.len() > ".githubusercontent.com".len())
}

/// The host of an "https://host[:port]/..." address, or None.
pub fn https_host(url: &str) -> Option<&str> {
    let rest = url.get(..8).filter(|p| p.eq_ignore_ascii_case("https://")).map(|_| &url[8..])?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let hostport = &rest[..end];
    if hostport.contains('@') {
        return None;
    }
    let host = hostport.split(':').next()?;
    (!host.is_empty()).then_some(host)
}

/// The words for a WinHTTP error code (GetLastError after a failed call),
/// for Settings > Updates. Every failure is just a failed check: the app
/// carries on and tries again later.
pub fn net_error_text(code: u32) -> String {
    let s = match code {
        12007 => tr("Couldn't find GitHub. The computer may be offline."),
        12002 => tr("GitHub didn't answer in time. The app will try again later."),
        12029 => tr("Couldn't connect to GitHub. Check the internet connection."),
        12030 | 12031 | 12152 => tr("The connection to GitHub was lost. The app will try again later."),
        12175 | 12045 | 12037 | 12038 | 12044 | 12057 | 12169 | 12179 => {
            tr("A secure connection to GitHub couldn't be made. A network filter or proxy may be in the way.")
        }
        12166 | 12167 | 12178 | 12180 => tr("The proxy settings couldn't be used to reach GitHub."),
        _ => tr("Couldn't reach GitHub. Check the internet connection."),
    };
    s.into()
}

/// When to check for updates next, as seconds since the epoch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Schedule {
    next: u64,
    failures: u32,
    /// The network came back once in this run of failures (see network_back).
    nudged: bool,
}

impl Schedule {
    pub fn new(started: u64) -> Schedule {
        Schedule { next: started.saturating_add(FIRST_CHECK_SECS), failures: 0, nudged: false }
    }
    pub fn failures(&self) -> u32 {
        self.failures
    }
    pub fn due(&self, now: u64) -> bool {
        now >= self.next
    }
    pub fn next_at(&self) -> u64 {
        self.next
    }
    /// A check finished (whether or not there was an update).
    pub fn succeeded(&mut self, now: u64) {
        self.failures = 0;
        self.nudged = false;
        self.next = now.saturating_add(CHECK_EVERY_SECS);
    }
    /// An automatic check failed (no network, GitHub down, repo private).
    pub fn failed(&mut self, now: u64) {
        let wait = RETRY_FIRST_SECS.saturating_mul(1u64 << self.failures.min(5)).min(CHECK_EVERY_SECS);
        self.failures = self.failures.saturating_add(1);
        self.next = now.saturating_add(wait);
    }
    /// A check the user started failed. It doesn't count towards the
    /// backoff (pressing "Check now" five times offline mustn't push the
    /// next automatic check out to a day), but the automatic check doesn't
    /// follow straight after it either.
    pub fn manual_failed(&mut self, now: u64) {
        self.next = self.next.max(now.saturating_add(MANUAL_FAIL_GAP_SECS));
    }
    /// The computer woke from sleep. An overdue check runs a minute later,
    /// once, instead of at once while Wi-Fi is still reconnecting (which
    /// would fail and wait an hour or more).
    pub fn resumed(&mut self, now: u64) {
        let soon = now.saturating_add(RESUME_DELAY_SECS);
        if self.next < soon {
            self.next = soon;
        }
    }
    /// The network came back after being down. If checks have been failing,
    /// try again in a minute instead of waiting out the backoff. Only once
    /// per run of failures, so a network that keeps dropping can't make the
    /// app ask GitHub every few minutes.
    pub fn network_back(&mut self, now: u64) {
        if self.failures > 0 && !self.nudged {
            self.nudged = true;
            self.next = self.next.min(now.saturating_add(RESUME_DELAY_SECS));
        }
    }
    /// The user just changed the beta switch: check within half a minute.
    pub fn check_soon(&mut self, now: u64) {
        self.next = self.next.min(now.saturating_add(30));
    }
    /// The computer slept or its clock went back: check soon, not in a day.
    pub fn clock_moved(&mut self, now: u64) {
        if self.next > now.saturating_add(CHECK_EVERY_SECS) {
            self.next = now.saturating_add(FIRST_CHECK_SECS);
        }
    }
}

/// What to do once an update is found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// Download, check and install it now, then restart.
    Install,
    /// Tell the user a new version is ready, and install when they say so.
    Offer,
}

/// "Install updates automatically" decides for automatic checks; a check
/// the user started always asks first (unless it's on, then it installs).
pub fn action(auto_install: bool) -> Action {
    if auto_install {
        Action::Install
    } else {
        Action::Offer
    }
}

/// Command-line flag the new copy gets, with the old copy's process id, so it
/// waits for the old one to quit before it starts.
pub const AFTER_UPDATE_FLAG: &str = "--after-update";

/// Given to the copy started by "Restart as administrator", with the old
/// copy's pid, so the new one waits for the old one to quit.
pub const AFTER_RESTART_FLAG: &str = "--after-restart";

/// Reads "--after-update <pid>" from the arguments.
pub fn after_update_pid(args: &[String]) -> Option<u32> {
    pid_after(args, AFTER_UPDATE_FLAG)
}

/// Reads "<flag> <pid>" from the arguments. Pid 0 is never a real process.
pub fn pid_after(args: &[String], flag: &str) -> Option<u32> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1)?.parse().ok().filter(|p| *p != 0)
}

/// The words for an error, shown in Settings > Updates.
pub fn plan_error_text(e: &PlanError) -> String {
    match e {
        PlanError::BadList => tr("Couldn't read the list of releases.").into(),
        PlanError::NoExe(t) => trf("Release {0} has no Windows app to download.", &[t]),
        PlanError::BadSize(t) => trf("Release {0} has a download of the wrong size.", &[t]),
        PlanError::NoChecksum(t) => trf("Release {0} has no checksum, so it isn't installed.", &[t]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    fn url(tag: &str, f: &str) -> String {
        format!("https://github.com/{REPO}/releases/download/{tag}/{f}")
    }

    fn release_json(tag: &str, pre: bool, draft: bool, with_digest: bool, with_sums: bool) -> String {
        let mut assets = vec![format!(
            r#"{{"name":"{EXE_ASSET}","browser_download_url":"{}","size":561152{}}}"#,
            url(tag, EXE_ASSET),
            if with_digest { format!(r#","digest":"sha256:{HEX}""#) } else { String::new() }
        )];
        if with_sums {
            assets.push(format!(r#"{{"name":"{SUMS_ASSET}","browser_download_url":"{}","size":100}}"#, url(tag, SUMS_ASSET)));
        }
        format!(r#"{{"tag_name":"{tag}","prerelease":{pre},"draft":{draft},"assets":[{}]}}"#, assets.join(","))
    }

    fn list(items: &[String]) -> Vec<ReleaseInfo> {
        parse_releases(&format!("[{}]", items.join(","))).unwrap()
    }

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn parses_github_list() {
        let rs = list(&[release_json("v2026.12.21", false, false, true, true)]);
        assert_eq!(rs.len(), 1);
        assert_eq!(rs[0].assets.len(), 2);
        assert_eq!(rs[0].assets[0].size, 561152);
        assert_eq!(rs[0].assets[0].digest.as_deref(), Some(&*format!("sha256:{HEX}")));
    }

    #[test]
    fn bad_json_is_an_error_not_a_panic() {
        assert_eq!(parse_releases("not json"), Err(PlanError::BadList));
        assert_eq!(parse_releases(r#"{"message":"Not Found"}"#), Err(PlanError::BadList));
        assert_eq!(parse_releases("[]"), Ok(vec![]));
        // Entries with missing fields are skipped, not fatal.
        assert_eq!(parse_releases(r#"[{"name":"x"},{"tag_name":"v2026.12.21"}]"#).unwrap().len(), 1);
    }

    #[test]
    fn plans_newest_stable() {
        let rs = list(&[release_json("v2026.12.22", true, false, true, true), release_json("v2026.12.21", false, false, true, true)]);
        let p = plan(v("2026.12.20"), &rs, false).unwrap().unwrap();
        assert_eq!(p.tag, "v2026.12.21");
        assert!(!p.prerelease);
        assert_eq!(p.exe_url, url("v2026.12.21", EXE_ASSET));
        assert_eq!(p.sums_url.as_deref(), Some(&*url("v2026.12.21", SUMS_ASSET)));
        assert_eq!(p.digest.map(|d| to_hex(&d)), Some(HEX.to_string()));
    }

    #[test]
    fn beta_gets_prerelease() {
        let rs = list(&[release_json("v2026.12.22", true, false, true, true), release_json("v2026.12.21", false, false, true, true)]);
        assert_eq!(plan(v("2026.12.20"), &rs, true).unwrap().unwrap().tag, "v2026.12.22");
    }

    #[test]
    fn up_to_date_and_drafts() {
        let rs = list(&[release_json("v2026.12.21", false, true, true, true), release_json("v2026.12.20", false, false, true, true)]);
        assert_eq!(plan(v("2026.12.20"), &rs, true), Ok(None));
    }

    #[test]
    fn leaving_beta_never_downgrades() {
        let rs = list(&[release_json("v2026.12.21", false, false, true, true)]);
        assert_eq!(plan(v("2026.12.22"), &rs, false), Ok(None));
    }

    #[test]
    fn same_day_build_counter() {
        let rs = list(&[release_json("v2026.12.21.2", false, false, true, false)]);
        assert_eq!(plan(v("2026.12.21.1"), &rs, false).unwrap().unwrap().version, v("2026.12.21.2"));
    }

    #[test]
    fn refuses_exe_from_elsewhere() {
        let j = release_json("v2026.12.21", false, false, true, true)
            .replace(&format!("{REPO}/releases/download/v2026.12.21/{EXE_ASSET}"), &format!("evil/x/releases/download/v2026.12.21/{EXE_ASSET}"));
        assert_eq!(plan(v("2026.12.20"), &list(&[j]), false), Err(PlanError::NoExe("v2026.12.21".into())));
        let http = release_json("v2026.12.21", false, false, true, true).replace("https://github.com", "http://github.com");
        assert!(plan(v("2026.12.20"), &list(&[http]), false).is_err());
    }

    #[test]
    fn download_address_rules() {
        assert!(is_release_download(&url("v2026.12.21", EXE_ASSET), "v2026.12.21", EXE_ASSET));
        assert!(!is_release_download(&url("v2026.12.21", EXE_ASSET), "v2026.12.22", EXE_ASSET));
        assert!(!is_release_download(&format!("{}?x=1", url("v1", EXE_ASSET)), "v1", EXE_ASSET));
        assert!(!is_release_download(&url("../v1", EXE_ASSET), "../v1", EXE_ASSET));
        assert!(!is_release_download(&url("a/b", EXE_ASSET), "a/b", EXE_ASSET));
        assert!(!is_release_download(&url("", EXE_ASSET), "", EXE_ASSET));
        assert!(!is_release_download(&format!("https://github.com.evil.com/{REPO}/releases/download/v1/{EXE_ASSET}"), "v1", EXE_ASSET));
    }

    #[test]
    fn refuses_huge_or_empty_exe() {
        let big = release_json("v2026.12.21", false, false, true, true).replace("561152", "99999999999");
        assert_eq!(plan(v("2026.12.20"), &list(&[big]), false), Err(PlanError::BadSize("v2026.12.21".into())));
        let zero = release_json("v2026.12.21", false, false, true, true).replace("561152", "0");
        assert!(matches!(plan(v("2026.12.20"), &list(&[zero]), false), Err(PlanError::BadSize(_))));
    }

    #[test]
    fn needs_some_checksum() {
        let none = release_json("v2026.12.21", false, false, false, false);
        assert_eq!(plan(v("2026.12.20"), &list(&[none]), false), Err(PlanError::NoChecksum("v2026.12.21".into())));
        let sums_only = release_json("v2026.12.21", false, false, false, true);
        let p = plan(v("2026.12.20"), &list(&[sums_only]), false).unwrap().unwrap();
        assert!(p.digest.is_none() && p.sums_url.is_some());
    }

    #[test]
    fn hex_and_digest() {
        assert_eq!(parse_digest(&format!("sha256:{HEX}")).map(|h| to_hex(&h)), Some(HEX.into()));
        assert_eq!(parse_digest(HEX), None);
        assert_eq!(parse_digest("sha256:zz"), None);
        assert_eq!(parse_hex32(&HEX.to_uppercase()).map(|h| to_hex(&h)), Some(HEX.into()));
        assert_eq!(parse_hex32(&format!("{HEX}0")), None);
        assert_eq!(parse_hex32(&"é".repeat(32)), None);
    }

    #[test]
    fn sums_file() {
        let t = format!("{HEX}  {EXE_ASSET}\r\n{}  other.txt\n", "0".repeat(64));
        assert_eq!(parse_sums(&t, EXE_ASSET).map(|h| to_hex(&h)), Some(HEX.into()));
        assert_eq!(parse_sums(&format!("{HEX} *{EXE_ASSET}"), EXE_ASSET).map(|h| to_hex(&h)), Some(HEX.into()));
        // As the first release spelled it, and both spellings in one file.
        let small = EXE_ASSET.to_lowercase();
        assert_eq!(parse_sums(&format!("{HEX}  {small}"), EXE_ASSET).map(|h| to_hex(&h)), Some(HEX.into()));
        assert!(parse_sums(&format!("{HEX}  {EXE_ASSET}\n{HEX}  {small}\n"), EXE_ASSET).is_some());
        assert_eq!(parse_sums(&format!("{HEX}  {EXE_ASSET}\n{}  {small}\n", "0".repeat(64)), EXE_ASSET), None);
        assert_eq!(parse_sums("", EXE_ASSET), None);
        assert_eq!(parse_sums(&format!("{HEX}  {EXE_ASSET}.bak"), EXE_ASSET), None);
        let twice = format!("{HEX}  {EXE_ASSET}\n{}  {EXE_ASSET}\n", "0".repeat(64));
        assert_eq!(parse_sums(&twice, EXE_ASSET), None);
        assert_eq!(parse_sums(&format!("nothex  {EXE_ASSET}"), EXE_ASSET), None);
    }

    #[test]
    fn hashes_must_agree() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_eq!(expected_hash(Some(a), Some(a)), Some(a));
        assert_eq!(expected_hash(Some(a), Some(b)), None);
        assert_eq!(expected_hash(None, Some(b)), Some(b));
        assert_eq!(expected_hash(Some(a), None), Some(a));
        assert_eq!(expected_hash(None, None), None);
    }

    #[test]
    fn verify_checks_size_hash_and_type() {
        let h = [7u8; 32];
        assert!(verify_download(10, 10, &h, &h, true).is_ok());
        assert!(verify_download(9, 10, &h, &h, true).is_err());
        assert!(verify_download(10, 10, &[8u8; 32], &h, true).is_err());
        assert!(verify_download(10, 10, &h, &h, false).is_err());
    }

    #[test]
    fn schedule() {
        let mut s = Schedule::new(1000);
        assert!(!s.due(1000));
        assert!(s.due(1000 + FIRST_CHECK_SECS));
        s.failed(2000);
        assert_eq!(s.next_at(), 2000 + RETRY_FIRST_SECS);
        s.failed(2000);
        assert_eq!(s.next_at(), 2000 + 2 * RETRY_FIRST_SECS);
        for _ in 0..40 {
            s.failed(2000);
        }
        assert_eq!(s.next_at(), 2000 + CHECK_EVERY_SECS);
        s.succeeded(5000);
        assert_eq!(s.next_at(), 5000 + CHECK_EVERY_SECS);
        s.failed(5000);
        assert_eq!(s.next_at(), 5000 + RETRY_FIRST_SECS);
        // Clock went back two days: check soon.
        let mut c = Schedule::new(1_000_000);
        c.succeeded(1_000_000);
        c.clock_moved(1_000_000 - 2 * CHECK_EVERY_SECS);
        assert_eq!(c.next_at(), 1_000_000 - 2 * CHECK_EVERY_SECS + FIRST_CHECK_SECS);
        assert!(!Schedule::new(u64::MAX).due(0));
        let mut b = Schedule::new(0);
        b.succeeded(100);
        b.check_soon(200);
        assert_eq!(b.next_at(), 230);
        b.check_soon(500); // Never later than already planned.
        assert_eq!(b.next_at(), 230);
    }

    #[test]
    fn backoff_schedule_is_1_2_4_8_16_then_a_day() {
        let mut s = Schedule::new(0);
        let mut waits = Vec::new();
        for _ in 0..8 {
            s.failed(10_000);
            waits.push((s.next_at() - 10_000) / 3600);
        }
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 24, 24, 24]);
        assert_eq!(s.failures(), 8);
        // Thousands of failures never overflow.
        for _ in 0..10_000 {
            s.failed(u64::MAX - 5);
        }
        assert_eq!(s.next_at(), u64::MAX);
    }

    #[test]
    fn manual_check_offline_does_not_grow_backoff() {
        let mut s = Schedule::new(0);
        s.failed(10_000); // Automatic: 1 h.
        assert_eq!(s.next_at(), 10_000 + 3600);
        for i in 0..5 {
            s.manual_failed(10_100 + i);
        }
        assert_eq!(s.failures(), 1);
        assert_eq!(s.next_at(), 10_000 + 3600); // Unchanged: already later than 10 min.
        // When the automatic check was due anyway, it waits 10 minutes.
        let mut d = Schedule::new(0);
        d.manual_failed(500);
        assert_eq!(d.next_at(), 500 + MANUAL_FAIL_GAP_SECS);
        assert_eq!(d.failures(), 0);
        // The next automatic failure still starts at 1 h.
        d.failed(2000);
        assert_eq!(d.next_at(), 2000 + RETRY_FIRST_SECS);
    }

    #[test]
    fn resume_from_sleep_checks_once_a_minute_later() {
        let mut s = Schedule::new(0);
        s.succeeded(0); // Next check in a day.
        // Slept three days: overdue, runs a minute after waking, not at once.
        let wake = 3 * CHECK_EVERY_SECS;
        assert!(s.due(wake));
        s.resumed(wake);
        assert!(!s.due(wake));
        assert!(s.due(wake + RESUME_DELAY_SECS));
        // Woken twice quickly: still one check, never pulled earlier.
        s.resumed(wake + 30);
        assert_eq!(s.next_at(), wake + 30 + RESUME_DELAY_SECS);
        // Not overdue: a short sleep leaves the plan alone.
        let mut t = Schedule::new(0);
        t.succeeded(0);
        t.resumed(3600);
        assert_eq!(t.next_at(), CHECK_EVERY_SECS);
    }

    #[test]
    fn network_back_shortens_backoff_once() {
        let mut s = Schedule::new(0);
        // Up to date and no failures: the network coming back changes nothing.
        s.succeeded(0);
        s.network_back(100);
        assert_eq!(s.next_at(), CHECK_EVERY_SECS);
        // Offline for a while: 1 h, 2 h, 4 h waits.
        s.failed(1000);
        s.failed(5000);
        s.failed(20_000);
        assert_eq!(s.next_at(), 20_000 + 4 * 3600);
        s.network_back(21_000);
        assert_eq!(s.next_at(), 21_000 + RESUME_DELAY_SECS);
        // Still failing and the network flaps: no more nudges this run.
        s.failed(21_060);
        assert_eq!(s.next_at(), 21_060 + 8 * 3600);
        s.network_back(21_200);
        s.network_back(21_400);
        assert_eq!(s.next_at(), 21_060 + 8 * 3600);
        // A success re-arms it.
        s.succeeded(30_000);
        s.failed(30_100);
        s.network_back(30_200);
        assert_eq!(s.next_at(), 30_200 + RESUME_DELAY_SECS);
    }

    fn sha_of_test(b: &[u8]) -> [u8; 32] {
        // A stand-in "hash" for these tests: the first bytes, padded.
        let mut h = [0u8; 32];
        for (o, i) in h.iter_mut().zip(b.iter()) {
            *o = *i;
        }
        h[31] = b.len() as u8;
        h
    }

    #[test]
    fn install_check_refuses_every_bad_download() {
        let good: Vec<u8> = [b"MZ".as_slice(), &[0x90; 98]].concat();
        let h = sha_of_test(&good);
        let size = good.len() as u64;
        assert_eq!(install_check(&good, size, Some(h), None, &h), Ok(h));
        assert_eq!(install_check(&good, size, None, Some(h), &h), Ok(h));
        assert_eq!(install_check(&good, size, Some(h), Some(h), &h), Ok(h));
        // Cut off (truncated) halfway.
        let cut = &good[..50];
        assert_eq!(install_check(cut, size, Some(h), None, &sha_of_test(cut)), Err(Refusal::WrongSize));
        // Wrong size the other way (extra bytes).
        let long: Vec<u8> = [good.as_slice(), b"xx"].concat();
        assert_eq!(install_check(&long, size, Some(h), None, &sha_of_test(&long)), Err(Refusal::WrongSize));
        // Zero bytes.
        assert_eq!(install_check(&[], size, Some(h), None, &h), Err(Refusal::Empty));
        // Bigger than the cap, even if the release claims that size.
        let huge = vec![0u8; MAX_EXE_BYTES as usize + 1];
        assert_eq!(install_check(&huge, huge.len() as u64, Some(h), None, &h), Err(Refusal::TooBig));
        // Release with size 0.
        assert_eq!(install_check(&good, 0, Some(h), None, &h), Err(Refusal::WrongSize));
        // Hash mismatch.
        let mut other = h;
        other[0] ^= 1;
        assert_eq!(install_check(&good, size, Some(other), None, &h), Err(Refusal::HashMismatch));
        // GitHub's digest and SHA256SUMS.txt disagree: nothing installed,
        // even when the bytes match one of them.
        assert_eq!(install_check(&good, size, Some(h), Some(other), &h), Err(Refusal::NoAgreedChecksum));
        assert_eq!(install_check(&good, size, Some(other), Some(h), &h), Err(Refusal::NoAgreedChecksum));
        assert_eq!(install_check(&good, size, None, None, &h), Err(Refusal::NoAgreedChecksum));
        // A captive portal's page of exactly the right size with a matching
        // "hash" is still not a program.
        let mut page = b"<!DOCTYPE html><html><body>Sign in to Wi-Fi</body></html>".to_vec();
        page.resize(good.len(), b' ');
        let ph = sha_of_test(&page);
        assert_eq!(install_check(&page, size, Some(ph), None, &ph), Err(Refusal::NotAProgram));
        for r in [Refusal::Empty, Refusal::TooBig, Refusal::WrongSize, Refusal::NoAgreedChecksum, Refusal::HashMismatch, Refusal::NotAProgram] {
            assert!(!r.text().is_empty());
        }
    }

    #[test]
    fn body_completeness() {
        assert!(body_complete(Some(100), 100));
        assert!(!body_complete(Some(100), 99));
        assert!(!body_complete(Some(100), 101));
        assert!(!body_complete(Some(561_152), 0));
        assert!(body_complete(None, 7));
    }

    #[test]
    fn captive_portal_pages() {
        assert!(looks_like_html(b"<!DOCTYPE html><html>"));
        assert!(looks_like_html(b"\r\n  <HTML><head>"));
        assert!(looks_like_html(b"\xEF\xBB\xBF<html>"));
        assert!(looks_like_html(b"<?xml version=\"1.0\"?><html"));
        assert!(!looks_like_html(b"[{\"tag_name\":\"2026.12.21\"}]"));
        assert!(!looks_like_html(b"MZ\x90\x00"));
        assert!(!looks_like_html(b""));
        assert!(list_body_error(b"<html><body>Log in</body></html>").contains("web page"));
        assert_eq!(list_body_error(b"[{"), plan_error_text(&PlanError::BadList));
        // And the list itself refuses it without a panic.
        assert_eq!(parse_releases("<html><body>Log in</body></html>"), Err(PlanError::BadList));
        // A truncated list is an error too.
        let full = format!("[{}]", release_json("2026.12.21", false, false, true, false));
        assert_eq!(parse_releases(&full[..full.len() / 2]), Err(PlanError::BadList));
        assert_eq!(parse_releases(""), Err(PlanError::BadList));
        assert_eq!(parse_releases("{\"message\":\"Not Found\"}"), Err(PlanError::BadList));
    }

    #[test]
    fn final_hosts() {
        assert!(allowed_final_host(true, "api.github.com"));
        assert!(allowed_final_host(true, "API.GitHub.com"));
        assert!(!allowed_final_host(true, "github.com"));
        assert!(!allowed_final_host(true, "login.hotel-wifi.example"));
        assert!(allowed_final_host(false, "github.com"));
        assert!(allowed_final_host(false, "objects.githubusercontent.com"));
        assert!(allowed_final_host(false, "release-assets.githubusercontent.com"));
        assert!(!allowed_final_host(false, "githubusercontent.com.evil.example"));
        assert!(!allowed_final_host(false, "evil-githubusercontent.com"));
        assert!(!allowed_final_host(false, "api.github.com.portal"));
        assert!(!allowed_final_host(false, ".githubusercontent.com"));
        assert!(!allowed_final_host(false, "githubusercontent.com"));
        assert!(allowed_final_host(false, "github-releases.githubusercontent.com"));
        assert_eq!(https_host("https://api.github.com/repos/x"), Some("api.github.com"));
        assert_eq!(https_host("HTTPS://github.com"), Some("github.com"));
        assert_eq!(https_host("https://objects.githubusercontent.com:443/a?b"), Some("objects.githubusercontent.com"));
        assert_eq!(https_host("https://github.com?x=1"), Some("github.com"));
        assert_eq!(https_host("http://github.com/x"), None);
        assert_eq!(https_host("https://user@evil.example/x"), None);
        assert_eq!(https_host("https:///x"), None);
        assert_eq!(https_host("https:"), None);
        assert_eq!(https_host("https://\u{e9}t\u{e9}.example/"), Some("\u{e9}t\u{e9}.example"));
    }

    #[test]
    fn error_codes_have_words() {
        assert!(net_error_text(12007).contains("offline"));
        assert!(net_error_text(12002).contains("in time"));
        assert!(net_error_text(12175).contains("secure"));
        assert!(net_error_text(12180).contains("proxy"));
        assert!(net_error_text(0).contains("internet"));
        assert!(net_error_text(u32::MAX).contains("internet"));
    }

    #[test]
    fn hex_refuses_signs() {
        let plus = format!("+{}", &HEX[1..]);
        assert_eq!(parse_hex32(&plus), None);
        assert_eq!(parse_hex32(&"+f".repeat(32)), None);
        assert!(parse_hex32(HEX).is_some());
        assert_eq!(parse_hex32(&"\u{e9}".repeat(32)), None);
    }

    #[test]
    fn auto_install_switch() {
        assert_eq!(action(true), Action::Install);
        assert_eq!(action(false), Action::Offer);
    }

    #[test]
    fn after_update_argument() {
        let a = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(after_update_pid(&a(&["app.exe", "--after-update", "1234"])), Some(1234));
        assert_eq!(after_update_pid(&a(&["app.exe", "--autostart", "--after-update", "5"])), Some(5));
        assert_eq!(after_update_pid(&a(&["app.exe", "--after-update"])), None);
        assert_eq!(after_update_pid(&a(&["app.exe", "--after-update", "x"])), None);
        assert_eq!(after_update_pid(&a(&["app.exe", "--after-update", "0"])), None);
        assert_eq!(after_update_pid(&a(&["app.exe"])), None);
    }

    #[test]
    fn api_address() {
        assert_eq!(releases_api_url(), format!("https://api.github.com/repos/{REPO}/releases?per_page=30"));
    }

    #[test]
    fn restart_flag() {
        let a = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(pid_after(&a(&["x", AFTER_RESTART_FLAG, "42"]), AFTER_RESTART_FLAG), Some(42));
        assert_eq!(pid_after(&a(&["x", AFTER_RESTART_FLAG, "0"]), AFTER_RESTART_FLAG), None);
        assert_eq!(pid_after(&a(&["x", AFTER_RESTART_FLAG]), AFTER_RESTART_FLAG), None);
        assert_eq!(pid_after(&a(&["x", AFTER_RESTART_FLAG, "-1"]), AFTER_RESTART_FLAG), None);
        assert_eq!(pid_after(&a(&["x", AFTER_UPDATE_FLAG, "7"]), AFTER_RESTART_FLAG), None);
        assert_eq!(after_update_pid(&a(&["x", AFTER_UPDATE_FLAG, "7"])), Some(7));
    }
}
