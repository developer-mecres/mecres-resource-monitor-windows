//! The Activity log's text, translated when it is shown.
//!
//! An alert's title and details are stored in English (`activity.jsonl`),
//! because the app reads them back: the short title, the amount column, the
//! drive filter and the "repeat" check all look at that text, and an alert
//! written last week must still read right after the language changes.
//!
//! So the code that writes an alert fills the English templates below
//! (`en`), and the screens show it through `title`, `label` and `value`,
//! which find the template a stored line was made from and fill the
//! translation of that template with the same values, each value translated
//! too ("6.3 GB" becomes "6,3 Go" in French). Text that matches no template
//! (a folder path, an app name, a line from an older version) is shown as
//! it is.
//!
//! Pure functions over strings: nothing here holds state.

use std::fmt::Display;

use crate::i18n::{self, fill, n_, Catalog};

/// The stored templates. Placeholders are in order in English, so a stored
/// line can be taken apart again (see `parse`).
pub mod t {
    use super::n_;

    pub const MEM_TITLE: &str = n_("Memory use is {0}, over your {1}% limit");
    pub const CPU_TITLE: &str = n_("CPU above {0}% for 1 minute");
    pub const DISK_TITLE: &str = n_("{0} is {1} full");
    pub const MEM_SPIKE_TITLE: &str = n_("Free RAM fell by {0} in 1 minute");
    pub const CPU_SPIKE_TITLE: &str = n_("CPU jumped by 50 points and stayed up");
    pub const GREW_TITLE: &str = n_("{0} grew by {1} in {2}");

    pub const PAGE_FILE: &str = n_("Windows page file");
    pub const PAGE_FILE_GREW: &str = n_("{0}, grew by {1}");
    pub const LIKELY_MEMORY: &str = n_("Likely {0}: its memory use grew by {1}");
    pub const NO_FREE_MEMORY: &str = n_("Windows needed more memory than was free");
    pub const UNKNOWN_APP: &str = n_("Unknown app");
    pub const NOT_FOUND_YET: &str = n_("Not found yet");
    pub const DRIVE_FREE: &str = n_("{0}, {1} free");
    pub const WROTE: &str = n_("{0}, wrote {1} in this time");
    pub const HOW_WE_KNOW: &str = n_("From how much each app wrote during this time. Naming the exact app needs admin rights");
    pub const NAME_AMOUNT: &str = n_("{0}, {1}");
    pub const NAME_PLUS: &str = n_("{0}, +{1}");
    pub const BY: &str = n_("{0}, by {1}");
    pub const IN_ALL: &str = n_("{0} in all");
    pub const NOT_COUNTED: &str = n_("{0}: this drive's folders haven't all been counted yet");
    pub const UNREADABLE: &str = n_("{0}: it can be in folders this app can't read, or in Windows' own files, such as restore points");
    pub const COMPARED: &str = n_("Folder sizes are compared with up to {0} before that time, so they can include earlier growth");
}

/// A stored line: `template` filled in English.
pub fn en(template: &str, args: &[&dyn Display]) -> String {
    fill(template, args)
}

/// "{name} ({count} processes)", stored for an app with more than one.
pub fn en_processes(name: &str, count: usize) -> String {
    format!("{name} ({count} processes)")
}

/// "{n} in a row", stored for a storage alert of several spikes.
pub fn en_in_a_row(n: usize) -> String {
    format!("{n} in a row")
}

/// The detail labels, as stored. A context ("disk space\u{4}Free") tells
/// translators which meaning a short word has; it is not stored.
const LABELS: &[&str] = &[
    n_("Free RAM"),
    n_("memory\u{4}In use"),
    n_("Free RAM now"),
    n_("value at this moment\u{4}Now"),
    n_("Drive"),
    n_("disk space\u{4}Free"),
    n_("disk size\u{4}Total"),
    n_("Cause"),
    n_("Because of"),
    n_("Folder"),
    n_("Written by"),
    n_("Likely written by"),
    n_("Also writing"),
    n_("How we know"),
    n_("Grew most"),
    n_("Also grew"),
    n_("Other folders"),
    n_("Not explained"),
    n_("Note"),
    n_("Spikes"),
    n_("Used most"),
    n_("Uses most"),
];

