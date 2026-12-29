//! The in-app feedback form: what may be sent, and the request body.
//!
//! Unlike usage data (see `telemetry`), feedback is text the person typed
//! and chose to send by pressing Send, so it is not filtered. It is only
//! trimmed and capped. Feedback and mood ratings go to PostHog (EU) as
//! `survey sent` events for two headless PostHog surveys. No person profile.
//! The rules shared by every Mecres product: Mecres-Support-Relay
//! `docs/FEEDBACK.md`.
//! Support requests do not go here: they go to the support relay (see `support`).

use serde_json::json;
use crate::i18n::n_;

use crate::outtray::Item;

/// Which form the text came from. Only feedback goes to PostHog now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Feedback,
}

impl Kind {
    /// The PostHog event name. Feedback is a survey response.
    pub fn event(self) -> &'static str {
        match self {
            Kind::Feedback => "survey sent",
        }
    }
}

/// The two headless PostHog surveys in the Windows project (410479).
pub const FEEDBACK_SURVEY_ID: &str = "01a29a61-05d1-0000-3c64-836d5df74172";
pub const RATING_SURVEY_ID: &str = "01a29a63-f534-0000-4d11-bab091a9d468";
pub const Q_RATING: &str = "1281fb14-d38d-4e91-836c-cd95cc186442";
pub const Q_CATEGORY: &str = "5a0c7b3e-8f1d-4c62-9b7a-2e4d6f8a1c35";
pub const Q_MESSAGE: &str = "7db2e846-2fab-426e-a593-cc825af1a5f2";
pub const Q_EMAIL: &str = "3f7f4b89-abd5-4965-b1dd-285aa74c2fa0";

/// What the feedback is about. The English text is what is sent; the form
/// shows it with `i18n::tr`.
pub const CATEGORIES: [&str; 6] = [
    n_("Something isn't working"),
    n_("Speed or battery"),
    n_("Feature request"),
    n_("Design or ease of use"),
    n_("General comment"),
    n_("Other"),
];
/// Picked until the person picks another.
pub const DEFAULT_CATEGORY: usize = 4;

/// "Windows 11 26300", from the build number.
pub fn os_label(build: u32) -> String {
    format!("Windows {} {build}", if build >= 22000 { 11 } else { 10 })
}

/// The two-smiley mood answer: happy or angry (the same in every Mecres app).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rating {
    Up,
    Down,
}

impl Rating {
    /// The choice text stored in the survey response (English, always).
    pub fn answer(self) -> &'static str {
        match self {
            Rating::Up => "Happy",
            Rating::Down => "Angry",
        }
    }

    /// The same, to show, in the language in use.
    pub fn label(self) -> &'static str {
        match self {
            Rating::Up => crate::i18n::tr_ctx("mood\u{4}Happy"),
            Rating::Down => crate::i18n::tr_ctx("mood\u{4}Angry"),
        }
    }

    pub fn parse(s: &str) -> Option<Rating> {
        [Rating::Up, Rating::Down].into_iter().find(|r| r.answer() == s)
    }
}

/// The app and OS versions that go with every response.
#[derive(Debug, Clone, Copy)]
pub struct Versions<'a> {
    pub app: &'a str,
    pub os: &'a str,
    pub origin: crate::wire::Origin,
}

