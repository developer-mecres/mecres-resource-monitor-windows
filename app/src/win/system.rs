//! Small OS integrations: start with Windows, EU/UK detection, opening links,
//! single instance.

use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::Globalization::GetUserDefaultGeoName;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
};
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackagePath;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::System::Time::{GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::util::{from_wide, w};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "MecresResourceMonitor";

/// Returns None when another copy is already running. The handle is kept
/// for the life of the process; Windows frees it on exit.
pub fn single_instance() -> Option<HANDLE> {
    let name = w("Local\\Mecres.ResourceMonitor.SingleInstance");
    // SAFETY: valid string; default security.
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    // SAFETY: read right after the call.
    let err = unsafe { GetLastError() };
    if h.is_null() || err == ERROR_ALREADY_EXISTS {
        return None;
    }
    Some(h)
}

pub fn exe_path() -> Option<String> {
    // Paths can exceed MAX_PATH; grow the buffer until it fits.
    let mut size = 260usize;
    loop {
        let mut buf = vec![0u16; size];
        // SAFETY: buffer length passed matches.
        let n = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), size as u32) } as usize;
        if n == 0 {
            return None;
        }
        if n < size - 1 {
            return Some(String::from_utf16_lossy(&buf[..n]));
        }
        if size > 32_768 {
            return None;
        }
        size *= 2;
    }
}

/// Started by "Restart as administrator": waits (up to 20 s) for the old
/// copy to quit, so the single-instance check passes.
pub fn wait_after_restart() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    let args: Vec<String> = std::env::args().collect();
    let Some(pid) = monitor_core::update::pid_after(&args, monitor_core::update::AFTER_RESTART_FLAG) else { return };
    // SAFETY: a wait-only handle; a missing process gives a null handle.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, 20_000);
            CloseHandle(h);
        }
    }
}

/// True when installed from the Microsoft Store (an MSIX package). The Store
/// then handles updates, and the manifest's startup task handles sign-in.
///
/// Having a package isn't enough: a program that a Store app starts gets that
/// app's package. So this exe must be inside the package's own folder, or a
/// downloaded copy started that way would stop updating itself.
pub fn packaged() -> bool {
    static PACKAGED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PACKAGED.get_or_init(|| in_package(exe_path().as_deref(), package_folder().as_deref()))
}

fn in_package(exe: Option<&str>, folder: Option<&str>) -> bool {
    matches!((exe, folder), (Some(e), Some(f)) if monitor_core::tasks::is_under(e, f))
}

/// The folder of the package this process runs in, if any.
fn package_folder() -> Option<String> {
    let mut len = 0u32;
    // SAFETY: a null buffer with zero length only asks for the length.
    if unsafe { GetCurrentPackagePath(&mut len, std::ptr::null_mut()) } != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: the buffer has the length that was asked for.
    let r = unsafe { GetCurrentPackagePath(&mut len, buf.as_mut_ptr()) };
    (r == 0).then(|| from_wide(&buf))
}

/// Writes or removes the Run entry. Rewriting it each start heals the entry
/// if the user moved the exe.
pub fn set_start_with_windows(on: bool) -> bool {
    // A packaged app's Run entry would be ignored. Its startup task stays
    // registered and the app quits at sign-in when this is off.
    if packaged() {
        return true;
    }
    let key = w(RUN_KEY);
    let value = w(RUN_VALUE);
    if !on {
        // SAFETY: valid strings. A missing value is fine.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        return true;
    }
    let Some(exe) = exe_path() else { return false };
    // Quoted so a path with spaces starts the right program.
    let data = w(&format!("\"{exe}\" --autostart"));
    // SAFETY: data is a null-terminated wide string; length in bytes includes the null.
    let err = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            REG_SZ,
            data.as_ptr() as *const _,
            (data.len() * 2) as u32,
        )
    };
    if err != 0 {
        super::report::failed("Start with Windows couldn't be set", err as i32);
    }
    err == 0
}

