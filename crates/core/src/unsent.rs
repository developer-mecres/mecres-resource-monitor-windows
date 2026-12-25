//! What still waits to be sent when the app quits offline: usage events and
//! log lines, as one small file (`unsent.json`). See docs/TELEMETRY.md.
//!
//! The file is not trusted when it is read back. Everything in it passes the
//! same rules as something new, so a file changed by hand can't send more
//! than the app itself could.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value as J};

use crate::telemetry::{self, Event, Value};
use crate::wire::{self, LogLine, Queued, LOG_QUEUE_CAP, QUEUE_CAP};

const FORMAT: u64 = 1;
/// A bigger file isn't one the app wrote: deleted unread.
pub const FILE_MAX_BYTES: usize = 256 * 1024;
pub const MAX_AGE_SECS: u64 = 7 * 24 * 3600;
/// While offline the file is written at most this often.
pub const SAVE_EVERY_SECS: u64 = 10 * 60;
/// A PC's clock may have been corrected a little since.
const CLOCK_SLACK_SECS: u64 = 24 * 3600;

/// The events and log lines that were waiting, oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Unsent {
    pub events: Vec<Queued>,
    pub logs: Vec<LogLine>,
}

impl Unsent {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.logs.is_empty()
    }

    /// Forgets what is too old, from a wrong clock, or over the caps
    /// (the newest are kept).
    fn trim(&mut self, now: u64) {
        let fresh = |at: u64| now.saturating_sub(at) <= MAX_AGE_SECS && at <= now.saturating_add(CLOCK_SLACK_SECS);
        self.events.retain(|q| fresh(q.at));
        self.logs.retain(|l| fresh(l.at));
        self.events.drain(..self.events.len().saturating_sub(QUEUE_CAP));
        self.logs.drain(..self.logs.len().saturating_sub(LOG_QUEUE_CAP));
    }

    /// The file's text, never over `FILE_MAX_BYTES`. None when nothing waits.
    pub fn encode(mut self, now: u64) -> Option<String> {
        self.trim(now);
        while !self.is_empty() {
            let text = self.text();
            if text.len() <= FILE_MAX_BYTES {
                return Some(text);
            }
            // Can't happen with the allow-list's short values; halve to be sure.
            self.events.drain(..self.events.len().div_ceil(2));
            self.logs.drain(..self.logs.len().div_ceil(2));
        }
        None
    }

    fn text(&self) -> String {
        let events: Vec<J> = self.events.iter().filter_map(|q| telemetry::filter(&q.event).map(|e| (e, q.at))).map(|(e, at)| {
            let props: Map<String, J> = e.props.into_iter().map(|(k, v)| (k, match v {
                Value::Bool(b) => json!(b),
                Value::Num(n) => json!(n),
                Value::Text(t) => json!(t),
            })).collect();
            json!({ "name": e.name, "at": at, "props": props })
        }).collect();
        let logs: Vec<J> = self.logs.iter().map(|l| json!({ "level": l.level, "message": l.message, "at": l.at })).collect();
        json!({ "format": FORMAT, "events": events, "logs": logs }).to_string()
    }

    /// Reads the file. None when it is damaged, too big or of another
    /// version. A single bad entry is left out without losing the others.
    pub fn decode(text: &str, now: u64) -> Option<Unsent> {
        if text.len() > FILE_MAX_BYTES {
            return None;
        }
        let v: J = serde_json::from_str(text).ok()?;
        if v.get("format")?.as_u64()? != FORMAT {
            return None;
        }
        let events = v.get("events")?.as_array()?.iter().filter_map(event).collect();
        let logs = v.get("logs")?.as_array()?.iter().filter_map(|l| {
            wire::clean_log(l.get("level")?.as_str()?, l.get("message")?.as_str()?, l.get("at")?.as_u64()?)
        }).collect();
        let mut u = Unsent { events, logs };
        u.trim(now);
        Some(u)
    }
}

