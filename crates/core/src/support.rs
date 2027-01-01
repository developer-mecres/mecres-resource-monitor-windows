//! Support tickets: what is sent to the Mecres support relay, how its answers
//! are read, and the small list of tickets kept on this PC. Pure logic: no
//! I/O, no clocks (time is passed in as Unix seconds).
//!
//! The email, message, ticket id and token are never logged or reported
//! anywhere; this module has no logging at all.

use serde_json::{json, Value};
use crate::i18n::{n_, tr, tr_ctx, trf};

/// The relay's address (no scheme-specific path). The one place it is written.
pub const RELAY_BASE: &str = "https://support-api.mecres.com";
pub const MAX_MESSAGE: usize = 2000;
pub const MAX_EMAIL: usize = 200;
/// The longest OS name sent with a request.
pub const MAX_OS: usize = 80;
/// The wait between two requests from this PC.
pub const COOLDOWN_SECS: u64 = 120;
/// Tickets kept on the PC (newest first).
pub const MAX_TICKETS: usize = 50;
/// Tickets asked about in one status call.
pub const MAX_LIST: usize = 20;
pub const OWNER: &str = "local";

// The English texts (shared client contract 3.7). Marked for translation:
// show them with `i18n::tr`.
pub const EMAIL_REASON: &str = n_("We need your email because our replies go there. They also appear in My tickets.");
pub const PRIVACY_LINE: &str = n_("Pressing Send sends your message, email, app version and Windows version to Mecres.");
pub const FAILED: &str = n_("Couldn't send it. Check your internet connection and try again.");
pub const REPLY_BY_EMAIL: &str = n_("To answer, reply to our email.");
pub const TICKETS_EMPTY: &str = n_("You have no support tickets yet.");
pub const CLEAR: &str = n_("Clear my support data");
pub const CLEAR_CONFIRM: &str = n_("This removes your email and ticket list from this device. Tickets already sent are not deleted.");
pub const SENDER: &str = n_("Mecres Support");

pub fn sent_text(number: u64) -> String {
    trf("Sent. Your ticket number is {0}.", &[&number])
}

/// "You can send another request in N min." (rounded up, at least 1).
pub fn wait_text(secs: u64) -> String {
    trf("You can send another request in {0} min.", &[&secs.div_ceil(60).max(1)])
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    Empty,
    TooLong,
    NeedEmail,
    BadEmail,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Problem::Empty => tr("Please write your message first."),
            Problem::TooLong => tr("That message is too long. Please shorten it."),
            Problem::NeedEmail => tr("Please add your email so we can reply."),
            Problem::BadEmail => tr("That email address doesn't look right."),
        }
    }
}

/// Trims both and checks them (contract 3.1). Returns (message, email).
pub fn check(message: &str, email: &str) -> Result<(String, String), Problem> {
    let message = message.trim();
    let email = email.trim();
    if message.is_empty() {
        return Err(Problem::Empty);
    }
    if message.chars().count() > MAX_MESSAGE {
        return Err(Problem::TooLong);
    }
    if email.is_empty() {
        return Err(Problem::NeedEmail);
    }
    if !plausible_email(email) {
        return Err(Problem::BadEmail);
    }
    Ok((message.to_string(), email.to_string()))
}

/// At most 200 characters, exactly one `@`, a local part, a domain with a dot
/// that neither starts nor ends with one, no `..`, no whitespace.
pub fn plausible_email(e: &str) -> bool {
    if e.chars().count() > MAX_EMAIL || e.chars().any(char::is_whitespace) || e.contains("..") {
        return false;
    }
    if e.matches('@').count() != 1 {
        return false;
    }
    match e.split_once('@') {
        Some((user, host)) => !user.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.'),
        None => false,
    }
}

