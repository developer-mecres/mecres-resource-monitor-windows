//! The card that appears when the pointer rests on the widget, the strip,
//! the taskbar readout or the tray icon: the top 3 processes by CPU and the
//! top 5 by memory.
//!
//! Under each process: its publisher and path, checked lazily by `proctip`
//! off the UI thread.
//!
//! Processes are read only while the card is showing (once when it opens,
//! then once a second), so it costs nothing the rest of the time. CPU needs
//! two readings, so for the first second the CPU list says "Measuring...".
//! Process names stay on screen; they are never logged or sent.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::procs::{self, ProcSample};

use super::hoverinfo::Topic;
use super::style::*;
use super::util::{from_wide, w};

const CLASS: &str = "MecresResourceMonitorTip";
const TIMER: usize = 1;

thread_local! {
    static HWND_: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    static TIP_TEXT: RefCell<String> = const { RefCell::new(String::new()) };
    static PREV: RefCell<Option<(Instant, Vec<ProcSample>)>> = const { RefCell::new(None) };
    static TOPIC: Cell<Topic> = const { Cell::new(Topic::All) };
    static ANCHOR: Cell<(i32, i32, bool)> = const { Cell::new((0, 0, false)) };
    /// True when the card's corners come from a window region (Windows 10),
    /// false when Windows 11 rounds it.
    static REGION: Cell<bool> = const { Cell::new(true) };
}

/// Every process now. Some (System, csrss and other protected ones) can't
/// be opened without admin rights: they keep their name but have no
/// numbers, and are counted as hidden. The app never asks for admin rights.
pub fn sample() -> (Vec<ProcSample>, usize) {
    let mut out = Vec::new();
    let mut hidden = 0;
    // SAFETY: documented Toolhelp walk; every handle opened is closed.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap as isize == -1 {
            return (out, 0);
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let pid = e.th32ProcessID;
            if pid != 0 {
                // pid 0 is "System Idle Process": idle time, not a program.
                let name = from_wide(&e.szExeFile);
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                let (mut cpu, mut mem) = (None, None);
                if !h.is_null() {
                    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
                    let (mut c, mut x, mut k, mut u) = (z, z, z, z);
                    if GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) != 0 {
                        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
                        cpu = Some(t(k) + t(u));
                    }
                    let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                    if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
                        mem = Some(pmc.WorkingSetSize as u64);
                    }
                    CloseHandle(h);
                }
                if cpu.is_none() && mem.is_none() {
                    hidden += 1;
                }
                out.push(ProcSample { pid, name, cpu_secs: cpu, mem });
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    (out, hidden)
}

fn cores() -> usize {
    // SAFETY: plain out-struct.
    let mut si: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    unsafe { GetSystemInfo(&mut si) };
    (si.dwNumberOfProcessors as usize).max(1)
}

