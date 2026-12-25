//! `unsent.json`: the usage events and log lines that still waited when the
//! app quit offline. The format and its checks are in `monitor_core::unsent`.
//!
//! Thread safety: only the sender thread (`outbox.rs`) uses it.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::ErrorKind;
use std::path::PathBuf;

use monitor_core::unsent::{Unsent, FILE_MAX_BYTES, SAVE_EVERY_SECS};

use super::{report, store};

pub struct UnsentFile {
    path: Option<PathBuf>,
    /// What the file holds now, as a hash; None when there is no file.
    holds: Option<u64>,
    /// The last time it was written, or tried.
    tried: Option<u64>,
}

impl UnsentFile {
    pub fn new(dir: Option<&PathBuf>) -> UnsentFile {
        UnsentFile { path: dir.map(|d| d.join("unsent.json")), holds: None, tried: None }
    }

    /// Takes in what the last run left and deletes the file, whatever is in
    /// it. If it can't be deleted it isn't used either, or the same events
    /// would be sent at every start.
    pub fn take(&mut self, now: u64) -> Unsent {
        let Some(p) = &self.path else { return Unsent::default() };
        let text = match fs::metadata(p) {
            Err(_) => return Unsent::default(),
            Ok(m) if !m.is_file() || m.len() > FILE_MAX_BYTES as u64 => None,
            Ok(_) => fs::read_to_string(p).ok(),
        };
        if !self.delete() {
            return Unsent::default();
        }
        let found = text.and_then(|t| Unsent::decode(&t, now));
        if found.is_none() {
            report::failed("The unsent reports were damaged and were deleted", 0);
        }
        found.unwrap_or_default()
    }

    /// Writes what waits, if it changed; deletes the file when nothing does.
    pub fn save(&mut self, u: Unsent, now: u64) {
        let Some(text) = u.encode(now) else {
            self.delete();
            return;
        };
        let mut h = DefaultHasher::new();
        text.hash(&mut h);
        let hash = h.finish();
        self.tried = Some(now);
        if self.holds == Some(hash) {
            return;
        }
        if let Some(p) = &self.path {
            if store::write_atomic(p, text.as_bytes(), "The unsent reports couldn't be saved") {
                self.holds = Some(hash);
            }
        }
    }

    /// While offline: time to write again? A write that failed also waits.
    pub fn due(&self, now: u64) -> bool {
        self.tried.is_none_or(|t| now < t || now - t >= SAVE_EVERY_SECS)
    }

    /// True when there is no file (any more).
    pub fn delete(&mut self) -> bool {
        self.holds = None;
        let Some(p) = &self.path else { return true };
        match fs::remove_file(p) {
            Ok(()) => true,
            Err(e) if e.kind() == ErrorKind::NotFound => true,
            Err(e) => {
                report::io_failed("The unsent reports couldn't be deleted", &e);
                false
            }
        }
    }

    /// Something went out, so the file is out of date.
    pub fn sent_some(&mut self) {
        if self.holds.is_some() {
            self.delete();
        }
    }
}