/// Region code such as "DE" from the Windows region setting. No network call.
pub fn region() -> Option<String> {
    let mut buf = [0u16; 16];
    // SAFETY: buffer length passed matches. Needs Windows 10 1709 or later;
    // on older builds it returns 0 and we fall back to the time zone.
    let n = unsafe { GetUserDefaultGeoName(buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 1 {
        return None;
    }
    let r = from_wide(&buf);
    (!r.is_empty()).then_some(r)
}

/// Windows time zone id such as "GMT Standard Time". No network call.
pub fn time_zone() -> Option<String> {
    let mut tz: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: valid out-struct.
    let r = unsafe { GetDynamicTimeZoneInformation(&mut tz) };
    if r == u32::MAX {
        return None;
    }
    let name = from_wide(&tz.TimeZoneKeyName);
    (!name.is_empty()).then_some(name)
}

/// Opens an https link in the default browser. Anything else is refused, so
/// a bad value in the settings file can't launch a program.
pub fn open_url(url: &str) {
    if !url.starts_with("https://") || url.contains('"') {
        return;
    }
    let verb = w("open");
    let u = w(url);
    let _away = super::guard::Away::new(); // Windows may ask which browser.
    // SAFETY: valid strings; no parent window needed.
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), u.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

/// The user's display languages, most wanted first ("de-DE", "en-US"), as
/// Windows Settings > Time & language lists them; the user's locale when
/// that list can't be read. Empty when neither can.
pub fn ui_languages() -> Vec<String> {
    use windows_sys::Win32::Globalization::{GetUserDefaultLocaleName, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let mut out = Vec::new();
    // SAFETY: the first call asks for the size, the second fills a buffer of
    // exactly that size; both are out-parameters on our stack.
    unsafe {
        let (mut count, mut len) = (0u32, 0u32);
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, std::ptr::null_mut(), &mut len) != 0 && len > 0 && len < 4096 {
            let mut buf = vec![0u16; len as usize];
            if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut len) != 0 {
                // A list of names, each ended by a 0, the whole ended by another.
                out = buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
            }
        }
        if out.is_empty() {
            let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
            let n = GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32);
            if n > 1 {
                out.push(String::from_utf16_lossy(&buf[..n as usize - 1]));
            }
        }
    }
    out
}

/// Picks the app's language from Windows' display languages, once, before
/// any window exists, and mirrors every window for a right-to-left one.
pub fn set_language() {
    use monitor_core::i18n;
    i18n::init(i18n::choose(&ui_languages()).tag);
    if i18n::is_rtl() {
        use windows_sys::Win32::Graphics::Gdi::LAYOUT_RTL;
        use windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDefaultLayout;
        // SAFETY: a process-wide setting, made before any window is made.
        unsafe { SetProcessDefaultLayout(LAYOUT_RTL) };
    }
}

/// "Windows 11 26300", sent with feedback and support requests.
pub fn os_name() -> String {
    use windows_sys::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
    // SAFETY: plain out-struct; the manifest declares Windows 10+, so the real
    // build number is reported.
    unsafe {
        let mut v: OSVERSIONINFOW = std::mem::zeroed();
        v.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        if GetVersionExW(&mut v) == 0 {
            return "Windows".to_string();
        }
        monitor_core::feedback::os_label(v.dwBuildNumber)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_copy_inside_its_own_package_is_a_store_install() {
        let store = r"C:\Program Files\WindowsApps\Mecres.ResourceMonitor_2026.12.29.0_x64__abc";
        let exe = format!(r"{store}\Mecres.Resource.Monitor.exe");
        assert!(in_package(Some(&exe), Some(store)));
        // Downloaded, and started by another Store app.
        assert!(!in_package(Some(r"D:\Tools\Mecres.Resource.Monitor.exe"), Some(store)));
        assert!(!in_package(Some(&exe), None));
        assert!(!in_package(None, Some(store)));
        // The tests are never a Store install, whatever started them.
        assert!(!packaged());
    }
}