/// The body of `POST /v1/support`.
pub fn create_body(message: &str, email: &str, version: &str, os: &str, request_id: &str) -> String {
    json!({
        "app": "windows",
        "message": message,
        "email": email,
        "version": version,
        "os": os.chars().take(MAX_OS).collect::<String>(),
        "platform": "windows",
        "request_id": request_id,
    })
    .to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Created {
    pub ticket_id: String,
    pub number: u64,
    pub token: String,
    pub created_at: String,
}

pub fn parse_create(text: &str) -> Option<Created> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("ok")? != &Value::Bool(true) {
        return None;
    }
    let ticket_id = v.get("ticket_id")?.as_str()?.to_string();
    let token = v.get("token")?.as_str()?.to_string();
    let number = v.get("number")?.as_u64()?;
    let created_at = v.get("created_at").and_then(Value::as_str).unwrap_or("").to_string();
    if ticket_id.is_empty() || token.is_empty() {
        return None;
    }
    Some(Created { ticket_id, number, token, created_at })
}

/// What the relay said to a create request.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Created(Created),
    /// 429: wait this many seconds.
    Wait(u64),
    Failed,
}

pub fn classify_create(status: u16, body: &str) -> Outcome {
    match status {
        200 | 201 => parse_create(body).map(Outcome::Created).unwrap_or(Outcome::Failed),
        429 => {
            let secs = serde_json::from_str::<Value>(body).ok().and_then(|v| v.get("retry_after").and_then(Value::as_u64));
            // Never wait less than a second, never more than a day.
            Outcome::Wait(secs.unwrap_or(COOLDOWN_SECS).clamp(1, 86_400))
        }
        _ => Outcome::Failed,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Open,
    Waiting,
    Resolved,
}

impl Status {
    pub fn key(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Waiting => "waiting",
            Status::Resolved => "resolved",
        }
    }
    pub fn parse(s: &str) -> Option<Status> {
        match s {
            "open" => Some(Status::Open),
            "waiting" => Some(Status::Waiting),
            "resolved" => Some(Status::Resolved),
            _ => None,
        }
    }
    pub fn text(self) -> &'static str {
        match self {
            Status::Open => tr_ctx("ticket status\u{4}Open"),
            Status::Waiting => tr("Waiting for you"),
            Status::Resolved => tr("Resolved"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ticket {
    pub id: String,
    pub token: String,
    pub number: u64,
    pub created_at: String,
    /// The first 80 characters of the message.
    pub preview: String,
    pub last_reply_at: Option<String>,
    pub seen_at: Option<String>,
    pub status: Status,
    pub synced: bool,
}

/// Seconds since the Unix epoch for "YYYY-MM-DDTHH:MM:SS..." (read as UTC;
/// a fraction or offset after the seconds is ignored).
pub fn parse_iso(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |a: usize, z: usize| -> Option<i64> { s.get(a..z)?.parse::<i64>().ok().filter(|_| s.as_bytes()[a..z].iter().all(u8::is_ascii_digit)) };
    let (y, m, d, h, mi, se) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 || y < 1970 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2 / 400;
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se).ok()
}

/// "22 Dec 2026" for an ISO time, or "" when it can't be read.
pub fn date_text(iso: &str) -> String {
    if parse_iso(iso).is_none() {
        return String::new();
    }
    let month: usize = iso[5..7].parse().unwrap_or(1);
    let day: u32 = iso[8..10].parse().unwrap_or(1);
    crate::format::day_month_year(&day.to_string(), month.clamp(1, 12), &iso[0..4])
}

/// `a` is later than `b` (by time when both read, else by text).
fn later(a: &str, b: &str) -> bool {
    match (parse_iso(a), parse_iso(b)) {
        (Some(x), Some(y)) => x > y,
        _ => a > b,
    }
}

/// Contract 3.4: a reply the person hasn't opened yet.
pub fn unread(t: &Ticket) -> bool {
    match (&t.last_reply_at, &t.seen_at) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(r), Some(s)) => later(r, s),
    }
}

