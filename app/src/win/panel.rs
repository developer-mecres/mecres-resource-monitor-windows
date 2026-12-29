//! The on-screen readout in its three forms: desktop widget, taskbar readout
//! and screen-edge sidebar (an AppBar that maximized windows can't cover).

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_HOVER, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::settings::{DisplayMode, Edge, Settings};

use super::hoverinfo::Topic;
use super::util::w;

pub const WM_APPBAR: u32 = WM_APP + 2;
const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const HOVER_DEFAULT: u32 = 0xFFFF_FFFF;

thread_local! {
    /// Set while a full-screen app covers the sidebar's monitor, so a later
    /// re-placement doesn't pop the sidebar back over a game or video.
    static FULLSCREEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
const CLASS: &str = "MecresResourceMonitorPanel";
const BG: u32 = 0x00_30_24_1F; // BGR
const FG: u32 = 0x00_F2_EE_EA;

const MUTED: u32 = 0x00_B4_AA_A3;
const RULE: u32 = 0x00_4A_3E_38;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// The icon and the full name on one quiet line, at the bottom of the
    /// widget and of the strip.
    Brand,
    /// The screen-edge sidebar's: a larger icon, the name on two lines.
    BrandBig,
    /// A thin line between CPU, memory, network and disk.
    Separator,
    /// A section's name, small and grey, with the value on the right.
    Label,
    /// A normal row.
    Text,
    /// A small grey row under a value.
    Sub,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    /// Drawn right-aligned; the left text is the part that gets cut short.
    pub right: String,
    /// 0 normal, 1 near limit, 2 over limit.
    pub level: u8,
    pub kind: Kind,
    /// The main window screen whose icon goes before the text, if any.
    pub icon: Option<usize>,
}

impl Line {
    pub fn text(text: impl Into<String>, level: u8) -> Line {
        Line { text: text.into(), right: String::new(), level, kind: Kind::Text, icon: None }
    }
    fn text_of(kind: Kind, text: &str) -> Line {
        Line::pair(kind, text, "", 0)
    }
    pub fn pair(kind: Kind, text: impl Into<String>, right: impl Into<String>, level: u8) -> Line {
        Line { text: text.into(), right: right.into(), level, kind, icon: None }
    }
    /// The bottom bar of the widget and strip.
    pub fn brand() -> Line {
        Line::text_of(Kind::Brand, "Mecres Resource Monitor")
    }
    /// The sidebar's bottom bar.
    pub fn brand_big() -> Line {
        Line::text_of(Kind::BrandBig, "Mecres Resource Monitor")
    }
    /// The same icon as that screen in the main window's list.
    pub fn with_icon(mut self, page: usize) -> Line {
        self.icon = Some(page);
        self
    }
    fn height(&self, d: i32) -> i32 {
        scale(match self.kind {
            Kind::Brand => 28,
            Kind::BrandBig => 48,
            Kind::Separator => 13,
            Kind::Label => 24,
            Kind::Text => 21,
            Kind::Sub => 18,
        }, d)
    }
}

pub fn register_class(inst: windows_sys::Win32::Foundation::HINSTANCE) {
    let name = w(CLASS);
    let icons = super::util::class_icons();
    // SAFETY: valid class description; the name outlives the call.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hIcon: icons.0,
            hIconSm: icons.1,
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
    }
}

