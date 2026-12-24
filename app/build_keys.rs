//! Which crash report and usage keys go into this build. Used by build.rs and
//! tested by tests/build_keys.rs. See docs/TELEMETRY.md, "Local builds".
//!
//! A release takes its keys only from the environment. A local build may also
//! take them from a file in the home folder, outside every checkout, so they
//! can't be committed. What a local build sends is always marked `internal`.

/// In the home folder.
pub const FILE: &str = ".mecres/resource-monitor-windows.env";

/// Name in the file (the same as the GitHub secret), and what the app reads.
pub const NAMES: [(&str, &str); 3] =
    [("SENTRY_DSN", "MECRES_SENTRY_DSN"), ("POSTHOG_KEY", "MECRES_POSTHOG_KEY"), ("POSTHOG_HOST", "MECRES_POSTHOG_HOST")];

/// Set when a release is built.
pub const VERSION: &str = "MRM_VERSION";

/// `NAME=value` in the file's text. Quotes around the value are left out.
fn value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let v = text.trim_start_matches('\u{feff}').lines().filter_map(|l| l.split_once('=')).find(|(n, _)| n.trim() == name)?.1.trim();
    let v = v.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(v);
    (!v.is_empty()).then_some(v)
}

/// The keys to take from the file: (what the app reads, value). None for a
/// release, or when the environment has any key, so two sets never mix.
pub fn from_file(env: impl Fn(&str) -> Option<String>, text: Option<&str>) -> Vec<(&'static str, String)> {
    let set = |n: &str| env(n).is_some_and(|v| !v.trim().is_empty());
    if set(VERSION) || NAMES.iter().any(|(_, n)| set(n)) {
        return Vec::new();
    }
    let Some(text) = text else { return Vec::new() };
    NAMES.iter().filter_map(|(name, var)| value(text, name).map(|v| (*var, v.to_string()))).collect()
}
