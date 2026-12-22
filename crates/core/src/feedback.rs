//! The in-app feedback and support forms: what may be sent, and the request body.
//!
//! Unlike usage data (see `telemetry`), feedback is text the person typed
//! and chose to send by pressing Send, so it is not filtered. It is only
//! trimmed and capped. Feedback and mood ratings go to PostHog (EU) as
//! `survey sent` events for two headless PostHog surveys; support requests
//! go as a `support_requested` event. No person profile in any case.

use serde_json::json;

/// Which form the text came from. Support needs an email, since we reply
/// by email; feedback does not.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Feedback,
    Support,
}

impl Kind {
    /// The PostHog event name. Feedback is a survey response.
    pub fn event(self) -> &'static str {
        match self {
            Kind::Feedback => "survey sent",
            Kind::Support => "support_requested",
        }
    }
}

/// The two headless PostHog surveys in the Windows project (410479).
pub const FEEDBACK_SURVEY_ID: &str = "01a29a61-05d1-0000-3c64-836d5df74172";
pub const RATING_SURVEY_ID: &str = "01a29a63-f534-0000-4d11-bab091a9d468";
pub const Q_RATING: &str = "1281fb14-d38d-4e91-836c-cd95cc186442";
pub const Q_MESSAGE: &str = "7db2e846-2fab-426e-a593-cc825af1a5f2";
pub const Q_EMAIL: &str = "3f7f4b89-abd5-4965-b1dd-285aa74c2fa0";

/// The two-smiley mood answer: happy or angry (the same in every Mecres app).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rating {
    Up,
    Down,
}

impl Rating {
    /// The choice text stored in the survey response.
    pub fn answer(self) -> &'static str {
        match self {
            Rating::Up => "Happy",
            Rating::Down => "Angry",
        }
    }
}

/// The JSON body for a thumbs rating: a `survey sent` event for the rating survey.
pub fn rating_body(r: Rating, distinct_id: &str, version: &str) -> String {
    let mut props = json!({
        "$survey_id": RATING_SURVEY_ID,
        "$survey_submission_id": distinct_id,
        "$survey_completed": true,
        "$survey_questions": [{ "id": Q_RATING, "question": "How is Resource Monitor working for you?" }],
        "app_version": version,
        "platform": "windows",
        "$process_person_profile": false,
    });
    props[format!("$survey_response_{Q_RATING}")] = json!(r.answer());
    json!({ "api_key": TOKEN, "event": "survey sent", "distinct_id": distinct_id, "properties": props }).to_string()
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
    pub message: String,
    /// Empty when the person left it blank.
    pub email: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Problem {
    Empty,
    BadEmail,
    /// A support request without an email: we couldn't reply.
    NeedEmail,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Problem::Empty => "Please write your feedback first.",
            Problem::BadEmail => "That email address doesn't look right. Fix it or leave it blank.",
            Problem::NeedEmail => "Please add your email so we can reply.",
        }
    }
}