fn event(v: &J) -> Option<Queued> {
    let mut props = BTreeMap::new();
    for (k, x) in v.get("props")?.as_object()? {
        let value = match x {
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => Value::Num(n.as_f64()?),
            J::String(t) => Value::Text(t.clone()),
            _ => continue,
        };
        props.insert(k.clone(), value);
    }
    let raw = Event { name: v.get("name")?.as_str()?.to_string(), props };
    Some(Queued { event: telemetry::filter(&raw)?, at: v.get("at")?.as_u64()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn ev(at: u64) -> Queued {
        let props = BTreeMap::from([
            ("mode".to_string(), Value::Text("widget".into())),
            ("enabled".to_string(), Value::Bool(true)),
            ("self_mem_mb".to_string(), Value::Num(18.5)),
        ]);
        Queued { event: Event { name: "app_opened".into(), props }, at }
    }

    fn line(at: u64) -> LogLine {
        wire::clean_log("warn", "The settings couldn't be saved (code 112)", at).unwrap()
    }

    #[test]
    fn comes_back_as_it_was() {
        let u = Unsent { events: vec![ev(NOW - 5), ev(NOW)], logs: vec![line(NOW)] };
        assert_eq!(Unsent::decode(&u.clone().encode(NOW).unwrap(), NOW), Some(u));
        assert_eq!(Unsent::default().encode(NOW), None, "nothing waiting, no file");
    }

    #[test]
    fn old_and_future_ones_are_forgotten() {
        let u = Unsent { events: vec![ev(NOW - MAX_AGE_SECS - 1), ev(NOW), ev(NOW + 10 * MAX_AGE_SECS)], logs: vec![line(NOW - MAX_AGE_SECS - 1)] };
        let text = u.text();
        assert_eq!(Unsent::decode(&text, NOW), Some(Unsent { events: vec![ev(NOW)], logs: vec![] }));
        assert!(Unsent::decode(&text, NOW * 2).unwrap().is_empty());
    }

    #[test]
    fn the_newest_are_kept_within_the_caps() {
        let u = Unsent { events: (0..500).map(|i| ev(NOW - 500 + i)).collect(), logs: (0..500).map(|i| line(NOW - 500 + i)).collect() };
        let text = u.encode(NOW).unwrap();
        assert!(text.len() <= FILE_MAX_BYTES);
        let back = Unsent::decode(&text, NOW).unwrap();
        assert_eq!((back.events.len(), back.logs.len()), (QUEUE_CAP, LOG_QUEUE_CAP));
        assert_eq!(back.events.last().unwrap().at, NOW - 1);
    }

    #[test]
    fn a_damaged_file_is_nothing() {
        let good = Unsent { events: vec![ev(NOW)], logs: vec![] }.encode(NOW).unwrap();
        let too_big = " ".repeat(FILE_MAX_BYTES + 1);
        for bad in ["", "null", "[]", "{}", "\0\0\0\0", r#"{"format":2,"events":[],"logs":[]}"#, r#"{"format":1,"events":3,"logs":[]}"#, &good[..good.len() / 2], &too_big] {
            assert_eq!(Unsent::decode(bad, NOW), None);
        }
    }

    #[test]
    fn a_changed_file_cannot_send_anything_new() {
        let text = format!(
            r#"{{"format":1,"events":[
                {{"name":"file_opened","at":{NOW},"props":{{}}}},
                {{"name":"app_opened","at":"soon","props":{{}}}},
                7,
                {{"name":"app_opened","at":{NOW},"props":{{"mode":"C:\\Users\\me","folder":"x","screen":["a"],"kind":"cpu"}}}}],
              "logs":[{{"level":"warn","message":"see C:\\Users\\me\\a.txt now","at":{NOW}}},{{"level":"shout","message":"x","at":{NOW}}}]}}"#
        );
        let u = Unsent::decode(&text, NOW).unwrap();
        assert_eq!(u.events.len(), 1);
        assert_eq!(u.events[0].event.props, BTreeMap::from([("kind".to_string(), Value::Text("cpu".into()))]));
        assert_eq!(u.logs.len(), 1);
        assert_eq!(u.logs[0].message, "see <removed> now");
    }
}
