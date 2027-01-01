//! The first-run screen: "How do you want to see your numbers?". Three
//! choices on the left; picking one shows a picture of what it looks like
//! and what it means on the right; Next confirms. The Display modes screen
//! draws the same pictures beside its choices.
//!
//! It runs its own modal message loop with no app state borrowed, so it is
//! safe to open before the app state exists and from a menu command.

use std::cell::Cell;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_DOWN, VK_LEFT, VK_RIGHT, VK_UP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::i18n::{n_, num, tr, trf};
use monitor_core::settings::DisplayMode;

use super::style::*;
use super::util::w;

const CLASS: &str = "MecresResourceMonitorWelcome";
const ID_NEXT: i32 = 100;
const MODES: [DisplayMode; 3] = [DisplayMode::Widget, DisplayMode::Taskbar, DisplayMode::Sidebar];

thread_local! {
    static PICK: Cell<usize> = const { Cell::new(0) };
    static DONE: Cell<Option<Option<DisplayMode>>> = const { Cell::new(None) };
    static NEXT: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
}

pub fn title(i: usize) -> &'static str {
    tr([n_("Desktop widget"), n_("Taskbar readout"), n_("Screen-edge strip")][i])
}

fn summary(i: usize) -> &'static str {
    tr([n_("A small panel on your desktop"), n_("Numbers next to the clock"), n_("A strip that reserves a screen edge")][i])
}

pub fn explain(i: usize) -> &'static str {
    tr([
        n_("A small panel that floats on your desktop. Drag it anywhere. You can keep it on top of other windows, make it see-through, or let clicks pass through it to the window below (Ctrl+Shift+M turns that off)."),
        n_("One or two numbers you pick, on the taskbar next to the clock. Nothing covers your desktop. Windows 11 has no official place for this, so it is a small window placed on the taskbar."),
        n_("A strip along the left or right edge of a screen. Windows reserves its space, so maximized windows stop at the strip instead of covering it. Works best on a wide screen or a second screen."),
    ][i])
}

pub fn register_class(inst: HINSTANCE) {
    let name = w(CLASS);
    // SAFETY: valid class description.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hIcon: super::util::class_icons().0,
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
    }
}

