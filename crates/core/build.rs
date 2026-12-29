//! Embeds every translation in `i18n/<tag>.json` into the binary.
//! `i18n/source.json` is the English catalog for translators, not a locale.

use std::fs;
use std::path::Path;

fn main() {
    let dir = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("i18n");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut tags: Vec<String> = fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.ends_with(".json") && n != "source.json")
                .map(|n| n.trim_end_matches(".json").to_string())
                .collect()
        })
        .unwrap_or_default();
    tags.sort();
    let mut out = String::from("pub static LOCALES: &[(&str, &str)] = &[\n");
    for t in &tags {
        let p = dir.join(format!("{t}.json"));
        println!("cargo:rerun-if-changed={}", p.display());
        out.push_str(&format!("    ({t:?}, include_str!({:?})),\n", p.display().to_string()));
    }
    out.push_str("];\n");
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("locales.rs");
    fs::write(dest, out).unwrap();
}
