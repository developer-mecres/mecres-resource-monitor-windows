//! Translations of every user-facing string, in 50 languages.
//!
//! How it works:
//! - Source strings are the English text itself (gettext style), so code
//!   reads naturally and English needs no catalog: `tr("Memory")`.
//! - Each language is one gettext PO file, `crates/core/i18n/<tag>.po`
//!   (Weblate edits them; see WEBLATE.md). `build.rs` packs them into the
//!   exe, compressed. Only the language in use is unpacked, once, so memory
//!   stays small. Unreviewed ("fuzzy") translations are shown too; build
//!   with MRM_I18N_REVIEWED_ONLY=1 to leave them out.
//! - Placeholders are positional: `{0}`, `{1}`. A literal brace is `{{` or
//!   `}}`. Translations may reorder placeholders.
//! - Plurals follow the CLDR categories for whole numbers: zero, one, two,
//!   few, many, other. `trn(one, other, n)` picks the form ("{0} alert",
//!   "{0} alerts").
//! - The same English word with two meanings gets a context:
//!   `tr_ctx("memory", "Free")`. Its catalog key is `memory\u{4}Free`.
//! - Missing keys fall back to English, never to an empty string.
//!
//! Thread safety: the active catalog is set once at start (`init`) into a
//! `OnceLock` and is read-only after that, so lookups from any thread need
//! no lock and cannot deadlock. A later `init` is ignored; changing the
//! language takes a restart, which the app says on its Settings screen.

use std::collections::HashMap;
use std::fmt::{Display, Write as _};
use std::sync::OnceLock;

mod data {
    include!(concat!(env!("OUT_DIR"), "/locales.rs"));
}

/// One supported language. The list is generated at build time from
/// `scripts/i18n-languages.json`, the one list both apps and the
/// translation tool share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// BCP 47 tag, as used for the file name: "pt-BR", "zh-Hans".
    pub tag: &'static str,
    /// The language's own name for itself, for a language picker.
    pub native: &'static str,
    /// Right-to-left script (Arabic, Hebrew, Persian, Urdu, Pashto, Sindhi,
    /// Central Kurdish, Uyghur): windows are mirrored.
    pub rtl: bool,
    /// Its plural rule for whole numbers.
    pub rule: Rule,
    /// The decimal separator people write there ("3,5 GB" in German).
    pub decimal: char,
}

/// Every language the apps ship (120), English first.
pub static LANGUAGES: &[Language] = data::LANGUAGES;

/// CLDR plural category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Plural {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl Plural {
    pub fn name(self) -> &'static str {
        match self {
            Plural::Zero => "zero",
            Plural::One => "one",
            Plural::Two => "two",
            Plural::Few => "few",
            Plural::Many => "many",
            Plural::Other => "other",
        }
    }
    fn from_name(s: &str) -> Option<Plural> {
        Some(match s {
            "zero" => Plural::Zero,
            "one" => Plural::One,
            "two" => Plural::Two,
            "few" => Plural::Few,
            "many" => Plural::Many,
            "other" => Plural::Other,
            _ => return None,
        })
    }
}

/// CLDR 46 cardinal plural rules for whole numbers, grouped by the languages
/// that share them. The same rules, as gettext formulas, are in each PO
/// file's header (`scripts/i18n.py`, PLURALS); a test checks they agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// one = 1 (English, German, Spanish ...).
    One1,
    /// one = 0 and 1 (French, Hindi, Brazilian Portuguese ...).
    One01,
    /// No plural forms (Japanese, Chinese, Thai ...).
    Other,
    /// Russian, Ukrainian, Belarusian.
    Ru,
    Pl,
    /// Czech, Slovak.
    Cs,
    /// Bosnian, Croatian, Serbian.
    Bcs,
    Ro,
    Ar,
    He,
    /// Filipino, Cebuano.
    Fil,
    Lv,
    Lt,
    Sl,
    /// Macedonian, Icelandic.
    Mk,
    Ga,
    Cy,
    Mt,
    Gd,
    Br,
}