/// One `survey sent` event with its answers as (question id, text, answer);
/// a question with no answer is listed but not answered.
fn survey(survey_id: &str, answers: &[(&str, &str, Option<&str>)], extra: &[(&str, &str)], distinct_id: &str, v: Versions) -> String {
    let mut props = json!({
        "$survey_id": survey_id,
        "$survey_submission_id": distinct_id,
        "$survey_completed": true,
        "$survey_questions": answers.iter().map(|(id, q, _)| json!({ "id": id, "question": q })).collect::<Vec<_>>(),
        "app_version": v.app,
        "os_version": v.os,
        "platform": "windows",
        "environment": v.origin.name(),
        "$internal_or_test_user": !v.origin.is_real_user(),
        "$process_person_profile": false,
    });
    for (id, _, a) in answers {
        if let Some(a) = a {
            props[format!("$survey_response_{id}")] = json!(a);
        }
    }
    for (k, val) in extra {
        props[*k] = json!(val);
    }
    let mut event = json!({ "api_key": TOKEN, "event": "survey sent", "distinct_id": distinct_id, "properties": props });
    // Our ids are a prefix and a UUID. PostHog keeps one event per UUID, so
    // one that arrived although its answer was lost doesn't count twice.
    if let Some(id) = distinct_id.get(3..).filter(|id| crate::wire::valid_install_id(id)) {
        event["uuid"] = json!(id);
    }
    event.to_string()
}

/// Puts the time the person sent it on a body, so one that is sent later (or
/// twice) counts for the right day.
pub fn stamp(body: &str, at: u64) -> String {
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(mut v) if v.is_object() => {
            v["timestamp"] = json!(crate::wire::iso8601(at));
            v.to_string()
        }
        _ => body.to_string(),
    }
}

const ASK_CATEGORY: &str = "What is your feedback about?";
const ASK_MESSAGE: &str = "What would you like to tell us?";

/// The JSON body for the rating survey. `detail` is the category and message,
/// only when the person pressed Send. The email never goes here.
pub fn rating_body(r: Rating, detail: Option<(&str, &str)>, distinct_id: &str, v: Versions) -> String {
    let answers = [
        (Q_RATING, "How is Resource Monitor working for you?", Some(r.answer())),
        (Q_CATEGORY, ASK_CATEGORY, detail.map(|d| d.0)),
        (Q_MESSAGE, ASK_MESSAGE, detail.map(|d| d.1)),
    ];
    survey(RATING_SURVEY_ID, &answers, &[], distinct_id, v)
}

/// One opening of the form, after a tap on Happy or Angry or without one. It
/// makes sure a tap gives exactly one rating response.
#[derive(Debug, Default)]
pub struct Tap(Option<Rating>);

impl Tap {
    pub fn new(r: Option<Rating>) -> Tap {
        Tap(r)
    }

    /// What Send posts: the feedback response and, after a tap, the rating
    /// response to post once the first was accepted.
    pub fn submit(&self, fb: Feedback, ids: (String, String), at: u64, v: Versions) -> Item {
        let rating = self.0.map(|r| (r, ids.1));
        Item { at, app: v.app.into(), os: v.os.into(), feedback: Some(fb), feedback_id: Some(ids.0), rating }
    }

    /// The feedback was accepted or is kept, and the rating goes with it.
    pub fn submitted(&mut self) {
        self.0 = None;
    }

    /// The form closed: the rating alone, if it hasn't gone yet.
    pub fn close(&mut self, id: String, at: u64, v: Versions) -> Option<Item> {
        let rating = Some((self.0.take()?, id));
        Some(Item { at, app: v.app.into(), os: v.os.into(), feedback: None, feedback_id: None, rating })
    }
}

/// PostHog's EU ingestion host.
pub const HOST: &str = "eu.i.posthog.com";
pub const PATH: &str = "/capture/";
/// The project token. It only allows adding events, and is meant to ship in apps.
pub const TOKEN: &str = "phc_pMnQ23jFdwk4jb6p8CiqHiqjQEoDNoobCuAFtX7jux92";
pub const MAX_MESSAGE: usize = 2000;
pub const MAX_EMAIL: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct Feedback {
    /// One of `CATEGORIES`.
    pub category: &'static str,
    pub message: String,
    /// Empty when the person left it blank.
    pub email: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    Empty,
    BadEmail,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Problem::Empty => crate::i18n::tr("Please write your feedback first."),
            Problem::BadEmail => crate::i18n::tr("That email address doesn't look right. Fix it or leave it blank."),
        }
    }
}

