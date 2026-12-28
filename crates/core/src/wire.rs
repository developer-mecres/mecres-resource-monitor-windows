//! What crash reports and usage events look like on the wire, and the rules
//! for when and how they are sent. See docs/TELEMETRY.md.
//!
//! Pure like the rest of this crate: the app passes in the time, random
//! bytes and the keys built into the exe, and does the HTTPS itself.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as J};

use crate::telemetry::{self, Event, Value};

pub const QUEUE_CAP: usize = 200;
pub const BATCH_MAX: usize = 50;
pub const SEND_EVERY_SECS: u64 = 60;
pub const CRASH_KEEP: usize = 5;
pub const CRASH_MAX_AGE_SECS: u64 = 30 * 24 * 3600;
pub const CRASH_TEXT_MAX: usize = 300;
pub const FRAMES_MAX: usize = 32;
/// A crash file bigger than this wasn't written by the app: deleted unread.
pub const CRASH_FILE_MAX_BYTES: u64 = 16 * 1024;
/// After a failed send of usage events: wait 1 min, 2, 4 ... up to an hour.
pub const SEND_RETRY_FIRST_SECS: u64 = 60;
pub const SEND_RETRY_MAX_SECS: u64 = 60 * 60;
/// After a failed send of crash reports: 5 min, 10, 20 ... up to 6 hours.
pub const CRASH_RETRY_FIRST_SECS: u64 = 5 * 60;
pub const CRASH_RETRY_MAX_SECS: u64 = 6 * 60 * 60;
/// When the network comes back, a waiting retry runs within this long.
pub const RETRY_SOON_SECS: u64 = 30;
pub const DEFAULT_POSTHOG_HOST: &str = "https://us.i.posthog.com";

/// A Sentry client key, `https://KEY@HOST/PROJECT`.
#[derive(Debug, Clone, PartialEq)]
pub struct Dsn {
    pub key: String,
    pub host: String,
    pub project: String,
}

impl Dsn {
    /// Anything that isn't a plain https DSN gives None, which turns crash
    /// reports off instead of failing at startup.
    pub fn parse(s: &str) -> Option<Dsn> {
        let rest = s.trim().strip_prefix("https://")?;
        let (key, rest) = rest.split_once('@')?;
        // A DSN may carry a secret after a colon (old format); never send it.
        let key = key.split(':').next().unwrap_or("");
        let (host, project) = rest.split_once('/')?;
        let project = project.trim_end_matches('/');
        let ok_key = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric());
        let ok_host = !host.is_empty()
            && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
            && !host.starts_with('.');
        let ok_project = !project.is_empty() && project.chars().all(|c| c.is_ascii_digit());
        if !(ok_key && ok_host && ok_project) {
            return None;
        }
        Some(Dsn { key: key.into(), host: host.into(), project: project.into() })
    }

    pub fn envelope_path(&self) -> String {
        format!("/api/{}/envelope/", self.project)
    }

    pub fn auth_header(&self, version: &str) -> String {
        format!("Sentry sentry_version=7, sentry_key={}, sentry_client=mecres-rm/{}", self.key, version)
    }
}

/// Who this copy's data comes from. Only `Production` is a real user; the
/// others are kept off the main dashboards by their name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Production,
    /// One of Mecres' own devices, marked with `INTERNAL_VAR`, or any copy
    /// that isn't a release.
    Internal,
    /// Sent by a test.
    Test,
}

/// Set to 1 on Mecres' own devices.
pub const INTERNAL_VAR: &str = "MECRES_INTERNAL";

impl Origin {
    /// `mark`: the value of `INTERNAL_VAR`, if it is set.
    pub fn of(release_build: bool, mark: Option<&str>) -> Origin {
        match mark.map(str::trim) {
            Some(m) if !m.is_empty() && m != "0" => Origin::Internal,
            _ if release_build => Origin::Production,
            _ => Origin::Internal,
        }
    }

    /// As sent, in Sentry's `environment` and PostHog's `environment`.
    pub fn name(self) -> &'static str {
        match self {
            Origin::Production => "production",
            Origin::Internal => "internal",
            Origin::Test => "test",
        }
    }

    pub fn is_real_user(self) -> bool {
        self == Origin::Production
    }
}

/// The keys built into the exe. Empty or malformed parts are just off.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Keys {
    pub sentry: Option<Dsn>,
    pub posthog_key: Option<String>,
    /// Host name only, such as `us.i.posthog.com`.
    pub posthog_host: String,
}

impl Keys {
    pub fn from_build(dsn: Option<&str>, posthog_key: Option<&str>, posthog_host: Option<&str>) -> Keys {
        let sentry = dsn.and_then(Dsn::parse);
        let posthog_key = posthog_key
            .map(str::trim)
            .filter(|k| k.starts_with("phc_") && k.len() > 4 && k.len() <= 100 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .map(String::from);
        let host = posthog_host.map(str::trim).filter(|h| !h.is_empty()).unwrap_or(DEFAULT_POSTHOG_HOST);
        let posthog_host = parse_https_host(host).or_else(|| parse_https_host(DEFAULT_POSTHOG_HOST)).unwrap_or_default();
        Keys { sentry, posthog_key, posthog_host }
    }

    pub fn any(&self) -> bool {
        self.sentry.is_some() || self.posthog_key.is_some()
    }
}

fn parse_https_host(s: &str) -> Option<String> {
    let h = s.strip_prefix("https://")?.trim_end_matches('/');
    if h.is_empty() || !h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) || h.starts_with('.') {
        return None;
    }
    Some(h.to_string())
}