impl Rule {
    /// The categories a whole number can land in, in the order of the PO
    /// file's msgstr[0], msgstr[1] ...
    pub fn categories(self) -> &'static [Plural] {
        use Plural::*;
        match self {
            Rule::One1 | Rule::One01 | Rule::Fil | Rule::Mk => &[One, Other],
            Rule::Other => &[Other],
            Rule::Ru | Rule::Pl => &[One, Few, Many],
            Rule::Cs | Rule::Bcs | Rule::Ro | Rule::Lt => &[One, Few, Other],
            Rule::Ar | Rule::Cy => &[Zero, One, Two, Few, Many, Other],
            Rule::He => &[One, Two, Other],
            Rule::Lv => &[Zero, One, Other],
            Rule::Sl | Rule::Gd => &[One, Two, Few, Other],
            Rule::Ga | Rule::Mt | Rule::Br => &[One, Two, Few, Many, Other],
        }
    }

    pub fn category(self, n: u64) -> Plural {
        use Plural::*;
        let m10 = n % 10;
        let m100 = n % 100;
        let slavic_few = (2..=4).contains(&m10) && !(12..=14).contains(&m100);
        match self {
            Rule::One1 => if n == 1 { One } else { Other },
            Rule::One01 => if n <= 1 { One } else { Other },
            Rule::Other => Other,
            Rule::Ru => if m10 == 1 && m100 != 11 { One } else if slavic_few { Few } else { Many },
            Rule::Pl => if n == 1 { One } else if slavic_few { Few } else { Many },
            Rule::Cs => match n {
                1 => One,
                2..=4 => Few,
                _ => Other,
            },
            Rule::Bcs => if m10 == 1 && m100 != 11 { One } else if slavic_few { Few } else { Other },
            Rule::Ro => if n == 1 { One } else if n == 0 || (1..=19).contains(&m100) { Few } else { Other },
            Rule::Ar => match n {
                0 => Zero,
                1 => One,
                2 => Two,
                _ if (3..=10).contains(&m100) => Few,
                _ if (11..=99).contains(&m100) => Many,
                _ => Other,
            },
            Rule::He => match n {
                1 => One,
                2 => Two,
                _ => Other,
            },
            Rule::Fil => if n <= 3 || !matches!(m10, 4 | 6 | 9) { One } else { Other },
            Rule::Lv => {
                if m10 == 0 || (11..=19).contains(&m100) {
                    Zero
                } else if m10 == 1 && m100 != 11 {
                    One
                } else {
                    Other
                }
            }
            Rule::Lt => {
                let teen = (11..=19).contains(&m100);
                if m10 == 1 && !teen {
                    One
                } else if m10 >= 2 && !teen {
                    Few
                } else {
                    Other
                }
            }
            Rule::Sl => match m100 {
                1 => One,
                2 => Two,
                3 | 4 => Few,
                _ => Other,
            },
            Rule::Mk => if m10 == 1 && m100 != 11 { One } else { Other },
            Rule::Ga => match n {
                1 => One,
                2 => Two,
                3..=6 => Few,
                7..=10 => Many,
                _ => Other,
            },
            Rule::Cy => match n {
                0 => Zero,
                1 => One,
                2 => Two,
                3 => Few,
                6 => Many,
                _ => Other,
            },
            Rule::Mt => {
                if n == 1 {
                    One
                } else if n == 2 {
                    Two
                } else if n == 0 || (3..=10).contains(&m100) {
                    Few
                } else if (11..=19).contains(&m100) {
                    Many
                } else {
                    Other
                }
            }
            Rule::Gd => match n {
                1 | 11 => One,
                2 | 12 => Two,
                3..=10 | 13..=19 => Few,
                _ => Other,
            },
            Rule::Br => {
                let in_any = |r: &[std::ops::RangeInclusive<u64>]| r.iter().any(|x| x.contains(&m100));
                if m10 == 1 && ![11, 71, 91].contains(&m100) {
                    One
                } else if m10 == 2 && ![12, 72, 92].contains(&m100) {
                    Two
                } else if matches!(m10, 3 | 4 | 9) && !in_any(&[10..=19, 70..=79, 90..=99]) {
                    Few
                } else if n != 0 && n.is_multiple_of(1_000_000) {
                    Many
                } else {
                    Other
                }
            }
        }
    }
}