/// Values that are whole sentences or names this app wrote.
const PHRASES: &[&str] = &[t::PAGE_FILE, t::NO_FREE_MEMORY, t::UNKNOWN_APP, t::NOT_FOUND_YET, t::HOW_WE_KNOW, t::CPU_SPIKE_TITLE];

const TITLES: &[&str] = &[t::MEM_TITLE, t::CPU_TITLE, t::MEM_SPIKE_TITLE, t::GREW_TITLE, t::DISK_TITLE];

fn plain(key: &str) -> &str {
    key.rsplit('\u{4}').next().unwrap_or(key)
}

/// A stored detail label, translated. Unknown labels are shown as stored.
pub fn label(stored: &str) -> &str {
    label_in(i18n::catalog(), stored)
}

/// A stored title, translated.
pub fn title(stored: &str) -> String {
    title_in(i18n::catalog(), stored)
}

/// A stored detail value, translated. `label` is its stored label.
pub fn value_of(label: &str, stored: &str) -> String {
    value_of_in(i18n::catalog(), label, stored)
}

/// One stored value on its own: an amount ("6.3 GB", "85%", "5 minutes"),
/// a phrase this app wrote, "name (3 processes)", or anything else as it is.
pub fn value(stored: &str) -> String {
    value_in(i18n::catalog(), stored)
}

/// "6.3 GB", "846 MB", "85%", "30 seconds", "1 minute", "5 minutes".
pub fn amount(stored: &str) -> Option<String> {
    amount_in(i18n::catalog(), stored)
}

fn label_in<'a>(c: &Catalog, stored: &'a str) -> &'a str {
    LABELS.iter().find(|l| plain(l) == stored).map_or(stored, |l| c.tr(l))
}

fn title_in(c: &Catalog, stored: &str) -> String {
    TITLES
        .iter()
        .find_map(|t| translate_with(c, t, stored))
        .or_else(|| phrase(c, stored).map(str::to_string))
        .unwrap_or_else(|| stored.to_string())
}

fn value_of_in(c: &Catalog, label: &str, stored: &str) -> String {
    let templates: &[&str] = match label {
        "Cause" => &[t::PAGE_FILE_GREW],
        "Because of" => &[t::LIKELY_MEMORY],
        "Drive" => &[t::DRIVE_FREE],
        "Likely written by" => &[t::WROTE],
        "Also writing" | "Used most" | "Uses most" => &[t::NAME_AMOUNT],
        "Grew most" => &[t::BY, t::NAME_PLUS],
        "Also grew" => &[t::BY],
        "Other folders" => &[t::IN_ALL],
        "Not explained" => &[t::NOT_COUNTED, t::UNREADABLE],
        "Note" => &[t::COMPARED],
        "Spikes" => return in_a_row(c, stored).unwrap_or_else(|| stored.to_string()),
        _ => &[],
    };
    templates.iter().find_map(|t| translate_with(c, t, stored)).unwrap_or_else(|| value_in(c, stored))
}

fn value_in(c: &Catalog, stored: &str) -> String {
    if let Some(v) = amount_in(c, stored) {
        return v;
    }
    if let Some(p) = phrase(c, stored) {
        return p.to_string();
    }
    if let Some(v) = processes(c, stored) {
        return v;
    }
    stored.to_string()
}

fn phrase(c: &Catalog, stored: &str) -> Option<&'static str> {
    PHRASES.iter().find(|p| **p == stored).map(|p| c.tr(p))
}

