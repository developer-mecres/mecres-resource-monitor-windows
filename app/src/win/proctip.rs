//! The box that appears when the pointer rests on a process in the Memory or
//! CPU list: its publisher (from its signature), the path of its exe, and
//! what started it.
//!
//! Nothing is checked until the pointer rests on a row. Signatures are read
//! by `signing` on its own below-normal thread, and remembered (bounded) in
//! memory. The one timer runs only while the box shows. Names and paths stay
//! on screen; they are never logged or sent.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::i18n::{tr, trf, trn_args};
use monitor_core::origin;
use monitor_core::tasks::Proc;

use super::signing::Signatures;
use super::style::*;
use super::util::w;

const CLASS: &str = "MecresResourceMonitorProcTip";
const TIMER: usize = 1;
/// Of a group's processes, at most this many are tried for a readable path.
const TRY_PIDS: usize = 8;
/// Shown with `tr`.
pub const NO_PATH: &str = monitor_core::i18n::n_("Path can't be read");

thread_local! {
    /// Kept apart from the process lists' own signature checks, so resting
    /// the pointer never changes how they group.
    static SIGNATURES: Signatures = Signatures::default();
    static TIP: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    /// The list and row the box is about.
    static AT: Cell<(HWND, usize)> = const { Cell::new((std::ptr::null_mut(), 0)) };
    static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// What each process runs and what started it, from the last reading.
    static STARTERS: RefCell<HashMap<u32, Vec<String>>> = RefCell::new(HashMap::new());
}

/// Takes in a new reading of the processes (none when the lists close).
pub fn set_starters(procs: &[Proc]) {
    let names = monitor_core::tasks::starter_names(procs);
    let lines = procs.iter().map(|p| {
        let runs = p.runs.as_ref().map(|r| trf("Runs: {0}", &[r]));
        (p.pid, runs.into_iter().chain(names.get(&p.pid).map(|n| trf("Started by: {0}", &[n]))).collect())
    });
    STARTERS.with(|s| *s.borrow_mut() = lines.collect());
}

pub struct About {
    pub publisher: String,
    /// None when Windows won't give it.
    pub path: Option<String>,
}

/// Who made a running process, as far as it's known by now ("Checking..."
/// until the background check is done; ask again shortly).
pub fn about(pid: u32) -> About {
    let (created, path) = super::tasks::exe_of(pid);
    let publisher = match &path {
        Some(p) => SIGNATURES.with(|s| {
            let facts = s.facts(p, created, true);
            s.run();
            origin::publisher_text(facts.as_deref())
        }),
        None => tr("Unknown publisher").to_string(),
    };
    About { publisher, path }
}

pub fn register_class(inst: HINSTANCE) {
    let name = w(CLASS);
    // SAFETY: valid class description.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
    }
}

/// The row of `list` under the pointer, if the pointer is on that list.
unsafe fn row_under_pointer(list: HWND) -> Option<usize> {
    let mut p = POINT { x: 0, y: 0 };
    if GetCursorPos(&mut p) == 0 || WindowFromPoint(p) != list {
        return None;
    }
    ScreenToClient(list, &mut p);
    let r = SendMessageW(list, LB_ITEMFROMPOINT, 0, (((p.y as u16) as isize) << 16) | (p.x as u16) as isize);
    ((r >> 16) & 0xFFFF == 0).then_some((r & 0xFFFF) as usize)
}

/// What the box says about one row: the name, then publisher and path.
fn describe(name: &str, pids: &[u32]) -> Vec<String> {
    let mut found = None;
    for &pid in pids.iter().take(TRY_PIDS) {
        let a = about(pid);
        let readable = a.path.is_some();
        if readable || found.is_none() {
            found = Some(a);
        }
        if readable {
            break;
        }
    }
    let Some(a) = found else { return Vec::new() };
    let head = if pids.len() > 1 { trn_args("{1} ({0} process)", "{1} ({0} processes)", pids.len() as u64, &[&pids.len(), &name]) } else { name.to_string() };
    let mut lines = vec![head, trf("Publisher: {0}", &[&a.publisher]), a.path.map_or_else(|| tr(NO_PATH).to_string(), |p| trf("Path: {0}", &[&p]))];
    if let [pid] = pids {
        STARTERS.with(|s| lines.extend(s.borrow().get(pid).into_iter().flatten().cloned()));
    }
    lines
}

