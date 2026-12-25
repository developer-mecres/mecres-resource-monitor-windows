//! Feedback and ratings that couldn't be sent because there was no answer.
//! They wait on this PC and are sent later (`sendlater.rs` in the app).
//!
//! Only what the person chose to send gets here: feedback after Send, a
//! rating after a tap on Happy or Angry. The file holds the answers, not
//! ready-made requests; a request is built from checked answers each time.
//! The text is never logged.

use serde_json::{json, Value as J};

use crate::feedback::{self, Feedback, Kind, Rating, Versions, CATEGORIES};
use crate::wire::{valid_install_id, Origin, Outcome};

const FORMAT: u64 = 1;
pub const MAX_ITEMS: usize = 5;
pub const MAX_AGE_SECS: u64 = 7 * 24 * 3600;
/// Five of the longest messages fit, with every character escaped.
pub const FILE_MAX_BYTES: u64 = 128 * 1024;
const CLOCK_SLACK_SECS: u64 = 24 * 3600;

/// One press of Send, or one tap. A part is None once it is done.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// When the person sent it.
    pub at: u64,
    pub app: String,
    pub os: String,
    /// What was typed. Kept while the rating still waits, as the rating
    /// carries the category and message too.
    pub feedback: Option<Feedback>,
    /// The feedback itself still has to go, under this id.
    pub feedback_id: Option<String>,
    /// The rating and its id. It goes after the feedback.
    pub rating: Option<(Rating, String)>,
}

impl Item {
    pub fn done(&self) -> bool {
        self.feedback_id.is_none() && self.rating.is_none()
    }

    /// The next request to make; None when all has gone.
    pub fn body(&self, origin: Origin) -> Option<String> {
        let v = Versions { app: &self.app, os: &self.os, origin };
        let body = match (&self.feedback, &self.feedback_id, &self.rating) {
            (Some(fb), Some(id), _) => feedback::body(Kind::Feedback, fb, id, v),
            (fb, _, Some((r, id))) => feedback::rating_body(*r, fb.as_ref().map(|f| (f.category, f.message.as_str())), id, v),
            _ => return None,
        };
        Some(feedback::stamp(&body, self.at))
    }

    /// Takes in the answer to the last `body`. False: try again later.
    pub fn answered(&mut self, o: Outcome) -> bool {
        if o == Outcome::Retry {
            return false;
        }
        if self.feedback_id.take().is_none() {
            self.rating = None;
        }
        true
    }

    /// Sends all parts in order. The outcome of the first one says what to
    /// tell the person.
    pub fn send(&mut self, origin: Origin, post: &dyn Fn(&str) -> Option<u32>) -> Outcome {
        let mut first = None;
        while let Some(body) = self.body(origin) {
            let o = crate::wire::outcome(post(&body));
            first.get_or_insert(o);
            // Refused: its rating waits, so the form can still be sent again.
            if !self.answered(o) || o == Outcome::Drop {
                break;
            }
        }
        first.unwrap_or(Outcome::Sent)
    }

    /// Two copies of one item share an id.
    pub fn same(&self, other: &Item) -> bool {
        let r = |i: &Item| i.rating.as_ref().map(|r| r.1.clone());
        (self.feedback_id.is_some() && self.feedback_id == other.feedback_id) || (self.rating.is_some() && r(self) == r(other))
    }
}

/// Everything that waits, oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tray(Vec<Item>);

impl Tray {
    pub fn items(&self) -> &[Item] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Keeps one more. When full, a rating without text makes room; if there
    /// is none, the new one is refused (false).
    pub fn add(&mut self, item: Item) -> bool {
        if item.done() || self.0.iter().any(|i| i.same(&item)) {
            return true;
        }
        if self.0.len() >= MAX_ITEMS {
            let Some(i) = self.0.iter().position(|i| i.feedback_id.is_none()) else { return false };
            if item.feedback_id.is_none() {
                return false;
            }
            self.0.remove(i);
        }
        self.0.push(item);
        true
    }

    /// Takes `item` out again.
    pub fn remove(&mut self, item: &Item) {
        self.0.retain(|i| !i.same(item));
    }