/// The plural category of the whole number `n` in language `tag`.
pub fn plural_category(tag: &str, n: u64) -> Plural {
    find(tag).map(|l| l.rule).unwrap_or(Rule::One1).category(n)
}

/// The categories a translation must give for `tag`.
pub fn required_categories(tag: &str) -> &'static [Plural] {
    find(tag).map(|l| l.rule).unwrap_or(Rule::One1).categories()
}

/// The decimal separator people write in `tag`'s region.
pub fn decimal_separator(tag: &str) -> char {
    find(tag).map(|l| l.decimal).unwrap_or('.')
}

/// Picks the best supported language for the user's preferred languages, in
/// order (as Windows' `GetUserPreferredUILanguages` or macOS'
/// `Locale.preferredLanguages` give them). English if none matches.
pub fn choose<S: AsRef<str>>(preferred: &[S]) -> &'static Language {
    for p in preferred {
        if let Some(l) = match_one(p.as_ref()) {
            return l;
        }
    }
    &LANGUAGES[0]
}

fn find(tag: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.tag.eq_ignore_ascii_case(tag))
}

fn match_one(raw: &str) -> Option<&'static Language> {
    // "pt_BR.UTF-8" -> "pt-BR"; drop "@modifiers" and encodings.
    let t: String = raw.split(['.', '@']).next().unwrap_or("").replace('_', "-");
    let parts: Vec<&str> = t.split('-').filter(|s| !s.is_empty()).collect();
    let lang = parts.first()?.to_ascii_lowercase();
    let rest: Vec<String> = parts[1..].iter().map(|s| s.to_ascii_lowercase()).collect();
    let has = |x: &str| rest.iter().any(|r| r == x);
    let tag = match lang.as_str() {
        "zh" => {
            if has("hant") || has("tw") || has("hk") || has("mo") {
                "zh-Hant"
            } else {
                "zh-Hans"
            }
        }
        "es" => {
            // Spain (and no region) gets Spain's Spanish; the Americas, the
            // US and "419" get Latin American Spanish.
            if rest.is_empty() || has("es") {
                "es"
            } else {
                "es-419"
            }
        }
        "pt" => {
            if has("pt") || has("ao") || has("mz") {
                "pt-PT"
            } else {
                "pt-BR"
            }
        }
        "fr" => {
            if has("ca") {
                "fr-CA"
            } else {
                "fr"
            }
        }
        "en" => {
            // Places that write British spelling.
            if ["gb", "uk", "ie", "au", "nz", "in", "za", "sg", "pk", "hk", "mt", "ng", "ke"].iter().any(|r| has(r)) {
                "en-GB"
            } else {
                "en"
            }
        }
        "sr" => {
            // Windows says sr-Latn-RS or sr-Cyrl-RS; Apple's plain "sr" is Cyrillic.
            if has("latn") {
                "sr-Latn"
            } else {
                "sr-Cyrl"
            }
        }
        "sh" => "sr-Latn",
        "ku" => {
            if has("arab") || has("iq") || has("ir") {
                "ckb"
            } else {
                "kmr"
            }
        }
        "no" | "nb" | "nn" => "nb",
        "tl" | "fil" => "fil",
        "iw" => "he",
        "in" => "id",
        "jw" => "jv",
        other => other,
    };
    find(tag)
}

