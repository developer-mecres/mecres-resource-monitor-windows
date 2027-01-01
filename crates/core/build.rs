//! Packs the translations into the binary.
//!
//! Inputs: `scripts/i18n-languages.json` (the 120 languages), and
//! `i18n/messages.pot` + `i18n/<tag>.po` (gettext, edited on Weblate).
//! Output in OUT_DIR/locales.rs: LANGUAGES, KEYS (every source string, in
//! messages.pot order), KEY_PLURAL, and LOCALES: per language, its
//! translations as records (see `Catalog::from_records`), deflate-compressed.
//! MRM_I18N_REVIEWED_ONLY=1 leaves out translations marked fuzzy.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

struct Entry {
    ctx: Option<String>,
    id: String,
    plural: Option<String>,
    strs: Vec<String>,
    fuzzy: bool,
}

impl Entry {
    fn key(&self) -> String {
        let k = self.plural.clone().unwrap_or_else(|| self.id.clone());
        match &self.ctx {
            Some(c) => format!("{c}\u{4}{k}"),
            None => k,
        }
    }
}

fn unquote(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A small gettext PO reader: msgctxt, msgid, msgid_plural, msgstr,
/// msgstr[n], continuation lines, "#, fuzzy", obsolete "#~" skipped.
fn read_po(path: &Path) -> Vec<Entry> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out = Vec::new();
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut fuzzy = false;
    let flush = |fields: &mut Vec<(String, String)>, fuzzy: &mut bool, out: &mut Vec<Entry>| {
        if fields.iter().any(|(k, _)| k == "msgid") {
            let get = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| unquote(v));
            let mut strs: Vec<(usize, String)> = fields
                .iter()
                .filter_map(|(k, v)| k.strip_prefix("msgstr[").and_then(|r| r.strip_suffix(']')).map(|i| (i.parse().unwrap(), unquote(v))))
                .collect();
            strs.sort_by_key(|(i, _)| *i);
            let plural = get("msgid_plural");
            let strs = if plural.is_some() { strs.into_iter().map(|(_, s)| s).collect() } else { vec![get("msgstr").unwrap_or_default()] };
            let e = Entry { ctx: get("msgctxt"), id: get("msgid").unwrap(), plural, strs, fuzzy: *fuzzy };
            if !(e.id.is_empty() && e.ctx.is_none()) {
                out.push(e);
            }
        }
        fields.clear();
        *fuzzy = false;
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            flush(&mut fields, &mut fuzzy, &mut out);
            continue;
        }
        if line.starts_with("#~") {
            continue;
        }
        if let Some(flags) = line.strip_prefix("#,") {
            fuzzy = flags.split(',').any(|f| f.trim() == "fuzzy");
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if line.starts_with('"') {
            let last = fields.last_mut().unwrap_or_else(|| panic!("{}: stray line {raw:?}", path.display()));
            last.1.push_str(&line[1..line.len() - 1]);
            continue;
        }
        let (name, rest) = line.split_once(' ').unwrap_or_else(|| panic!("{}: cannot read {raw:?}", path.display()));
        let rest = rest.trim();
        assert!(rest.starts_with('"') && rest.ends_with('"'), "{}: cannot read {raw:?}", path.display());
        fields.push((name.to_string(), rest[1..rest.len() - 1].to_string()));
    }
    flush(&mut fields, &mut fuzzy, &mut out);
    out
}

/// One row of i18n-languages.json: [tag, english, native, rtl, rule, decimal].
struct Lang {
    tag: String,
    native: String,
    rtl: bool,
    rule: String,
    decimal: char,
}

fn rule_variant(r: &str) -> &'static str {
    match r {
        "one1" => "One1",
        "one01" => "One01",
        "other" => "Other",
        "ru" => "Ru",
        "pl" => "Pl",
        "cs" => "Cs",
        "bcs" => "Bcs",
        "ro" => "Ro",
        "ar" => "Ar",
        "he" => "He",
        "fil" => "Fil",
        "lv" => "Lv",
        "lt" => "Lt",
        "sl" => "Sl",
        "mk" => "Mk",
        "ga" => "Ga",
        "cy" => "Cy",
        "mt" => "Mt",
        "gd" => "Gd",
        "br" => "Br",
        other => panic!("unknown plural rule {other}"),
    }
}