/// Trims, caps the length, and checks the email (optional for feedback,
/// required for support).
pub fn check(kind: Kind, message: &str, email: &str) -> Result<Feedback, Problem> {
    let message: String = message.trim().chars().take(MAX_MESSAGE).collect();
    if message.is_empty() {
        return Err(Problem::Empty);
    }
    let email = email.trim();
    if email.is_empty() && kind == Kind::Support {
        return Err(Problem::NeedEmail);
    }
    if !email.is_empty() && !plausible_email(email) {
        return Err(Problem::BadEmail);
    }
    Ok(Feedback { message, email: email.to_string() })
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

/// The JSON body for PostHog's /capture/. `distinct_id` is random per send,
/// so separate messages can't be linked together.
pub fn body(kind: Kind, fb: &Feedback, distinct_id: &str, version: &str) -> String {
    let mut props = json!({
        "message": fb.message,
        "app_version": version,
        "platform": "windows",
        "$process_person_profile": false,
    });
    if !fb.email.is_empty() {
        props["email"] = json!(fb.email);
    }
    if kind == Kind::Feedback {
        // A response to the headless feedback survey.
        props["$survey_id"] = json!(FEEDBACK_SURVEY_ID);
        props["$survey_submission_id"] = json!(distinct_id);
        props["$survey_completed"] = json!(true);
        props["$survey_questions"] = json!([
            { "id": Q_MESSAGE, "question": "What would you like to tell us?" },
            { "id": Q_EMAIL, "question": "Your email (optional, only if you want a reply)" },
        ]);
        props[format!("$survey_response_{Q_MESSAGE}")] = json!(fb.message);
        if !fb.email.is_empty() {
            props[format!("$survey_response_{Q_EMAIL}")] = json!(fb.email);
        }
    }
    json!({ "api_key": TOKEN, "event": kind.event(), "distinct_id": distinct_id, "properties": props }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_message_is_refused() {
        assert_eq!(check(Kind::Feedback, "  \n ", ""), Err(Problem::Empty));
    }

    #[test]
    fn message_is_trimmed_and_capped() {
        let fb = check(Kind::Feedback, &format!("  {}  ", "a".repeat(MAX_MESSAGE + 50)), "").unwrap();
        assert_eq!(fb.message.chars().count(), MAX_MESSAGE);
    }

    #[test]
    fn email_is_optional_but_checked() {
        assert!(check(Kind::Feedback, "hi", "").is_ok());
        assert!(check(Kind::Feedback, "hi", " me@example.com ").is_ok());
        for bad in ["me", "me@", "@example.com", "me@example", "a b@example.com", "me@@example.com", "me@.com"] {
            assert_eq!(check(Kind::Feedback, "hi", bad), Err(Problem::BadEmail), "{bad}");
        }
    }

    #[test]
    fn body_has_the_event_and_no_person_profile() {
        let fb = check(Kind::Feedback, "It \"crashes\"\nsometimes", "me@example.com").unwrap();
        let v: serde_json::Value = serde_json::from_str(&body(Kind::Feedback, &fb, "id-1", "2026.12.21")).unwrap();
        assert_eq!(v["event"], "survey sent");
        assert_eq!(v["properties"]["$survey_id"], FEEDBACK_SURVEY_ID);
        assert_eq!(v["properties"][format!("$survey_response_{Q_MESSAGE}")], "It \"crashes\"\nsometimes");
        assert_eq!(v["properties"][format!("$survey_response_{Q_EMAIL}")], "me@example.com");
        assert_eq!(v["api_key"], TOKEN);
        assert_eq!(v["properties"]["message"], "It \"crashes\"\nsometimes");
        assert_eq!(v["properties"]["email"], "me@example.com");
        assert_eq!(v["properties"]["$process_person_profile"], false);
    }

    #[test]
    fn support_needs_an_email_and_has_its_own_event() {
        assert_eq!(check(Kind::Support, "help", ""), Err(Problem::NeedEmail));
        assert_eq!(check(Kind::Support, "help", "nope"), Err(Problem::BadEmail));
        let fb = check(Kind::Support, "help", "me@example.com").unwrap();
        let v: serde_json::Value = serde_json::from_str(&body(Kind::Support, &fb, "id", "1")).unwrap();
        assert_eq!(v["event"], "support_requested");
        assert_eq!(v["properties"]["email"], "me@example.com");
    }

    #[test]
    fn rating_goes_to_the_rating_survey() {
        for (r, text) in [(Rating::Up, "Happy"), (Rating::Down, "Angry")] {
            let v: serde_json::Value = serde_json::from_str(&rating_body(r, "id-9", "1")).unwrap();
            assert_eq!(v["event"], "survey sent");
            assert_eq!(v["properties"]["$survey_id"], RATING_SURVEY_ID);
            assert_eq!(v["properties"][format!("$survey_response_{Q_RATING}")], text);
            assert_eq!(v["properties"]["$process_person_profile"], false);
            assert!(v["properties"].get("message").is_none());
        }
    }

    #[test]
    fn support_is_not_a_survey() {
        let fb = check(Kind::Support, "help", "me@example.com").unwrap();
        let v: serde_json::Value = serde_json::from_str(&body(Kind::Support, &fb, "id", "1")).unwrap();
        assert!(v["properties"].get("$survey_id").is_none());
    }

    #[test]
    fn body_leaves_out_a_blank_email() {
        let v: serde_json::Value = serde_json::from_str(&body(Kind::Feedback, &check(Kind::Feedback, "hi", "").unwrap(), "id", "1")).unwrap();
        assert!(v["properties"].get("email").is_none());
    }
}