fn amount_in(c: &Catalog, stored: &str) -> Option<String> {
    if let Some(n) = stored.strip_suffix('%') {
        return whole(n).map(|_| c.trf("{0}%", &[&n]));
    }
    let (n, unit) = stored.split_once(' ')?;
    match unit {
        "seconds" | "second" => whole(n).map(|v| c.trn("{0} second", "{0} seconds", v, &[])),
        "minutes" | "minute" => whole(n).map(|v| c.trn("{0} minute", "{0} minutes", v, &[])),
        "TB" | "GB" | "MB" | "KB" | "B" => {
            let (int, frac) = n.split_once('.').unwrap_or((n, ""));
            whole(int)?;
            if !frac.is_empty() {
                whole(frac)?;
            }
            let v: f64 = n.parse().ok()?;
            let num = c.num(v, frac.len());
            Some(match unit {
                "TB" => c.trf("{0} TB", &[&num]),
                "GB" => c.trf("{0} GB", &[&num]),
                "MB" => c.trf("{0} MB", &[&num]),
                "KB" => c.trf("{0} KB", &[&num]),
                _ => c.trf("{0} B", &[&num]),
            })
        }
        _ => None,
    }
}

fn whole(s: &str) -> Option<u64> {
    (!s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// "Clipzorra.exe (3 processes)".
fn processes(c: &Catalog, stored: &str) -> Option<String> {
    let rest = stored.strip_suffix(" processes)")?;
    let (name, count) = rest.rsplit_once(" (")?;
    let n = whole(count)?;
    (!name.is_empty()).then(|| c.trn("{1} ({0} process)", "{1} ({0} processes)", n, &[&n, &name]))
}

fn in_a_row(c: &Catalog, stored: &str) -> Option<String> {
    let n = whole(stored.strip_suffix(" in a row")?)?;
    Some(c.trn("{0} in a row", "{0} in a row", n, &[]))
}

/// The stored line `s` taken apart by `template`, or None when it wasn't
/// made from it. The separators are found from the right, so only the first
/// value (a name or a path) may hold one of them.
pub fn parse<'a>(template: &str, s: &'a str) -> Option<Vec<&'a str>> {
    let mut lits: Vec<&str> = Vec::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        let j = rest[i..].find('}')? + i;
        lits.push(&rest[..i]);
        rest = &rest[j + 1..];
    }
    lits.push(rest);
    if lits.len() == 1 {
        return (s == template).then(Vec::new);
    }
    let mut mid = s.strip_prefix(lits[0])?.strip_suffix(lits[lits.len() - 1])?;
    let mut args = vec![""; lits.len() - 1];
    for i in (1..lits.len() - 1).rev() {
        let at = mid.rfind(lits[i])?;
        args[i] = &mid[at + lits[i].len()..];
        mid = &mid[..at];
    }
    args[0] = mid;
    args.iter().all(|a| !a.is_empty()).then_some(args)
}