/// Shows the screen and waits. Returns None if it was closed without Next.
pub fn ask(inst: HINSTANCE, current: DisplayMode, owner: HWND) -> Option<DisplayMode> {
    PICK.with(|p| p.set(MODES.iter().position(|m| *m == current).unwrap_or(0)));
    DONE.with(|d| d.set(None));
    let class = w(CLASS);
    let caption = w(tr("Welcome to Mecres Resource Monitor"));
    // SAFETY: standard window creation and a local modal loop.
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME, class.as_ptr(), caption.as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, owner, std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return None;
        }
        let d = GetDpiForWindow(hwnd).max(96) as i32;
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        // 960x660 at 100%, and never bigger than the screen's work area.
        let ww = (960 * d / 96).min(wa.right - wa.left);
        let wh = (660 * d / 96).min(wa.bottom - wa.top);
        SetWindowPos(hwnd, std::ptr::null_mut(), wa.left + (wa.right - wa.left - ww) / 2,
            wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh, SWP_NOZORDER);
        let bc = w("BUTTON");
        let bt = w(tr("Next"));
        let next = CreateWindowExW(0, bc.as_ptr(), bt.as_ptr(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            0, 0, 10, 10, hwnd, ID_NEXT as isize as _, inst, std::ptr::null());
        NEXT.with(|n| n.set(next));
        let font = ui_font(d, 14, 400);
        SendMessageW(next, WM_SETFONT, font as WPARAM, 1);
        layout(hwnd);
        if !owner.is_null() {
            EnableWindow(owner, 0);
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(next);
        let mut msg: MSG = std::mem::zeroed();
        while DONE.with(|d| d.get()).is_none() {
            if GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) <= 0 {
                // WM_QUIT while asking: hand it back to the main loop.
                PostQuitMessage(msg.wParam as i32);
                break;
            }
            if msg.message == WM_KEYDOWN && key(hwnd, msg.wParam) {
                continue;
            }
            if IsDialogMessageW(hwnd, &msg) != 0 {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !owner.is_null() {
            EnableWindow(owner, 1);
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        DeleteObject(font);
        DONE.with(|d| d.take()).flatten()
    }
}

/// Arrow keys and 1, 2, 3 change the choice; Enter is Next.
unsafe fn key(hwnd: HWND, vk: WPARAM) -> bool {
    let cur = PICK.with(|p| p.get());
    let new = match vk as u16 {
        VK_UP | VK_LEFT => cur.saturating_sub(1),
        VK_DOWN | VK_RIGHT => (cur + 1).min(2),
        0x31 => 0,
        0x32 => 1,
        0x33 => 2,
        _ => return false,
    };
    PICK.with(|p| p.set(new));
    InvalidateRect(hwnd, std::ptr::null(), 0);
    true
}

struct Geo {
    s: Box<dyn Fn(i32) -> i32>,
    cards: [RECT; 3],
    preview: RECT,
    text: RECT,
    next: RECT,
}

unsafe fn geo(hwnd: HWND) -> Geo {
    let d = GetDpiForWindow(hwnd).max(96) as i32;
    let s = move |v: i32| v * d / 96;
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let pad = s(32);
    let left_w = s(300);
    let top = s(110);
    let mut cards = [RECT { left: 0, top: 0, right: 0, bottom: 0 }; 3];
    for (i, c) in cards.iter_mut().enumerate() {
        let y = top + i as i32 * s(84);
        *c = RECT { left: pad, top: y, right: pad + left_w, bottom: y + s(72) };
    }
    let px = pad + left_w + s(24);
    let pw = (rc.right - px - pad).max(s(200));
    // The explanation is measured first, so the preview shrinks to make
    // room for all of it above the Next button, at any size or scaling.
    let pick = PICK.with(|p| p.get());
    let text_h = s(28) + wrapped_height(hwnd, explain(pick), pw, d) + s(8);
    let text_bottom = rc.bottom - s(56) - s(16);
    let ph = (pw * 9 / 16).min(text_bottom - text_h - s(16) - top).max(s(120));
    let preview = RECT { left: px, top, right: px + pw, bottom: top + ph };
    let text = RECT { left: px, top: top + ph + s(16), right: px + pw, bottom: (top + ph + s(16) + text_h).max(text_bottom) };
    let next = RECT { left: rc.right - pad - s(120), top: rc.bottom - s(56), right: rc.right - pad, bottom: rc.bottom - s(24) };
    Geo { s: Box::new(s), cards, preview, text, next }
}

/// How tall a paragraph is in the body font when wrapped to `width`.
unsafe fn wrapped_height(hwnd: HWND, text: &str, width: i32, d: i32) -> i32 {
    let dc = GetDC(hwnd);
    let f = ui_font(d, 14, 400);
    let of = SelectObject(dc, f);
    let mut r = RECT { left: 0, top: 0, right: width.max(1), bottom: 0 };
    super::style::put_text(dc, text, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
    SelectObject(dc, of);
    DeleteObject(f);
    ReleaseDC(hwnd, dc);
    r.bottom - r.top
}

unsafe fn layout(hwnd: HWND) {
    let g = geo(hwnd);
    let n = NEXT.with(|n| n.get());
    MoveWindow(n, g.next.left, g.next.top, g.next.right - g.next.left, g.next.bottom - g.next.top, 1);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE | WM_DPICHANGED => {
            layout(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            let g = geo(hwnd);
            for (i, c) in g.cards.iter().enumerate() {
                if PtInRect(c, p) != 0 {
                    PICK.with(|x| x.set(i));
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            DONE.with(|d| d.set(Some(Some(MODES[PICK.with(|p| p.get())]))));
            0
        }
        WM_COMMAND => {
            if (wp & 0xFFFF) as i32 == ID_NEXT || (wp & 0xFFFF) as i32 == IDOK {
                DONE.with(|d| d.set(Some(Some(MODES[PICK.with(|p| p.get())]))));
            }
            0
        }
        WM_CLOSE => {
            DONE.with(|d| d.set(Some(None)));
            0
        }
        WM_CTLCOLORBTN => GetStockObject(WHITE_BRUSH) as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let d = GetDpiForWindow(hwnd).max(96) as i32;
    let c = Canvas::begin(hdc, rc, d);
    let g = geo(hwnd);
    let s = &g.s;
    c.fill(rc, PANEL);
    let pick = PICK.with(|p| p.get());
    c.text(c.title, TEXT, RECT { left: s(32), top: s(28), right: rc.right - s(32), bottom: s(70) }, tr("How do you want to see your numbers?"), 0);
    c.text(c.body, MUTED, RECT { left: s(32), top: s(70), right: rc.right - s(32), bottom: s(96) },
        tr("Pick one to see what it looks like. You can change it any time under Display."), 0);
    for (i, r) in g.cards.iter().enumerate() {
        let on = i == pick;
        c.card(*r, if on { 0x00FF_FFFF } else { PANEL }, if on { ACCENT } else { BORDER }, if on { 2 } else { 1 });
        // A radio dot, like the mockup's choice cards.
        let cx = r.left + s(22);
        let cy = r.top + s(26);
        c.circle(cx, cy, s(8), 0x00FF_FFFF, if on { ACCENT } else { 0x0086_8686 });
        if on {
            c.circle(cx, cy, s(4), ACCENT, ACCENT);
        }
        c.text(c.strong, TEXT, RECT { left: r.left + s(42), top: r.top + s(14), right: r.right - s(12), bottom: r.top + s(38) }, title(i), 0);
        c.text(c.small, MUTED, RECT { left: r.left + s(42), top: r.top + s(38), right: r.right - s(12), bottom: r.bottom - s(8) }, summary(i), 0);
    }
    c.card(g.preview, 0x00FF_FFFF, BORDER, 1);
    let inner = RECT { left: g.preview.left + s(12), top: g.preview.top + s(12), right: g.preview.right - s(12), bottom: g.preview.bottom - s(12) };
    preview(&c, inner, pick, d);
    c.text(c.strong, TEXT, RECT { left: g.text.left, top: g.text.top, right: g.text.right, bottom: g.text.top + s(24) }, title(pick), 0);
    c.text(c.body, TEXT, RECT { left: g.text.left, top: g.text.top + s(28), right: g.text.right, bottom: g.text.bottom }, explain(pick), DT_WORDBREAK | DT_END_ELLIPSIS);
    c.end(hdc);
    EndPaint(hwnd, &ps);
}

/// A small picture of a desktop showing the chosen display.
pub unsafe fn preview(c: &Canvas, r: RECT, mode: usize, d: i32) {
    let s = |v: i32| v * d / 96;
    let (w_, h) = (r.right - r.left, r.bottom - r.top);
    c.fill(r, 0x00F0_DFC8); // Soft blue wallpaper (BGR).
    // The readout picture needs a taskbar tall enough for two lines.
    let bar_h = if mode == 1 { (h / 8).max(s(34)) } else { (h / 11).max(s(18)) };
    let tb = RECT { left: r.left, top: r.bottom - bar_h, right: r.right, bottom: r.bottom };
    c.fill(tb, 0x00F3_EEE9);
    c.fill(RECT { left: tb.left, top: tb.top, right: tb.right, bottom: tb.top + 1 }, BORDER);
    // Taskbar icons in the middle and the clock on the right.
    let tbh = tb.bottom - tb.top;
    let isz = (tbh * 55 / 100).clamp(4, s(14));
    for i in 0..5 {
        let x = r.left + w_ / 2 - (5 * (isz + s(6))) / 2 + i * (isz + s(6));
        c.round(RECT { left: x, top: tb.top + (tbh - isz) / 2, right: x + isz, bottom: tb.top + (tbh + isz) / 2 }, [ACCENT, 0x0000_A5FF, 0x0050_A030, 0x00A8_3E7A, 0x0060_6060][i as usize], s(2));
    }
    c.text(c.small, TEXT, RECT { left: tb.right - s(60), top: tb.top, right: tb.right - s(8), bottom: tb.bottom }, "12:30", DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    let desk = RECT { left: r.left, top: r.top, right: r.right, bottom: tb.top };
    // Sample numbers, written as the readout writes them.
    let (cpu, ram) = (format!("{}  {}", tr("CPU"), trf("{0}%", &[&23])), format!("{}  {}", tr("RAM"), trf("{0}%", &[&61])));
    let (c_used, ram_free) = (format!("C:  {}", trf("{0} used", &[&trf("{0}%", &[&72])])), trf("{0} free", &[&trf("{0} GB", &[&num(6.2, 1)])]));
    let readout = |area: RECT, lines: &[&str]| {
        c.round(area, 0x0030_241F, s(6));
        let lh = ((area.bottom - area.top - s(8)) / lines.len().max(1) as i32).max(1);
        for (i, l) in lines.iter().enumerate() {
            let y = area.top + s(4) + i as i32 * lh;
            c.text(c.small, 0x00F2_EEEA, RECT { left: area.left + s(8), top: y, right: area.right - s(4), bottom: y + lh }, l, DT_VCENTER | DT_SINGLELINE);
        }
    };
    let app_window = |area: RECT, label: &str| {
        c.card(area, 0x00FF_FFFF, BORDER, 1);
        c.fill(RECT { left: area.left + 1, top: area.top + 1, right: area.right - 1, bottom: area.top + s(18) }, WINDOW_BG);
        c.text(c.small, MUTED, RECT { left: area.left + s(8), top: area.top + s(24), right: area.right - s(8), bottom: area.bottom }, label, DT_WORDBREAK | DT_END_ELLIPSIS);
    };
    match mode {
        0 => {
            app_window(RECT { left: desk.left + w_ / 12, top: desk.top + s(16), right: desk.left + w_ * 7 / 12, bottom: desk.bottom - s(18) }, tr("Your apps"));
            let ww = (w_ * 30 / 100).max(s(110));
            let wh = s(84).min(desk.bottom - desk.top - s(24));
            readout(RECT { left: desk.right - ww - s(14), top: desk.top + s(14), right: desk.right - s(14), bottom: desk.top + s(14) + wh },
                &[&cpu, &format!("{ram}   {ram_free}"), &c_used]);
        }
        1 => {
            app_window(RECT { left: desk.left + w_ / 10, top: desk.top + s(16), right: desk.right - w_ / 10, bottom: desk.bottom - s(16) }, tr("Your apps keep the whole screen"));
            // Its own smaller text, centred in two equal rows: nothing cut.
            let area = RECT { left: tb.right - s(128), top: tb.top + s(2), right: tb.right - s(66), bottom: tb.bottom - s(2) };
            c.round(area, 0x0030_241F, s(4));
            let small = ui_font(d, 10, 400);
            let half = (area.bottom - area.top) / 2;
            let compact = [trf("CPU {0}", &[&trf("{0}%", &[&23])]), trf("RAM {0}", &[&trf("{0}%", &[&61])])];
            for (i, l) in compact.iter().enumerate() {
                let top = area.top + i as i32 * half;
                c.text(small, 0x00F2_EEEA, RECT { left: area.left + s(6), top, right: area.right, bottom: top + half }, l, DT_VCENTER | DT_SINGLELINE);
            }
            DeleteObject(small);
        }
        _ => {
            let sw = (w_ * 22 / 100).max(s(90));
            let strip = RECT { left: desk.right - sw, top: desk.top, right: desk.right, bottom: desk.bottom };
            app_window(RECT { left: desk.left, top: desk.top, right: strip.left - s(2), bottom: desk.bottom }, tr("A maximized window stops at the strip"));
            readout(strip, &[&cpu, &ram, &ram_free, &c_used, &trf("{0} free", &[&trf("{0} GB", &[&120])])]);
        }
    }
}