/// Contract 3.5: tickets created in the last 90 days that are not resolved,
/// or resolved with activity in the last 7 days. (The relay doesn't say when
/// a ticket was resolved, so its latest reply or creation time stands in.)
pub fn should_refresh(t: &Ticket, now: u64) -> bool {
    const DAY: u64 = 86_400;
    let age = |iso: &str| parse_iso(iso).map(|at| now.saturating_sub(at));
    // An unreadable creation time is treated as new, so the ticket isn't dropped by mistake.
    if age(&t.created_at).is_some_and(|a| a > 90 * DAY) {
        return false;
    }
    if t.status != Status::Resolved {
        return true;
    }
    let last = t.last_reply_at.as_deref().and_then(age).or_else(|| age(&t.created_at));
    last.is_some_and(|a| a <= 7 * DAY)
}

/// The shortened one-line preview of a message.
pub fn preview_of(message: &str) -> String {
    let one: Vec<&str> = message.split_whitespace().collect();
    one.join(" ").chars().take(80).collect()
}

/// What is kept on the PC (contract 3.3).
#[derive(Debug, Clone, PartialEq)]
pub struct Store {
    pub email: String,
    pub owner: String,
    pub tickets: Vec<Ticket>,
}

impl Store {
    pub fn new(owner: &str) -> Store {
        Store { email: String::new(), owner: owner.to_string(), tickets: Vec::new() }
    }

    pub fn to_json(&self) -> String {
        let tickets: Vec<Value> = self
            .tickets
            .iter()
            .map(|t| {
                json!({
                    "id": t.id, "token": t.token, "number": t.number, "created_at": t.created_at,
                    "preview": t.preview, "last_reply_at": t.last_reply_at, "seen_at": t.seen_at,
                    "status": t.status.key(), "synced": t.synced,
                })
            })
            .collect();
        json!({ "schema": 1, "email": self.email, "owner": self.owner, "tickets": tickets }).to_string()
    }

    /// Anything unreadable, or kept for another owner, is an empty store.
    pub fn from_json(text: &str, owner: &str) -> Store {
        let empty = Store::new(owner);
        let Ok(v) = serde_json::from_str::<Value>(text) else { return empty };
        if v.get("schema").and_then(Value::as_u64) != Some(1) || v.get("owner").and_then(Value::as_str) != Some(owner) {
            return empty;
        }
        let s = |t: &Value, k: &str| t.get(k).and_then(Value::as_str).map(str::to_string);
        let mut tickets = Vec::new();
        for t in v.get("tickets").and_then(Value::as_array).into_iter().flatten() {
            let (Some(id), Some(token), Some(number)) = (s(t, "id"), s(t, "token"), t.get("number").and_then(Value::as_u64)) else { continue };
            tickets.push(Ticket {
                id,
                token,
                number,
                created_at: s(t, "created_at").unwrap_or_default(),
                preview: s(t, "preview").unwrap_or_default().chars().take(80).collect(),
                last_reply_at: s(t, "last_reply_at"),
                seen_at: s(t, "seen_at"),
                status: s(t, "status").and_then(|x| Status::parse(&x)).unwrap_or(Status::Open),
                synced: t.get("synced").and_then(Value::as_bool).unwrap_or(true),
            });
        }
        tickets.truncate(MAX_TICKETS);
        Store { email: s(&v, "email").unwrap_or_default().chars().take(MAX_EMAIL).collect(), owner: owner.to_string(), tickets }
    }

    /// A new ticket goes first; the list keeps the newest 50.
    pub fn add(&mut self, c: &Created, message: &str) {
        self.tickets.retain(|t| t.id != c.ticket_id);
        self.tickets.insert(
            0,
            Ticket {
                id: c.ticket_id.clone(),
                token: c.token.clone(),
                number: c.number,
                created_at: c.created_at.clone(),
                preview: preview_of(message),
                last_reply_at: None,
                seen_at: None,
                status: Status::Open,
                synced: true,
            },
        );
        self.tickets.truncate(MAX_TICKETS);
    }

    pub fn unread_count(&self) -> usize {
        self.tickets.iter().filter(|t| unread(t)).count()
    }