pub fn create(inst: windows_sys::Win32::Foundation::HINSTANCE, cfg: &Settings) -> HWND {
    let mode = cfg.display_mode;
    let mut ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    match mode {
        DisplayMode::Widget => {
            ex |= WS_EX_LAYERED;
            if cfg.widget_on_top {
                ex |= WS_EX_TOPMOST;
            }
            if cfg.widget_click_through {
                ex |= WS_EX_TRANSPARENT;
            }
        }
        DisplayMode::Taskbar => ex |= WS_EX_TOPMOST,
        DisplayMode::Sidebar => ex |= WS_EX_TOPMOST,
    }
    let class = w(CLASS);
    let title = w("Mecres Resource Monitor");
    // SAFETY: class registered above; size set by place().
    let hwnd = unsafe {
        CreateWindowExW(ex, class.as_ptr(), title.as_ptr(), WS_POPUP, 0, 0, 10, 10,
            std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null())
    };
    if hwnd.is_null() {
        return hwnd;
    }
    if mode == DisplayMode::Widget {
        let a = (cfg.widget_opacity.clamp(20, 100) * 255 / 100) as u8;
        // SAFETY: layered window we own.
        unsafe { SetLayeredWindowAttributes(hwnd, 0, a, LWA_ALPHA) };
    }
    if mode == DisplayMode::Sidebar {
        // The shell's AppBar messages still arrive when the app runs as
        // administrator (Windows blocks most messages from a normal process
        // to an elevated one). The message carries no pointers.
        // SAFETY: our window.
        unsafe { ChangeWindowMessageFilterEx(hwnd, WM_APPBAR, MSGFLT_ALLOW, std::ptr::null_mut()) };
        let mut abd = appbar_data(hwnd);
        abd.uCallbackMessage = WM_APPBAR;
        // SAFETY: valid struct.
        unsafe { SHAppBarMessage(ABM_NEW, &mut abd) };
    }
    hwnd
}

/// Undo the AppBar reservation before the window goes, or the screen edge
/// would stay reserved until Explorer restarts.
pub fn destroy(hwnd: HWND, mode: DisplayMode) {
    if hwnd.is_null() {
        return;
    }
    if mode == DisplayMode::Sidebar {
        let mut abd = appbar_data(hwnd);
        // SAFETY: valid struct.
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut abd) };
        FULLSCREEN.with(|f| f.set(false));
    }
    // SAFETY: our window.
    unsafe { DestroyWindow(hwnd) };
}

fn appbar_data(hwnd: HWND) -> APPBARDATA {
    // SAFETY: plain data.
    let mut a: APPBARDATA = unsafe { std::mem::zeroed() };
    a.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
    a.hWnd = hwnd;
    a
}

fn dpi(hwnd: HWND) -> i32 {
    // SAFETY: valid window. Returns 0 on failure.
    let d = unsafe { GetDpiForWindow(hwnd) } as i32;
    if d <= 0 { 96 } else { d }
}

fn scale(v: i32, dpi: i32) -> i32 {
    v * dpi / 96
}

/// Monitors with the primary first, then left to right.
pub fn monitors() -> Vec<(HMONITOR, RECT, RECT)> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let v = &mut *(data as *mut Vec<HMONITOR>);
        v.push(m);
        1
    }
    let mut list: Vec<HMONITOR> = Vec::new();
    // SAFETY: callback only runs during the call and writes into `list`.
    unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(cb), &mut list as *mut _ as LPARAM) };
    let mut out: Vec<(HMONITOR, RECT, RECT, bool)> = list
        .into_iter()
        .filter_map(|m| {
            let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            // SAFETY: valid monitor handle and struct.
            (unsafe { GetMonitorInfoW(m, &mut mi) } != 0)
                .then_some((m, mi.rcMonitor, mi.rcWork, mi.dwFlags & MONITORINFOF_PRIMARY != 0))
        })
        .collect();
    out.sort_by_key(|(_, r, _, p)| (!*p, r.left, r.top));
    out.into_iter().map(|(m, r, wk, _)| (m, r, wk)).collect()
}

/// The screen whose section of the sidebar holds y (client pixels).
fn page_at(lines: &[Line], y: i32, dpi: i32) -> Option<usize> {
    let mut top = scale(8, dpi);
    let mut page = None;
    for l in lines {
        if matches!(l.kind, Kind::Separator | Kind::Brand | Kind::BrandBig) {
            page = None;
        } else if l.icon.is_some() {
            page = l.icon;
        }
        if y >= top && y < top + l.height(dpi) {
            return page;
        }
        top += l.height(dpi);
    }
    None
}