    /// Replaces the items as they were (`before`) by what is left of them
    /// after a round of sending. True when something changed.
    pub fn sent(&mut self, before: &[Item], after: &[Item]) -> bool {
        let old = self.0.clone();
        for (b, a) in before.iter().zip(after) {
            if let Some(i) = self.0.iter_mut().find(|i| i.same(b)) {
                *i = a.clone();
            }
        }
        self.0.retain(|i| !i.done());
        self.0 != old
    }

    /// Forgets what is over a week old or from a wrong clock.
    pub fn expire(&mut self, now: u64) -> bool {
        let n = self.0.len();
        self.0.retain(|i| now.saturating_sub(i.at) <= MAX_AGE_SECS && i.at <= now.saturating_add(CLOCK_SLACK_SECS));
        self.0.len() != n
    }

    pub fn encode(&self) -> String {
        let items: Vec<J> = self.0.iter().map(|i| json!({
            "at": i.at, "app": i.app, "os": i.os,
            "category": i.feedback.as_ref().map(|f| f.category),
            "message": i.feedback.as_ref().map(|f| &f.message),
            "email": i.feedback.as_ref().map(|f| &f.email),
            "feedback_id": i.feedback_id,
            "rating": i.rating.as_ref().map(|r| r.0.answer()),
            "rating_id": i.rating.as_ref().map(|r| &r.1),
        })).collect();
        json!({ "format": FORMAT, "items": items }).to_string()
    }

    /// None when the file is damaged or of another version. An item that
    /// fails the checks the form makes is left out.
    pub fn decode(text: &str) -> Option<Tray> {
        let v: J = serde_json::from_str(text).ok()?;
        if v.get("format")?.as_u64()? != FORMAT {
            return None;
        }
        let mut t = Tray(v.get("items")?.as_array()?.iter().filter_map(item).filter(|i| !i.done()).collect());
        t.0.truncate(MAX_ITEMS);
        Some(t)
    }
}

