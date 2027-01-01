//! The right-click menu of the widget, strip, readout and tray icon, drawn in
//! the app's own colours and font at the screen's DPI. In Windows' high
//! contrast mode it stays a plain system menu.
//!
//! Each item carries its text in the layout screen readers expect for
//! owner-drawn menus (MSAAMENUINFO first).

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::style::{system_dll, ui_font, ACCENT, BORDER, CARD, ROW_SELECTED, TEXT};
use super::util::w;

const MSAA_MENU_SIG: u32 = 0xAA0D_F00D;

#[repr(C)]
struct Item {
    // MSAAMENUINFO.
    signature: u32,
    chars: u32,
    text: *const u16,
    // Ours. An empty text is a separator.
    dpi: i32,
}

/// Shows the menu at `p` (None entries are separators) and returns the picked
/// id, or 0. `owner` must pass WM_MEASUREITEM and WM_DRAWITEM to `measure`
/// and `draw`. No app state may be borrowed: the menu runs its own loop.
pub fn show(owner: HWND, p: POINT, entries: &[Option<(u16, &str)>]) -> u16 {
    let dpi = dpi_at(p);
    let plain = high_contrast();
    let texts: Vec<Vec<u16>> = entries.iter().map(|e| w(e.map_or("", |(_, t)| t))).collect();
    // Alive until the menu is gone: the items point into these.
    let items: Vec<Item> = texts
        .iter()
        .map(|t| Item { signature: MSAA_MENU_SIG, chars: t.len() as u32 - 1, text: t.as_ptr(), dpi })
        .collect();
    // SAFETY: the menu and brush are ours and destroyed here. Foreground first
    // so the menu closes on an outside click, WM_NULL after so it closes
    // reliably (the documented tray-menu sequence).
    unsafe {
        let m = CreatePopupMenu();
        for ((e, item), text) in entries.iter().zip(&items).zip(&texts) {
            let id = e.map_or(0, |(id, _)| id as usize);
            let mut f = if e.is_none() { MF_SEPARATOR } else { MF_STRING };
            let data = if plain {
                text.as_ptr()
            } else {
                f |= MF_OWNERDRAW;
                item as *const Item as *const u16
            };
            AppendMenuW(m, f, id, data);
        }
        let back = CreateSolidBrush(CARD);
        if !plain {
            let info = MENUINFO { cbSize: std::mem::size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, hbrBack: back, ..std::mem::zeroed() };
            SetMenuInfo(m, &info);
        }
        SetForegroundWindow(owner);
        let rtl = if monitor_core::i18n::is_rtl() { TPM_LAYOUTRTL } else { 0 };
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | rtl, p.x, p.y, 0, owner, std::ptr::null());
        PostMessageW(owner, WM_NULL, 0, 0);
        DestroyMenu(m);
        DeleteObject(back);
        cmd as u16
    }
}

fn high_contrast() -> bool {
    // SAFETY: a correctly sized out-struct.
    unsafe {
        let mut h: HIGHCONTRASTW = std::mem::zeroed();
        h.cbSize = std::mem::size_of::<HIGHCONTRASTW>() as u32;
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, h.cbSize, &mut h as *mut _ as *mut _, 0) != 0 && h.dwFlags & HCF_HIGHCONTRASTON != 0
    }
}

/// The DPI of the screen at `p`. shcore.dll is looked up at run time.
fn dpi_at(p: POINT) -> i32 {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    type GetDpi = unsafe extern "system" fn(HMONITOR, i32, *mut u32, *mut u32) -> i32;
    let lib = system_dll("shcore.dll");
    if lib.is_null() {
        return 96;
    }
    // SAFETY: the documented signature of GetDpiForMonitor (0 = effective DPI).
    unsafe {
        let Some(f) = GetProcAddress(lib, c"GetDpiForMonitor".as_ptr().cast()) else { return 96 };
        let f = std::mem::transmute::<unsafe extern "system" fn() -> isize, GetDpi>(f);
        let (mut x, mut y) = (96u32, 96u32);
        if f(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), 0, &mut x, &mut y) != 0 {
            return 96;
        }
        x as i32
    }
}

/// The item's size. False when the message isn't about a menu.
///
/// # Safety
/// `lp` must be the lParam of a WM_MEASUREITEM for a menu made by `show`.
pub unsafe fn measure(lp: LPARAM) -> bool {
    let m = &mut *(lp as *mut MEASUREITEMSTRUCT);
    if m.CtlType != ODT_MENU || m.itemData == 0 {
        return false;
    }
    let item = &*(m.itemData as *const Item);
    let s = |v: i32| v * item.dpi / 96;
    if item.chars == 0 {
        (m.itemWidth, m.itemHeight) = (s(10) as u32, s(9) as u32);
        return true;
    }
    let dc = GetDC(std::ptr::null_mut());
    let font = ui_font(item.dpi, 14, 400);
    let old = SelectObject(dc, font);
    let mut size = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, item.text, item.chars as i32, &mut size);
    SelectObject(dc, old);
    DeleteObject(font);
    ReleaseDC(std::ptr::null_mut(), dc);
    m.itemWidth = (size.cx + s(28)) as u32;
    m.itemHeight = s(34) as u32;
    true
}

/// Paints one item. False when the message isn't about a menu.
///
/// # Safety
/// `lp` must be the lParam of a WM_DRAWITEM for a menu made by `show`.
pub unsafe fn draw(lp: LPARAM) -> bool {
    let d = &*(lp as *const DRAWITEMSTRUCT);
    if d.CtlType != ODT_MENU || d.itemData == 0 {
        return false;
    }
    let item = &*(d.itemData as *const Item);
    let s = |v: i32| v * item.dpi / 96;
    let (dc, r) = (d.hDC, d.rcItem);
    let fill = |r: RECT, color: u32| {
        let b = CreateSolidBrush(color);
        FillRect(dc, &r, b);
        DeleteObject(b);
    };
    fill(r, CARD);
    if item.chars == 0 {
        let y = (r.top + r.bottom) / 2;
        fill(RECT { left: r.left + s(8), top: y, right: r.right - s(8), bottom: y + s(1).max(1) }, BORDER);
        return true;
    }
    let hot = d.itemState & ODS_SELECTED != 0;
    if hot {
        let b = CreateSolidBrush(ROW_SELECTED);
        let pen = CreatePen(PS_SOLID, 1, ROW_SELECTED);
        let (ob, op) = (SelectObject(dc, b), SelectObject(dc, pen));
        RoundRect(dc, r.left + s(4), r.top + s(2), r.right - s(4), r.bottom - s(2), s(8), s(8));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(pen);
    }
    let font = ui_font(item.dpi, 14, 400);
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, if hot { ACCENT } else { TEXT });
    let mut tr = RECT { left: r.left + s(14), right: r.right - s(8), ..r };
    DrawTextW(dc, item.text, item.chars as i32, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | super::style::rtl_flag());
    SelectObject(dc, old);
    DeleteObject(font);
    true
}
