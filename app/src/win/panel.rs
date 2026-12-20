//! The on-screen readout in its three forms: desktop widget, taskbar readout
//! and screen-edge sidebar (an AppBar that maximized windows can't cover).

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::settings::{DisplayMode, Edge, Settings};

use super::util::w;

pub const WM_APPBAR: u32 = WM_APP + 2;

thread_local! {
    /// Set while a full-screen app covers the sidebar's monitor, so a later
    /// re-placement doesn't pop the sidebar back over a game or video.
    static FULLSCREEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
const CLASS: &str = "MecresResourceMonitorPanel";
const BG: u32 = 0x00_30_24_1F; // BGR
const FG: u32 = 0x00_F2_EE_EA;

#[derive(Clone)]
pub struct Line {
    pub text: String,
    /// 0 normal, 1 near limit, 2 over limit.
    pub level: u8,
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

pub fn content_height(lines: usize, dpi: i32) -> i32 {
    scale(10, dpi) * 2 + scale(20, dpi) * lines.max(1) as i32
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

fn place_widget(hwnd: HWND, cfg: &Settings, lines: usize, d: i32) {
    let wdt = scale(230, d);
    let hgt = content_height(lines, d);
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
        let (x, y, cw, ch) = if horizontal {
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
        // Drag the widget from anywhere on it.
        WM_NCHITTEST => {
            if super::panel_mode() == Some(DisplayMode::Widget) {
                return HTCAPTION as LRESULT;
            }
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
        let taskbar = super::panel_mode() == Some(DisplayMode::Taskbar);
        let row = if taskbar { (ht / lines.len().max(1) as i32).max(1) } else { scale(20, d) };
        let px = if taskbar { (row * 2 / 3).clamp(scale(9, d), scale(14, d)) } else { scale(14, d) };
        let face = w("Segoe UI");
        let font = CreateFontW(-px, 0, 0, 0, 500, 0, 0, 0, 0, 0, 0, 5, 0, face.as_ptr());
        let of = SelectObject(mem, font);
        SetBkMode(mem, TRANSPARENT as i32);
        let pad = if taskbar { scale(4, d) } else { scale(10, d) };
        for (i, l) in lines.iter().enumerate() {
            SetTextColor(mem, match l.level { 2 => 0x0050_60FF, 1 => 0x0040_C0FF, _ => FG });
            let mut r = RECT { left: pad, top: pad.min(scale(10, d)) * (!taskbar as i32) + row * i as i32, right: wd - pad, bottom: 0 };
            r.bottom = r.top + row;
            let mut t: Vec<u16> = l.text.encode_utf16().collect();
            DrawTextW(mem, t.as_mut_ptr(), t.len() as i32, &mut r,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
        }
        SelectObject(mem, of);
        DeleteObject(font);
        BitBlt(hdc, 0, 0, wd, ht, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
    EndPaint(hwnd, &ps);
}
