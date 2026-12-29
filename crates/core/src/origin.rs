//! Which processes are part of Windows, and which belong to somebody else.
//!
//! A file has to prove that it is Windows: it must sit in one of Windows' own
//! folders *and* carry Microsoft's signature. A name or a folder alone is not
//! enough. Drivers' programs live in C:\Windows\System32\DriverStore, and
//! anyone can call a program svchost.exe.
//!
//! The Windows layer (app/src/win/signing.rs) reads the signatures on a
//! background thread; the rules here are pure. A file that can't be proven is
//! not Windows. The one exception is a file Windows wouldn't let us check at
//! all: then both its folder and the offline list of names must agree.

use std::collections::HashSet;
use std::sync::OnceLock;

/// Who signed a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signer {
    /// A part of Windows ("Windows System Component" key usage).
    Windows,
    /// Microsoft, but not as a part of Windows (Office, .NET, Edge).
    Microsoft,
    /// Another company's driver program that Microsoft tested (WHQL). The
    /// signature is Microsoft's and says nothing about whose program it is.
    Hardware,
    /// Another company, by the name in its certificate.
    Other(String),
    /// No signature, or a broken or untrusted one.
    Unsigned,
    /// Windows wouldn't let us check (the file can't be opened, or its
    /// catalogue service isn't working).
    Unknown,
}

/// What the Windows layer read from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// None when it wasn't asked: only files that would otherwise count as
    /// Windows have to prove it (hashing a 300 MB app would be a waste).
    pub signer: Option<Signer>,
    /// The company in the file's version details. Anyone can write anything
    /// there, so it only helps to name and join other companies' rows.
    pub company: String,
}

/// A certificate whose chain Windows already found valid.
#[derive(Debug, Clone, Default)]
pub struct Cert {
    /// The chain ends in one of Microsoft's own roots.
    pub ms_root: bool,
    /// Its enhanced key usages.
    pub usages: Vec<String>,
    /// Its organisation, or else its name.
    pub name: String,
}

const USAGE_WINDOWS: &str = "1.3.6.1.4.1.311.10.3.6";
const USAGE_HARDWARE: [&str; 2] = ["1.3.6.1.4.1.311.10.3.5", "1.3.6.1.4.1.311.10.3.39"];

/// Who a valid signature belongs to. A certificate can call itself
/// "Microsoft Windows", so the name counts only under Microsoft's own roots.
pub fn signer(c: &Cert) -> Signer {
    let has = |u: &str| c.usages.iter().any(|x| x == u);
    if !c.ms_root {
        return Signer::Other(c.name.trim().to_string());
    }
    if USAGE_HARDWARE.iter().any(|u| has(u)) {
        Signer::Hardware
    } else if has(USAGE_WINDOWS) {
        Signer::Windows
    } else if is_microsoft(&c.name) {
        Signer::Microsoft
    } else {
        Signer::Other(c.name.trim().to_string())
    }
}

/// The publisher to show for a program the pointer rests on. `None`: its
/// signature is still being checked. A signature names the publisher; the
/// company in a file's own details is only a claim, so it is never enough.
pub fn publisher_text(facts: Option<&Facts>) -> String {
    use crate::i18n::{tr, trf};
    let Some(f) = facts else { return tr("Checking...").into() };
    match &f.signer {
        Some(Signer::Windows) => "Microsoft Windows".into(),
        Some(Signer::Microsoft) => "Microsoft Corporation".into(),
        Some(Signer::Other(n)) if !n.trim().is_empty() => n.trim().into(),
        Some(Signer::Hardware) if !f.company.trim().is_empty() => trf("{0} (driver tested by Microsoft)", &[&f.company.trim()]),
        Some(Signer::Unsigned) => tr("Unknown publisher (not signed)").into(),
        Some(Signer::Unknown) | None => tr("Unknown publisher (couldn't be checked)").into(),
        _ => tr("Unknown publisher").into(),
    }
}

/// The offline list of exe names that are part of Windows, updated with each
/// release by scripts/update-windows-process-list.ps1.
const KNOWN: &str = include_str!("../data/windows-processes.txt");

/// Whether this exe name is one of Windows' own. Never enough by itself.
pub fn is_known_name(name: &str) -> bool {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let set = SET.get_or_init(|| KNOWN.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect());
    set.contains(name.to_lowercase().as_str())
}

