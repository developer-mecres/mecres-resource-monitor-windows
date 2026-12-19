//! The Activity window: every alert, newest first, with a filter and a
//! details pane. Clicking a balloon tip opens this window on that alert.

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::activity::Entry;

use super::util::{local_time_text, w};

const CLASS: &str = "MecresResourceMonitorActivity";
const ID_FILTER: isize = 101;
const ID_LIST: isize = 102;
const ID_DETAILS: isize = 103;
pub const FILTERS: [(&str, &str); 4] = [("all", "All"), ("storage", "Storage"), ("memory", "Memory"), ("cpu", "CPU")];
const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CBN_SELCHANGE: u32 = 1;
const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LBN_SELCHANGE: u32 = 1;

pub fn register_class(inst: HINSTANCE) {
    let name = w(CLASS);
    // SAFETY: valid class description.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as isize as HBRUSH,
            hIcon: LoadIconW(std::ptr::null_mut(), IDI_APPLICATION),
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
    }
}

pub struct Ui {
    pub hwnd: HWND,
    filter: HWND,
    list: HWND,
    details: HWND,
    font: HFONT,
}

pub fn create(inst: HINSTANCE) -> Option<Ui> {
    let class = w(CLASS);
    let title = w("Activity - Mecres Resource Monitor");
    // SAFETY: class registered; children created with our window as parent.
    unsafe {
        let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return None;
        }
        let d = GetDpiForWindow(hwnd).max(96) as i32;
        // Size for 96 DPI is 820x520, scaled, and never bigger than the work area.
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        let ww = (820 * d / 96).min(wa.right - wa.left);
        let wh = (520 * d / 96).min(wa.bottom - wa.top);
        SetWindowPos(hwnd, std::ptr::null_mut(), wa.left + (wa.right - wa.left - ww) / 2,
            wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh, SWP_NOZORDER);
        let mk = |cls: &str, style: u32, ex: u32, id: isize| {
            let c = w(cls);
            CreateWindowExW(ex, c.as_ptr(), std::ptr::null(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | style,
                0, 0, 10, 10, hwnd, id as _, inst, std::ptr::null())
        };
        let filter = mk("COMBOBOX", CBS_DROPDOWNLIST as u32 | WS_VSCROLL, 0, ID_FILTER);
        let list = mk("LISTBOX", LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32 | WS_VSCROLL, WS_EX_CLIENTEDGE, ID_LIST);
        let details = mk("EDIT", ES_MULTILINE as u32 | ES_READONLY as u32 | WS_VSCROLL | ES_AUTOVSCROLL as u32, WS_EX_CLIENTEDGE, ID_DETAILS);
        let font = make_font(d);
        for c in [filter, list, details] {
            SendMessageW(c, WM_SETFONT, font as WPARAM, 1);
        }
        for (_, label) in FILTERS {
            let l = w(label);
            SendMessageW(filter, CB_ADDSTRING, 0, l.as_ptr() as LPARAM);
        }
        SendMessageW(filter, CB_SETCURSEL, 0, 0);
        let ui = Ui { hwnd, filter, list, details, font };
        ui.layout();
        Some(ui)
    }
}

fn make_font(dpi: i32) -> HFONT {
    let face = w("Segoe UI");
    // SAFETY: plain font creation; the caller owns and deletes it.
    unsafe { CreateFontW(-(14 * dpi / 96), 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 5, 0, face.as_ptr()) }
}

impl Ui {
    /// Moved to a monitor with another scale: new font size, new layout.
    pub fn rescale(&mut self) {
        // SAFETY: our windows; the old font is deleted only after the
        // controls have been given the new one.
        unsafe {
            let d = GetDpiForWindow(self.hwnd).max(96) as i32;
            let font = make_font(d);
            for c in [self.filter, self.list, self.details] {
                SendMessageW(c, WM_SETFONT, font as WPARAM, 1);
            }
            DeleteObject(self.font);
            self.font = font;
        }
        self.layout();
    }

