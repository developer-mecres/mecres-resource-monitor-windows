//! The mockup's look, in one place: colours, fonts and the drawing helpers
//! that every painted screen uses (cards, graphs, bars, text).

use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::*;

use super::util::w;

// Colours from the mockup, written as Windows BGR values.
pub const WINDOW_BG: u32 = 0x00F3_F3F3; // #f3f3f3
pub const PANEL: u32 = 0x00F9_F9F9; // #f9f9f9
pub const CARD: u32 = 0x00FF_FFFF;
pub const BORDER: u32 = 0x00E5_E5E5; // #e5e5e5
pub const ROW_LINE: u32 = 0x00EF_EFEF;
pub const TEXT: u32 = 0x001B_1B1B; // #1b1b1b
pub const MUTED: u32 = 0x005D_5D5D; // #5d5d5d
pub const ACCENT: u32 = 0x00ED_3A7C; // #7c3aed (Mecres purple)
pub const NAV_SELECTED: u32 = 0x00FB_E6EC; // #ece6fb
pub const CPU_BLUE: u32 = 0x00C0_6700; // #0067c0
pub const RAM_PURPLE: u32 = 0x00A8_3E7A; // #7a3ea8
pub const NET_ORANGE: u32 = 0x0000_4DB5; // #b54d00
pub const DISK_GREEN: u32 = 0x000F_7B0F; // #0f7b0f
pub const WARN_BG: u32 = 0x00CE_F4FF; // #fff4ce
pub const WARN_FG: u32 = 0x0000_5D9D; // #9d5d00
pub const OK_BG: u32 = 0x00DD_F6DD; // #dff6dd
pub const RED: u32 = 0x001C_2BC4; // #c42b1c
/// Every other row of a list, so rows are easy to tell apart.
pub const ZEBRA: u32 = 0x00F6_F6F6; // #f6f6f6
/// A picked row.
pub const ROW_SELECTED: u32 = 0x00FE_E9ED; // #ede9fe
pub const GPU_TEAL: u32 = 0x0080_7A00; // #007a80
pub const TEMP_RED: u32 = 0x0029_3AB0; // #b03a29

/// `color` mixed over white at `alpha` (0..1): the 12% graph fill.
pub fn tint(color: u32, alpha: f64) -> u32 {
    let mix = |shift: u32| {
        let c = ((color >> shift) & 0xFF) as f64;
        ((c * alpha + 255.0 * (1.0 - alpha)).round() as u32) << shift
    };
    mix(0) | mix(8) | mix(16)
}

fn has_font(face: &str) -> bool {
    unsafe extern "system" fn found(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, flag: isize) -> i32 {
        *(flag as *mut bool) = true;
        0
    }
    let mut lf: LOGFONTW = unsafe { std::mem::zeroed() };
    for (i, c) in face.encode_utf16().take(31).enumerate() {
        lf.lfFaceName[i] = c;
    }
    lf.lfCharSet = DEFAULT_CHARSET;
    let mut yes = false;
    // SAFETY: the callback only writes the bool, during the call.
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        EnumFontFamiliesExW(dc, &lf, Some(found), &mut yes as *mut bool as isize, 0);
        ReleaseDC(std::ptr::null_mut(), dc);
    }
    yes
}

/// Windows 11's "Segoe UI Variable" when present, else Segoe UI (Windows 10).
pub fn face(display: bool) -> &'static str {
    use std::sync::OnceLock;
    static TEXT_FACE: OnceLock<&'static str> = OnceLock::new();
    static DISPLAY_FACE: OnceLock<&'static str> = OnceLock::new();
    if display {
        DISPLAY_FACE.get_or_init(|| if has_font("Segoe UI Variable Display") { "Segoe UI Variable Display" } else { "Segoe UI" })
    } else {
        TEXT_FACE.get_or_init(|| if has_font("Segoe UI Variable Text") { "Segoe UI Variable Text" } else { "Segoe UI" })
    }
}