/// Windows' own programs that never belong to an app, whoever started them.
/// (An installer that restarts Explorer doesn't own Explorer.) Helpers that
/// apps do start for themselves, like conhost and cmd, are not here.
const NEVER_AN_APPS: [&str; 45] = [
    "aggregatorhost.exe",
    "applicationframehost.exe",
    "audiodg.exe",
    "backgroundtaskhost.exe",
    "consent.exe",
    "csrss.exe",
    "ctfmon.exe",
    "dashost.exe",
    "dwm.exe",
    "explorer.exe",
    "fontdrvhost.exe",
    "lockapp.exe",
    "logonui.exe",
    "lsaiso.exe",
    "lsass.exe",
    "mpdefendercoreservice.exe",
    "msmpeng.exe",
    "ngciso.exe",
    "nissrv.exe",
    "runtimebroker.exe",
    "searchfilterhost.exe",
    "searchhost.exe",
    "searchindexer.exe",
    "searchprotocolhost.exe",
    "securityhealthservice.exe",
    "securityhealthsystray.exe",
    "services.exe",
    "shellexperiencehost.exe",
    "shellhost.exe",
    "sihost.exe",
    "smartscreen.exe",
    "smss.exe",
    "spoolsv.exe",
    "sppsvc.exe",
    "startmenuexperiencehost.exe",
    "svchost.exe",
    "taskhostw.exe",
    "textinputhost.exe",
    "tiworker.exe",
    "trustedinstaller.exe",
    "userinit.exe",
    "wininit.exe",
    "winlogon.exe",
    "wmiprvse.exe",
    "wudfhost.exe",
];

pub fn never_an_apps(name: &str) -> bool {
    NEVER_AN_APPS.contains(&name.to_lowercase().as_str())
}

/// Places under C:\Windows where ordinary programs or users can put files.
/// Lower case, relative to the Windows folder.
const LOOSE: [&str; 9] = [
    "temp",
    "tasks",
    "tracing",
    "debug",
    "downloaded program files",
    "system32\\tasks",
    "syswow64\\tasks",
    "system32\\spool\\drivers",
    "system32\\spool\\printers",
];

/// Whether a path relative to the Windows folder is in such a place.
pub fn is_loose(rel: &str) -> bool {
    let rel = rel.trim_start_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    LOOSE.iter().any(|d| rel.strip_prefix(d).is_some_and(|r| r.starts_with('\\')))
}

/// Endings that companies write in many ways ("Dell Inc.", "Dell INC").
const COMPANY_ENDINGS: [&str; 20] = [
    "inc", "incorporated", "llc", "ltd", "limited", "corp", "corporation", "co", "company", "gmbh", "ag", "sa", "bv", "ab", "oy", "plc", "pte",
    "pty", "srl", "sarl",
];

/// A company name for comparing: "Citrix Systems, Inc." -> "citrix systems".
pub fn company_key(name: &str) -> String {
    // "Inc." and "S.A." lose their dots; other punctuation parts words.
    let flat: String = name.to_lowercase().chars().filter(|c| *c != '.').map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let mut words: Vec<&str> = flat.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| COMPANY_ENDINGS.contains(w)) {
        words.pop();
    }
    words.join(" ")
}

pub fn is_microsoft(name: &str) -> bool {
    let k = company_key(name);
    k == "microsoft" || k.starts_with("microsoft ")
}

/// A company name for a row: "Realtek Semiconductor Corp." -> "Realtek
/// Semiconductor". Its own capitals are kept.
pub fn company_label(name: &str) -> String {
    let mut words: Vec<&str> = name.split_whitespace().collect();
    while words.len() > 1 {
        let last: String = words[words.len() - 1].to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        if !last.is_empty() && !COMPANY_ENDINGS.contains(&last.as_str()) {
            break;
        }
        words.pop();
    }
    words.join(" ").trim_end_matches([',', '.', ' ']).to_string()
}

/// A Store app's package from its folder name, as (key, name): the version
/// and processor parts change with every update and are left out.
/// "Claude_19.3_x64__pzs8sxrjxfjjc" -> ("claude_pzs8sxrjxfjjc", "Claude").
pub fn package(folder: &str) -> Option<(String, String)> {
    let (name, _) = folder.split_once('_')?;
    let (_, publisher) = folder.rsplit_once('_')?;
    if name.is_empty() || publisher.len() != 13 || !publisher.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let label = name.rsplit('.').next().filter(|l| !l.is_empty()).unwrap_or(name);
    Some((format!("{name}_{publisher}").to_lowercase(), label.to_string()))
}

/// The publisher part that Windows gives its own packages ("CN=Microsoft Windows").
pub const WINDOWS_PACKAGES: &str = "_cw5n1h2txyewy";

