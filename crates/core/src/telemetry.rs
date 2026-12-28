//! Usage events are filtered here before anything can leave the machine.
//!
//! Only events and properties on an allow-list pass. Every string value is
//! also checked, so a path, a name, an email address, a card-like number or
//! long free text can never be sent, even if a bug puts one in an event.

use std::collections::BTreeMap;

/// The only event names that may be sent (pending the owner's final list).
pub const ALLOWED_EVENTS: [&str; 16] = [
    "app_opened",
    "session_ended",
    "screen_viewed",
    "display_mode_chosen",
    "readout_metrics_picked",
    "refresh_rate_set",
    "alert_switch_changed",
    "alert_shown",
    "alert_clicked",
    "activity_opened",
    "update_installed",
    "update_failed",
    "rating_answered",
    "review_link_clicked",
    "feedback_sent",
    "self_usage",
];

/// The only property keys that may be sent.
pub const ALLOWED_KEYS: [&str; 14] = [
    "screen", "mode", "metrics", "refresh_secs", "alert", "enabled", "kind", "channel", "from_version",
    "to_version", "answer", "site", "self_mem_mb", "self_cpu_pct",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Num(f64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub props: BTreeMap<String, Value>,
}

/// Returns the event as it may be sent, or None when it must be dropped.
pub fn filter(ev: &Event) -> Option<Event> {
    if !ALLOWED_EVENTS.contains(&ev.name.as_str()) {
        return None;
    }
    let mut props = BTreeMap::new();
    for (k, v) in &ev.props {
        if !ALLOWED_KEYS.contains(&k.as_str()) {
            continue;
        }
        match v {
            Value::Text(t) if !safe_text(t) => continue,
            Value::Num(n) if !n.is_finite() => continue,
            _ => {}
        }
        props.insert(k.clone(), v.clone());
    }
    Some(Event { name: ev.name.clone(), props })
}

/// Short identifiers only: letters, digits, dots, dashes, underscores and
/// commas, at most 40 characters, and no long digit runs.
fn safe_text(t: &str) -> bool {
    if t.is_empty() || t.len() > 40 {
        return false;
    }
    if !t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ',')) {
        return false;
    }
    // A run of 6+ digits could be a card, account or phone number. Versions
    // like 2026.12.19 have shorter runs.
    let mut run = 0;
    for c in t.chars() {
        if c.is_ascii_digit() {
            run += 1;
            if run >= 6 {
                return false;
            }
        } else {
            run = 0;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(name: &str, props: &[(&str, Value)]) -> Event {
        Event { name: name.into(), props: props.iter().map(|(k, v)| (k.to_string(), v.clone())).collect() }
    }

    #[test]
    fn unknown_event_dropped() {
        assert!(filter(&ev("file_opened", &[])).is_none());
    }

    #[test]
    fn unknown_keys_removed() {
        let out = filter(&ev("alert_shown", &[("kind", Value::Text("storage_spike".into())), ("folder", Value::Text("Downloads".into()))])).unwrap();
        assert!(out.props.contains_key("kind"));
        assert!(!out.props.contains_key("folder"));
    }

    #[test]
    fn unsafe_values_removed() {
        let bad = [
            r"C:\Users\you\Downloads",
            "/Users/you/Downloads",
            "alex@example.com",
            "4111111111111111",
            "chrome.exe running now",
            "a very long piece of free text that goes on and on and on",
        ];
        for b in bad {
            let out = filter(&ev("screen_viewed", &[("screen", Value::Text(b.into()))])).unwrap();
            assert!(out.props.is_empty(), "{b} should be removed");
        }
    }

    #[test]
    fn safe_values_kept() {
        let out = filter(&ev(
            "update_installed",
            &[("to_version", Value::Text("2026.12.21".into())), ("channel", Value::Text("beta".into())), ("self_mem_mb", Value::Num(18.5))],
        ))
        .unwrap();
        assert_eq!(out.props.len(), 3);
    }

    #[test]
    fn non_finite_numbers_removed() {
        let out = filter(&ev("self_usage", &[("self_cpu_pct", Value::Num(f64::NAN))])).unwrap();
        assert!(out.props.is_empty());
    }
}
