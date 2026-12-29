//! Small helpers shared by the Windows layer.

use std::time::{SystemTime, UNIX_EPOCH};

/// Resource id of the Mecres icon that build.rs embeds in the exe (app/mecres.ico).
pub const APP_ICON_ID: u16 = 1;

/// The exe's Mecres icon at the given size. `shared`: owned by the system (never
/// destroy it); otherwise the caller owns it and must DestroyIcon it. Null if missing.
pub fn app_icon(cx: i32, cy: i32, shared: bool) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{LoadImageW, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED};
    // SAFETY: our own module; the id is a MAKEINTRESOURCE integer, not a pointer to read.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let flags = if shared { LR_SHARED } else { LR_DEFAULTCOLOR };
        LoadImageW(inst, APP_ICON_ID as usize as *const u16, IMAGE_ICON, cx, cy, flags) as _
    }
}

/// The Mecres icon for a window class: (large, small). Falls back to the system's app icon.
pub fn class_icons() -> (windows_sys::Win32::UI::WindowsAndMessaging::HICON, windows_sys::Win32::UI::WindowsAndMessaging::HICON) {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    // SAFETY: plain system-metric reads and shared icons.
    unsafe {
        let big = app_icon(GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON), true);
        let small = app_icon(GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), true);
        let fallback = || LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        (if big.is_null() { fallback() } else { big }, if small.is_null() { fallback() } else { small })
    }
}

/// UTF-16, null-terminated, for Win32 wide-string parameters.
pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copy into a fixed Win32 buffer, always leaving a terminating null.
pub fn copy_wide(dst: &mut [u16], s: &str) {
    if dst.is_empty() {
        return;
    }
    let max = dst.len() - 1;
    let mut n = 0;
    for (i, c) in s.encode_utf16().take(max).enumerate() {
        dst[i] = c;
        n = i + 1;
    }
    dst[n] = 0;
}

/// Read a null-terminated wide buffer.
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// (day, month, "11:18 AM") in local time. None for a time that makes no
/// sense (a corrupt log entry). English writes the clock itself, as it
/// always has; other languages get the clock as the user's Windows region
/// writes it (12 or 24 hours), from GetTimeFormatEx.
fn local_parts(at: u64) -> Option<(u16, u16, String)> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // Unix seconds -> FILETIME (100 ns since 1601), without overflowing.
    let t = at.checked_add(11_644_473_600).and_then(|v| v.checked_mul(10_000_000))?;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    // SAFETY: plain out-parameters on the stack.
    let local = unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        let mut local: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return None;
        }
        local
    };
    if monitor_core::i18n::language().tag != "en" {
        if let Some(t) = region_clock(&local) {
            return Some((local.wDay, local.wMonth, t));
        }
    }
    let (h, ampm) = match local.wHour {
        0 => (12, "AM"),
        1..=11 => (local.wHour, "AM"),
        12 => (12, "PM"),
        h => (h - 12, "PM"),
    };
    Some((local.wDay, local.wMonth, format!("{}:{:02} {}", h, local.wMinute, ampm)))
}

/// The clock time as the user's region writes it, without seconds.
fn region_clock(t: &windows_sys::Win32::Foundation::SYSTEMTIME) -> Option<String> {
    use windows_sys::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
    let mut buf = [0u16; 64];
    // SAFETY: a null locale name is LOCALE_NAME_USER_DEFAULT; the buffer and
    // its length are ours.
    let n = unsafe { GetTimeFormatEx(std::ptr::null(), TIME_NOSECONDS, t, std::ptr::null(), buf.as_mut_ptr(), buf.len() as i32) };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

/// Local time as "29 Dec 5:10 PM" for the Activity list, from the Win32 clock.
pub fn local_time_text(at: u64) -> String {
    local_parts(at)
        .map(|(d, m, t)| monitor_core::i18n::trf("date and time\u{4}{0} {1}", &[&monitor_core::format::day_month(&format!("{d:02}"), m as usize), &t]))
        .unwrap_or_default()
}

/// "11:18 AM"
pub fn clock_text(at: u64) -> String {
    local_parts(at).map(|p| p.2).unwrap_or_default()
}

/// "24 Dec"
pub fn day_text(at: u64) -> String {
    local_parts(at).map(|(d, m, _)| monitor_core::format::day_month(&format!("{d:02}"), m as usize)).unwrap_or_default()
}

static FREED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Something big was let go: give the memory back to Windows soon.
pub fn freed_a_lot() {
    FREED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Freed memory stays with the app, for its next use, unless Windows is asked
/// to take it. Called on every reading; does nothing unless `freed_a_lot`.
pub fn give_back_memory_if_asked() {
    use windows_sys::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
    if !FREED.swap(false, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // HEAP_OPTIMIZE_RESOURCES_INFORMATION: version 1, no flags.
    let info = [1u32, 0];
    // SAFETY: a null heap means all of this process's; the struct and its
    // size are the documented ones. Failing changes nothing.
    unsafe {
        HeapSetInformation(std::ptr::null_mut(), HeapOptimizeResources, (&raw const info).cast(), std::mem::size_of_val(&info));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_texts_agree_and_survive_nonsense() {
        let t = 1_766_555_280;
        assert_eq!(local_time_text(t), format!("{} {}", day_text(t), clock_text(t)));
        assert!(clock_text(t).ends_with('M') && day_text(t).ends_with(" Dec"), "{}", local_time_text(t));
        assert_eq!((local_time_text(u64::MAX), clock_text(u64::MAX)), (String::new(), String::new()));
    }

    #[test]
    fn copy_wide_truncates_and_terminates() {
        let mut b = [1u16; 4];
        copy_wide(&mut b, "abcdef");
        assert_eq!(from_wide(&b), "abc");
        assert_eq!(b[3], 0);
    }
}