/// Turns the kernel's name for a file into the usual one:
/// "\Device\HarddiskVolume3\x.exe" -> "C:\x.exe". `drives` pairs each
/// drive's kernel name with its letter ("\Device\HarddiskVolume3", "C:").
/// None for things that aren't files ("Registry", "MemCompression").
pub fn dos_path(kernel: &str, drives: &[(String, String)]) -> Option<String> {
    let starts = |p: &str| kernel.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
    if starts("\\??\\") {
        return Some(kernel[4..].to_string()).filter(|s| !s.is_empty());
    }
    for (device, drive) in drives {
        if !device.is_empty() && starts(device) && kernel[device.len()..].starts_with('\\') {
            return Some(format!("{drive}{}", &kernel[device.len()..]));
        }
    }
    if starts("\\Device\\Mup\\") {
        return Some(format!("\\\\{}", &kernel["\\Device\\Mup\\".len()..]));
    }
    // A drive with no letter: the kernel's name still tells folders apart.
    starts("\\Device\\").then(|| kernel.to_string())
}

/// The CompanyName in a file's raw version resource (VS_VERSIONINFO).
pub fn version_company(raw: &[u8]) -> String {
    let words: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    let key: Vec<u16> = "CompanyName\0".encode_utf16().collect();
    let Some(at) = words.windows(key.len()).position(|w| w == key) else { return String::new() };
    // The value starts at the next 4-byte boundary; padding is zeros. An
    // empty value is followed by the next entry, whose length word is not text.
    let from = (at + key.len()).next_multiple_of(2);
    // The entry's own header, three words before its key: how long the value is.
    let len = at.checked_sub(2).and_then(|i| words.get(i)).copied().unwrap_or(0) as usize;
    let text: Vec<u16> = words.iter().skip(from).take(len.min(256)).copied().take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&text).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publisher_names_only_what_is_signed() {
        let f = |signer, company: &str| Facts { signer, company: company.into() };
        assert_eq!(publisher_text(None), "Checking...");
        assert_eq!(publisher_text(Some(&f(Some(Signer::Windows), ""))), "Microsoft Windows");
        assert_eq!(publisher_text(Some(&f(Some(Signer::Other("Contoso Ltd".into())), "x"))), "Contoso Ltd");
        // An unsigned file's own claim is not repeated.
        let t = publisher_text(Some(&f(Some(Signer::Unsigned), "Microsoft Corporation")));
        assert_eq!(t, "Unknown publisher (not signed)");
        assert!(publisher_text(Some(&f(Some(Signer::Other("  ".into())), ""))).starts_with("Unknown publisher"));
        assert!(publisher_text(Some(&f(Some(Signer::Unknown), ""))).starts_with("Unknown publisher"));
    }

    fn cert(ms_root: bool, name: &str, usages: &[&str]) -> Cert {
        Cert { ms_root, name: name.into(), usages: usages.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn signers() {
        const CODE: &str = "1.3.6.1.5.5.7.3.3";
        assert_eq!(signer(&cert(true, "Microsoft Corporation", &[USAGE_WINDOWS, CODE])), Signer::Windows);
        assert_eq!(signer(&cert(true, "Microsoft Corporation", &[CODE])), Signer::Microsoft);
        // A driver's program: signed by Microsoft for another company.
        assert_eq!(signer(&cert(true, "Microsoft Corporation", &[USAGE_HARDWARE[1], USAGE_HARDWARE[0], CODE])), Signer::Hardware);
        assert_eq!(signer(&cert(false, "TeamViewer Germany GmbH", &[CODE])), Signer::Other("TeamViewer Germany GmbH".into()));
        // A home-made certificate with Windows' name and key usage is not Windows.
        assert_eq!(signer(&cert(false, "Microsoft Windows", &[USAGE_WINDOWS])), Signer::Other("Microsoft Windows".into()));
        // Another company under a Microsoft root (Microsoft's signing service).
        assert_eq!(signer(&cert(true, "Contoso Ltd", &[CODE])), Signer::Other("Contoso Ltd".into()));
    }

    #[test]
    fn offline_list() {
        for n in ["svchost.exe", "CSRSS.EXE", "conhost.exe", "MsMpEng.exe", "explorer.exe"] {
            assert!(is_known_name(n), "{n}");
        }
        for n in ["TeamViewer_Service.exe", "atiesrxx.exe", "RtkAudUService64.exe", "", "# exe", "chrome.exe"] {
            assert!(!is_known_name(n), "{n}");
        }
        for n in NEVER_AN_APPS {
            assert!(is_known_name(n), "{n} is in the offline list too");
        }
        assert!(never_an_apps("Explorer.EXE"));
        assert!(!never_an_apps("conhost.exe"));
    }

    #[test]
    fn loose_places() {
        assert!(is_loose("Temp\\svchost.exe"));
        assert!(is_loose("\\System32\\spool\\drivers\\x64\\3\\hp.exe"));
        assert!(!is_loose("System32\\svchost.exe"));
        assert!(!is_loose("Templates\\x.exe"));
    }

    #[test]
    fn companies() {
        assert_eq!(company_key("Citrix Systems, Inc."), "citrix systems");
        assert_eq!(company_key("Dell INC."), company_key("Dell"));
        assert_eq!(company_key("Inc."), "inc");
        assert_eq!(company_key("  "), "");
        assert_eq!(company_label("Realtek Semiconductor Corp."), "Realtek Semiconductor");
        assert_eq!(company_label("Advanced Micro Devices, Inc."), "Advanced Micro Devices");
        assert_eq!(company_label("Waves Audio Ltd."), "Waves Audio");
        assert_eq!(company_label("Inc."), "Inc");
        assert!(is_microsoft("Microsoft Corporation"));
        assert!(is_microsoft("Microsoft Windows"));
        assert!(!is_microsoft("Microsofty Ltd"));
    }

    #[test]
    fn packages() {
        assert_eq!(package("Claude_19.3.0_x64__pzs8sxrjxfjjc"), Some(("claude_pzs8sxrjxfjjc".into(), "Claude".into())));
        // The same app's data folder gives the same key.
        assert_eq!(package("Claude_pzs8sxrjxfjjc").unwrap().0, "claude_pzs8sxrjxfjjc");
        assert_eq!(package("5319275A.WhatsAppDesktop_2.26_x64__cv1g1gvanyjgm").unwrap().1, "WhatsAppDesktop");
        for bad in ["Slack", "my_app", "_x64__cv1g1gvanyjgm", ""] {
            assert_eq!(package(bad), None, "{bad}");
        }
    }

    #[test]
    fn kernel_paths() {
        let d = vec![("\\Device\\HarddiskVolume3".to_string(), "C:".to_string()), ("\\Device\\HarddiskVolume30".to_string(), "D:".to_string())];
        assert_eq!(dos_path("\\Device\\HarddiskVolume3\\Windows\\x.exe", &d).unwrap(), "C:\\Windows\\x.exe");
        assert_eq!(dos_path("\\Device\\HarddiskVolume30\\x.exe", &d).unwrap(), "D:\\x.exe");
        assert_eq!(dos_path("\\Device\\Mup\\server\\share\\x.exe", &d).unwrap(), "\\\\server\\share\\x.exe");
        assert_eq!(dos_path("\\??\\C:\\x.exe", &d).unwrap(), "C:\\x.exe");
        assert_eq!(dos_path("\\Device\\HarddiskVolume9\\x.exe", &d).unwrap(), "\\Device\\HarddiskVolume9\\x.exe");
        for none in ["Registry", "MemCompression", "", "\\??\\", "\u{65e5}\u{672c}"] {
            assert_eq!(dos_path(none, &d), None, "{none}");
        }
    }

    /// One entry of a version resource, as the resource compiler writes it.
    fn entry(key: &str, value: &str) -> Vec<u8> {
        let mut w: Vec<u16> = vec![0, if value.is_empty() { 0 } else { value.encode_utf16().count() as u16 + 1 }, 1];
        w.extend(key.encode_utf16());
        w.push(0);
        if w.len() % 2 == 1 {
            w.push(0);
        }
        if !value.is_empty() {
            w.extend(value.encode_utf16());
            w.push(0);
        }
        if w.len() % 2 == 1 {
            w.push(0);
        }
        w[0] = (w.len() * 2) as u16;
        w.iter().flat_map(|c| c.to_le_bytes()).collect()
    }

    #[test]
    fn version_details() {
        let mut raw = entry("Comments", "x");
        raw.extend(entry("CompanyName", "Dell Inc. "));
        raw.extend(entry("FileDescription", "Tool"));
        assert_eq!(version_company(&raw), "Dell Inc.");
        let mut empty = entry("CompanyName", "");
        empty.extend(entry("FileDescription", "Tool"));
        assert_eq!(version_company(&empty), "");
        assert_eq!(version_company(&raw[..raw.len() / 3]), "");
        for bad in [&[][..], &[1, 2, 3], &"CompanyName\0".encode_utf16().flat_map(|c| c.to_le_bytes()).collect::<Vec<_>>()] {
            assert_eq!(version_company(bad), "");
        }
    }
}