/// What the sidebar's hover card should be about, for a screen point.
pub fn topic_at(lines: &[Line], at: POINT) -> Topic {
    let class = w(CLASS);
    let mut p = at;
    // SAFETY: read-only queries on our own window.
    let y = unsafe {
        let hwnd = FindWindowW(class.as_ptr(), std::ptr::null());
        if hwnd.is_null() || ScreenToClient(hwnd, &mut p) == 0 {
            return Topic::All;
        }
        p.y
    };
    // SAFETY: as above.
    let d = dpi(unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) });
    match page_at(lines, y, d) {
        Some(super::mainwin::P_CPU) => Topic::Cpu,
        Some(super::mainwin::P_MEMORY) => Topic::Memory,
        Some(super::mainwin::P_NETWORK) => Topic::Network,
        Some(super::mainwin::P_DISKS) => Topic::Storage,
        _ => Topic::All,
    }
}

pub fn content_height(lines: &[Line], dpi: i32) -> i32 {
    let rows: i32 = lines.iter().map(|l| l.height(dpi)).sum();
    scale(8, dpi) + scale(12, dpi) + rows.max(scale(20, dpi))
}

/// Puts the window where its mode says. Called on create, on every tick for
/// the taskbar readout, and on display, DPI or AppBar changes.
pub fn place(hwnd: HWND, cfg: &Settings, line_count: usize) {
    if hwnd.is_null() {
        return;
    }
    let d = dpi(hwnd);
    match cfg.display_mode {
        DisplayMode::Widget => place_widget(hwnd, cfg, line_count, d),
        DisplayMode::Taskbar => place_taskbar(hwnd, d),
        DisplayMode::Sidebar => place_sidebar(hwnd, cfg, d),
    }
}

