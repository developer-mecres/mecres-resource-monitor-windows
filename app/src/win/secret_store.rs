//! The support data (email, ticket list and tickets' access codes) on disk,
//! encrypted with DPAPI for the signed-in Windows user, in the app data
//! folder. Another Windows account, or another PC, can't read it. Anything
//! unreadable counts as empty; nothing here ever logs the data.

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};

use super::{report, store};

const FILE: &str = "support.bin";
/// Mixed into the key so other programs of this user can't open the file by accident.
const ENTROPY: &[u8] = b"Mecres.ResourceMonitor.Support.1";

fn path() -> Option<std::path::PathBuf> {
    store::data_dir().map(|d| d.join(FILE))
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 }
}

/// Runs a DPAPI call and copies the result out, freeing Windows' buffer.
fn crypt(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    let input = blob(data);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: the blobs point at buffers that outlive the call; the output
    // buffer is allocated by Windows and released with LocalFree.
    unsafe {
        let ok = if protect {
            CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), 0, &mut out)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null(), std::ptr::null(), 0, &mut out)
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(bytes)
    }
}

/// Encrypts text for the signed-in Windows user. None when Windows can't.
pub(super) fn protect(text: &str) -> Option<Vec<u8>> {
    crypt(text.as_bytes(), true)
}

/// The text again; None when it is damaged or another user's.
pub(super) fn unprotect(raw: &[u8]) -> Option<String> {
    crypt(raw, false).and_then(|b| String::from_utf8(b).ok())
}

/// The saved text, or None when there is none or it can't be decrypted.
pub fn read() -> Option<String> {
    let raw = std::fs::read(path()?).ok()?;
    let text = unprotect(&raw);
    if text.is_none() {
        report::failed("The support tickets couldn't be read", 0);
    }
    text
}

/// Saves the text (temp file, then rename). False when it couldn't be written.
pub fn write(text: &str) -> bool {
    let Some(p) = path() else { return false };
    let Some(enc) = protect(text) else {
        report::failed("The support tickets couldn't be encrypted", 0);
        return false;
    };
    store::write_atomic(&p, &enc, "The support tickets couldn't be saved")
}

/// Removes the file.
pub fn delete() {
    if let Some(p) = path() {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_and_garbage() {
        let enc = crypt(b"hello support", true).expect("encrypt");
        assert_ne!(enc, b"hello support");
        assert_eq!(crypt(&enc, false).as_deref(), Some(&b"hello support"[..]));
        assert!(crypt(b"not a dpapi blob", false).is_none());
    }
}