fn nforms(r: &str) -> usize {
    match r {
        "one1" | "one01" | "fil" | "mk" => 2,
        "other" => 1,
        "ru" | "pl" | "cs" | "bcs" | "ro" | "lt" | "he" | "lv" => 3,
        "sl" | "gd" => 4,
        "ga" | "mt" | "br" => 5,
        "ar" | "cy" => 6,
        other => panic!("unknown plural rule {other}"),
    }
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dir = manifest.join("i18n");
    let langs_path = manifest.join("../../scripts/i18n-languages.json");
    println!("cargo:rerun-if-changed={}", dir.display());
    println!("cargo:rerun-if-changed={}", langs_path.display());
    println!("cargo:rerun-if-env-changed=MRM_I18N_REVIEWED_ONLY");
    let reviewed_only = std::env::var("MRM_I18N_REVIEWED_ONLY").map(|v| v == "1").unwrap_or(false);

    let rows: Vec<Vec<serde_json::Value>> = serde_json::from_str(&fs::read_to_string(&langs_path).unwrap()).unwrap();
    let langs: Vec<Lang> = rows
        .iter()
        .map(|r| Lang {
            tag: r[0].as_str().unwrap().to_string(),
            native: r[2].as_str().unwrap().to_string(),
            rtl: r[3].as_bool().unwrap(),
            rule: r[4].as_str().unwrap().to_string(),
            decimal: r[5].as_str().unwrap().chars().next().unwrap(),
        })
        .collect();
    assert_eq!(langs[0].tag, "en", "English must come first");

    let pot_path = dir.join("messages.pot");
    println!("cargo:rerun-if-changed={}", pot_path.display());
    let pot = if pot_path.exists() { read_po(&pot_path) } else { Vec::new() };
    let keys: Vec<String> = pot.iter().map(Entry::key).collect();

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let mut src = String::new();
    src.push_str("pub static LANGUAGES: &[super::Language] = &[\n");
    for l in &langs {
        let _ = writeln!(
            src,
            "    super::Language {{ tag: {:?}, native: {:?}, rtl: {}, rule: super::Rule::{}, decimal: {:?} }},",
            l.tag,
            l.native,
            l.rtl,
            rule_variant(&l.rule),
            l.decimal
        );
    }
    src.push_str("];\n\npub static KEYS: &[&str] = &[\n");
    for k in &keys {
        let _ = writeln!(src, "    {k:?},");
    }
    src.push_str("];\n\npub static KEY_PLURAL: &[bool] = &[\n");
    for e in &pot {
        let _ = writeln!(src, "    {},", e.plural.is_some());
    }
    src.push_str("];\n\npub static LOCALES: &[(&str, &[u8])] = &[\n");
    for l in &langs[1..] {
        let po = dir.join(format!("{}.po", l.tag));
        println!("cargo:rerun-if-changed={}", po.display());
        if !po.exists() {
            continue;
        }
        let n = nforms(&l.rule);
        let by_key: std::collections::HashMap<String, Entry> = read_po(&po).into_iter().map(|e| (e.key(), e)).collect();
        let mut records: Vec<String> = Vec::with_capacity(keys.len());
        for (k, p) in keys.iter().zip(&pot) {
            let rec = match by_key.get(k) {
                Some(e) if reviewed_only && e.fuzzy => String::new(),
                Some(e) if p.plural.is_some() => {
                    if e.strs.len() == n && e.strs.iter().all(|s| !s.is_empty()) {
                        e.strs.join("\u{1f}")
                    } else {
                        String::new()
                    }
                }
                Some(e) => e.strs.first().cloned().unwrap_or_default(),
                None => String::new(),
            };
            assert!(!rec.contains('\u{1e}'), "{}: record separator inside {k:?}", l.tag);
            records.push(rec);
        }
        let packed = miniz_oxide::deflate::compress_to_vec(records.join("\u{1e}").as_bytes(), 9);
        let file = out_dir.join(format!("{}.bin", l.tag));
        fs::write(&file, packed).unwrap();
        let _ = writeln!(src, "    ({:?}, include_bytes!({:?})),", l.tag, file.display().to_string());
    }
    src.push_str("];\n");
    fs::write(out_dir.join("locales.rs"), src).unwrap();
}