fn place_widget(hwnd: HWND, cfg: &Settings, _lines: usize, d: i32) {
    let wdt = scale(230, d);
    let hgt = content_height(&super::panel_lines(), d);
    let mons = monitors();
    let (x, y) = match cfg.widget_pos {
        // Use the saved spot only if part of the widget is still on a
        // screen (a monitor may have been unplugged since).
        Some((x, y)) if on_some_screen(&mons, x, y, wdt, hgt) => (x, y),
        _ => match mons.first() {
            Some((_, _, wk)) => (wk.right - wdt - scale(16, d), wk.top + scale(16, d)),
            None => (100, 100),
        },
    };
    let after = if cfg.widget_on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: our window.
    unsafe {
        SetWindowPos(hwnd, after, x, y, wdt, hgt, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

fn on_some_screen(mons: &[(HMONITOR, RECT, RECT)], x: i32, y: i32, w_: i32, h: i32) -> bool {
    let grab = 40; // At least this many pixels must be visible to drag it back.
    mons.iter().any(|(_, r, _)| {
        x + w_ - grab > r.left && x + grab < r.right && y + h.min(grab) > r.top && y + grab / 2 < r.bottom
    })
}

/// True when the taskbar is docked to the left or right of the screen, where
/// there's room only for the numbers (owner, 21 Dec).
pub fn taskbar_vertical() -> bool {
    let tray_class = w("Shell_TrayWnd");
    // SAFETY: read-only queries on Explorer's window.
    unsafe {
        let bar = FindWindowW(tray_class.as_ptr(), std::ptr::null());
        if bar.is_null() {
            return false;
        }
        let mut br: RECT = std::mem::zeroed();
        GetWindowRect(bar, &mut br) != 0 && (br.bottom - br.top) > (br.right - br.left)
    }
}

fn place_taskbar(hwnd: HWND, d: i32) {
    let tray_class = w("Shell_TrayWnd");
    let notify_class = w("TrayNotifyWnd");
    // SAFETY: finding and reading Explorer's windows; they may be missing
    // while Explorer restarts, in which case we hide.
    unsafe {
        let bar = FindWindowW(tray_class.as_ptr(), std::ptr::null());
        if bar.is_null() || IsWindowVisible(bar) == 0 || foreground_is_fullscreen() {
            ShowWindow(hwnd, SW_HIDE);
            return;
        }
        let mut br: RECT = std::mem::zeroed();
        GetWindowRect(bar, &mut br);
        // An auto-hidden taskbar sits almost fully off screen: hide with it.
        let mon = MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let vis_w = br.right.min(mi.rcMonitor.right) - br.left.max(mi.rcMonitor.left);
        let vis_h = br.bottom.min(mi.rcMonitor.bottom) - br.top.max(mi.rcMonitor.top);
        if vis_w < scale(24, d) || vis_h < scale(24, d) {
            ShowWindow(hwnd, SW_HIDE);
            return;
        }
        let horizontal = (br.right - br.left) > (br.bottom - br.top);
        let notify = FindWindowExW(bar, std::ptr::null_mut(), notify_class.as_ptr(), std::ptr::null());
        let mut nr: RECT = std::mem::zeroed();
        let have_notify = !notify.is_null() && GetWindowRect(notify, &mut nr) != 0;
        // A right-to-left Windows (Arabic, Hebrew...) mirrors its taskbar:
        // the clock is at the left, so the numbers go to its right. This
        // follows the taskbar itself, not the app's language.
        let mirrored = GetWindowLongPtrW(bar, GWL_EXSTYLE) as u32 & WS_EX_LAYOUTRTL != 0
            || (have_notify && (nr.left + nr.right) / 2 < (br.left + br.right) / 2);
        let (x, y, cw, ch) = if horizontal && mirrored {
            let cw = scale(118, d);
            let left = if have_notify { nr.right } else { br.left + scale(220, d) };
            (left + scale(4, d), br.top, cw, br.bottom - br.top)
        } else if horizontal {
            let cw = scale(118, d);
            let right = if have_notify { nr.left } else { br.right - scale(220, d) };
            (right - cw - scale(4, d), br.top, cw, br.bottom - br.top)
        } else {
            let ch = scale(44, d);
            let bottom = if have_notify { nr.top } else { br.bottom - scale(220, d) };
            (br.left, bottom - ch - scale(4, d), br.right - br.left, ch)
        };
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, cw, ch, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

fn foreground_is_fullscreen() -> bool {
    // SAFETY: read-only queries on the foreground window.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, cls.as_mut_ptr(), cls.len() as i32);
        let name = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
        if matches!(name.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return false;
        }
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(fg, &mut r);
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        r.left <= mi.rcMonitor.left && r.top <= mi.rcMonitor.top
            && r.right >= mi.rcMonitor.right && r.bottom >= mi.rcMonitor.bottom
    }
}

fn place_sidebar(hwnd: HWND, cfg: &Settings, d: i32) {
    let mons = monitors();
    // A saved monitor number that no longer exists falls back to the primary.
    let Some((_, mr, _)) = mons.get(cfg.sidebar_monitor as usize).or(mons.first()).copied() else { return };
    // Never take more than a third of a small screen.
    let wdt = scale(cfg.sidebar_width as i32, d).min((mr.right - mr.left) / 3).max(scale(120, d));
    let mut abd = appbar_data(hwnd);
    abd.uEdge = if cfg.sidebar_edge == Edge::Left { ABE_LEFT } else { ABE_RIGHT };
    abd.rc = mr;
    // SAFETY: valid struct; the shell adjusts rc around other AppBars.
    unsafe {
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        if cfg.sidebar_edge == Edge::Left {
            abd.rc.right = abd.rc.left + wdt;
        } else {
            abd.rc.left = abd.rc.right - wdt;
        }
        SHAppBarMessage(ABM_SETPOS, &mut abd);
        let r = abd.rc;
        let after = if FULLSCREEN.with(|f| f.get()) { HWND_BOTTOM } else { HWND_TOPMOST };
        SetWindowPos(hwnd, after, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Lets a full-screen app (game, video) cover the sidebar, and brings the
/// sidebar back on top afterwards.
pub fn fullscreen_changed(hwnd: HWND, fullscreen: bool) {
    FULLSCREEN.with(|f| f.set(fullscreen));
    let after = if fullscreen { HWND_BOTTOM } else { HWND_TOPMOST };
    // SAFETY: our window.
    unsafe { SetWindowPos(hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

pub fn set_click_through(hwnd: HWND, on: bool) {
    // SAFETY: our window.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let t = WS_EX_TRANSPARENT as isize;
        let ex = if on { ex | t } else { ex & !t };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            // The widget has rounded corners like the main window. It is a
            // see-through (layered) window, which Windows 11 doesn't
            // reliably round by itself, so it gets a rounded region on both
            // Windows 10 and 11. The taskbar readout and the strip stay
            // square: they sit flush against the taskbar and the screen edge.
            if super::panel_mode() == Some(DisplayMode::Widget) {
                super::style::round_corners(hwnd, scale(8, dpi(hwnd)), false);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // Drag the widget from anywhere on it.
        WM_NCHITTEST => {
            if super::panel_mode() == Some(DisplayMode::Widget) {
                return HTCAPTION as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // Rest the pointer on the readout to see the busiest processes.
        // The widget is dragged by its body, so its mouse messages are the
        // non-client ones.
        WM_MOUSEMOVE | WM_NCMOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_HOVER | TME_LEAVE | if msg == WM_NCMOUSEMOVE { TME_NONCLIENT } else { 0 },
                hwndTrack: hwnd,
                dwHoverTime: HOVER_DEFAULT,
            };
            TrackMouseEvent(&mut t);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEHOVER | WM_NCMOUSEHOVER => {
            super::panel_hover(true);
            0
        }
        WM_MOUSELEAVE | WM_NCMOUSELEAVE => {
            super::panel_hover(false);
            0
        }
        WM_NCLBUTTONDOWN | WM_LBUTTONDOWN => {
            super::panel_hover(false);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_EXITSIZEMOVE => {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut r);
            super::widget_moved(r.left, r.top);
            0
        }
        WM_NCRBUTTONUP | WM_RBUTTONUP => {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            super::show_menu_at(p);
            0
        }
        WM_APPBAR => {
            match wp as u32 {
                ABN_POSCHANGED => super::replace_panel(),
                ABN_FULLSCREENAPP => fullscreen_changed(hwnd, lp != 0),
                _ => {}
            }
            0
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            super::replace_panel();
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // Never let the panel take focus or be closed by Alt+F4 alone.
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_CLOSE => 0,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let (wd, ht) = (rc.right - rc.left, rc.bottom - rc.top);
    if wd > 0 && ht > 0 {
        // Draw off screen first so the readout never flickers.
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, wd, ht);
        let old = SelectObject(mem, bmp);
        let bg = CreateSolidBrush(BG);
        FillRect(mem, &rc, bg);
        DeleteObject(bg);
        let lines = super::panel_lines();
        let d = dpi(hwnd);
        if super::panel_mode() == Some(DisplayMode::Taskbar) {
            paint_taskbar(mem, &lines, wd, ht, d);
        } else {
            paint_rows(mem, &lines, wd, ht, d);
        }
        BitBlt(hdc, 0, 0, wd, ht, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
    EndPaint(hwnd, &ps);
}

fn color(level: u8, normal: u32) -> u32 {
    match level {
        2 => 0x0050_60FF,
        1 => 0x0040_C0FF,
        _ => normal,
    }
}

unsafe fn font(px: i32, weight: i32) -> HFONT {
    let face = w(super::style::face(false));
    CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, 0, 0, 0, 5, 0, face.as_ptr())
}

unsafe fn draw(dc: HDC, text: &str, r: RECT, flags: u32) {
    let mut r = r;
    super::style::put_text(dc, text, &mut r, flags | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
}

unsafe fn width_of(dc: HDC, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let t: Vec<u16> = text.encode_utf16().collect();
    let mut sz = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, t.as_ptr(), t.len() as i32, &mut sz);
    sz.cx
}

/// The readout's font height in pixels for rows `row` tall: the clock's size
/// (12 at 100%), smaller when the row can't hold it, since a line of Segoe
/// takes about 4/3 of its font height.
fn taskbar_font_px(row: i32, d: i32) -> i32 {
    (row * 7 / 10).clamp(scale(8, d), scale(12, d))
}

/// The taskbar readout: only the numbers, no heading or lines. On a narrow
/// vertical taskbar they are centred, one above the other.
unsafe fn paint_taskbar(dc: HDC, lines: &[Line], wd: i32, ht: i32, d: i32) {
    let centre = taskbar_vertical();
    let row = (ht / lines.len().max(1) as i32).max(1);
    // Two numbers sit in from the edges, like the clock beside them.
    let inset = if lines.len() > 1 { scale(4, d).min(ht / 8) } else { 0 };
    let row = ((ht - 2 * inset) / lines.len().max(1) as i32).max(1).min(row);
    let f = font(taskbar_font_px(row, d), 400);
    let of = SelectObject(dc, f);
    SetBkMode(dc, TRANSPARENT as i32);
    let pad = scale(4, d);
    for (i, l) in lines.iter().enumerate() {
        SetTextColor(dc, color(l.level, FG));
        let top = inset + row * i as i32;
        let r = RECT { left: pad, top, right: wd - pad, bottom: top + row };
        draw(dc, &l.text, r, if centre { DT_CENTER } else { DT_LEFT } | DT_END_ELLIPSIS);
    }
    SelectObject(dc, of);
    DeleteObject(f);
}

/// The widget as a picture, for the product page (see `site_pictures`).
#[cfg(test)]
pub(super) unsafe fn picture(dc: HDC, lines: &[Line], wd: i32, ht: i32, d: i32) {
    let bg = CreateSolidBrush(BG);
    FillRect(dc, &RECT { left: 0, top: 0, right: wd, bottom: ht }, bg);
    DeleteObject(bg);
    paint_rows(dc, lines, wd, ht, d);
}

/// The widget and the strip: each part with a line between them, then the
/// Mecres icon and name at the bottom (of the screen edge, on the strip). A value on the right is drawn first, so
/// on a narrow strip it's a long name that gets cut, never a number.
unsafe fn paint_rows(dc: HDC, lines: &[Line], wd: i32, ht: i32, d: i32) {
    // The first is the brand line: 15% under the old 15 px, and not bold.
    let fonts = [font(scale(13, d), 400), font(scale(12, d), 400), font(scale(14, d), 500), font(scale(12, d), 400)];
    let of = SelectObject(dc, fonts[2]);
    SetBkMode(dc, TRANSPARENT as i32);
    let pad = scale(12, d);
    let mut y = scale(8, d);
    for l in lines {
        let h = l.height(d);
        let r = RECT { left: pad, top: y, right: wd - pad, bottom: y + h };
        match l.kind {
            Kind::Separator => {
                let p = CreatePen(PS_SOLID, 1, RULE);
                let op = SelectObject(dc, p);
                MoveToEx(dc, pad, y + h / 2, std::ptr::null_mut());
                LineTo(dc, wd - pad, y + h / 2);
                SelectObject(dc, op);
                DeleteObject(p);
            }
            Kind::Brand => {
                // Pinned to the bottom edge when the window is taller (strip).
                let y = y.max(ht - h - scale(8, d));
                SelectObject(dc, fonts[0]);
                SetTextColor(dc, MUTED);
                let icon_px = scale(16, d);
                let gap = scale(6, d);
                let mut left = pad;
                // On the narrowest strip the name matters more than the icon.
                if width_of(dc, &l.text) + icon_px + gap <= r.right - r.left {
                    let icon = super::util::app_icon(icon_px, icon_px, false);
                    if !icon.is_null() {
                        DrawIconEx(dc, pad, y + (h - icon_px) / 2, icon, icon_px, icon_px, 0, std::ptr::null_mut(), DI_NORMAL);
                        DestroyIcon(icon);
                        left += icon_px + gap;
                    }
                }
                draw(dc, &l.text, RECT { left, top: y, right: r.right, bottom: y + h }, DT_LEFT | DT_END_ELLIPSIS);
            }
            Kind::BrandBig => {
                let y = y.max(ht - h - scale(10, d));
                // A line across the top, so the name sits apart from the numbers.
                let p = CreatePen(PS_SOLID, scale(1, d).max(1), RULE);
                let op = SelectObject(dc, p);
                MoveToEx(dc, pad, y - scale(9, d), std::ptr::null_mut());
                LineTo(dc, wd - pad, y - scale(9, d));
                SelectObject(dc, op);
                DeleteObject(p);
                SelectObject(dc, fonts[2]);
                SetTextColor(dc, FG);
                let size = scale(32, d);
                let icon = super::util::app_icon(size, size, false);
                if !icon.is_null() {
                    DrawIconEx(dc, pad, y + (h - size) / 2, icon, size, size, 0, std::ptr::null_mut(), DI_NORMAL);
                    DestroyIcon(icon);
                }
                let left = pad + size + scale(10, d);
                let (mid, line) = (y + h / 2, scale(18, d));
                draw(dc, "Mecres", RECT { left, top: mid - line, right: r.right, bottom: mid }, DT_LEFT | DT_END_ELLIPSIS);
                draw(dc, "Resource Monitor", RECT { left, top: mid, right: r.right, bottom: mid + line }, DT_LEFT | DT_END_ELLIPSIS);
            }
            _ => {
                let (f, normal) = match l.kind {
                    Kind::Label => (fonts[1], MUTED),
                    Kind::Sub => (fonts[3], MUTED),
                    _ => (fonts[2], FG),
                };
                SelectObject(dc, if l.kind == Kind::Label { fonts[2] } else { f });
                let mut right_w = 0;
                if !l.right.is_empty() {
                    SetTextColor(dc, color(l.level, FG));
                    right_w = width_of(dc, &l.right).min(r.right - r.left);
                    draw(dc, &l.right, r, DT_RIGHT);
                }
                let mut left = r.left;
                if let Some(page) = l.icon {
                    let size = scale(16, d);
                    super::mainwin::draw_icon(dc, page, left, y + (h - size) / 2, size);
                    left += size + scale(8, d);
                }
                SelectObject(dc, f);
                SetTextColor(dc, if l.right.is_empty() { color(l.level, normal) } else { normal });
                let gap = if right_w > 0 { scale(8, d) } else { 0 };
                draw(dc, &l.text, RECT { left, right: r.right - right_w - gap, ..r }, DT_LEFT | DT_END_ELLIPSIS);
            }
        }
        y += h;
    }
    SelectObject(dc, of);
    for f in fonts {
        DeleteObject(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_finds_its_section() {
        let lines = [
            Line::pair(Kind::Label, "CPU", "1%", 0).with_icon(3),
            Line::pair(Kind::Separator, "", "", 0),
            Line::pair(Kind::Label, "Memory", "2%", 0).with_icon(2),
            Line::pair(Kind::Sub, "Free", "1 GB", 0),
            Line::brand_big(),
        ];
        assert_eq!(page_at(&lines, 10, 96), Some(3));
        assert_eq!(page_at(&lines, 35, 96), None, "the line between");
        assert_eq!(page_at(&lines, 70, 96), Some(2), "a section's second row");
        assert_eq!(page_at(&lines, 90, 96), None, "the name at the bottom");
        assert_eq!(page_at(&lines, 900, 96), None);
    }

    #[test]
    fn taskbar_text_fits_its_row() {
        for d in [96, 120, 144, 192] {
            // Two lines and one line on a 48 px taskbar, and a small one.
            for row in [scale(20, d), scale(48, d), scale(15, d)] {
                let px = taskbar_font_px(row, d);
                assert!(px * 4 / 3 <= row, "{d} {row} {px}");
                assert!(px <= scale(12, d));
            }
        }
    }
}
