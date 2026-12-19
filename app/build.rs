// Embeds the Windows app manifest (modern controls, per-monitor DPI, long
// paths) with the MSVC linker. No resource compiler needed.
fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") && target.contains("msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\app.manifest");
    }
    println!("cargo:rerun-if-env-changed=MRM_SEMGREP_DATE");
}
