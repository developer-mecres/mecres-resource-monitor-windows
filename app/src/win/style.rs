//! The mockup's look, in one place: colours, fonts and the drawing helpers
//! that every painted screen uses (cards, graphs, bars, text).

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{CDDS_PREPAINT, CDIS_DISABLED, CDIS_FOCUS, CDIS_HOT, CDIS_SELECTED, CDRF_SKIPDEFAULT, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, GetWindowLongPtrW, GetWindowTextW, SendMessageW, SetWindowLongPtrW, SetWindowPos, SystemParametersInfoW, GWLP_USERDATA,
    SPI_GETWORKAREA, SWP_NOZORDER, UISF_HIDEFOCUS, WM_GETFONT, WM_QUERYUISTATE, WS_CAPTION, WS_EX_DLGMODALFRAME, WS_SYSMENU,
};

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
        // A right-to-left window draws mirrored; the buffer is drawn the same
        // way, or its copy to the window would be flipped back. Icons drawn
        // into it keep their own orientation (the logo is never reversed).
        let layout = GetLayout(target);
        if layout != u32::MAX && layout & LAYOUT_RTL != 0 {
            SetLayout(dc, LAYOUT_RTL | LAYOUT_BITMAPORIENTATIONPRESERVED);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        // Callers draw in the window's own coordinates, wherever `rc` is.
        SetViewportOrgEx(dc, -rc.left, -rc.top, std::ptr::null_mut());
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
        BitBlt(target, self.rc.left, self.rc.top, self.rc.right - self.rc.left, self.rc.bottom - self.rc.top, self.dc, self.rc.left, self.rc.top, SRCCOPY);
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
        let of = SelectObject(self.dc, font);
        SetTextColor(self.dc, color);
        let mut rr = r;
        let f = if flags == 0 { DT_LEFT | DT_TOP | DT_SINGLELINE | DT_END_ELLIPSIS } else { flags };
        put_text(self.dc, t, &mut rr, f | DT_NOPREFIX);
        SelectObject(self.dc, of);
    }

    /// Width of a line of text in this font.
    pub unsafe fn measure(&self, font: HFONT, t: &str) -> i32 {
        let of = SelectObject(self.dc, font);
        let mut r = RECT { left: 0, top: 0, right: 10_000, bottom: 100 };
        put_text(self.dc, t, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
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

/// Themes a form's buttons from `WM_NOTIFY`: `primary` is filled with the
/// accent, any other is white with an accent outline. They stay ordinary push
/// buttons (custom draw), so Enter, Esc and Tab work as Windows does them.
/// None when the notification isn't a button being drawn.
///
/// # Safety
/// `lp` must be the lParam of a `WM_NOTIFY`, and the sender's controls that
/// ask for custom draw must be buttons.
pub unsafe fn button_draw(lp: LPARAM, primary: i32) -> Option<LRESULT> {
    let n = &*(lp as *const NMHDR);
    if n.code != NM_CUSTOMDRAW {
        return None;
    }
    let cd = &*(lp as *const NMCUSTOMDRAW);
    if cd.dwDrawStage != CDDS_PREPAINT {
        return None;
    }
    let (h, dc, r) = (n.hwndFrom, cd.hdc, cd.rc);
    let d = GetDpiForWindow(h).max(96) as i32;
    let s = |v: i32| (v * d / 96).max(1);
    let main = n.idFrom as i32 == primary;
    let off = cd.uItemState & CDIS_DISABLED != 0;
    let down = cd.uItemState & CDIS_SELECTED != 0;
    let hot = cd.uItemState & CDIS_HOT != 0;
    // Darker than the accent: the same hue at 85% and 72%.
    let shade = |pct: u32| [0, 8, 16].iter().fold(0, |c, &b| c | ((((ACCENT >> b) & 0xFF) * pct / 100) << b));
    let (fill, edge, ink) = match (main, off) {
        (true, true) => (tint(ACCENT, 0.4), tint(ACCENT, 0.4), CARD),
        (true, false) => {
            let c = if down { shade(72) } else if hot { shade(85) } else { ACCENT };
            (c, c, CARD)
        }
        (false, true) => (CARD, BORDER, tint(MUTED, 0.5)),
        (false, false) => {
            let c = if down { tint(ACCENT, 0.2) } else if hot { tint(ACCENT, 0.08) } else { CARD };
            (c, ACCENT, ACCENT)
        }
    };
    // The corners outside the rounded shape show the window behind.
    let back = CreateSolidBrush(PANEL);
    FillRect(dc, &r, back);
    DeleteObject(back);
    let outline = |r: RECT, fill: HGDIOBJ, edge: u32, radius: i32| {
        let p = CreatePen(PS_SOLID, s(1), edge);
        let ob = SelectObject(dc, fill);
        let op = SelectObject(dc, p);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(p);
    };
    let b = CreateSolidBrush(fill);
    outline(r, b, edge, s(8));
    DeleteObject(b);
    // The focus ring, hidden until the keyboard is used, like Windows' own.
    if cd.uItemState & CDIS_FOCUS != 0 && SendMessageW(h, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS == 0 {
        let inner = RECT { left: r.left + s(3), top: r.top + s(3), right: r.right - s(3), bottom: r.bottom - s(3) };
        outline(inner, GetStockObject(NULL_BRUSH), ink, s(5));
    }
    // Room for a long translation; a label longer still is cut with "...".
    let mut text = [0u16; 256];
    let len = GetWindowTextW(h, text.as_mut_ptr(), text.len() as i32);
    if len > 0 {
        let of = SelectObject(dc, SendMessageW(h, WM_GETFONT, 0, 0) as HGDIOBJ);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, ink);
        let mut tr = RECT { left: r.left + s(4), right: r.right - s(4), ..r };
        DrawTextW(dc, text.as_mut_ptr(), len, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | rtl_flag());
        SelectObject(dc, of);
    }
    Some(CDRF_SKIPDEFAULT as LRESULT)
}

/// A round coloured face: a yellow smile or a red scowl. Drawn four times too
/// big and scaled down, so the edges are smooth.
///
/// # Safety
/// `dc` must be a valid device context.
pub unsafe fn mood_icon(dc: HDC, x: i32, y: i32, size: i32, happy: bool, back: u32) {
    let big = size * 4;
    let mem = CreateCompatibleDC(dc);
    let bmp = CreateCompatibleBitmap(dc, big, big);
    let old = SelectObject(mem, bmp);
    let at = |v: i32| v * big / 32;
    let fill = |color: u32, r: [i32; 4], round: bool| {
        let b = CreateSolidBrush(color);
        let ob = SelectObject(mem, b);
        let op = SelectObject(mem, GetStockObject(NULL_PEN));
        if round {
            Ellipse(mem, at(r[0]), at(r[1]), at(r[2]), at(r[3]));
        } else {
            Rectangle(mem, at(r[0]), at(r[1]), at(r[2]), at(r[3]));
        }
        SelectObject(mem, ob);
        SelectObject(mem, op);
        DeleteObject(b);
    };
    fill(back, [0, 0, 33, 33], false);
    // BGR: #ffc83d for happy, #f0553a for angry, #3a2a12 for the features.
    fill(if happy { 0x003D_C8FF } else { 0x003A_55F0 }, [1, 1, 31, 31], true);
    const INK: u32 = 0x0012_2A3A;
    fill(INK, [9, 11, 13, 17], true);
    fill(INK, [19, 11, 23, 17], true);
    let pen = CreatePen(PS_SOLID, at(2), INK);
    let op = SelectObject(mem, pen);
    let line = |a: [i32; 4]| {
        MoveToEx(mem, at(a[0]), at(a[1]), std::ptr::null_mut());
        LineTo(mem, at(a[2]), at(a[3]));
    };
    if happy {
        // The lower part of a circle, drawn anticlockwise from left to right.
        Arc(mem, at(7), at(8), at(25), at(26), at(8), at(20), at(24), at(20));
    } else {
        Arc(mem, at(9), at(21), at(23), at(33), at(22), at(23), at(10), at(23));
        line([7, 7, 13, 11]);
        line([25, 7, 19, 11]);
    }
    SelectObject(mem, op);
    DeleteObject(pen);
    SetStretchBltMode(dc, HALFTONE);
    SetBrushOrgEx(dc, 0, 0, std::ptr::null_mut());
    StretchBlt(dc, x, y, size, size, mem, 0, 0, big, big, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
}

/// Draws the two rating buttons: a face and its word in a small outlined
/// button. None for any other notification.
///
/// # Safety
/// `lp` must be the lParam of a `WM_NOTIFY`.
pub unsafe fn rating_draw(lp: LPARAM, happy: i32, angry: i32) -> Option<LRESULT> {
    let n = &*(lp as *const NMHDR);
    let id = n.idFrom as i32;
    if n.code != NM_CUSTOMDRAW || (id != happy && id != angry) {
        return None;
    }
    let cd = &*(lp as *const NMCUSTOMDRAW);
    if cd.dwDrawStage != CDDS_PREPAINT {
        return None;
    }
    let (h, dc, r) = (n.hwndFrom, cd.hdc, cd.rc);
    let d = GetDpiForWindow(h).max(96) as i32;
    let s = |v: i32| (v * d / 96).max(1);
    let hot = cd.uItemState & (CDIS_HOT | CDIS_SELECTED) != 0;
    let fill = if hot { tint(ACCENT, 0.10) } else { CARD };
    let back = CreateSolidBrush(CARD);
    FillRect(dc, &r, back);
    DeleteObject(back);
    let b = CreateSolidBrush(fill);
    let p = CreatePen(PS_SOLID, s(1), if hot { ACCENT } else { BORDER });
    let ob = SelectObject(dc, b);
    let op = SelectObject(dc, p);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, s(8), s(8));
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(b);
    DeleteObject(p);
    let size = s(20);
    mood_icon(dc, r.left + s(10), (r.top + r.bottom - size) / 2, size, id == happy, fill);
    let mut text = [0u16; 64];
    let len = GetWindowTextW(h, text.as_mut_ptr(), text.len() as i32);
    let of = SelectObject(dc, SendMessageW(h, WM_GETFONT, 0, 0) as HGDIOBJ);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, TEXT);
    let mut tr = RECT { left: r.left + s(36), right: r.right - s(4), ..r };
    if len > 0 {
        DrawTextW(dc, text.as_mut_ptr(), len, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | rtl_flag());
    }
    SelectObject(dc, of);
    if cd.uItemState & CDIS_FOCUS != 0 && SendMessageW(h, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS == 0 {
        let inner = RECT { left: r.left + s(3), top: r.top + s(3), right: r.right - s(3), bottom: r.bottom - s(3) };
        DrawFocusRect(dc, &inner);
    }
    Some(CDRF_SKIPDEFAULT as LRESULT)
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

/// Rounded corners like the main window's (owner, 21 Dec).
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

/// Draws a text. All of the app's own texts go through here: an empty one has
/// no memory of its own, and with "..." turned on Windows reads its address
/// anyway and the app crashes.
///
/// # Safety
/// `dc` is a device context that can be drawn on.
pub unsafe fn put_text(dc: HDC, text: &str, r: &mut RECT, flags: u32) {
    if text.is_empty() {
        if flags & DT_CALCRECT != 0 {
            (r.right, r.bottom) = (r.left, r.top);
        }
        return;
    }
    let mut v: Vec<u16> = text.encode_utf16().collect();
    DrawTextW(dc, v.as_mut_ptr(), v.len() as i32, r, flags | rtl_flag());
}

/// DT_RTLREADING when the language reads right to left (Arabic, Hebrew,
/// Persian, Urdu), so each line is laid out in that order; numbers and
/// Latin names inside it stay left to right, as Windows' bidi does it.
pub fn rtl_flag() -> u32 {
    if monitor_core::i18n::is_rtl() {
        DT_RTLREADING
    } else {
        0
    }
}

// ---- Forms ----

/// How wide a button must be, at 100% scale, to hold the longest of
/// `labels` in `font` (made for scale `dpi`): never less than `min`. Forms
/// use it so a longer translation widens its buttons instead of being cut.
///
/// # Safety
/// `font` is a live font.
pub unsafe fn button_units(font: HFONT, dpi: i32, labels: &[&str], min: i32) -> i32 {
    let dc = GetDC(std::ptr::null_mut());
    let old = SelectObject(dc, font);
    let mut widest = 0;
    for l in labels {
        let v: Vec<u16> = l.encode_utf16().collect();
        let mut size = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
        if !v.is_empty() && GetTextExtentPoint32W(dc, v.as_ptr(), v.len() as i32, &mut size) != 0 {
            widest = widest.max(size.cx);
        }
    }
    SelectObject(dc, old);
    ReleaseDC(std::ptr::null_mut(), dc);
    (widest * 96 / dpi.max(1) + 28).max(min)
}

/// The scale for a form of `size` (at 100%) in `room` pixels: the screen's
/// own, or less when the form wouldn't fit. Its buttons are at the bottom,
/// so a form taller than the screen would hide them.
fn fit_dpi(dpi: i32, size: (i32, i32), room: (i32, i32)) -> i32 {
    dpi.min(room.0 * 96 / size.0).min(room.1 * 96 / size.1).max(48)
}

/// The main screen's work area.
pub fn work_area() -> RECT {
    let mut wa = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: an out-struct of the documented type.
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0) };
    wa
}

/// Sizes a form to `size` (its inside, at 100%), all of it on the screen,
/// and centres it. Returns its scale, which `form_dpi` gives back later.
///
/// # Safety
/// `hwnd` is a window of ours that doesn't use GWLP_USERDATA.
pub unsafe fn place_form(hwnd: HWND, size: (i32, i32)) -> i32 {
    let mut edge = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    AdjustWindowRectEx(&mut edge, WS_CAPTION | WS_SYSMENU, 0, WS_EX_DLGMODALFRAME);
    let (ew, eh) = (edge.right - edge.left, edge.bottom - edge.top);
    let wa = work_area();
    let (sw, sh) = (wa.right - wa.left, wa.bottom - wa.top);
    let d = fit_dpi(GetDpiForWindow(hwnd).max(96) as i32, size, (sw - ew, sh - eh));
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, d as isize);
    let (w, h) = (size.0 * d / 96 + ew, size.1 * d / 96 + eh);
    SetWindowPos(hwnd, std::ptr::null_mut(), wa.left + (sw - w) / 2, wa.top + (sh - h) / 2, w, h, SWP_NOZORDER);
    d
}