    /// Opening a ticket marks its latest reply as seen.
    pub fn mark_seen(&mut self, id: &str) {
        if let Some(t) = self.tickets.iter_mut().find(|t| t.id == id) {
            t.seen_at = t.last_reply_at.clone();
        }
    }

    /// Removes the email and every ticket (the owner stays).
    pub fn clear(&mut self) {
        self.email.clear();
        self.tickets.clear();
    }

    /// The tickets to ask about now (at most 20). Empty means no network call.
    pub fn refresh_set(&self, now: u64) -> Vec<&Ticket> {
        self.tickets.iter().filter(|t| should_refresh(t, now)).take(MAX_LIST).collect()
    }

    /// Applies a status answer. A failed or unknown item leaves its ticket as it was.
    pub fn apply(&mut self, items: &[ListItem]) {
        for item in items {
            let Ok(u) = &item.result else { continue };
            if let Some(t) = self.tickets.iter_mut().find(|t| t.id == item.id) {
                t.status = u.status;
                t.last_reply_at = u.last_reply_at.clone();
            }
        }
    }
}

/// The body of `POST /v1/tickets` (1 to 20 tickets).
pub fn list_body(tickets: &[&Ticket]) -> String {
    let list: Vec<Value> = tickets.iter().take(MAX_LIST).map(|t| json!({ "id": t.id, "token": t.token, "number": t.number })).collect();
    json!({ "tickets": list }).to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub status: Status,
    pub last_reply_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    pub id: String,
    /// Err holds the relay's per-item error ("invalid" or "unavailable").
    pub result: Result<Update, String>,
}

pub fn parse_list(text: &str) -> Option<Vec<ListItem>> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("ok")? != &Value::Bool(true) {
        return None;
    }
    let mut out = Vec::new();
    for t in v.get("tickets")?.as_array()? {
        let Some(id) = t.get("id").and_then(Value::as_str) else { continue };
        let result = if t.get("ok") == Some(&Value::Bool(true)) {
            match t.get("status").and_then(Value::as_str).and_then(Status::parse) {
                Some(status) => Ok(Update { status, last_reply_at: t.get("last_reply_at").and_then(Value::as_str).map(str::to_string) }),
                None => Err("invalid".to_string()),
            }
        } else {
            Err(t.get("error").and_then(Value::as_str).unwrap_or("invalid").to_string())
        };
        out.push(ListItem { id: id.to_string(), result });
    }
    Some(out)
}

/// The body of `POST /v1/tickets/messages`.
pub fn messages_body(id: &str, token: &str) -> String {
    json!({ "id": id, "token": token }).to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub from_you: bool,
    pub text: String,
    pub at: String,
}

/// The messages and whether there are more than were returned.
pub fn parse_messages(text: &str) -> Option<(Vec<Message>, bool)> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("ok")? != &Value::Bool(true) {
        return None;
    }
    let mut out = Vec::new();
    for m in v.get("messages")?.as_array()? {
        let Some(body) = m.get("text").and_then(Value::as_str) else { continue };
        out.push(Message {
            from_you: m.get("from").and_then(Value::as_str) == Some("you"),
            text: body.to_string(),
            at: m.get("at").and_then(Value::as_str).unwrap_or("").to_string(),
        });
    }
    Some((out, v.get("more").and_then(Value::as_bool).unwrap_or(false)))
}

/// The conversation as text for a read-only box (CRLF line ends). `when`
/// turns a time in Unix seconds into text; an unreadable time shows nothing.
pub fn render_thread(messages: &[Message], when: &dyn Fn(u64) -> String) -> String {
    let mut out = String::new();
    for m in messages {
        let who = if m.from_you { tr_ctx("who wrote a message\u{4}You") } else { tr(SENDER) };
        let at = parse_iso(&m.at).map(when).unwrap_or_default();
        out.push_str(who);
        if !at.is_empty() {
            out.push_str("  \u{b7}  ");
            out.push_str(&at);
        }
        out.push_str("\r\n");
        out.push_str(&m.text.replace("\r\n", "\n").replace('\n', "\r\n"));
        out.push_str("\r\n\r\n");
    }
    out
}