enum Entry {
    Text(&'static str),
    Plural(Vec<(Plural, &'static str)>),
}

/// One language's strings.
pub struct Catalog {
    lang: &'static Language,
    map: HashMap<&'static str, Entry>,
}

/// Why a catalog file could not be read.
#[derive(Debug, PartialEq)]
pub struct LoadError(pub String);

impl Catalog {
    /// English: empty map, every lookup returns the source text.
    pub fn english() -> Catalog {
        Catalog { lang: &LANGUAGES[0], map: HashMap::new() }
    }

    /// The catalog built into the program for `tag` (from
    /// `crates/core/i18n/<tag>.po`, compressed), or English if there is none.
    /// Only this one language is unpacked, once.
    pub fn embedded(tag: &str) -> Catalog {
        let Some(lang) = find(tag) else { return Catalog::english() };
        let Some(blob) = data::LOCALES.iter().find(|(t, _)| *t == lang.tag).map(|(_, b)| *b) else {
            return Catalog { lang, map: HashMap::new() };
        };
        match miniz_oxide::inflate::decompress_to_vec(blob).ok().and_then(|v| String::from_utf8(v).ok()) {
            Some(text) => Catalog::from_records(lang, Box::leak(text.into_boxed_str())),
            None => Catalog { lang, map: HashMap::new() },
        }
    }

    /// The build's format: one record per entry of `data::KEYS`, in order,
    /// separated by U+001E; a plural record has its forms in the order of
    /// `rule.categories()`, separated by U+001F; an empty record is
    /// untranslated (English is shown).
    fn from_records(lang: &'static Language, text: &'static str) -> Catalog {
        let cats = lang.rule.categories();
        let mut map = HashMap::with_capacity(data::KEYS.len());
        for (i, rec) in text.split('\u{1e}').enumerate() {
            let Some(&key) = data::KEYS.get(i) else { break };
            if rec.is_empty() {
                continue;
            }
            let entry = if data::KEY_PLURAL[i] {
                let forms: Vec<(Plural, &'static str)> = cats.iter().copied().zip(rec.split('\u{1f}')).collect();
                if forms.len() != cats.len() || forms.iter().any(|(_, f)| f.is_empty()) {
                    continue;
                }
                Entry::Plural(forms)
            } else {
                Entry::Text(rec)
            };
            map.insert(key, entry);
        }
        Catalog { lang, map }
    }

    /// Parses one language file: `{"English": "translation", "{0} alerts":
    /// {"one": "...", "other": "..."}}`. Keys starting with "_" are notes.
    /// Strings are leaked once so lookups can hand out `&'static str`; a
    /// catalog is built once per run (and per test).
    pub fn parse(lang: &'static Language, json: &str) -> Result<Catalog, LoadError> {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|e| LoadError(e.to_string()))?;
        let obj = v.as_object().ok_or_else(|| LoadError("not an object".into()))?;
        let mut map = HashMap::with_capacity(obj.len());
        for (k, v) in obj {
            if k.starts_with('_') {
                continue;
            }
            let key: &'static str = Box::leak(k.clone().into_boxed_str());
            let entry = match v {
                serde_json::Value::String(s) if !s.is_empty() => Entry::Text(Box::leak(s.clone().into_boxed_str())),
                serde_json::Value::Object(forms) => {
                    let mut out = Vec::new();
                    for (c, s) in forms {
                        let (Some(cat), Some(s)) = (Plural::from_name(c), s.as_str()) else {
                            return Err(LoadError(format!("bad plural form {c} in {k}")));
                        };
                        out.push((cat, &*Box::leak(s.to_string().into_boxed_str())));
                    }
                    Entry::Plural(out)
                }
                _ => continue,
            };
            map.insert(key, entry);
        }
        Ok(Catalog { lang, map })
    }

    pub fn language(&self) -> &'static Language {
        self.lang
    }

    pub fn tr(&self, key: &'static str) -> &'static str {
        match self.map.get(key) {
            Some(Entry::Text(s)) => s,
            _ => strip_ctx(key),
        }
    }

    pub fn trf(&self, key: &'static str, args: &[&dyn Display]) -> String {
        fill(self.tr(key), args)
    }

    /// The plural form for `n`; `{0}` is `n` unless `args` gives more.
    pub fn trn(&self, one: &'static str, other: &'static str, n: u64, args: &[&dyn Display]) -> String {
        let cat = plural_category(self.lang.tag, n);
        let pattern = match self.map.get(other) {
            Some(Entry::Plural(forms)) => forms
                .iter()
                .find(|(c, _)| *c == cat)
                .or_else(|| forms.iter().find(|(c, _)| *c == Plural::Other))
                .map(|(_, s)| *s),
            _ => None,
        }
        .unwrap_or(if n == 1 { strip_ctx(one) } else { strip_ctx(other) });
        if args.is_empty() {
            fill(pattern, &[&n])
        } else {
            fill(pattern, args)
        }
    }

    /// Writes a number with this language's decimal separator.
    pub fn num(&self, v: f64, decimals: usize) -> String {
        let s = format!("{:.*}", decimals, v);
        let sep = decimal_separator(self.lang.tag);
        if sep == '.' {
            s
        } else {
            s.replace('.', &sep.to_string())
        }
    }
}

fn strip_ctx(key: &'static str) -> &'static str {
    match key.find('\u{4}') {
        Some(i) => &key[i + 1..],
        None => key,
    }
}

/// Puts `args` into `{0}`, `{1}` ...; `{{` and `}}` are literal braces. An
/// index with no argument is left as written, so a bad translation shows
/// up instead of crashing.
pub fn fill(pattern: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(pattern.len() + 16);
    let b = pattern.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'{' if b.get(i + 1) == Some(&b'{') => {
                out.push('{');
                i += 2;
            }
            b'}' if b.get(i + 1) == Some(&b'}') => {
                out.push('}');
                i += 2;
            }
            b'{' => {
                let end = pattern[i..].find('}').map(|e| i + e);
                match end.and_then(|e| pattern[i + 1..e].parse::<usize>().ok().map(|n| (e, n))) {
                    Some((e, n)) if n < args.len() => {
                        let _ = write!(out, "{}", args[n]);
                        i = e + 1;
                    }
                    _ => {
                        out.push('{');
                        i += 1;
                    }
                }
            }
            _ => {
                // Copy one whole UTF-8 character.
                let ch = pattern[i..].chars().next().unwrap_or('\u{fffd}');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

/// The placeholders a pattern uses, sorted, for the catalog tests.
pub fn placeholders(pattern: &str) -> Vec<usize> {
    let mut v = Vec::new();
    let b = pattern.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' && b.get(i + 1) == Some(&b'{') {
            i += 2;
            continue;
        }
        if b[i] == b'{' {
            if let Some(e) = pattern[i..].find('}') {
                if let Ok(n) = pattern[i + 1..i + e].parse::<usize>() {
                    v.push(n);
                }
                i += e + 1;
                continue;
            }
        }
        i += 1;
    }
    v.sort_unstable();
    v
}

static ACTIVE: OnceLock<Catalog> = OnceLock::new();

/// Sets the language for this run. Call once, at start, before any window
/// is made. Later calls are ignored (the first one wins).
pub fn init(tag: &str) {
    let _ = ACTIVE.set(Catalog::embedded(tag));
}

fn active() -> &'static Catalog {
    ACTIVE.get_or_init(Catalog::english)
}

/// The catalog in use, for code that formats with an explicit catalog
/// (see `format.rs`: stored text is always written in English).
pub fn catalog() -> &'static Catalog {
    active()
}

/// The language in use.
pub fn language() -> &'static Language {
    active().language()
}

/// True for Arabic, Hebrew, Persian and Urdu: windows are mirrored.
pub fn is_rtl() -> bool {
    language().rtl
}

/// The translation of `key`.
pub fn tr(key: &'static str) -> &'static str {
    active().tr(key)
}

/// The translation with its placeholders filled.
pub fn trf(key: &'static str, args: &[&dyn Display]) -> String {
    active().trf(key, args)
}

/// The plural form for `n`, with `{0}` = `n`.
pub fn trn(one: &'static str, other: &'static str, n: u64) -> String {
    active().trn(one, other, n, &[])
}

/// The plural form for `n`, with explicit placeholder values.
pub fn trn_args(one: &'static str, other: &'static str, n: u64, args: &[&dyn Display]) -> String {
    active().trn(one, other, n, args)
}

/// A string whose English word has more than one meaning. The catalog key
/// is `ctx\u{4}key`; pass it as one literal so the extractor finds it, for
/// example `tr_ctx("memory\u{4}Free")`.
pub fn tr_ctx(key_with_ctx: &'static str) -> &'static str {
    active().tr(key_with_ctx)
}

/// Marks a string kept in a table (a const array, a match arm that returns
/// `&'static str`) for translation without translating it yet. Show it with
/// `tr(value)`. The extractor finds `n_` calls with a literal.
pub const fn n_(s: &'static str) -> &'static str {
    s
}

/// A number with the active language's decimal separator.
pub fn num(v: f64, decimals: usize) -> String {
    active().num(v, decimals)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Not literal calls, so the extractor leaves these test keys out.
    const ONE: &str = "{0} alert";
    const OTHER: &str = "{0} alerts";

    #[test]
    fn fill_basics() {
        assert_eq!(fill("{0} of {1}", &[&3, &"C:"]), "3 of C:");
        assert_eq!(fill("{1} sur {0}", &[&3, &"C:"]), "C: sur 3");
        assert_eq!(fill("{{0}} {0}", &[&7]), "{0} 7");
        assert_eq!(fill("missing {2}", &[&1]), "missing {2}");
        assert_eq!(fill("ünïcødé {0} ✓", &[&"x"]), "ünïcødé x ✓");
        assert_eq!(fill("{", &[]), "{");
        assert_eq!(fill("{abc}", &[]), "{abc}");
    }

    #[test]
    fn placeholder_list() {
        assert_eq!(placeholders("{1} and {0} {{2}}"), vec![0, 1]);
        assert!(placeholders("none").is_empty());
    }

    #[test]
    fn english_is_identity() {
        let c = Catalog::english();
        assert_eq!(c.tr("Memory"), "Memory");
        assert_eq!(c.tr("memory\u{4}Free"), "Free");
        assert_eq!(c.trn(ONE, OTHER, 1, &[]), "1 alert");
        assert_eq!(c.trn(ONE, OTHER, 5, &[]), "5 alerts");
        assert_eq!(c.num(3.5, 1), "3.5");
    }

    #[test]
    fn choose_maps_os_tags() {
        assert_eq!(choose(&["pt-PT"]).tag, "pt-PT");
        assert_eq!(choose(&["pt-BR"]).tag, "pt-BR");
        assert_eq!(choose(&["pt"]).tag, "pt-BR");
        assert_eq!(choose(&["es-MX"]).tag, "es-419");
        assert_eq!(choose(&["es-ES"]).tag, "es");
        assert_eq!(choose(&["es"]).tag, "es");
        assert_eq!(choose(&["zh-CN"]).tag, "zh-Hans");
        assert_eq!(choose(&["zh-Hant-TW"]).tag, "zh-Hant");
        assert_eq!(choose(&["zh-HK"]).tag, "zh-Hant");
        assert_eq!(choose(&["sr-Cyrl-RS"]).tag, "sr-Cyrl");
        assert_eq!(choose(&["sr-Latn-RS"]).tag, "sr-Latn");
        assert_eq!(choose(&["sr"]).tag, "sr-Cyrl");
        assert_eq!(choose(&["fr-CA"]).tag, "fr-CA");
        assert_eq!(choose(&["fr-BE"]).tag, "fr");
        assert_eq!(choose(&["en-GB"]).tag, "en-GB");
        assert_eq!(choose(&["en-US"]).tag, "en");
        assert_eq!(choose(&["ku-Arab-IQ"]).tag, "ckb");
        assert_eq!(choose(&["ku-TR"]).tag, "kmr");
        assert_eq!(choose(&["ckb-IQ"]).tag, "ckb");
        assert_eq!(choose(&["nn-NO"]).tag, "nb");
        assert_eq!(choose(&["de_DE.UTF-8"]).tag, "de");
        assert_eq!(choose(&["xx", "ja-JP"]).tag, "ja");
        assert_eq!(choose(&["xx"]).tag, "en");
        assert_eq!(choose::<&str>(&[]).tag, "en");
        assert_eq!(choose(&["en-IN"]).tag, "en-GB");
    }

    #[test]
    fn plural_rules() {
        use Plural::*;
        let cats = |t: &str| [0u64, 1, 2, 3, 5, 11, 12, 21, 22, 25, 100, 101, 111].map(|n| plural_category(t, n));
        assert_eq!(cats("en"), [Other, One, Other, Other, Other, Other, Other, Other, Other, Other, Other, Other, Other]);
        assert_eq!(cats("ru"), [Many, One, Few, Few, Many, Many, Many, One, Few, Many, Many, One, Many]);
        assert_eq!(cats("pl")[7], Many); // 21 in Polish
        assert_eq!(cats("ar"), [Zero, One, Two, Few, Few, Many, Many, Many, Many, Many, Other, Other, Many]);
        assert_eq!(plural_category("fr", 0), One);
        assert_eq!(plural_category("pt-BR", 0), One);
        assert_eq!(plural_category("pt-PT", 0), Other);
        assert_eq!(plural_category("ja", 1), Other);
        assert_eq!(plural_category("ro", 19), Few);
        assert_eq!(plural_category("ro", 20), Other);
        assert_eq!(plural_category("fil", 4), Other);
        assert_eq!(plural_category("fil", 5), One);
    }

    #[test]
    fn every_category_a_number_lands_in_is_required() {
        for l in LANGUAGES {
            let req = required_categories(l.tag);
            for n in 0..=1000u64 {
                let c = plural_category(l.tag, n);
                assert!(req.contains(&c), "{} n={} gives {:?}", l.tag, n, c);
            }
        }
    }

    #[test]
    fn parse_and_lookup() {
        let lang = find("ru").unwrap();
        let c = Catalog::parse(
            lang,
            r#"{"_note":"x","Memory":"Память","{0} alerts":{"one":"{0} оповещение","few":"{0} оповещения","many":"{0} оповещений"}}"#,
        )
        .unwrap();
        assert_eq!(c.tr("Memory"), "Память");
        // Not literal calls, so the extractor leaves these test keys out.
        let missing = "Not there";
        assert_eq!(c.tr(missing), "Not there");
        assert_eq!(c.trn(ONE, OTHER, 21, &[]), "21 оповещение");
        assert_eq!(c.trn(ONE, OTHER, 3, &[]), "3 оповещения");
        assert_eq!(c.trn(ONE, OTHER, 5, &[]), "5 оповещений");
        assert_eq!(c.num(3.5, 1), "3,5");
        assert!(Catalog::parse(lang, "[]").is_err());
        assert!(Catalog::parse(lang, r#"{"a":{"lots":"x"}}"#).is_err());
    }

    #[test]
    fn unknown_tag_is_english() {
        assert_eq!(Catalog::embedded("xx").language().tag, "en");
    }

    #[test]
    fn languages_match_the_shared_list() {
        let rows: Vec<Vec<serde_json::Value>> =
            serde_json::from_str(include_str!("../../../scripts/i18n-languages.json")).unwrap();
        assert_eq!(LANGUAGES.len(), 120);
        assert_eq!(rows.len(), LANGUAGES.len());
        for (r, l) in rows.iter().zip(LANGUAGES) {
            assert_eq!(r[0].as_str().unwrap(), l.tag);
            assert_eq!(r[3].as_bool().unwrap(), l.rtl, "{}", l.tag);
        }
        let mut t: Vec<_> = LANGUAGES.iter().map(|l| l.tag).collect();
        t.sort_unstable();
        t.dedup();
        assert_eq!(t.len(), 120);
        let rtl: Vec<_> = LANGUAGES.iter().filter(|l| l.rtl).map(|l| l.tag).collect();
        assert_eq!(rtl, ["ar", "he", "fa", "ur", "ps", "sd", "ckb", "ug"]);
    }

    /// The Rust rules give the same category as the gettext formula written
    /// in each PO header (scripts/i18n.py plural-table), for 0 to 200.
    #[test]
    fn plural_rules_match_the_po_headers() {
        let table: HashMap<String, String> =
            serde_json::from_str(include_str!("../i18n/plural-table.json")).unwrap();
        for l in LANGUAGES {
            let want = &table[l.tag];
            for (n, c) in want.chars().enumerate() {
                let got = match l.rule.category(n as u64) {
                    Plural::Zero => 'z',
                    Plural::One => 'o',
                    Plural::Two => 't',
                    Plural::Few => 'f',
                    Plural::Many => 'm',
                    Plural::Other => 'x',
                };
                assert_eq!(got, c, "{} n={}", l.tag, n);
            }
        }
        assert_eq!(Rule::Br.category(1_000_000), Plural::Many);
        assert_eq!(Rule::Ro.category(101), Plural::Few);
    }

    /// Every language has the strings the app shows (a new string may wait
    /// for its translations, so at least 90% each), with the right plural
    /// forms and the same placeholders as the English.
    /// `python3 scripts/i18n.py check --strict` requires all of them.
    #[test]
    fn every_language_is_complete() {
        assert!(data::KEYS.len() > 500, "messages.pot looks too small");
        assert_eq!(data::LOCALES.len(), LANGUAGES.len() - 1, "a language file is missing");
        let mut problems = Vec::new();
        for l in &LANGUAGES[1..] {
            let c = Catalog::embedded(l.tag);
            let mut untranslated = 0;
            for (i, &key) in data::KEYS.iter().enumerate() {
                let want = placeholders(strip_ctx(key));
                match c.map.get(key) {
                    None => untranslated += 1,
                    Some(Entry::Text(t)) => {
                        if data::KEY_PLURAL[i] {
                            problems.push(format!("{}: plural expected {key:?}", l.tag));
                        }
                        if placeholders(t) != want {
                            problems.push(format!("{}: placeholders differ {key:?} -> {t:?}", l.tag));
                        }
                    }
                    Some(Entry::Plural(forms)) => {
                        let cats: Vec<_> = forms.iter().map(|(c, _)| *c).collect();
                        if cats != l.rule.categories() {
                            problems.push(format!("{}: plural forms {cats:?} {key:?}", l.tag));
                        }
                        for (cat, f) in forms {
                            let got = placeholders(f);
                            let ok = got.iter().all(|p| want.contains(p))
                                && want.iter().all(|p| got.contains(p) || (*p == 0 && matches!(cat, Plural::Zero | Plural::Two)));
                            if !ok {
                                problems.push(format!("{}: {} form placeholders {key:?} -> {f:?}", l.tag, cat.name()));
                            }
                        }
                    }
                }
            }
            if untranslated * 10 > data::KEYS.len() {
                problems.push(format!("{}: {untranslated} of {} strings untranslated", l.tag, data::KEYS.len()));
            }
        }
        assert!(problems.is_empty(), "{} problems, first: {:#?}", problems.len(), &problems[..problems.len().min(20)]);
    }

    #[test]
    fn rtl_and_numbers_follow_the_language() {
        let ar = Catalog::embedded("ar");
        assert!(ar.language().rtl);
        assert_eq!(Catalog::embedded("de").num(3.5, 1), "3,5");
        assert_eq!(Catalog::embedded("hi").num(3.5, 1), "3.5");
        let key = data::KEYS.iter().copied().find(|k| *k == "Memory").expect("Memory is a string of the app");
        assert_ne!(Catalog::embedded("ja").tr(key), "Memory");
    }
}