/// A UI font: `px` at 96 DPI, scaled. The caller deletes it.
pub fn ui_font(dpi: i32, px: i32, weight: i32) -> HFONT {
    let f = w(face(px >= 20));
    // SAFETY: plain font creation.
    unsafe { CreateFontW(-(px * dpi / 96), 0, 0, 0, weight, 0, 0, 0, 0, 0, 0, CLEARTYPE_QUALITY as u32, 0, f.as_ptr()) }
}

/// Double-buffered drawing with the mockup's fonts.
pub struct Canvas {
    pub dc: HDC,
    pub d: i32,
    bmp: HBITMAP,
    old: HGDIOBJ,
    rc: RECT,
    pub title: HFONT,
    pub h2: HFONT,
    pub big: HFONT,
    pub strong: HFONT,
    pub body: HFONT,
    pub small: HFONT,
}

impl Canvas {
    /// # Safety
    /// `target` must be a valid device context for the duration.
    pub unsafe fn begin(target: HDC, rc: RECT, d: i32) -> Canvas {
        let dc = CreateCompatibleDC(target);
        let bmp = CreateCompatibleBitmap(target, (rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
        let old = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT as i32);
        Canvas {
            dc,
            d,
            bmp,
            old,
            rc,
            title: ui_font(d, 28, 600),
            h2: ui_font(d, 16, 600),
            big: ui_font(d, 30, 600),
            strong: ui_font(d, 14, 600),
            body: ui_font(d, 14, 400),
            small: ui_font(d, 12, 400),
        }
    }

    /// Copies the drawing to the window and frees everything.
    ///
    /// # Safety
    /// Same `target` as `begin`.
    pub unsafe fn end(self, target: HDC) {
        BitBlt(target, self.rc.left, self.rc.top, self.rc.right - self.rc.left, self.rc.bottom - self.rc.top, self.dc, 0, 0, SRCCOPY);
        for f in [self.title, self.h2, self.big, self.strong, self.body, self.small] {
            DeleteObject(f);
        }
        SelectObject(self.dc, self.old);
        DeleteObject(self.bmp);
        DeleteDC(self.dc);
    }

    pub fn s(&self, v: i32) -> i32 {
        v * self.d / 96
    }

    pub unsafe fn fill(&self, r: RECT, color: u32) {
        let b = CreateSolidBrush(color);
        FillRect(self.dc, &r, b);
        DeleteObject(b);
    }

    /// A rounded box with a border, like the mockup's `.card`.
    pub unsafe fn card(&self, r: RECT, fill: u32, border: u32, width: i32) {
        let b = CreateSolidBrush(fill);
        let p = CreatePen(PS_SOLID, self.s(width).max(1), border);
        let ob = SelectObject(self.dc, b);
        let op = SelectObject(self.dc, p);
        RoundRect(self.dc, r.left, r.top, r.right, r.bottom, self.s(16), self.s(16));
        SelectObject(self.dc, ob);
        SelectObject(self.dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }

    pub unsafe fn round(&self, r: RECT, fill: u32, radius: i32) {
        let b = CreateSolidBrush(fill);
        let p = CreatePen(PS_SOLID, 1, fill);
        let ob = SelectObject(self.dc, b);
        let op = SelectObject(self.dc, p);
        RoundRect(self.dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
        SelectObject(self.dc, ob);
        SelectObject(self.dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }

    pub unsafe fn circle(&self, cx: i32, cy: i32, r: i32, fill: u32, border: u32) {
        let b = CreateSolidBrush(fill);
        let p = CreatePen(PS_SOLID, self.s(1).max(1), border);
        let ob = SelectObject(self.dc, b);
        let op = SelectObject(self.dc, p);
        Ellipse(self.dc, cx - r, cy - r, cx + r, cy + r);
        SelectObject(self.dc, ob);
        SelectObject(self.dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }

    pub unsafe fn line(&self, x1: i32, y1: i32, x2: i32, y2: i32, color: u32) {
        let p = CreatePen(PS_SOLID, 1, color);
        let op = SelectObject(self.dc, p);
        MoveToEx(self.dc, x1, y1, std::ptr::null_mut());
        LineTo(self.dc, x2, y2);
        SelectObject(self.dc, op);
        DeleteObject(p);
    }

    /// Text in a box. `flags` 0 means one line, cut with "..." if too long.
    pub unsafe fn text(&self, font: HFONT, color: u32, r: RECT, t: &str, flags: u32) {
        // Never hand DrawTextW an empty string: it has no buffer, and with
        // "..." turned on Windows reads it anyway and the app crashes.
        if t.is_empty() {
            return;
        }
        let of = SelectObject(self.dc, font);
        SetTextColor(self.dc, color);
        let mut rr = r;
        let mut v: Vec<u16> = t.encode_utf16().collect();
        let f = if flags == 0 { DT_LEFT | DT_TOP | DT_SINGLELINE | DT_END_ELLIPSIS } else { flags };
        DrawTextW(self.dc, v.as_mut_ptr(), v.len() as i32, &mut rr, f | DT_NOPREFIX);
        SelectObject(self.dc, of);
    }

    /// Width of a line of text in this font.
    pub unsafe fn measure(&self, font: HFONT, t: &str) -> i32 {
        if t.is_empty() {
            return 0;
        }
        let of = SelectObject(self.dc, font);
        let mut r = RECT { left: 0, top: 0, right: 10_000, bottom: 100 };
        let mut v: Vec<u16> = t.encode_utf16().collect();
        DrawTextW(self.dc, v.as_mut_ptr(), v.len() as i32, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(self.dc, of);
        r.right - r.left
    }

    /// A thin progress bar, coloured by how close the value is to its limit.
    pub unsafe fn bar(&self, x: i32, y: i32, w_: i32, pct: f64, limit: u32, color: u32) {
        let h = self.s(6);
        self.round(RECT { left: x, top: y, right: x + w_, bottom: y + h }, ROW_LINE, self.s(3));
        let l = limit as f64;
        let c = if pct >= l { RED } else if pct >= l - 10.0 { WARN_FG } else { color };
        let fill = ((w_ as f64) * pct.clamp(0.0, 100.0) / 100.0) as i32;
        if fill > 0 {
            self.round(RECT { left: x, top: y, right: x + fill.max(h), bottom: y + h }, c, self.s(3));
        }
    }

    /// An area graph like the mockup's: a line with a 12% fill under it.
    /// `max` None scales to the largest value (network speeds).
    pub unsafe fn area(&self, r: RECT, values: &[f64], max: Option<f64>, color: u32) {
        if values.len() < 2 || r.right - r.left < 4 || r.bottom - r.top < 4 {
            self.line(r.left, r.bottom - 1, r.right, r.bottom - 1, BORDER);
            return;
        }
        let top = max.unwrap_or_else(|| values.iter().cloned().fold(0.0, f64::max)).max(1e-9);
        let n = values.len();
        let mut pts: Vec<POINT> = values
            .iter()
            .enumerate()
            .map(|(i, v)| POINT {
                x: r.left + ((r.right - r.left - 1) as f64 * i as f64 / (n - 1) as f64) as i32,
                y: r.bottom - 1 - (((r.bottom - r.top - 2) as f64) * (v / top).clamp(0.0, 1.0)) as i32,
            })
            .collect();
        let line_pts = pts.clone();
        pts.push(POINT { x: r.right - 1, y: r.bottom });
        pts.push(POINT { x: r.left, y: r.bottom });
        let b = CreateSolidBrush(tint(color, 0.12));
        let np = CreatePen(PS_NULL, 0, 0);
        let ob = SelectObject(self.dc, b);
        let op = SelectObject(self.dc, np);
        Polygon(self.dc, pts.as_ptr(), pts.len() as i32);
        SelectObject(self.dc, ob);
        SelectObject(self.dc, op);
        DeleteObject(b);
        DeleteObject(np);
        let p = CreatePen(PS_SOLID, (self.d * 3 / 192).max(1), color);
        let op = SelectObject(self.dc, p);
        Polyline(self.dc, line_pts.as_ptr(), line_pts.len() as i32);
        SelectObject(self.dc, op);
        DeleteObject(p);
    }

    /// A white button with a grey border, like the mockup's secondary buttons.
    pub unsafe fn button(&self, r: RECT, label: &str) {
        self.card(r, CARD, 0x00D1_D1D1, 1);
        self.text(self.body, TEXT, r, label, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
}

/// Loads a DLL from System32 only, never from the exe's folder, so a DLL
/// dropped next to the exe (say in Downloads) can't be loaded instead.
pub fn system_dll(name: &str) -> windows_sys::Win32::Foundation::HMODULE {
    use windows_sys::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    let n = super::util::w(name);
    // SAFETY: valid string; the flag limits the search to System32.
    unsafe { LoadLibraryExW(n.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) }
}

type SetAttr = unsafe extern "system" fn(windows_sys::Win32::Foundation::HWND, u32, *const core::ffi::c_void, u32) -> i32;

/// DwmSetWindowAttribute, looked up at run time so the exe imports nothing new.
fn dwm_set(hwnd: windows_sys::Win32::Foundation::HWND, attr: u32, value: u32) -> bool {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    static F: OnceLock<usize> = OnceLock::new();
    let f = *F.get_or_init(|| {
        let lib = system_dll("dwmapi.dll");
        if lib.is_null() {
            return 0;
        }
        // SAFETY: a system DLL that stays loaded; the name is a C string.
        unsafe { GetProcAddress(lib, c"DwmSetWindowAttribute".as_ptr().cast()) }.map_or(0, |p| p as usize)
    });
    if f == 0 {
        return false;
    }
    // SAFETY: the documented signature of DwmSetWindowAttribute; the value
    // outlives the call.
    unsafe {
        let f: SetAttr = std::mem::transmute(f);
        f(hwnd, attr, &value as *const u32 as *const _, 4) >= 0
    }
}

/// Gives a window's title bar the mockup's light grey, so it blends into
/// the window as in the mockup. Windows 11 only; Windows 10 keeps its own
/// title bar.
pub fn match_title_bar(hwnd: windows_sys::Win32::Foundation::HWND, color: u32) {
    const DWMWA_CAPTION_COLOR: u32 = 35;
    dwm_set(hwnd, DWMWA_CAPTION_COLOR, color);
}

/// True on Windows 11 (build 22000 and later).
pub fn is_windows_11() -> bool {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
    static W11: OnceLock<bool> = OnceLock::new();
    *W11.get_or_init(|| {
        // SAFETY: plain out-struct; the manifest declares Windows 10 and
        // later, so the real build number is reported.
        unsafe {
            let mut v: OSVERSIONINFOW = std::mem::zeroed();
            v.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
            GetVersionExW(&mut v) != 0 && v.dwMajorVersion >= 10 && v.dwBuildNumber >= 22000
        }
    })
}

/// Rounded corners like the main window's (Arif, 21 Dec).
///
/// Windows 11 rounds the window itself (DWMWCP_ROUND, with its smooth edge
/// and thin border) when `dwm` is true. Otherwise, and on Windows 10, the
/// window gets a rounded region of `radius` pixels; call it again after
/// every size change. Returns true when the region path was used, so the
/// caller can draw its own rounded border.
pub fn round_corners(hwnd: windows_sys::Win32::Foundation::HWND, radius: i32, dwm: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;
    if dwm && is_windows_11() && dwm_set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND) {
        return false;
    }
    // SAFETY: our window. SetWindowRgn owns the region once it succeeds; on
    // failure the region is ours to delete.
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 {
            return true;
        }
        let (w_, h) = (r.right - r.left, r.bottom - r.top);
        if w_ <= 0 || h <= 0 {
            return true;
        }
        let rgn = CreateRoundRectRgn(0, 0, w_ + 1, h + 1, radius * 2, radius * 2);
        if !rgn.is_null() && SetWindowRgn(hwnd, rgn, 1) == 0 {
            DeleteObject(rgn);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty string has no buffer (Rust hands Windows the address 0x2),
    /// and DrawTextW reads it anyway when asked to add "...".
    #[test]
    fn empty_text_does_not_crash() {
        let rc = RECT { left: 0, top: 0, right: 100, bottom: 20 };
        // SAFETY: a memory device context we create and delete.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let c = Canvas::begin(dc, rc, 96);
            c.text(c.body, TEXT, rc, "", 0);
            assert_eq!(c.measure(c.body, ""), 0);
            c.end(dc);
            DeleteDC(dc);
        }
    }
}