/// The pointer has rested on a list: show the box for the row under it.
pub fn show(list: HWND) {
    // SAFETY: our own windows.
    unsafe {
        let Some(row) = row_under_pointer(list) else { return hide() };
        let Some((name, pids)) = super::mainwin::proc_row(list, row) else { return hide() };
        let lines = describe(&name, &pids);
        if lines.is_empty() {
            return hide();
        }
        let mut tip = TIP.with(|t| t.get());
        if tip.is_null() {
            let c = w(CLASS);
            let inst = GetModuleHandleW(std::ptr::null()) as HINSTANCE;
            tip = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                c.as_ptr(), c.as_ptr(), WS_POPUP, 0, 0, 10, 10, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
            if tip.is_null() {
                return;
            }
            TIP.with(|t| t.set(tip));
        }
        AT.with(|a| a.set((list, row)));
        LINES.with(|l| *l.borrow_mut() = lines);
        place(tip);
        ShowWindow(tip, SW_SHOWNOACTIVATE);
        InvalidateRect(tip, std::ptr::null(), 0);
        SetTimer(tip, TIMER, 500, None);
    }
}

/// The pointer moved over a list: the box goes once it leaves its row.
pub fn moved(list: HWND) {
    if TIP.with(|t| t.get()).is_null() {
        return;
    }
    let (at, row) = AT.with(|a| a.get());
    // SAFETY: our own list.
    if at != list || unsafe { row_under_pointer(list) } != Some(row) {
        hide();
    }
}

/// Closes the box and frees everything it held.
pub fn hide() {
    let tip = TIP.with(|t| t.replace(std::ptr::null_mut()));
    if tip.is_null() {
        return;
    }
    // SAFETY: our own window; destroying it ends its timer.
    unsafe { DestroyWindow(tip) };
    LINES.with(|l| *l.borrow_mut() = Vec::new());
}

fn line_font(i: usize, d: i32) -> HFONT {
    if i == 0 {
        ui_font(d, 14, 600)
    } else {
        ui_font(d, 12, 400)
    }
}

/// Each line's height when wrapped to `width`; long paths break anywhere.
const WRAP: u32 = DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;

unsafe fn heights(hwnd: HWND, lines: &[String], width: i32, d: i32) -> Vec<i32> {
    let dc = GetDC(hwnd);
    let out = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let f = line_font(i, d);
            let of = SelectObject(dc, f);
            let mut r = RECT { left: 0, top: 0, right: width, bottom: 0 };
            super::style::put_text(dc, l, &mut r, DT_CALCRECT | WRAP);
            SelectObject(dc, of);
            DeleteObject(f);
            r.bottom
        })
        .collect();
    ReleaseDC(hwnd, dc);
    out
}

/// Sizes the box to its text, below and right of the pointer, on its screen.
unsafe fn place(hwnd: HWND) {
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    let wa = mi.rcWork;
    let d = text_dpi(hwnd);
    let s = |v: i32| v * d / 96;
    let wd = s(420);
    let lines = LINES.with(|l| l.borrow().clone());
    let ht: i32 = heights(hwnd, &lines, wd - s(24), d).iter().map(|h| h + s(4)).sum::<i32>() + s(16);
    let left = (p.x + s(12)).min(wa.right - wd).max(wa.left);
    let below = p.y + s(20);
    let top = if below + ht > wa.bottom { p.y - ht - s(12) } else { below }.max(wa.top);
    SetWindowPos(hwnd, HWND_TOPMOST, left, top, wd, ht, SWP_NOACTIVATE);
    round_corners(hwnd, s(8), false);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wp == TIMER => {
            // The list may have refilled under a still pointer, or a
            // signature check finished.
            let (list, _) = AT.with(|a| a.get());
            let now = row_under_pointer(list).and_then(|row| super::mainwin::proc_row(list, row).map(|r| (row, r)));
            match now {
                Some((row, (name, pids))) => {
                    AT.with(|a| a.set((list, row)));
                    let lines = describe(&name, &pids);
                    if LINES.with(|l| *l.borrow() != lines) {
                        LINES.with(|l| *l.borrow_mut() = lines);
                        place(hwnd);
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
                None => hide(),
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let d = text_dpi(hwnd);
            let c = Canvas::begin(hdc, rc, d);
            c.fill(rc, CARD);
            c.card(RECT { left: 0, top: 0, right: rc.right - 1, bottom: rc.bottom - 1 }, CARD, BORDER, 1);
            let lines = LINES.with(|l| l.borrow().clone());
            let width = rc.right - c.s(24);
            let mut y = c.s(8);
            for (i, (line, h)) in lines.iter().zip(heights(hwnd, &lines, width, d)).enumerate() {
                let (font, color) = match i {
                    0 => (c.strong, TEXT),
                    1 => (c.small, TEXT),
                    _ => (c.small, MUTED),
                };
                c.text(font, color, RECT { left: c.s(12), top: y, right: c.s(12) + width, bottom: y + h }, line, WRAP);
                y += h + c.s(4);
            }
            c.end(hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The hover cards' DPI: their text is a fifth larger than at 100%.
unsafe fn text_dpi(hwnd: HWND) -> i32 {
    GetDpiForWindow(hwnd).max(96) as i32 * 6 / 5
}