/// The wait left from a request sent at `sent_at`, 0 when none.
pub fn cooldown_left(sent_at: Option<u64>, now: u64) -> u64 {
    match sent_at {
        Some(t) if now >= t => (t + COOLDOWN_SECS).saturating_sub(now),
        // The clock went back: don't lock the form for long.
        Some(_) => COOLDOWN_SECS,
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn created() -> Created {
        Created { ticket_id: "11111111-2222-3333-4444-555555555555".into(), number: 7, token: "ab".repeat(32), created_at: "2026-12-22T10:00:00Z".into() }
    }

    fn ticket(status: Status, created_at: &str, reply: Option<&str>, seen: Option<&str>) -> Ticket {
        Ticket {
            id: "i".into(),
            token: "t".into(),
            number: 1,
            created_at: created_at.into(),
            preview: String::new(),
            last_reply_at: reply.map(str::to_string),
            seen_at: seen.map(str::to_string),
            status,
            synced: true,
        }
    }

    #[test]
    fn check_trims_and_validates() {
        assert_eq!(check("  hi  ", " me@example.com ").unwrap(), ("hi".to_string(), "me@example.com".to_string()));
        assert_eq!(check(" \n ", "me@example.com"), Err(Problem::Empty));
        assert_eq!(check("hi", "  "), Err(Problem::NeedEmail));
        assert_eq!(check(&"a".repeat(MAX_MESSAGE + 1), "me@example.com"), Err(Problem::TooLong));
        assert!(check(&"a".repeat(MAX_MESSAGE), "me@example.com").is_ok());
    }

    #[test]
    fn email_rules() {
        for ok in ["me@example.com", "a.b+c@mail.example.co.uk"] {
            assert!(plausible_email(ok), "{ok}");
        }
        for bad in ["me", "me@", "@example.com", "me@example", "a b@example.com", "me@@example.com", "me@.com", "me@example.", "a@b@c.com", "a..b@example.com", "me@exa..mple.com", "me@example.com\n", "tab\t@example.com"] {
            assert!(!plausible_email(bad), "{bad}");
        }
        let long = format!("{}@example.com", "a".repeat(MAX_EMAIL));
        assert!(!plausible_email(&long));
        let edge = format!("{}@b.co", "a".repeat(MAX_EMAIL - 5));
        assert_eq!(edge.chars().count(), MAX_EMAIL);
        assert!(plausible_email(&edge));
    }

    #[test]
    fn create_body_has_the_contract_fields() {
        let v: Value = serde_json::from_str(&create_body("It \"breaks\"\nnow", "me@example.com", "2026.12.22", "Windows 11 26300", "rid")).unwrap();
        assert_eq!(v["app"], "windows");
        assert_eq!(v["platform"], "windows");
        assert_eq!(v["message"], "It \"breaks\"\nnow");
        assert_eq!(v["email"], "me@example.com");
        assert_eq!(v["version"], "2026.12.22");
        assert_eq!(v["os"], "Windows 11 26300");
        let long: Value = serde_json::from_str(&create_body("m", "e", "v", &"x".repeat(200), "r")).unwrap();
        assert_eq!(long["os"].as_str().unwrap().len(), MAX_OS);
        assert_eq!(v["request_id"], "rid");
        assert!(v.get("role").is_none());
    }

    #[test]
    fn create_answers() {
        let ok = r#"{"ok":true,"ticket_id":"u","number":123,"token":"tk","created_at":"2026-12-22T10:00:00Z"}"#;
        let c = parse_create(ok).unwrap();
        assert_eq!((c.ticket_id.as_str(), c.number, c.token.as_str(), c.created_at.as_str()), ("u", 123, "tk", "2026-12-22T10:00:00Z"));
        assert!(parse_create(r#"{"ok":false,"error":"x"}"#).is_none());
        assert!(parse_create(r#"{"ok":true,"ticket_id":"u"}"#).is_none());
        assert!(parse_create("not json").is_none());
        assert!(matches!(classify_create(200, ok), Outcome::Created(_)));
        assert_eq!(classify_create(200, "{}"), Outcome::Failed);
        assert_eq!(classify_create(429, r#"{"ok":false,"error":"slow_down","retry_after":300}"#), Outcome::Wait(300));
        assert_eq!(classify_create(429, "x"), Outcome::Wait(COOLDOWN_SECS));
        assert_eq!(classify_create(429, r#"{"retry_after":0}"#), Outcome::Wait(1));
        for s in [400, 403, 413, 500, 502, 503] {
            assert_eq!(classify_create(s, ok), Outcome::Failed);
        }
    }

    #[test]
    fn list_round_trip() {
        let t = ticket(Status::Open, "2026-12-22T10:00:00Z", None, None);
        let v: Value = serde_json::from_str(&list_body(&[&t])).unwrap();
        assert_eq!(v["tickets"][0]["id"], "i");
        assert_eq!(v["tickets"][0]["number"], 1);
        let answer = r#"{"ok":true,"tickets":[
            {"id":"a","ok":true,"number":1,"app":"windows","status":"waiting","created_at":"x","last_reply_at":"2026-12-23T08:00:00Z"},
            {"id":"b","ok":false,"error":"unavailable"},
            {"id":"c","ok":true,"status":"weird"},
            {"ok":true,"status":"open"}]}"#;
        let items = parse_list(answer).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].result, Ok(Update { status: Status::Waiting, last_reply_at: Some("2026-12-23T08:00:00Z".into()) }));
        assert_eq!(items[1].result, Err("unavailable".into()));
        assert_eq!(items[2].result, Err("invalid".into()));
        assert!(parse_list("{}").is_none());
        assert!(parse_list(r#"{"ok":true}"#).is_none());
    }

    #[test]
    fn list_body_is_capped_at_twenty() {
        let t = ticket(Status::Open, "", None, None);
        let many: Vec<&Ticket> = (0..30).map(|_| &t).collect();
        let v: Value = serde_json::from_str(&list_body(&many)).unwrap();
        assert_eq!(v["tickets"].as_array().unwrap().len(), MAX_LIST);
    }

    #[test]
    fn messages_parse_and_render() {
        let a = r#"{"ok":true,"messages":[
            {"id":"1","from":"you","text":"Help\nme","at":"2026-12-22T10:00:00Z"},
            {"id":"2","from":"support","text":"Try this","at":"2026-12-22T11:30:00Z"},
            {"id":"3","from":"support"}],"more":true}"#;
        let (m, more) = parse_messages(a).unwrap();
        assert!(more);
        assert_eq!(m.len(), 2);
        assert!(m[0].from_you && !m[1].from_you);
        let text = render_thread(&m, &|s| format!("t{s}"));
        assert!(text.starts_with("You  \u{b7}  t1797933600\r\nHelp\r\nme\r\n\r\n"), "{text:?}");
        assert!(text.contains("Mecres Support"));
        assert!(text.replace("\r\n", "").find('\n').is_none());
        assert!(parse_messages(r#"{"ok":false}"#).is_none());
        assert!(parse_messages("zzz").is_none());
        // An unreadable time shows no time.
        let (m2, _) = parse_messages(r#"{"ok":true,"messages":[{"from":"you","text":"x","at":"junk"}]}"#).unwrap();
        assert_eq!(render_thread(&m2, &|_| "T".into()), "You\r\nx\r\n\r\n");
    }

    #[test]
    fn iso_times() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2026-12-22T10:00:00Z"), Some(1_797_933_600));
        assert_eq!(parse_iso("2026-12-22T10:00:00.123+00:00"), Some(1_797_933_600));
        assert_eq!(parse_iso("2024-02-29T00:00:00Z"), Some(1_709_164_800));
        for bad in ["", "junk", "2026-13-01T00:00:00Z", "2026-12-22", "2026/12/22T10:00:00Z", "2026-12-2xT10:00:00Z"] {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
        assert_eq!(date_text("2026-12-22T10:00:00Z"), "22 Dec 2026");
        assert_eq!(date_text("junk"), "");
    }

    #[test]
    fn unread_rule() {
        let r = Some("2026-12-23T08:00:00Z");
        assert!(!unread(&ticket(Status::Open, "", None, None)));
        assert!(!unread(&ticket(Status::Open, "", None, Some("2026-12-23T08:00:00Z"))));
        assert!(unread(&ticket(Status::Open, "", r, None)));
        assert!(unread(&ticket(Status::Open, "", r, Some("2026-12-22T08:00:00Z"))));
        assert!(!unread(&ticket(Status::Open, "", r, r)));
        assert!(!unread(&ticket(Status::Open, "", r, Some("2026-12-24T00:00:00Z"))));
        // Different spellings of the same moment are not "later".
        assert!(!unread(&ticket(Status::Open, "", Some("2026-12-23T08:00:00Z"), Some("2026-12-23T08:00:00.000Z"))));
    }

    #[test]
    fn refresh_rule() {
        let now = parse_iso("2026-12-22T10:00:00Z").unwrap();
        let day = 86_400;
        let iso = |ago: u64| {
            let t = now - ago;
            // Build an ISO string from seconds by testing known anchors.
            let days = t / day;
            let mut y = 1970;
            let mut d = days;
            loop {
                let len = if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) { 366 } else { 365 };
                if d < len {
                    break;
                }
                d -= len;
                y += 1;
            }
            let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
            let ml = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
            let mut m = 0;
            while d >= ml[m] {
                d -= ml[m];
                m += 1;
            }
            let s = t % day;
            format!("{y:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", m + 1, d + 1, s / 3600, s % 3600 / 60, s % 60)
        };
        assert_eq!(parse_iso(&iso(5 * day)), Some(now - 5 * day));
        assert!(should_refresh(&ticket(Status::Open, &iso(5 * day), None, None), now));
        assert!(should_refresh(&ticket(Status::Waiting, &iso(89 * day), None, None), now));
        assert!(!should_refresh(&ticket(Status::Open, &iso(91 * day), None, None), now));
        assert!(should_refresh(&ticket(Status::Resolved, &iso(30 * day), Some(&iso(2 * day)), None), now));
        assert!(!should_refresh(&ticket(Status::Resolved, &iso(30 * day), Some(&iso(8 * day)), None), now));
        assert!(should_refresh(&ticket(Status::Resolved, &iso(3 * day), None, None), now));
        assert!(!should_refresh(&ticket(Status::Resolved, &iso(20 * day), None, None), now));
        // An unreadable creation time is kept.
        assert!(should_refresh(&ticket(Status::Open, "junk", None, None), now));
    }

    #[test]
    fn store_round_trip_and_newest_first() {
        let mut s = Store::new(OWNER);
        s.email = "me@example.com".into();
        s.add(&created(), "  Hello\n  there  ");
        assert_eq!(s.tickets[0].preview, "Hello there");
        let back = Store::from_json(&s.to_json(), OWNER);
        assert_eq!(back, s);
        // The same ticket again doesn't duplicate.
        s.add(&created(), "again");
        assert_eq!(s.tickets.len(), 1);
    }

    #[test]
    fn store_keeps_newest_fifty() {
        let mut s = Store::new(OWNER);
        for i in 0..60u64 {
            let mut c = created();
            c.ticket_id = format!("id{i}");
            c.number = i;
            s.add(&c, "x");
        }
        assert_eq!(s.tickets.len(), MAX_TICKETS);
        assert_eq!(s.tickets[0].number, 59);
        let mut raw: Value = serde_json::from_str(&s.to_json()).unwrap();
        let first = raw["tickets"][0].clone();
        raw["tickets"] = Value::Array(vec![first; 70]);
        assert_eq!(Store::from_json(&raw.to_string(), OWNER).tickets.len(), MAX_TICKETS);
    }

    #[test]
    fn store_bad_data_is_empty() {
        let mut s = Store::new(OWNER);
        s.email = "me@example.com".into();
        s.add(&created(), "x");
        let good = s.to_json();
        for bad in ["", "null", "[]", "{", "{\"schema\":2}", "\u{0}\u{1}", "{\"schema\":1,\"owner\":\"local\",\"tickets\":5}"] {
            let r = Store::from_json(bad, OWNER);
            assert!(r.tickets.is_empty(), "{bad}");
            assert_eq!(r.owner, OWNER);
        }
        // Another owner's data is not shown.
        let other = Store::from_json(&good, "member:3");
        assert!(other.tickets.is_empty() && other.email.is_empty());
        assert_eq!(other.owner, "member:3");
        // A broken ticket is skipped, the rest stay.
        let mixed = r#"{"schema":1,"email":"a@b.co","owner":"local","tickets":[{"id":"x"},{"id":"y","token":"t","number":2}]}"#;
        let r = Store::from_json(mixed, OWNER);
        assert_eq!(r.tickets.len(), 1);
        assert_eq!(r.tickets[0].status, Status::Open);
        assert_eq!(r.email, "a@b.co");
    }

    #[test]
    fn mark_seen_clear_and_apply() {
        let mut s = Store::new(OWNER);
        s.add(&created(), "x");
        let id = s.tickets[0].id.clone();
        let items = vec![
            ListItem { id: id.clone(), result: Ok(Update { status: Status::Waiting, last_reply_at: Some("2026-12-23T08:00:00Z".into()) }) },
            ListItem { id: "other".into(), result: Err("invalid".into()) },
        ];
        s.apply(&items);
        assert_eq!(s.tickets[0].status, Status::Waiting);
        assert_eq!(s.unread_count(), 1);
        s.mark_seen(&id);
        assert_eq!(s.unread_count(), 0);
        // A later reply is unread again; a failed item changes nothing.
        s.apply(&[ListItem { id: id.clone(), result: Ok(Update { status: Status::Open, last_reply_at: Some("2026-12-24T08:00:00Z".into()) }) }]);
        assert_eq!(s.unread_count(), 1);
        s.apply(&[ListItem { id: id.clone(), result: Err("unavailable".into()) }]);
        assert_eq!(s.unread_count(), 1);
        s.email = "me@example.com".into();
        s.clear();
        assert!(s.tickets.is_empty() && s.email.is_empty() && s.owner == OWNER);
    }

    #[test]
    fn refresh_set_is_empty_without_open_tickets() {
        let now = parse_iso("2026-12-22T10:00:00Z").unwrap();
        let mut s = Store::new(OWNER);
        assert!(s.refresh_set(now).is_empty());
        s.add(&created(), "x");
        assert_eq!(s.refresh_set(now).len(), 1);
        s.tickets[0].status = Status::Resolved;
        s.tickets[0].created_at = "2026-10-01T00:00:00Z".into();
        assert!(s.refresh_set(now).is_empty());
    }

    #[test]
    fn cooldown() {
        assert_eq!(cooldown_left(None, 1000), 0);
        assert_eq!(cooldown_left(Some(1000), 1000), COOLDOWN_SECS);
        assert_eq!(cooldown_left(Some(1000), 1060), 60);
        assert_eq!(cooldown_left(Some(1000), 1120), 0);
        assert_eq!(cooldown_left(Some(1000), 5000), 0);
        assert_eq!(cooldown_left(Some(2000), 1000), COOLDOWN_SECS);
        assert_eq!(wait_text(120), "You can send another request in 2 min.");
        assert_eq!(wait_text(61), "You can send another request in 2 min.");
        assert_eq!(wait_text(1), "You can send another request in 1 min.");
        assert_eq!(sent_text(42), "Sent. Your ticket number is 42.");
    }
}
