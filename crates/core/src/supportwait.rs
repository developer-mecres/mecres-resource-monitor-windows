//! A support request that couldn't be sent, waiting to go by itself.
//!
//! The service knows a request id again for 24 hours, so one that did arrive
//! without the app hearing of it can't become a second ticket. After
//! `RESEND_SECS` it is no longer sent by itself: its text goes back into the
//! form, for the person to decide. At most one waits. The text is never logged.

use serde_json::{json, Value as J};

use crate::support::{self as sup, Created, Outcome};
use crate::wire::valid_install_id;

const FORMAT: u64 = 1;
pub const RESEND_SECS: u64 = 20 * 3600;
/// Text that couldn't be sent is kept for the form this long.
pub const KEEP_SECS: u64 = 30 * 24 * 3600;
pub const FILE_MAX_BYTES: u64 = 64 * 1024;

/// Shown with `i18n::tr`.
pub const SAVED: &str = crate::i18n::n_("Saved. It will be sent by itself when you're online, and then appears in My tickets.");
pub const HELD: &str = crate::i18n::n_("Your support message couldn't be sent. Open Contact support: the text is still there.");

#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    /// When this id was first sent.
    pub at: u64,
    pub id: String,
    pub message: String,
    pub email: String,
    pub app: String,
    pub os: String,
    /// No longer sent by itself.
    pub held: bool,
}

/// What an answer to a request that waited means.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Arrived(Created),
    /// Try again, not before this many seconds.
    Again(u64),
    /// Trying again won't change it.
    Refused,
}

/// Whether trying later can help: no answer, a busy service, or a sign-in
/// page of a hotel's Wi-Fi that answered instead of it.
pub fn worth_waiting(status: Option<u16>) -> bool {
    matches!(status, None | Some(0..=399 | 408 | 429 | 500..=599))
}

pub fn next(answer: Option<(u16, &str)>) -> Next {
    let Some((status, body)) = answer else { return Next::Again(0) };
    match sup::classify_create(status, body) {
        Outcome::Created(c) => Next::Arrived(c),
        Outcome::Wait(secs) => Next::Again(secs),
        Outcome::Failed if worth_waiting(Some(status)) => Next::Again(0),
        Outcome::Failed => Next::Refused,
    }
}

impl Waiting {
    /// It may go by itself. When the clock was set back its age isn't known,
    /// so it may not.
    pub fn may_send(&self, now: u64) -> bool {
        !self.held && now.checked_sub(self.at).is_some_and(|age| age < RESEND_SECS)
    }

    pub fn expired(&self, now: u64) -> bool {
        now.saturating_sub(self.at) > KEEP_SECS
    }

    pub fn body(&self) -> String {
        sup::create_body(&self.message, &self.email, &self.app, &self.os, &self.id)
    }

    pub fn encode(&self) -> String {
        json!({ "format": FORMAT, "at": self.at, "id": self.id, "message": self.message, "email": self.email,
            "app": self.app, "os": self.os, "held": self.held })
        .to_string()
    }

    /// None when it is damaged or fails the checks the form makes.
    pub fn decode(text: &str) -> Option<Waiting> {
        let v: J = serde_json::from_str(text).ok()?;
        let s = |k: &str| v.get(k).and_then(J::as_str);
        if v.get("format")?.as_u64()? != FORMAT {
            return None;
        }
        let (message, email) = sup::check(s("message")?, s("email")?).ok()?;
        let label = |k: &str| s(k).unwrap_or("unknown").chars().filter(|c| !c.is_control()).take(sup::MAX_OS).collect();
        Some(Waiting {
            at: v.get("at")?.as_u64()?,
            id: s("id").filter(|i| valid_install_id(i))?.to_string(),
            message,
            email,
            app: label("app"),
            os: label("os"),
            held: v.get("held")?.as_bool()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one() -> Waiting {
        Waiting {
            at: 1000,
            id: "00000000-0000-4000-8000-000000000001".into(),
            message: "It \"broke\"\nagain".into(),
            email: "me@example.com".into(),
            app: "2026.12.25".into(),
            os: "Windows 11".into(),
            held: false,
        }
    }

    #[test]
    fn it_is_read_back_as_it_was_and_damage_is_noticed() {
        let w = one();
        assert_eq!(Waiting::decode(&w.encode()), Some(w.clone()));
        let t = w.encode();
        for bad in ["", "{}", &t[..t.len() / 2], &t.replace("\"format\":1", "\"format\":2"), &t.replace("me@example.com", "nobody"), &t.replace("0000-4000", "x")] {
            assert_eq!(Waiting::decode(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_same_id_every_time_and_never_after_twenty_hours() {
        let mut w = one();
        assert!(w.body().contains(&w.id));
        assert!(w.may_send(1000) && w.may_send(1000 + RESEND_SECS - 1));
        assert!(!w.may_send(1000 + RESEND_SECS));
        assert!(!w.may_send(999), "the clock was set back");
        w.held = true;
        assert!(!w.may_send(1000));
        assert!(!w.expired(1000 + KEEP_SECS) && w.expired(1001 + KEEP_SECS) && !w.expired(0));
    }

    #[test]
    fn what_each_answer_means() {
        let ok = r#"{"ok":true,"ticket_id":"t","number":7,"token":"k","created_at":""}"#;
        assert!(matches!(next(Some((200, ok))), Next::Arrived(c) if c.number == 7));
        assert_eq!(next(None), Next::Again(0));
        assert_eq!(next(Some((503, ""))), Next::Again(0));
        assert_eq!(next(Some((200, "<html>Sign in to Wi-Fi"))), Next::Again(0));
        assert_eq!(next(Some((302, ""))), Next::Again(0));
        assert_eq!(next(Some((429, r#"{"retry_after":50}"#))), Next::Again(50));
        assert_eq!(next(Some((400, "{}"))), Next::Refused);
    }
}