    pub fn layout(&self) {
        // SAFETY: our windows.
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut rc);
            let d = GetDpiForWindow(self.hwnd).max(96) as i32;
            let s = |v: i32| v * d / 96;
            let pad = s(10);
            let lw = ((rc.right - pad * 3) * 45 / 100).max(s(120));
            MoveWindow(self.filter, pad, pad, s(160), s(200), 1);
            let top = pad + s(32);
            MoveWindow(self.list, pad, top, lw, (rc.bottom - top - pad).max(s(40)), 1);
            MoveWindow(self.details, pad * 2 + lw, top, (rc.right - lw - pad * 3).max(s(80)), (rc.bottom - top - pad).max(s(40)), 1);
        }
    }

    pub fn filter_key(&self) -> &'static str {
        // SAFETY: our combo box.
        let i = unsafe { SendMessageW(self.filter, CB_GETCURSEL, 0, 0) };
        FILTERS.get(i.max(0) as usize).map(|f| f.0).unwrap_or("all")
    }

    pub fn set_filter(&self, key: &str) {
        let i = FILTERS.iter().position(|f| f.0 == key).unwrap_or(0);
        // SAFETY: our combo box.
        unsafe { SendMessageW(self.filter, CB_SETCURSEL, i, 0) };
    }

    pub fn selected_index(&self) -> Option<usize> {
        // SAFETY: our list box. LB_ERR is -1.
        let i = unsafe { SendMessageW(self.list, LB_GETCURSEL, 0, 0) };
        (i >= 0).then_some(i as usize)
    }

    /// Fills the list. Returns nothing; the caller keeps the id order.
    pub fn fill(&self, entries: &[&Entry], select: Option<usize>) {
        // SAFETY: our list box; strings live through each call.
        unsafe {
            SendMessageW(self.list, WM_SETREDRAW, 0, 0);
            SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
            for e in entries {
                let t = w(&format!("{}   {}", local_time_text(e.at), e.title));
                SendMessageW(self.list, LB_ADDSTRING, 0, t.as_ptr() as LPARAM);
            }
            if let Some(i) = select {
                SendMessageW(self.list, LB_SETCURSEL, i, 0);
            }
            SendMessageW(self.list, WM_SETREDRAW, 1, 0);
            InvalidateRect(self.list, std::ptr::null(), 1);
        }
    }

    pub fn show_details(&self, e: Option<&Entry>, empty: bool) {
        let text = match e {
            Some(e) => {
                let mut s = format!("{}\r\n{}\r\n\r\n", e.title, local_time_text(e.at));
                for (k, v) in &e.details {
                    s.push_str(&format!("{k}: {v}\r\n"));
                }
                s
            }
            None if empty => "No alerts yet. Alerts you get show up here.".to_string(),
            None => "Pick an alert to see its details.".to_string(),
        };
        let t = w(&text);
        // SAFETY: our edit control.
        unsafe { SetWindowTextW(self.details, t.as_ptr()) };
    }

    pub fn destroy_font(&self) {
        // SAFETY: font we created; controls are gone with the window.
        unsafe { DeleteObject(self.font) };
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            super::activity_event(super::ActEvent::Resize);
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as isize;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if id == ID_FILTER && code == CBN_SELCHANGE {
                super::activity_event(super::ActEvent::Filter);
            } else if id == ID_LIST && code == LBN_SELCHANGE {
                super::activity_event(super::ActEvent::Select);
            }
            0
        }
        WM_DPICHANGED => {
            // Take the size Windows suggests for the new scale.
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            super::activity_event(super::ActEvent::Dpi);
            0
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp as *mut MINMAXINFO);
            mm.ptMinTrackSize.x = 480;
            mm.ptMinTrackSize.y = 300;
            0
        }
        WM_DESTROY => {
            super::activity_event(super::ActEvent::Closed);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
