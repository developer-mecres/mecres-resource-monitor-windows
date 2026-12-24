//! One HTTPS POST over WinHTTP, shared by telemetry, feedback and support.
//! Never follows redirects. Blocking: call it from a worker thread only.

use std::time::Duration;

use windows_sys::Win32::Networking::WinHttp::*;

use super::util::w;

/// The most of an answer that is read. A bigger answer counts as a failure.
pub const MAX_RESPONSE: usize = 256 * 1024;

/// POST `body` (JSON) to `https://host/path`; `host` may end in `:port`.
/// Returns the HTTP status and the answer text, or None when there was no
/// usable answer (no network, timeout, answer over 256 KB).
pub fn post_json(host: &str, path: &str, body: &str, timeout: Duration) -> Option<(u16, String)> {
    post(host, path, &["Content-Type: application/json"], body.as_bytes(), timeout)
}

/// The same with the caller's own header lines.
pub fn post(host: &str, path: &str, headers: &[&str], body: &[u8], timeout: Duration) -> Option<(u16, String)> {
    let (name, port) = match host.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (host, 443u16),
    };
    let agent = w(concat!("MecresResourceMonitor/", env!("CARGO_PKG_VERSION")));
    let wname = w(name);
    let wpath = w(path);
    let verb = w("POST");
    let hdr: Vec<u16> = headers.join("\r\n").encode_utf16().collect();
    let ms = timeout.as_millis().min(60_000) as i32;
    // SAFETY: every handle is checked and closed; buffers outlive the calls.
    unsafe {
        let session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session, ms, ms, ms, ms);
        let never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        WinHttpSetOption(session, WINHTTP_OPTION_REDIRECT_POLICY, &never as *const u32 as *const _, 4);
        // Nothing older than TLS 1.2. Windows before 11 doesn't know 1.3.
        for protocols in [WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2] {
            if WinHttpSetOption(session, WINHTTP_OPTION_SECURE_PROTOCOLS, &protocols as *const u32 as *const _, 4) != 0 {
                break;
            }
        }
        let mut answer = None;
        let conn = WinHttpConnect(session, wname.as_ptr(), port, 0);
        if !conn.is_null() {
            let req = WinHttpOpenRequest(conn, verb.as_ptr(), wpath.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
            if !req.is_null() {
                let sent = WinHttpSendRequest(req, hdr.as_ptr(), hdr.len() as u32, body.as_ptr() as *const _, body.len() as u32, body.len() as u32, 0);
                if sent != 0 && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0 {
                    let mut code: u32 = 0;
                    let mut len: u32 = 4;
                    if WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut code as *mut u32 as *mut _, &mut len, std::ptr::null_mut()) != 0 {
                        answer = read_body(req, timeout * 2).map(|text| (code as u16, text));
                    }
                }
                WinHttpCloseHandle(req);
            }
            WinHttpCloseHandle(conn);
        }
        WinHttpCloseHandle(session);
        answer
    }
}

/// Reads the answer up to the cap. None on a read error, an answer over the
/// cap, or one that trickles in for longer than `longest`.
///
/// # Safety
/// `req` must be a request handle whose response has been received.
unsafe fn read_body(req: *mut std::ffi::c_void, longest: Duration) -> Option<String> {
    let started = std::time::Instant::now();
    let mut out: Vec<u8> = Vec::new();
    loop {
        if started.elapsed() > longest {
            return None;
        }
        let mut avail: u32 = 0;
        if WinHttpQueryDataAvailable(req, &mut avail) == 0 {
            return None;
        }
        if avail == 0 {
            break;
        }
        if out.len() + avail as usize > MAX_RESPONSE {
            return None;
        }
        let start = out.len();
        out.resize(start + avail as usize, 0);
        let mut read: u32 = 0;
        if WinHttpReadData(req, out[start..].as_mut_ptr() as *mut _, avail, &mut read) == 0 {
            return None;
        }
        out.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}