fn translate_with(c: &Catalog, template: &'static str, stored: &str) -> Option<String> {
    let args: Vec<String> = parse(template, stored)?.into_iter().map(|a| value_in(c, a)).collect();
    let refs: Vec<&dyn Display> = args.iter().map(|a| a as &dyn Display).collect();
    Some(fill(c.tr(template), &refs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_takes_lines_apart() {
        assert_eq!(parse(t::GREW_TITLE, "Downloads grew by 9.8 GB in 5 minutes"), Some(vec!["Downloads", "9.8 GB", "5 minutes"]));
        assert_eq!(parse(t::GREW_TITLE, "My grew by stuff grew by 2 GB in 1 minute"), Some(vec!["My grew by stuff", "2 GB", "1 minute"]));
        assert_eq!(parse(t::DISK_TITLE, "OS (C:) is 93% full"), Some(vec!["OS (C:)", "93%"]));
        assert_eq!(parse(t::CPU_SPIKE_TITLE, "CPU jumped by 50 points and stayed up"), Some(vec![]));
        assert_eq!(parse(t::DISK_TITLE, "something else"), None);
        assert_eq!(parse(t::DRIVE_FREE, ", 2 GB free"), None, "an empty value is no match");
    }

    #[test]
    fn english_reads_back_as_written() {
        for s in [
            "Memory use is 85%, over your 80% limit",
            "CPU above 90% for 1 minute",
            "OS (C:) is 93% full",
            "Free RAM fell by 3.2 GB in 1 minute",
            "CPU jumped by 50 points and stayed up",
            "Windows page file grew by 9.8 GB in 5 minutes",
            "a title from somewhere else",
        ] {
            assert_eq!(title(s), s);
        }
        for (k, v) in [
            ("Free RAM", "1.2 GB"),
            ("Now", "97%"),
            ("Cause", "Windows page file, grew by 4.0 GB"),
            ("Because of", "Likely chrome.exe: its memory use grew by 3.1 GB"),
            ("Drive", "OS (C:), 117.3 GB free"),
            ("Likely written by", "Clipzorra.exe (3 processes), wrote 9.0 GB in this time"),
            ("Also writing", "x.exe, 12 MB"),
            ("Grew most", "C:\\Users\\Sam\\Videos, by 2.0 GB"),
            ("Grew most", "chrome.exe, +1.1 GB"),
            ("Other folders", "300 MB in all"),
            ("Not explained", "1.0 GB: this drive's folders haven't all been counted yet"),
            ("Note", "Folder sizes are compared with up to 5 minutes before that time, so they can include earlier growth"),
            ("Spikes", "3 in a row"),
            ("Written by", "Unknown app"),
            ("Folder", "C:\\a, b grew by 2 GB in 1 minute"),
        ] {
            assert_eq!(label(k), k);
            assert_eq!(value_of(k, v), v, "{k}");
        }
        assert_eq!(label("Free"), "Free");
        assert_eq!(label("Total"), "Total");
    }

    #[test]
    fn amounts() {
        assert_eq!(amount("6.3 GB").as_deref(), Some("6.3 GB"));
        assert_eq!(amount("0 B").as_deref(), Some("0 B"));
        assert_eq!(amount("85%").as_deref(), Some("85%"));
        assert_eq!(amount("1 minute").as_deref(), Some("1 minute"));
        assert_eq!(amount("x%"), None);
        assert_eq!(amount("6.x GB"), None);
        assert_eq!(amount("Program Files"), None);
        assert_eq!(value("Clipzorra.exe (3 processes)"), "Clipzorra.exe (3 processes)");
    }

    /// A stored English line read in another language, template and values
    /// both translated.
    #[test]
    fn stored_english_reads_in_french() {
        let fr = i18n::LANGUAGES.iter().find(|l| l.tag == "fr").unwrap();
        let c = Catalog::parse(
            fr,
            r#"{"{0} grew by {1} in {2}": "{0} a pris {1} en {2}",
                "Windows page file": "Fichier d'échange de Windows",
                "{0} GB": "{0} Go",
                "{0} minutes": {"one": "{0} minute", "other": "{0} minutes"},
                "{0}, {1} free": "{0}, {1} libres",
                "Drive": "Lecteur",
                "{0}%": "{0} %",
                "{0} is {1} full": "{0} est plein à {1}",
                "{1} ({0} processes)": {"one": "{1} ({0} processus)", "other": "{1} ({0} processus)"},
                "{0}, wrote {1} in this time": "{0}, a écrit {1} pendant ce temps"}"#,
        )
        .unwrap();
        assert_eq!(title_in(&c, "Windows page file grew by 9.8 GB in 5 minutes"), "Fichier d'échange de Windows a pris 9,8 Go en 5 minutes");
        assert_eq!(title_in(&c, "OS (C:) is 93% full"), "OS (C:) est plein à 93 %");
        assert_eq!(label_in(&c, "Drive"), "Lecteur");
        assert_eq!(value_of_in(&c, "Drive", "OS (C:), 117.3 GB free"), "OS (C:), 117,3 Go libres");
        assert_eq!(value_of_in(&c, "Likely written by", "a.exe (3 processes), wrote 2.0 GB in this time"), "a.exe (3 processus), a écrit 2,0 Go pendant ce temps");
        assert_eq!(value_of_in(&c, "Folder", "C:\\Users\\Sam"), "C:\\Users\\Sam", "a path stays as it is");
        assert_eq!(title_in(&c, "a title from somewhere else"), "a title from somewhere else");
    }
}
