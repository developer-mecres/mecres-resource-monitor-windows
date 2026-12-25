//! The notification-area icon, its tooltip, and balloon tips.
//! The icon is drawn at run time with the current value, so it stays readable
//! on light and dark taskbars. With no value to show, it is the Mecres icon.

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::util::{copy_wide, w};

pub const WM_TRAY: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    shown_text: String,
    shown_tip: String,
}

fn base(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: plain data struct; zero is valid for every field.
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = ICON_ID;
    d
}

impl Tray {
    pub fn new(hwnd: HWND) -> Tray {
        let mut t = Tray { hwnd, icon: std::ptr::null_mut(), shown_text: String::new(), shown_tip: String::new() };
        t.add();
        t
    }

    /// Adds the icon. Called again when Explorer restarts (TaskbarCreated),
    /// because Explorer forgets every icon when it restarts.
    pub fn add(&mut self) {
        let made = make_icon("");
        // SAFETY: shared system icon; never destroyed.
        let icon = made.unwrap_or_else(|| unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) });
        let mut d = base(self.hwnd);
        // No NIF_SHOWTIP: Windows then sends NIN_POPUPOPEN and NIN_POPUPCLOSE,
        // and the app shows its own card with the top processes. The plain
        // tip text is still set for screen readers.
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = icon;
        copy_wide(&mut d.szTip, "Mecres Resource Monitor");
        // SAFETY: valid struct.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &d);
            Shell_NotifyIconW(NIM_ADD, &d);
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
        if let Some(i) = made {
            self.swap_icon(i);
        }
        self.shown_text.clear();
        self.shown_tip.clear();
    }

    pub fn update(&mut self, icon_text: &str, tip: &str) {
        if icon_text == self.shown_text && tip == self.shown_tip {
            return; // Each update wakes Explorer.
        }
        let mut d = base(self.hwnd);
        d.uFlags = NIF_TIP;
        copy_wide(&mut d.szTip, tip);
        let new_icon = if icon_text != self.shown_text { make_icon(icon_text) } else { None };
        if let Some(i) = new_icon {
            d.uFlags |= NIF_ICON;
            d.hIcon = i;
        }
        // SAFETY: valid struct.
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) } != 0 {
            self.shown_tip = tip.to_string();
        }
        if let Some(i) = new_icon {
            self.swap_icon(i);
            self.shown_text = icon_text.to_string();
        }
    }

    pub fn balloon(&self, title: &str, text: &str) {
        let mut d = base(self.hwnd);
        d.uFlags = NIF_INFO;
        copy_wide(&mut d.szInfoTitle, title);
        copy_wide(&mut d.szInfo, if text.is_empty() { " " } else { text });
        // Respect Focus assist / quiet hours.
        d.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
        // SAFETY: valid struct.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
    }

    pub fn remove(&mut self) {
        let d = base(self.hwnd);
        // SAFETY: valid struct.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &d) };
        self.swap_icon(std::ptr::null_mut());
    }

    fn swap_icon(&mut self, icon: HICON) {
        if !self.icon.is_null() {
            // SAFETY: we created it and the shell has its own copy.
            unsafe { DestroyIcon(self.icon) };
        }
        self.icon = icon;
    }
}

/// Draws a small square icon with up to three characters on it. None if
/// GDI is out of resources; the caller then keeps the icon it has.
fn make_icon(text: &str) -> Option<HICON> {
    // SAFETY: standard GDI sequence; every object created is deleted.
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        if text.is_empty() {
            // Nothing to show: use the Mecres icon from the exe (we own this copy).
            let own = super::util::app_icon(size, size, false);
            if !own.is_null() {
                return Some(own);
            }
        }
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = size;
        bi.bmiHeader.biHeight = -size;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        if color.is_null() || mask.is_null() || bits.is_null() {
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            if !color.is_null() { DeleteObject(color); }
            if !mask.is_null() { DeleteObject(mask); }
            return None;
        }
        let old = SelectObject(dc, color);
        let mut r = RECT { left: 0, top: 0, right: size, bottom: size };
        let bg = CreateSolidBrush(0x00_5A_3A_1F); // Dark blue (BGR).
        FillRect(dc, &r, bg);
        DeleteObject(bg);
        let label: String = if text.is_empty() { "M".into() } else { text.chars().take(3).collect() };
        let px = if label.chars().count() >= 3 { size * 9 / 16 } else { size * 11 / 16 };
        let face = w("Segoe UI");
        let font = CreateFontW(-px, 0, 0, 0, 700, 0, 0, 0, 0, 0, 0, 5, 0, face.as_ptr());
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x00FF_FFFF);
        super::style::put_text(dc, &label, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old_font);
        DeleteObject(font);
        GdiFlush();
        // GDI leaves alpha at 0; make every pixel opaque.
        let px_count = (size * size) as usize;
        let p = std::slice::from_raw_parts_mut(bits as *mut u32, px_count);
        for v in p.iter_mut() {
            *v |= 0xFF00_0000;
        }
        SelectObject(dc, old);
        let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(color);
        DeleteObject(mask);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        (!icon.is_null()).then_some(icon)
    }
}