/// Trims, caps the length, and checks the email (optional).
pub fn check(_kind: Kind, category: usize, message: &str, email: &str) -> Result<Feedback, Problem> {
    let message: String = message.trim().chars().take(MAX_MESSAGE).collect();
    if message.is_empty() {
        return Err(Problem::Empty);
    }
    let email = email.trim();
    if !email.is_empty() && !plausible_email(email) {
        return Err(Problem::BadEmail);
    }
    let category = CATEGORIES.get(category).copied().unwrap_or(CATEGORIES[DEFAULT_CATEGORY]);
    Ok(Feedback { category, message, email: email.to_string() })
}

fn plausible_email(e: &str) -> bool {
    if e.len() > MAX_EMAIL || e.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    match e.split_once('@') {
        Some((user, host)) => !user.is_empty() && !host.contains('@') && host.contains('.') && !host.starts_with('.') && !host.ends_with('.'),
        None => false,
    }
}

/// The JSON body for PostHog's /capture/: a response to the feedback survey.
/// `distinct_id` is random per send, so separate messages can't be linked.
pub fn body(kind: Kind, fb: &Feedback, distinct_id: &str, v: Versions) -> String {
    let email = (!fb.email.is_empty()).then_some(fb.email.as_str());
    let answers = [
        (Q_CATEGORY, ASK_CATEGORY, Some(fb.category)),
        (Q_MESSAGE, ASK_MESSAGE, Some(fb.message.as_str())),
        (Q_EMAIL, "Your email (optional, only if you want a reply)", email),
    ];
    let mut extra = vec![("message", fb.message.as_str())];
    extra.extend(email.map(|e| ("email", e)));
    debug_assert_eq!(kind.event(), "survey sent");
    survey(FEEDBACK_SURVEY_ID, &answers, &extra, distinct_id, v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const V: Versions = Versions { app: "2026.12.22", os: "Windows 11 26300", origin: crate::wire::Origin::Internal };

    fn check_(message: &str, email: &str) -> Result<Feedback, Problem> {
        check(Kind::Feedback, DEFAULT_CATEGORY, message, email)
    }

    fn ids() -> (String, String) {
        ("f".into(), "r".into())
    }

    fn props(body: &str) -> Value {
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["event"], "survey sent");
        assert_eq!(v["api_key"], TOKEN);
        let p = v["properties"].clone();
        assert_eq!(p["app_version"], "2026.12.22");
        assert_eq!(p["os_version"], "Windows 11 26300");
        assert_eq!(p["$process_person_profile"], false);
        p
    }

    fn answer<'a>(p: &'a Value, q: &str) -> Option<&'a str> {
        p.get(format!("$survey_response_{q}")).and_then(Value::as_str)
    }

    #[test]
    fn blank_message_is_refused() {
        assert_eq!(check_("  \n ", ""), Err(Problem::Empty));
    }

    #[test]
    fn message_is_trimmed_and_capped() {
        let fb = check_(&format!("  {}  ", "a".repeat(MAX_MESSAGE + 50)), "").unwrap();
        assert_eq!(fb.message.chars().count(), MAX_MESSAGE);
    }

    #[test]
    fn email_is_optional_but_checked() {
        assert!(check_("hi", "").is_ok());
        assert!(check_("hi", " me@example.com ").is_ok());
        for bad in ["me", "me@", "@example.com", "me@example", "a b@example.com", "me@@example.com", "me@.com"] {
            assert_eq!(check_("hi", bad), Err(Problem::BadEmail), "{bad}");
        }
    }

    #[test]
    fn categories_are_the_shared_six() {
        assert_eq!(
            CATEGORIES,
            ["Something isn't working", "Speed or battery", "Feature request", "Design or ease of use", "General comment", "Other"]
        );
        assert_eq!(check_("hi", "").unwrap().category, "General comment");
        assert_eq!(check(Kind::Feedback, 2, "hi", "").unwrap().category, "Feature request");
        assert_eq!(check(Kind::Feedback, 99, "hi", "").unwrap().category, "General comment");
    }

    #[test]
    fn os_names_the_windows_release() {
        assert_eq!(os_label(26300), "Windows 11 26300");
        assert_eq!(os_label(22000), "Windows 11 22000");
        assert_eq!(os_label(19045), "Windows 10 19045");
    }

    #[test]
    fn feedback_response_has_category_message_and_email() {
        let fb = check(Kind::Feedback, 0, "It \"crashes\"\nsometimes", "me@example.com").unwrap();
        let p = props(&body(Kind::Feedback, &fb, "id-1", V));
        assert_eq!(p["$survey_id"], FEEDBACK_SURVEY_ID);
        assert_eq!(answer(&p, Q_CATEGORY), Some("Something isn't working"));
        assert_eq!(answer(&p, Q_MESSAGE), Some("It \"crashes\"\nsometimes"));
        assert_eq!(answer(&p, Q_EMAIL), Some("me@example.com"));
        assert_eq!(p["message"], "It \"crashes\"\nsometimes");
        assert_eq!(p["email"], "me@example.com");
        let p = props(&body(Kind::Feedback, &check_("hi", "").unwrap(), "id", V));
        assert!(p.get("email").is_none() && answer(&p, Q_EMAIL).is_none());
    }

    #[test]
    fn a_tap_then_send_gives_one_of_each_and_no_email_in_the_rating() {
        let mut tap = Tap::new(Some(Rating::Down));
        let fb = check(Kind::Feedback, 1, "slow", "me@example.com").unwrap();
        let mut item = tap.submit(fb, ids(), 1, V);
        assert!(item.answered(crate::wire::Outcome::Sent));
        let rating = item.body(V.origin).unwrap();
        assert!(!rating.contains("me@example.com") && !rating.contains(Q_EMAIL));
        let p = props(&rating);
        assert_eq!(p["$survey_id"], RATING_SURVEY_ID);
        assert_eq!(p["$survey_submission_id"], "r");
        assert_eq!(answer(&p, Q_RATING), Some("Angry"));
        assert_eq!(answer(&p, Q_CATEGORY), Some("Speed or battery"));
        assert_eq!(answer(&p, Q_MESSAGE), Some("slow"));
        tap.submitted();
        assert!(tap.close("c".into(), 1, V).is_none(), "never a second rating response");
    }

    #[test]
    fn closing_without_sending_gives_the_rating_alone_once() {
        let mut tap = Tap::new(Some(Rating::Up));
        let p = props(&tap.close("c".into(), 1, V).unwrap().body(V.origin).unwrap());
        assert_eq!(answer(&p, Q_RATING), Some("Happy"));
        assert!(answer(&p, Q_CATEGORY).is_none() && answer(&p, Q_MESSAGE).is_none());
        assert!(tap.close("c".into(), 1, V).is_none());
    }

    #[test]
    fn a_failed_send_still_counts_the_rating_on_close() {
        let mut tap = Tap::new(Some(Rating::Up));
        let _ = tap.submit(check_("x", "").unwrap(), ids(), 1, V);
        assert!(tap.close("c".into(), 1, V).is_some());
    }

    #[test]
    fn without_a_tap_only_feedback_is_sent() {
        let mut tap = Tap::new(None);
        assert!(tap.submit(check_("x", "").unwrap(), ids(), 1, V).rating.is_none());
        assert!(tap.close("c".into(), 1, V).is_none());
    }

    #[test]
    fn no_support_event_is_built_here() {
        // Support requests go to the relay, never to PostHog as an event.
        let src = include_str!("feedback.rs");
        let (code, _) = src.split_once("#[cfg(test)]").unwrap();
        assert!(!code.contains(&["support", "_requested"].concat()));
        assert_eq!(Kind::Feedback.event(), "survey sent");
    }
}
