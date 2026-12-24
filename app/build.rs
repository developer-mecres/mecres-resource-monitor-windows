// Embeds the Windows app manifest (modern controls, per-monitor DPI, long
// paths) and the Mecres icon (app/mecres.ico, a copy of
// branding/signature-rings/signature-rings-favicon.ico) with the MSVC linker. No
// resource compiler needed: the icon is turned into a .res file here, and
// link.exe takes .res files directly.
use std::path::Path;

mod build_keys;

/// Gives a local build the keys from the file in the home folder. Says so
/// when a local build has none: it would then report nothing, silently.
fn local_keys() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_keys.rs");
    let env = |n: &str| std::env::var(n).ok();
    let set = |n: &str| env(n).is_some_and(|v| !v.trim().is_empty());
    let file = env("USERPROFILE").or_else(|| env("HOME")).map(|h| Path::new(&h).join(build_keys::FILE));
    let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
    if let Some(f) = file.filter(|_| text.is_some()) {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    let keys = build_keys::from_file(env, text.as_deref());
    for (name, value) in &keys {
        println!("cargo:rustc-env={name}={value}");
    }
    if keys.is_empty() && !set("CI") && !set(build_keys::VERSION) && !set("MECRES_SENTRY_DSN") {
        println!("cargo:warning=No Sentry or PostHog keys: this build reports nothing. See docs/TELEMETRY.md, Local builds.");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=mecres.ico");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows") && target.contains("msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\app.manifest");
        let out = std::env::var("OUT_DIR").expect("OUT_DIR");
        let ico = std::fs::read(Path::new(&dir).join("mecres.ico")).expect("app/mecres.ico");
        let res = icon_res(&ico).expect("app/mecres.ico is not a valid .ico file");
        let res_path = Path::new(&out).join("mecres.res");
        std::fs::write(&res_path, res).expect("write mecres.res");
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
    println!("cargo:rerun-if-env-changed=MRM_SEMGREP_DATE");
    println!("cargo:rerun-if-env-changed=MRM_VERSION");
    // Crash report and usage keys (docs/TELEMETRY.md); empty means off.
    for k in ["MECRES_SENTRY_DSN", "MECRES_POSTHOG_KEY", "MECRES_POSTHOG_HOST"] {
        println!("cargo:rerun-if-env-changed={k}");
    }
    local_keys();
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// Must match `APP_ICON_ID` in src/win/util.rs. Explorer shows the lowest-numbered group icon.
const GROUP_ID: u16 = 1;
const LANG_EN_US: u16 = 0x0409;

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// One resource entry in the .res format: header with numeric type and name, then data padded to 4 bytes.
fn push_resource(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&kind.to_le_bytes()); // TYPE
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&name.to_le_bytes()); // NAME
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&(if kind == 0 { 0 } else { LANG_EN_US }).to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// Turns an .ico file into a .res file with one RT_ICON per image and one RT_GROUP_ICON (id 1).
fn icon_res(ico: &[u8]) -> Option<Vec<u8>> {
    if u16le(ico, 0)? != 0 || u16le(ico, 2)? != 1 {
        return None;
    }
    let count = u16le(ico, 4)? as usize;
    if count == 0 {
        return None;
    }
    let mut out = Vec::new();
    push_resource(&mut out, 0, 0, 0, &[]); // The empty entry every .res file starts with.
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(count as u16).to_le_bytes());
    for i in 0..count {
        let e = 6 + i * 16;
        let dir = ico.get(e..e + 12)?; // width, height, colors, reserved, planes, bit count, size
        let size = u32le(ico, e + 8)? as usize;
        let offset = u32le(ico, e + 12)? as usize;
        let image = ico.get(offset..offset.checked_add(size)?)?;
        let id = (i + 1) as u16;
        push_resource(&mut out, RT_ICON, id, 0x1010, image);
        group.extend_from_slice(dir);
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_resource(&mut out, RT_GROUP_ICON, GROUP_ID, 0x1030, &group);
    Some(out)
}
