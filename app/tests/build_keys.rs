//! Tests for the keys a build takes in (app/build_keys.rs). All keys are made up.

#[path = "../build_keys.rs"]
mod build_keys;

use build_keys::{from_file, FILE};

const TEXT: &str = "\u{feff}# ours\r\nSENTRY_DSN = https://k@example.com/1\r\nPOSTHOG_KEY=\"phc_x\"\r\nPOSTHOG_HOST=\r\nOTHER=1\r\n";

fn env(set: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |n| set.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_string())
}

#[test]
fn a_local_build_takes_the_keys_from_the_file() {
    let want = vec![("MECRES_SENTRY_DSN", "https://k@example.com/1".to_string()), ("MECRES_POSTHOG_KEY", "phc_x".to_string())];
    assert_eq!(from_file(env(&[]), Some(TEXT)), want);
    assert_eq!(from_file(env(&[("MRM_VERSION", "")]), Some(TEXT)), want, "an empty version is no release");
}

#[test]
fn a_release_never_uses_the_file() {
    assert!(from_file(env(&[("MRM_VERSION", "2026.12.24")]), Some(TEXT)).is_empty());
}

#[test]
fn keys_in_the_environment_are_never_mixed_with_the_file() {
    assert!(from_file(env(&[("MECRES_POSTHOG_KEY", "phc_other")]), Some(TEXT)).is_empty());
}

#[test]
fn a_missing_or_damaged_file_gives_nothing() {
    for text in [None, Some(""), Some("SENTRY_DSN"), Some("=x\n\"=\nSENTRY_DSN=\"\"")] {
        assert!(from_file(env(&[]), text).is_empty(), "{text:?}");
    }
}

/// A file inside the checkout could be committed by mistake.
#[test]
fn the_file_is_in_the_home_folder() {
    assert!(FILE.starts_with(".mecres/"));
}