/// Replaces anything in crash text that could name a person, a file or a
/// place: paths, emails, links and long numbers. Then cuts it short.
pub fn scrub(text: &str) -> String {
    let mut out = String::new();
    for (i, word) in text.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if risky_word(word) {
            out.push_str("<removed>");
        } else {
            out.push_str(word);
        }
    }
    cut(&out, CRASH_TEXT_MAX)
}

fn risky_word(w: &str) -> bool {
    let t = w.trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '`'));
    if t.contains('\\') || t.contains('/') || t.contains('@') || t.starts_with('~') || t.contains("://") {
        return true;
    }
    // Drive letters such as C: or D:abc.
    let b = t.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] != b':') {
        return true;
    }
    // File names: a dot followed by a short extension.
    if let Some((stem, ext)) = t.rsplit_once('.') {
        if !stem.is_empty() && (2..=4).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphabetic()) && stem.chars().any(|c| c.is_alphabetic()) {
            let ext = ext.to_ascii_lowercase();
            if matches!(ext.as_str(), "exe" | "dll" | "txt" | "json" | "log" | "doc" | "docx" | "pdf" | "xlsx" | "jpg" | "png" | "zip" | "tmp" | "ini" | "sys" | "lnk") {
                return true;
            }
        }
    }
    let mut run = 0;
    for c in t.chars() {
        if c.is_ascii_digit() {
            run += 1;
            if run >= 6 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Source location of a panic, kept to the path inside the repo.
pub fn clean_location(file: &str, line: u32) -> String {
    let f = file.replace('\\', "/");
    let short = ["app/src/", "crates/"].iter().find_map(|p| f.find(p).map(|i| f[i..].to_string()));
    let short = short.unwrap_or_else(|| {
        // A dependency: keep only the crate folder and file name.
        let parts: Vec<&str> = f.rsplit('/').take(2).collect();
        format!("dep/{}", parts.into_iter().rev().collect::<Vec<_>>().join("/"))
    });
    format!("{}:{line}", cut(&short, 120))
}

/// One crash, written to disk when it happens and sent on the next launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrashReport {
    /// "panic", "exception" or "hang".
    pub kind: String,
    pub message: String,
    pub location: Option<String>,
    /// Windows exception code, such as "0xC0000005".
    pub code: Option<String>,
    /// Faulting address as an offset inside the exe, or "other".
    pub offset: Option<String>,
    #[serde(default)]
    pub frames: Vec<String>,
    pub release: String,
    pub os_version: String,
    pub at: u64,
}

impl CrashReport {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Reads a crash file and cleans it again, so a file edited by hand or
    /// written by an older build can't carry anything that shouldn't go.
    pub fn from_json(text: &str) -> Option<CrashReport> {
        let mut r: CrashReport = serde_json::from_str(text).ok()?;
        if !matches!(r.kind.as_str(), "panic" | "exception" | "hang") {
            return None;
        }
        r.message = scrub(&r.message);
        r.location = r.location.filter(|l| l.len() <= 140 && l_is_loc(l));
        r.code = r.code.filter(|c| is_hex(c, 10));
        r.offset = r.offset.filter(|o| is_hex(o, 18) || o == "other");
        r.frames.retain(|f| is_hex(f, 18) || f == "other");
        r.frames.truncate(FRAMES_MAX);
        r.release = cut(&r.release, 20);
        if !telemetry_safe(&r.release) {
            r.release = "unknown".into();
        }
        if !r.os_version.chars().all(|c| c.is_ascii_digit() || c == '.') || r.os_version.len() > 20 {
            r.os_version = String::new();
        }
        Some(r)
    }
}

fn l_is_loc(l: &str) -> bool {
    // "app/src/win/panel.rs:120" style: one colon, then digits.
    match l.rsplit_once(':') {
        Some((p, n)) => !p.contains(':') && !p.starts_with('/') && !p.contains('\\') && n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty(),
        None => false,
    }
}

fn is_hex(s: &str, max: usize) -> bool {
    s.len() > 2 && s.len() <= max && s.starts_with("0x") && s[2..].chars().all(|c| c.is_ascii_hexdigit())
}

fn telemetry_safe(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Which crash files to delete before sending: all but the newest five, and
/// anything older than 30 days. `files` holds (name, written at).
pub fn crashes_to_delete(files: &[(String, u64)], now: u64) -> Vec<String> {
    let mut sorted: Vec<&(String, u64)> = files.iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    sorted
        .iter()
        .enumerate()
        .filter(|(i, (_, at))| *i >= CRASH_KEEP || now.saturating_sub(*at) > CRASH_MAX_AGE_SECS)
        .map(|(_, (n, _))| n.clone())
        .collect()
}

/// The Sentry envelope for one crash: three lines of JSON.
pub fn sentry_envelope(r: &CrashReport, event_id: &str, now: u64, product: &str, origin: Origin) -> String {
    let header = json!({ "event_id": event_id, "sent_at": iso8601(now) });
    let mut extra = Map::new();
    if !r.frames.is_empty() {
        extra.insert("frames".into(), json!(r.frames));
    }
    if let Some(c) = &r.code {
        extra.insert("code".into(), json!(c));
    }
    if let Some(o) = &r.offset {
        extra.insert("offset".into(), json!(o));
    }
    let mut tags = Map::new();
    if let Some(l) = &r.location {
        tags.insert("location".into(), json!(l));
    }
    let value = if r.message.is_empty() { r.code.clone().unwrap_or_else(|| "crash".into()) } else { r.message.clone() };
    let event = json!({
        "event_id": event_id,
        "timestamp": r.at,
        "platform": "native",
        "level": "fatal",
        "release": format!("{product}@{}", r.release),
        "environment": origin.name(),
        "contexts": { "os": { "name": "Windows", "version": r.os_version } },
        "exception": { "values": [ {
            "type": r.kind,
            "value": value,
            "mechanism": { "type": r.kind, "handled": false }
        } ] },
        "tags": tags,
        "extra": extra,
    });
    format!("{header}\n{{\"type\":\"event\"}}\n{event}")
}

pub const LOG_QUEUE_CAP: usize = 100;
pub const LOG_TEXT_MAX: usize = 200;

/// One log line for Sentry Logs. Always built through `clean_log`.
#[derive(Debug, Clone, PartialEq)]
pub struct LogLine {
    pub level: &'static str,
    pub message: String,
    pub at: u64,
}

/// Accepts a level name and free text; returns None for an unknown level or
/// empty text. The text is scrubbed (paths, emails, links, long numbers,
/// file names) and cut short, the same rule as crash text.
pub fn clean_log(level: &str, message: &str, at: u64) -> Option<LogLine> {
    let level = ["trace", "debug", "info", "warn", "error", "fatal"].into_iter().find(|l| l.eq_ignore_ascii_case(level.trim()))?;
    let message = cut(&scrub(message), LOG_TEXT_MAX);
    if message.is_empty() {
        return None;
    }
    Some(LogLine { level, message, at })
}

/// The Sentry envelope for a batch of logs. No user, host name, IP or
/// custom attributes: only the release, environment and OS name.
pub fn sentry_log_envelope(lines: &[LogLine], trace_id: &str, now: u64, product: &str, release: &str, origin: Origin) -> String {
    let items: Vec<J> = lines
        .iter()
        .map(|l| {
            json!({
                "timestamp": l.at,
                "trace_id": trace_id,
                "level": l.level,
                "body": l.message,
                "attributes": {
                    "sentry.release": { "value": format!("{product}@{release}"), "type": "string" },
                    "sentry.environment": { "value": origin.name(), "type": "string" },
                    "os.name": { "value": "Windows", "type": "string" },
                }
            })
        })
        .collect();
    let header = json!({ "sent_at": iso8601(now) });
    let item = json!({ "type": "log", "item_count": items.len(), "content_type": "application/vnd.sentry.items.log+json" });
    format!("{header}\n{item}\n{}", json!({ "items": items }))
}

/// Details sent with every usage event.
#[derive(Debug, Clone, PartialEq)]
pub struct Common {
    pub distinct_id: String,
    pub lib: String,
    pub version: String,
    pub os: String,
    pub os_version: String,
    pub origin: Origin,
}

/// A queued event and when it happened.
#[derive(Debug, Clone, PartialEq)]
pub struct Queued {
    pub event: Event,
    pub at: u64,
}

/// The PostHog `/batch/` body. Every event passes the allow-list again here,
/// so nothing unfiltered can be sent even if a caller skipped it.
pub fn posthog_batch(api_key: &str, common: &Common, events: &[Queued]) -> String {
    let batch: Vec<J> = events
        .iter()
        .filter_map(|q| telemetry::filter(&q.event).map(|e| (e, q.at)))
        .map(|(e, at)| {
            let mut p = Map::new();
            for (k, v) in &e.props {
                let jv = match v {
                    Value::Bool(b) => json!(b),
                    Value::Num(n) => json!(n),
                    Value::Text(t) => json!(t),
                };
                p.insert(k.clone(), jv);
            }
            p.insert("distinct_id".into(), json!(common.distinct_id));
            p.insert("$lib".into(), json!(common.lib));
            p.insert("$lib_version".into(), json!(common.version));
            p.insert("$os".into(), json!(common.os));
            p.insert("$os_version".into(), json!(common.os_version));
            p.insert("$process_person_profile".into(), json!(false));
            p.insert("$geoip_disable".into(), json!(true));
            p.insert("environment".into(), json!(common.origin.name()));
            p.insert("$internal_or_test_user".into(), json!(!common.origin.is_real_user()));
            json!({ "event": e.name, "timestamp": iso8601(at), "properties": p })
        })
        .collect();
    json!({ "api_key": api_key, "batch": batch }).to_string()
}

/// Retry times after failures: `first`, then doubling, never above `max`.
/// Pure: the caller passes the time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backoff {
    first: u64,
    max: u64,
    failures: u32,
    next: u64,
}

impl Backoff {
    pub fn new(first: u64, max: u64) -> Backoff {
        Backoff { first, max: max.max(first), failures: 0, next: 0 }
    }
    pub fn failures(&self) -> u32 {
        self.failures
    }
    /// True when no failure is waiting out its time. A wait longer than the
    /// longest one means the PC's clock was set back: don't sit it out.
    pub fn ready(&self, now: u64) -> bool {
        now >= self.next || self.next - now > self.max
    }
    pub fn next_at(&self) -> u64 {
        self.next
    }
    pub fn failed(&mut self, now: u64) {
        let wait = self.first.saturating_mul(1u64 << self.failures.min(20)).min(self.max);
        self.failures = self.failures.saturating_add(1);
        self.next = now.saturating_add(wait);
    }
    pub fn succeeded(&mut self) {
        self.failures = 0;
        self.next = 0;
    }
    /// The server asked to wait until `at`. Never longer than the longest wait.
    pub fn not_before(&mut self, at: u64, now: u64) {
        self.next = self.next.max(at.min(now.saturating_add(self.max)));
    }
    /// The network came back: a waiting retry runs within half a minute.
    /// Failures are kept, so if it fails again the wait keeps growing.
    pub fn soon(&mut self, now: u64) {
        if self.failures > 0 {
            self.next = self.next.min(now.saturating_add(RETRY_SOON_SECS));
        }
    }
}

/// Events waiting to be sent, oldest dropped when full. What is left when the
/// app quits goes to a file (see `unsent`).
/// While offline the queue keeps the newest 200 events (a few KB) and
/// retries with backoff instead of every minute.
#[derive(Debug)]
pub struct Queue {
    items: VecDeque<Queued>,
    last_send: u64,
    retry: Backoff,
}

impl Default for Queue {
    fn default() -> Queue {
        Queue::new(0)
    }
}

impl Queue {
    pub fn new(now: u64) -> Queue {
        Queue { items: VecDeque::new(), last_send: now, retry: Backoff::new(SEND_RETRY_FIRST_SECS, SEND_RETRY_MAX_SECS) }
    }

    /// The send that took the last batch failed: the batch is put back and
    /// the next try waits (1 min, 2, 4 ... up to an hour).
    pub fn failed(&mut self, now: u64) {
        self.retry.failed(now);
    }

    /// The last batch was sent (or dropped on a 4xx): back to every minute.
    pub fn sent(&mut self) {
        self.retry.succeeded();
    }

    /// The network came back: retry within half a minute.
    pub fn retry_soon(&mut self, now: u64) {
        self.retry.soon(now);
    }

    pub fn failures(&self) -> u32 {
        self.retry.failures()
    }

    /// Worth one last try when the app quits: only if sends were working,
    /// so quitting while offline doesn't wait for a send that will fail.
    pub fn send_at_quit(&self) -> bool {
        !self.items.is_empty() && self.retry.failures() == 0
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Everything that waits, oldest first.
    pub fn waiting(&self) -> Vec<Queued> {
        self.items.iter().cloned().collect()
    }

    /// Adds an event that passed the filter; others are dropped here.
    pub fn push(&mut self, ev: &Event, at: u64) {
        let Some(e) = telemetry::filter(ev) else { return };
        if self.items.len() >= QUEUE_CAP {
            self.items.pop_front();
        }
        self.items.push_back(Queued { event: e, at });
    }

    pub fn due(&self, now: u64) -> bool {
        !self.items.is_empty()
            && self.retry.ready(now)
            // A last send in the future: the clock was set back.
            && (now < self.last_send || now - self.last_send >= SEND_EVERY_SECS || self.items.len() >= BATCH_MAX)
    }

    /// Takes up to 50 of the oldest events.
    pub fn take_batch(&mut self, now: u64) -> Vec<Queued> {
        self.last_send = now;
        let n = self.items.len().min(BATCH_MAX);
        self.items.drain(..n).collect()
    }

    /// Puts a batch back at the front after a failed send, keeping order and
    /// the cap (the oldest go first if it's full).
    pub fn put_back(&mut self, batch: Vec<Queued>) {
        for q in batch.into_iter().rev() {
            if self.items.len() >= QUEUE_CAP {
                break;
            }
            self.items.push_front(q);
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// What to do with a reply. Retry later on no answer, 408, 429 or 5xx;
/// drop on any other 4xx so a bad key can't make the queue grow forever.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Sent,
    Retry,
    Drop,
}

pub fn outcome(status: Option<u32>) -> Outcome {
    match status {
        Some(200..=299) => Outcome::Sent,
        Some(408) | Some(429) | None => Outcome::Retry,
        Some(s) if s >= 500 => Outcome::Retry,
        Some(_) => Outcome::Drop,
    }
}

/// A random install id in UUID v4 form.
pub fn uuid_v4(mut b: [u8; 16]) -> String {
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// 32 hex characters, as Sentry wants for event ids.
pub fn event_id(b: [u8; 16]) -> String {
    hex(&b)
}

pub fn valid_install_id(s: &str) -> bool {
    let s = s.trim();
    s.len() == 36 && s.chars().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

/// Unix seconds as `2026-12-20T09:00:00Z`.
pub fn iso8601(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn ev(name: &str, props: &[(&str, Value)]) -> Event {
        Event { name: name.into(), props: props.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>() }
    }

    fn common() -> Common {
        Common { distinct_id: "0b6a4f53-1c2d-4e5f-8a9b-0c1d2e3f4a5b".into(), lib: "mecres-rm-windows".into(), version: "2026.12.19".into(), os: "Windows".into(), os_version: "10.0.22631".into(), origin: Origin::Production }
    }

    fn report() -> CrashReport {
        CrashReport {
            kind: "panic".into(),
            message: "index out of bounds".into(),
            location: Some("app/src/win/panel.rs:120".into()),
            code: None,
            offset: None,
            frames: vec!["0x1a2b".into()],
            release: "2026.12.19".into(),
            os_version: "10.0.22631".into(),
            at: 1797757200,
        }
    }

    #[test]
    fn only_a_release_on_someone_elses_pc_is_a_real_user() {
        assert_eq!(Origin::of(true, None), Origin::Production);
        assert_eq!(Origin::of(true, Some("0")), Origin::Production);
        assert_eq!(Origin::of(true, Some(" ")), Origin::Production);
        assert_eq!(Origin::of(false, None), Origin::Internal, "a local build, on any PC");
        assert_eq!(Origin::of(false, Some("0")), Origin::Internal, "a local build can't be marked as a real user");
        assert_eq!(Origin::of(false, Some("1")), Origin::Internal);
        assert_eq!(Origin::of(true, Some("1")), Origin::Internal);
        assert_eq!([Origin::Production, Origin::Internal, Origin::Test].map(Origin::is_real_user), [true, false, false]);
    }

    /// Our own devices and tests are named as such in all three formats.
    #[test]
    fn everything_sent_says_where_it_comes_from() {
        for o in [Origin::Production, Origin::Internal, Origin::Test] {
            let last = |s: &str| serde_json::from_str::<J>(s.lines().last().unwrap()).unwrap();
            assert_eq!(last(&sentry_envelope(&report(), "0", 0, "p", o))["environment"], o.name());
            let line = clean_log("info", "app opened", 1).unwrap();
            let logs = last(&sentry_log_envelope(&[line], "0", 0, "p", "1", o));
            assert_eq!(logs["items"][0]["attributes"]["sentry.environment"]["value"], o.name());
            let q = [Queued { event: ev("app_opened", &[]), at: 0 }];
            let body = last(&posthog_batch("phc_x", &Common { origin: o, ..common() }, &q));
            let p = &body["batch"][0]["properties"];
            assert_eq!(p["environment"], o.name());
            assert_eq!(p["$internal_or_test_user"], !o.is_real_user());
        }
    }

    #[test]
    fn dsn_good() {
        let d = Dsn::parse("https://abc123@o450.ingest.us.sentry.io/4507").unwrap();
        assert_eq!(d.key, "abc123");
        assert_eq!(d.host, "o450.ingest.us.sentry.io");
        assert_eq!(d.envelope_path(), "/api/4507/envelope/");
        assert!(d.auth_header("2026.12.19").contains("sentry_key=abc123"));
        assert!(d.auth_header("2026.12.19").contains("sentry_version=7"));
    }

    #[test]
    fn dsn_old_secret_never_kept() {
        let d = Dsn::parse("https://pub:secret@sentry.io/1").unwrap();
        assert_eq!(d.key, "pub");
        assert!(!d.auth_header("x").contains("secret"));
    }

    #[test]
    fn dsn_bad_turns_off() {
        for s in ["", " ", "abc", "http://k@sentry.io/1", "https://sentry.io/1", "https://k@sentry.io/", "https://k@sentry.io/abc", "https://@sentry.io/1", "https://k@/1", "https://k@evil host/1", "https://k%20@sentry.io/1"] {
            assert!(Dsn::parse(s).is_none(), "{s:?}");
        }
    }

    #[test]
    fn keys_empty_means_off() {
        let k = Keys::from_build(None, None, None);
        assert!(!k.any());
        assert_eq!(k.posthog_host, "us.i.posthog.com");
        let k = Keys::from_build(Some(""), Some(""), Some(""));
        assert!(!k.any());
    }

    #[test]
    fn keys_posthog_rules() {
        assert_eq!(Keys::from_build(None, Some("phc_abcDEF123"), None).posthog_key.as_deref(), Some("phc_abcDEF123"));
        assert!(Keys::from_build(None, Some("abc"), None).posthog_key.is_none());
        assert!(Keys::from_build(None, Some("phc_"), None).posthog_key.is_none());
        assert!(Keys::from_build(None, Some("phc_a\"b"), None).posthog_key.is_none());
        assert_eq!(Keys::from_build(None, None, Some("https://eu.i.posthog.com/")).posthog_host, "eu.i.posthog.com");
        // A bad host falls back to the default instead of going somewhere odd.
        assert_eq!(Keys::from_build(None, None, Some("http://evil.example")).posthog_host, "us.i.posthog.com");
        assert_eq!(Keys::from_build(None, None, Some("https://a.com/path")).posthog_host, "us.i.posthog.com");
    }

    #[test]
    fn scrub_removes_personal_text() {
        let cases = [
            r"failed to open C:\Users\alex\Documents\bank.xlsx",
            "failed to open /Users/alex/Documents",
            "see ~/Library/Logs",
            "mail alex@example.com now",
            "visit https://example.com/?q=1",
            "card 4111111111111111",
            "chrome.exe crashed",
            "drive D: missing",
        ];
        for c in cases {
            let s = scrub(c);
            assert!(s.contains("<removed>"), "{c} -> {s}");
            for bad in ["alex", "4111", "chrome", "example", "Library"] {
                assert!(!s.contains(bad), "{c} -> {s}");
            }
        }
    }

    #[test]
    fn scrub_keeps_ordinary_messages() {
        assert_eq!(scrub("index out of bounds: the len is 3 but the index is 5"), "index out of bounds: the len is 3 but the index is 5");
        assert_eq!(scrub("called `Option::unwrap()` on a `None` value"), "called `Option::unwrap()` on a `None` value");
        assert_eq!(scrub("  many   spaces\nand lines "), "many spaces and lines");
    }

    #[test]
    fn scrub_cuts_long_text_on_a_char_boundary() {
        let s = scrub(&"é".repeat(400));
        assert!(s.len() <= CRASH_TEXT_MAX);
        assert!(s.chars().all(|c| c == 'é'));
    }

    #[test]
    fn location_kept_inside_repo() {
        assert_eq!(clean_location(r"app\src\win\panel.rs", 120), "app/src/win/panel.rs:120");
        assert_eq!(clean_location("D:/a/repo/repo/crates/core/src/alerts.rs", 7), "crates/core/src/alerts.rs:7");
        let dep = clean_location(r"C:\Users\runneradmin\.cargo\registry\src\x\serde-1.0\src\de.rs", 9);
        assert_eq!(dep, "dep/src/de.rs:9");
        assert!(!dep.contains("Users"));
    }

    #[test]
    fn log_text_is_scrubbed_and_cut() {
        let l = clean_log("WARN", r"cannot open C:\Users\alex\x.txt for alex@example.com", 5).unwrap();
        assert_eq!(l.level, "warn");
        for bad in ["alex", "Users", "example", "x.txt"] {
            assert!(!l.message.contains(bad), "{}", l.message);
        }
        assert!(clean_log("info", &"a ".repeat(400), 0).unwrap().message.len() <= LOG_TEXT_MAX);
        assert!(clean_log("loud", "hi", 0).is_none());
        assert!(clean_log("info", "   ", 0).is_none());
    }

    #[test]
    fn log_envelope_has_no_personal_fields() {
        let lines = vec![clean_log("error", "disk query failed", 1797757200).unwrap()];
        let env = sentry_log_envelope(&lines, "0123456789abcdef0123456789abcdef", 1797757260, "p", "2026.12.19", Origin::Production);
        let parts: Vec<&str> = env.split('\n').collect();
        assert_eq!(parts.len(), 3);
        let item: J = serde_json::from_str(parts[1]).unwrap();
        assert_eq!(item["type"], "log");
        assert_eq!(item["item_count"], 1);
        let body: J = serde_json::from_str(parts[2]).unwrap();
        assert_eq!(body["items"][0]["body"], "disk query failed");
        let attrs = body["items"][0]["attributes"].as_object().unwrap();
        assert!(attrs.keys().all(|k| matches!(k.as_str(), "sentry.release" | "sentry.environment" | "os.name")));
        for never in ["user", "server_name", "ip_address", "sentry.server_name", "user.email"] {
            assert!(!env.contains(never), "{never}");
        }
    }

    #[test]
    fn crash_file_round_trip() {
        let r = report();
        assert_eq!(CrashReport::from_json(&r.to_json()).unwrap(), r);
    }

    #[test]
    fn crash_file_is_cleaned_when_read() {
        let text = r#"{"kind":"exception","message":"read C:\\Users\\alex\\x.txt","location":"C:\\Users\\alex\\x.rs:1","code":"0xC0000005","offset":"zzz","frames":["0x10","/etc/passwd","other"],"release":"2026.12.19","os_version":"alex-pc","at":5}"#;
        let r = CrashReport::from_json(text).unwrap();
        assert_eq!(r.message, "read <removed>");
        assert_eq!(r.location, None);
        assert_eq!(r.code.as_deref(), Some("0xC0000005"));
        assert_eq!(r.offset, None);
        assert_eq!(r.frames, vec!["0x10".to_string(), "other".to_string()]);
        assert_eq!(r.os_version, "");
    }

    #[test]
    fn crash_file_bad_or_unknown_kind_ignored() {
        assert!(CrashReport::from_json("not json").is_none());
        assert!(CrashReport::from_json("{}").is_none());
        let mut r = report();
        r.kind = "other".into();
        assert!(CrashReport::from_json(&r.to_json()).is_none());
    }

    #[test]
    fn crash_frames_capped() {
        let mut r = report();
        r.frames = (0..100).map(|i| format!("0x{i:x}")).collect();
        assert_eq!(CrashReport::from_json(&r.to_json()).unwrap().frames.len(), FRAMES_MAX);
    }

    #[test]
    fn old_and_extra_crash_files_deleted() {
        let now = 100 * 86_400;
        let files: Vec<(String, u64)> = (0..8).map(|i| (format!("c{i}.json"), now - i * 3600)).collect();
        let del = crashes_to_delete(&files, now);
        assert_eq!(del, vec!["c5.json", "c6.json", "c7.json"]);
        let old = vec![("a.json".to_string(), now - 31 * 86_400), ("b.json".to_string(), now)];
        assert_eq!(crashes_to_delete(&old, now), vec!["a.json"]);
        assert!(crashes_to_delete(&[], now).is_empty());
    }

    #[test]
    fn envelope_shape() {
        let env = sentry_envelope(&report(), "0123456789abcdef0123456789abcdef", 1797757260, "mecres-resource-monitor-windows", Origin::Production);
        let lines: Vec<&str> = env.split('\n').collect();
        assert_eq!(lines.len(), 3);
        let h: J = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(h["event_id"], "0123456789abcdef0123456789abcdef");
        assert_eq!(h["sent_at"], "2026-12-20T09:01:00Z");
        assert_eq!(lines[1], r#"{"type":"event"}"#);
        let e: J = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(e["level"], "fatal");
        assert_eq!(e["release"], "mecres-resource-monitor-windows@2026.12.19");
        assert_eq!(e["exception"]["values"][0]["type"], "panic");
        assert_eq!(e["exception"]["values"][0]["mechanism"]["handled"], false);
        assert_eq!(e["tags"]["location"], "app/src/win/panel.rs:120");
        for never in ["user", "server_name", "request", "breadcrumbs"] {
            assert!(e.get(never).is_none(), "{never}");
        }
        assert!(!env.contains("ip_address"));
    }

    #[test]
    fn envelope_for_exception_without_message() {
        let mut r = report();
        r.kind = "exception".into();
        r.message = String::new();
        r.code = Some("0xC0000005".into());
        r.offset = Some("0x1f00".into());
        let env = sentry_envelope(&r, "00000000000000000000000000000000", 0, "p", Origin::Production);
        let e: J = serde_json::from_str(env.split('\n').nth(2).unwrap()).unwrap();
        assert_eq!(e["exception"]["values"][0]["value"], "0xC0000005");
        assert_eq!(e["extra"]["offset"], "0x1f00");
    }

    #[test]
    fn batch_shape_and_privacy() {
        let q = vec![
            Queued { event: ev("app_opened", &[("mode", Value::Text("widget".into()))]), at: 1797757200 },
            Queued { event: ev("alert_shown", &[("kind", Value::Text("storage_spike".into())), ("folder", Value::Text("Downloads".into()))]), at: 1797757201 },
            Queued { event: ev("file_opened", &[]), at: 0 },
        ];
        let body: J = serde_json::from_str(&posthog_batch("phc_x", &common(), &q)).unwrap();
        assert_eq!(body["api_key"], "phc_x");
        let b = body["batch"].as_array().unwrap();
        assert_eq!(b.len(), 2, "unknown events dropped");
        assert_eq!(b[0]["event"], "app_opened");
        assert_eq!(b[0]["timestamp"], "2026-12-20T09:00:00Z");
        for e in b {
            let p = &e["properties"];
            assert_eq!(p["$process_person_profile"], false);
            assert_eq!(p["$geoip_disable"], true);
            assert_eq!(p["$lib"], "mecres-rm-windows");
            assert_eq!(p["distinct_id"], "0b6a4f53-1c2d-4e5f-8a9b-0c1d2e3f4a5b");
            assert!(p.get("folder").is_none());
            assert!(p.get("$ip").is_none());
        }
    }

    #[test]
    fn queue_filters_caps_and_batches() {
        let mut q = Queue::new(0);
        q.push(&ev("file_opened", &[]), 1);
        assert!(q.is_empty());
        for i in 0..250u64 {
            q.push(&ev("screen_viewed", &[("screen", Value::Text(format!("s{i}")))]), i);
        }
        assert_eq!(q.len(), QUEUE_CAP);
        assert!(q.due(1), "a full batch is sent at once");
        let b = q.take_batch(1);
        assert_eq!(b.len(), BATCH_MAX);
        // Oldest kept is number 50 (0..49 were dropped when full).
        assert_eq!(b[0].event.props["screen"], Value::Text("s50".into()));
        assert_eq!(q.len(), QUEUE_CAP - BATCH_MAX);
    }

    #[test]
    fn queue_due_after_a_minute() {
        let mut q = Queue::new(1000);
        assert!(!q.due(5000), "nothing to send");
        q.push(&ev("app_opened", &[]), 1001);
        assert!(!q.due(1059));
        assert!(q.due(1060));
        let b = q.take_batch(1060);
        assert_eq!(b.len(), 1);
        q.push(&ev("app_opened", &[]), 1061);
        assert!(!q.due(1100));
    }

    #[test]
    fn queue_put_back_keeps_order() {
        let mut q = Queue::new(0);
        for i in 0..3 {
            q.push(&ev("screen_viewed", &[("screen", Value::Text(format!("s{i}")))]), i);
        }
        let b = q.take_batch(0);
        q.push(&ev("screen_viewed", &[("screen", Value::Text("new".into()))]), 9);
        q.put_back(b);
        let all = q.take_batch(0);
        let names: Vec<_> = all.iter().map(|x| x.event.props["screen"].clone()).collect();
        assert_eq!(names, ["s0", "s1", "s2", "new"].map(|s| Value::Text(s.into())));
    }

    #[test]
    fn offline_queue_backs_off_instead_of_hammering() {
        let mut q = Queue::new(0);
        for i in 0..BATCH_MAX + 10 {
            q.push(&ev("screen_viewed", &[("screen", Value::Text("cpu".into()))]), i as u64);
        }
        assert!(q.due(100));
        // Offline: each failed send puts the batch back and waits longer,
        // even though a full batch would otherwise be "due" at once.
        let mut tries = Vec::new();
        let mut now = 100;
        for _ in 0..10 {
            assert!(q.due(now));
            let b = q.take_batch(now);
            q.put_back(b);
            q.failed(now);
            assert!(!q.due(now), "never straight away");
            assert!(!q.due(now + 1));
            tries.push(now);
            while !q.due(now) {
                now += 1;
            }
        }
        let gaps: Vec<u64> = tries.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(gaps, vec![60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);
        assert_eq!(q.len(), BATCH_MAX + 10, "nothing dropped while under the cap");
        assert!(!q.send_at_quit(), "quitting offline doesn't wait on the network");
        // The network comes back: retried within 30 s, then normal again.
        q.retry_soon(now + 5);
        assert!(q.due(now + 5 + RETRY_SOON_SECS));
        let _ = q.take_batch(now + 40);
        q.sent();
        assert_eq!(q.failures(), 0);
        assert!(q.send_at_quit());
        assert!(!q.due(now + 41), "the other 10 wait for the minute");
        assert!(q.due(now + 40 + SEND_EVERY_SECS));
    }

    #[test]
    fn offline_for_days_stays_bounded() {
        let mut q = Queue::new(0);
        let mut now = 0u64;
        // A week offline at one event a minute.
        for _ in 0..7 * 24 * 60 {
            q.push(&ev("app_opened", &[]), now);
            if q.due(now) {
                let b = q.take_batch(now);
                q.put_back(b);
                q.failed(now);
            }
            now += 60;
            assert!(q.len() <= QUEUE_CAP);
        }
        assert_eq!(q.len(), QUEUE_CAP);
        assert!(q.failures() > 10);
    }

    #[test]
    fn retry_soon_without_failures_changes_nothing() {
        let mut q = Queue::new(0);
        q.push(&ev("app_opened", &[]), 0);
        q.retry_soon(10);
        assert!(!q.due(30), "still waits for the minute");
        assert!(q.due(60));
    }

    #[test]
    fn backoff_numbers() {
        let mut b = Backoff::new(CRASH_RETRY_FIRST_SECS, CRASH_RETRY_MAX_SECS);
        assert!(b.ready(0));
        let mut waits = Vec::new();
        for _ in 0..9 {
            b.failed(1000);
            waits.push((b.next_at() - 1000) / 60);
        }
        assert_eq!(waits, vec![5, 10, 20, 40, 80, 160, 320, 360, 360]);
        assert!(!b.ready(1000));
        let mut back = b;
        back.next = 1000 + CRASH_RETRY_MAX_SECS;
        assert!(back.ready(500), "the clock was set back: no endless wait");
        b.soon(2000);
        assert_eq!(b.next_at(), 2000 + RETRY_SOON_SECS);
        b.soon(1500); // Never pushed later.
        assert_eq!(b.next_at(), 1500 + RETRY_SOON_SECS);
        b.succeeded();
        assert!(b.ready(0));
        for _ in 0..1000 {
            b.failed(u64::MAX - 1);
        }
        assert_eq!(b.next_at(), u64::MAX);
        // A max below first is lifted to first.
        let mut c = Backoff::new(100, 10);
        c.failed(0);
        assert_eq!(c.next_at(), 100);
    }

    #[test]
    fn queue_put_back_never_exceeds_cap() {
        let mut q = Queue::new(0);
        for _ in 0..QUEUE_CAP {
            q.push(&ev("app_opened", &[]), 0);
        }
        let b = q.take_batch(0);
        for _ in 0..BATCH_MAX {
            q.push(&ev("app_opened", &[]), 1);
        }
        q.put_back(b);
        assert_eq!(q.len(), QUEUE_CAP);
    }

    #[test]
    fn reply_outcomes() {
        assert_eq!(outcome(Some(200)), Outcome::Sent);
        assert_eq!(outcome(Some(204)), Outcome::Sent);
        assert_eq!(outcome(None), Outcome::Retry);
        assert_eq!(outcome(Some(429)), Outcome::Retry);
        assert_eq!(outcome(Some(503)), Outcome::Retry);
        assert_eq!(outcome(Some(401)), Outcome::Drop);
        assert_eq!(outcome(Some(400)), Outcome::Drop);
    }

    #[test]
    fn ids() {
        let u = uuid_v4([0xff; 16]);
        assert_eq!(u, "ffffffff-ffff-4fff-bfff-ffffffffffff");
        assert!(valid_install_id(&u));
        assert!(valid_install_id(&uuid_v4([0; 16])));
        assert!(!valid_install_id("alex"));
        assert!(!valid_install_id(""));
        assert_eq!(event_id([0xab; 16]).len(), 32);
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso8601(1797757200), "2026-12-20T09:00:00Z");
        assert_eq!(iso8601(4_102_444_799), "2099-12-31T23:59:59Z");
    }
}