/// Reads processes and refreshes the text. The first call only has memory.
fn refresh() {
    let topic = TOPIC.with(|t| t.get());
    if !matches!(topic, Topic::All | Topic::Cpu) {
        if let Some(text) = super::hover_text(topic) {
            TIP_TEXT.with(|t| *t.borrow_mut() = text);
        }
        return;
    }
    let (now, hidden) = sample();
    let at = Instant::now();
    let mem = procs::top_memory(&now, 5);
    let cpu = PREV.with(|p| {
        p.borrow().as_ref().map(|(t, before)| procs::top_cpu(before, &now, at.duration_since(*t).as_secs_f64(), cores(), 3))
    });
    let text = procs::tooltip(cpu.as_deref(), &mem, hidden, |pid| {
        let a = super::proctip::about(pid);
        vec![a.publisher, a.path.unwrap_or_else(|| monitor_core::i18n::tr(super::proctip::NO_PATH).to_string())]
    });
    // The CPU card stops before the memory list.
    let memory = format!("\n{}\n", monitor_core::i18n::tr("Top memory"));
    let text = match text.find(&memory) {
        Some(i) if topic == Topic::Cpu => text[..i].trim_end().to_string(),
        _ => text,
    };
    TIP_TEXT.with(|t| *t.borrow_mut() = text);
    PREV.with(|p| *p.borrow_mut() = Some((at, now)));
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

/// Shows the card next to the pointer. `above` puts it above the pointer
/// (for the tray icon and the taskbar, at the bottom of the screen).
pub fn show(inst: HINSTANCE, at: POINT, above: bool, topic: Topic) {
    let mut hwnd = HWND_.with(|h| h.get());
    // SAFETY: our own window.
    unsafe {
        if hwnd.is_null() || IsWindow(hwnd) == 0 {
            let c = w(CLASS);
            hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                c.as_ptr(), c.as_ptr(), WS_POPUP, 0, 0, 10, 10, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
            if hwnd.is_null() {
                return;
            }
            HWND_.with(|h| h.set(hwnd));
            // Rounded like the main window (owner, 21 Dec).
            let d = text_dpi(hwnd);
            REGION.with(|r| r.set(round_corners(hwnd, 8 * d / 96, true)));
        }
        if IsWindowVisible(hwnd) != 0 && TOPIC.with(|t| t.get()) == topic {
            return;
        }
        TOPIC.with(|t| t.set(topic));
        TIP_TEXT.with(|t| t.borrow_mut().clear());
        PREV.with(|p| *p.borrow_mut() = None);
        ANCHOR.with(|a| a.set((at.x, at.y, above)));
        refresh();
        place(hwnd);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        InvalidateRect(hwnd, std::ptr::null(), 0);
        // Folder sizes don't change by the second.
        if topic == Topic::Storage {
            KillTimer(hwnd, TIMER);
        } else {
            SetTimer(hwnd, TIMER, 1000, None);
        }
    }
}

pub fn hide() {
    let hwnd = HWND_.with(|h| h.get());
    if hwnd.is_null() {
        return;
    }
    // SAFETY: our own window.
    unsafe {
        KillTimer(hwnd, TIMER);
        ShowWindow(hwnd, SW_HIDE);
    }
    // Drop the readings so nothing is kept between hovers.
    PREV.with(|p| *p.borrow_mut() = None);
}

/// Sizes the card to its text and keeps it on the pointer's screen.
unsafe fn place(hwnd: HWND) {
    let d = text_dpi(hwnd);
    let s = |v: i32| v * d / 96;
    let text = TIP_TEXT.with(|t| t.borrow().clone());
    let rows: i32 = text.lines().map(|l| row_height(l, s(17))).sum();
    let wd = s(360);
    let ht = rows + s(20);
    let (x, y, above) = ANCHOR.with(|a| a.get());
    let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    let wa = mi.rcWork;
    let mut left = x + s(12);
    let mut top = if above { y - ht - s(12) } else { y + s(20) };
    if left + wd > wa.right {
        left = x - wd - s(12);
    }
    left = left.clamp(wa.left, (wa.right - wd).max(wa.left));
    top = top.clamp(wa.top, (wa.bottom - ht).max(wa.top));
    SetWindowPos(hwnd, HWND_TOPMOST, left, top, wd, ht, SWP_NOACTIVATE);
    if REGION.with(|r| r.get()) {
        // Windows 10: a rounded region, made again for the new size.
        round_corners(hwnd, s(8), false);
    }
}

fn is_note(line: &str) -> bool {
    !procs::is_heading(line) && !line.starts_with("  ") && !line.starts_with('\t') && !line.is_empty()
}

fn row_height(line: &str, line_h: i32) -> i32 {
    if line.is_empty() {
        line_h / 2
    } else if is_note(line) {
        line_h * 2
    } else if line.starts_with('\t') {
        line_h * 5 / 6
    } else {
        line_h
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wp == TIMER => {
            refresh();
            place(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let d = text_dpi(hwnd);
            let c = Canvas::begin(hdc, rc, d);
            if REGION.with(|r| r.get()) {
                // Our own rounded border, inside the rounded region.
                c.fill(rc, CARD);
                c.card(RECT { left: 0, top: 0, right: rc.right - 1, bottom: rc.bottom - 1 }, CARD, BORDER, 1);
            } else {
                // Windows 11 draws the border of a rounded window itself.
                c.fill(rc, CARD);
            }
            let text = TIP_TEXT.with(|t| t.borrow().clone());
            let mut y = c.s(10);
            let line_h = c.s(17);
            for line in text.lines() {
                let heading = procs::is_heading(line);
                let note = is_note(line);
                let (font, color) = if heading { (c.strong, TEXT) } else if note { (c.small, MUTED) } else { (c.small, TEXT) };
                let r = RECT { left: c.s(12), top: y, right: rc.right - c.s(12), bottom: y + row_height(line, line_h) };
                if let Some(detail) = line.strip_prefix('\t') {
                    // Publisher or path; a long path is cut in the middle.
                    let r = RECT { left: r.left + c.s(12), ..r };
                    c.text(c.small, MUTED, r, detail, DT_SINGLELINE | DT_PATH_ELLIPSIS | DT_END_ELLIPSIS);
                } else if note {
                    c.text(font, color, r, line, DT_WORDBREAK);
                } else if let Some((name, value)) = line.trim_start().rsplit_once("  ") {
                    // The value right-aligned, the name cut short if needed.
                    let vw = c.measure(font, value);
                    c.text(font, MUTED, RECT { left: r.right - vw, ..r }, value, DT_RIGHT | DT_SINGLELINE);
                    c.text(font, color, RECT { left: r.left + c.s(4), right: r.right - vw - c.s(10), ..r }, name, 0);
                } else {
                    c.text(font, color, r, line.trim_start(), 0);
                }
                y += row_height(line, line_h);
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