/// The scale `place_form` gave this form.
///
/// # Safety
/// `hwnd` is a window of ours.
pub unsafe fn form_dpi(hwnd: HWND) -> i32 {
    match GetWindowLongPtrW(hwnd, GWLP_USERDATA) as i32 {
        0 => GetDpiForWindow(hwnd).max(96) as i32, // Not placed yet.
        d => d,
    }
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

    /// Ends the program, not just the test, when it goes wrong: Windows reads
    /// an empty text's address when there's no room for it.
    #[test]
    fn empty_text_is_never_handed_to_windows() {
        // SAFETY: a memory DC of our own, deleted at the end.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            for right in [-50, 0, 1, 500] {
                for flags in [DT_LEFT, DT_CENTER, DT_CALCRECT] {
                    let mut r = RECT { left: 0, top: 0, right, bottom: 20 };
                    put_text(dc, "", &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                    put_text(dc, "abc", &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
                }
            }
            let mut r = RECT { left: 0, top: 0, right: 100, bottom: 100 };
            put_text(dc, "", &mut r, DT_CALCRECT);
            assert_eq!((r.right, r.bottom), (0, 0), "nothing takes no room");
            DeleteDC(dc);
        }
    }

    /// The forms' own sizes on common screens: all of it fits, so Send does.
    #[test]
    fn a_form_never_grows_past_the_screen() {
        for size in [(520, 500), (600, 540)] {
            for (w, h) in [(1366, 768), (1280, 720), (1920, 1080), (2560, 1440)] {
                for dpi in [96, 120, 144, 192, 240] {
                    let room = (w - 20, h - 48 * dpi / 96 - 40 * dpi / 96);
                    let d = fit_dpi(dpi, size, room);
                    assert!(d <= dpi && size.0 * d / 96 <= room.0 && size.1 * d / 96 <= room.1, "{size:?} {w}x{h} {dpi}");
                    assert!(d >= 80, "still readable: {d}");
                }
            }
        }
        assert_eq!(fit_dpi(144, (520, 500), (1900, 1000)), 144, "left alone where it fits");
    }
}