fn item(v: &J) -> Option<Item> {
    let text = |k: &str| v.get(k).and_then(J::as_str);
    let id = |k: &str, prefix: &str| text(k).filter(|t| t.strip_prefix(prefix).is_some_and(valid_install_id)).map(str::to_string);
    let label = |k: &str| text(k).filter(|t| t.len() <= 40 && t.chars().all(|c| c.is_ascii_alphanumeric() || " .-_".contains(c))).unwrap_or("unknown").to_string();
    let feedback = match (text("category"), text("message")) {
        (Some(c), Some(m)) => {
            let c = CATEGORIES.iter().position(|x| *x == c)?;
            Some(feedback::check(Kind::Feedback, c, m, text("email").unwrap_or("")).ok()?)
        }
        _ => None,
    };
    let feedback_id = id("feedback_id", "fb-").filter(|_| feedback.is_some());
    let rating = text("rating").and_then(Rating::parse).zip(id("rating_id", "rt-"));
    Some(Item { at: v.get("at")?.as_u64()?, app: label("app"), os: label("os"), feedback, feedback_id, rating })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const NOW: u64 = 1_800_000_000;

    fn uid(n: usize) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }

    fn both(n: usize) -> Item {
        Item { rating: Some((Rating::Down, format!("rt-{}", uid(n)))), ..only_text(n) }
    }

    fn only_text(n: usize) -> Item {
        Item {
            at: NOW,
            app: "2026.12.25".into(),
            os: "Windows 11 26300".into(),
            feedback: Some(Feedback { category: CATEGORIES[1], message: format!("slow \"{n}\"\nvery"), email: "me@example.com".into() }),
            feedback_id: Some(format!("fb-{}", uid(n))),
            rating: None,
        }
    }

    fn tap(n: usize) -> Item {
        Item { feedback: None, feedback_id: None, ..both(n) }
    }

    /// Sends with a list of answers; gives the requests made.
    fn send(i: &mut Item, answers: &[Option<u32>]) -> (Outcome, Vec<J>) {
        let seen = RefCell::new(Vec::new());
        let o = i.send(Origin::Test, &|b| {
            seen.borrow_mut().push(serde_json::from_str(b).unwrap());
            answers[seen.borrow().len() - 1]
        });
        (o, seen.into_inner())
    }

    #[test]
    fn feedback_goes_first_then_its_rating() {
        let mut i = both(1);
        let (o, sent) = send(&mut i, &[Some(200), Some(200)]);
        assert_eq!((o, i.done(), sent.len()), (Outcome::Sent, true, 2));
        assert_eq!(sent[0]["properties"]["email"], "me@example.com");
        assert_eq!(sent[0]["properties"]["environment"], "test");
        assert!(!sent[1].to_string().contains("me@example.com"), "the rating never has the email");
        assert!(sent.iter().all(|s| s["timestamp"] == crate::wire::iso8601(NOW)), "the time it was written");
        assert_eq!(sent[0]["uuid"], uid(1), "a second copy is dropped by the server");
    }

    #[test]
    fn only_what_is_left_is_sent_again() {
        let mut i = both(1);
        let (o, sent) = send(&mut i, &[None]);
        assert_eq!((o, sent.len()), (Outcome::Retry, 1));
        assert_eq!(i, both(1), "nothing lost");
        let (o, _) = send(&mut i, &[Some(200), Some(503)]);
        assert_eq!((o, i.done()), (Outcome::Sent, false));
        let (_, sent) = send(&mut i, &[Some(200)]);
        assert_eq!(sent[0]["distinct_id"], format!("rt-{}", uid(1)));
        assert!(i.done());
    }

    #[test]
    fn refused_for_good_is_not_kept() {
        let mut i = only_text(1);
        assert_eq!(send(&mut i, &[Some(400)]).0, Outcome::Drop);
        assert!(i.done());
    }

    #[test]
    fn a_file_brings_it_all_back() {
        let mut t = Tray::default();
        let mut half = both(3);
        half.feedback_id = None;
        for i in [both(1), only_text(2), half, tap(4)] {
            assert!(t.add(i));
        }
        assert_eq!(Tray::decode(&t.encode()), Some(t));
    }

    #[test]
    fn five_long_ones_fit_the_file() {
        let mut t = Tray::default();
        for n in 0..MAX_ITEMS {
            let mut i = both(n);
            i.feedback.as_mut().unwrap().message = "\u{1}".repeat(feedback::MAX_MESSAGE);
            assert!(t.add(i));
        }
        assert!((t.encode().len() as u64) < FILE_MAX_BYTES);
    }

    #[test]
    fn full_keeps_the_text_people_wrote() {
        let mut t = Tray::default();
        assert!(t.add(tap(0)));
        for n in 1..MAX_ITEMS {
            assert!(t.add(only_text(n)));
        }
        assert!(!t.add(tap(8)), "a rating pushes nothing out");
        assert!(t.add(only_text(9)), "the rating without text makes room");
        assert!(!t.add(only_text(10)));
        assert_eq!(t.items().len(), MAX_ITEMS);
        assert!(t.add(only_text(9)), "already there");
        assert_eq!(t.items().len(), MAX_ITEMS);
    }

    #[test]
    fn a_round_removes_what_went_and_leaves_what_came_meanwhile() {
        let mut t = Tray::default();
        t.add(both(1));
        t.add(only_text(2));
        let before = t.items().to_vec();
        let mut after = before.clone();
        send(&mut after[0], &[Some(200), Some(200)]);
        t.add(tap(3));
        assert!(t.sent(&before, &after));
        assert_eq!(t.items(), [only_text(2), tap(3)]);
        assert!(!t.sent(&before, &before), "nothing changed, nothing to save");
    }

    #[test]
    fn a_week_is_the_limit() {
        let mut t = Tray::default();
        t.add(only_text(1));
        assert!(!t.expire(NOW + MAX_AGE_SECS));
        assert!(t.expire(NOW + MAX_AGE_SECS + 1) && t.is_empty());
        t.add(only_text(1));
        assert!(t.expire(NOW - 30 * 24 * 3600), "written with a clock far ahead");
    }

    #[test]
    fn a_damaged_or_changed_file_sends_nothing_odd() {
        for bad in ["", "{}", "[]", "\0\0", r#"{"format":9,"items":[]}"#, r#"{"format":1,"items":1}"#] {
            assert_eq!(Tray::decode(bad), None);
        }
        let mut t = Tray::default();
        t.add(only_text(1));
        let good = t.encode();
        for (from, to) in [("Speed or battery", "Anything"), ("me@example.com", "not an email"), ("fb-0000", "zz-0000")] {
            assert_eq!(Tray::decode(&good.replace(from, to)), Some(Tray::default()), "{from}");
        }
        let odd = Tray::decode(&good.replace("Windows 11 26300", "C:\\\\me")).unwrap();
        assert_eq!(odd.items()[0].os, "unknown");
    }
}
