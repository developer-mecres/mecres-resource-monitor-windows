//! The main window, as in the mockup: a list of screens on the left
//! (Overview, Activity, Memory, CPU, Network, Disks, Display, Settings,
//! Help and support, About) and the chosen screen on the right.
//!
//! Screens with numbers and graphs are drawn on one "canvas" child window.
//! Screens with settings use ordinary Windows controls, built from a table.
//! Like the rest of the app, it runs only on the UI thread.

use std::cell::RefCell;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::activity::Entry;
use monitor_core::settings::{DisplayMode, Edge, Metric, Settings, TrayShows, REFRESH_CHOICES, SPIKE_WINDOWS};
use monitor_core::{format, picks, Snapshot};

use super::util::{local_time_text, w};

const CLASS: &str = "MecresResourceMonitorMain2";
const CANVAS_CLASS: &str = "MecresResourceMonitorCanvas";

pub const PAGES: [&str; 10] = [
    "Overview", "Activity", "Memory", "CPU", "Network", "Disks", "Display", "Settings", "Help and support", "About",
];
pub const P_OVERVIEW: usize = 0;
pub const P_ACTIVITY: usize = 1;
pub const P_MEMORY: usize = 2;
pub const P_CPU: usize = 3;
pub const P_NETWORK: usize = 4;
pub const P_DISKS: usize = 5;
pub const P_DISPLAY: usize = 6;
pub const P_SETTINGS: usize = 7;
pub const P_HELP: usize = 8;
pub const P_ABOUT: usize = 9;

/// Pages drawn on the canvas.
fn painted(p: usize) -> bool {
    matches!(p, P_OVERVIEW | P_MEMORY | P_CPU | P_NETWORK | P_DISKS)
}

pub const ID_NAV: i32 = 200;
pub const ID_FILTER: i32 = 201;
pub const ID_LIST: i32 = 202;
pub const ID_DETAILS: i32 = 203;
// Display
pub const ID_MODE_WIDGET: i32 = 300;
pub const ID_MODE_TASKBAR: i32 = 301;
pub const ID_MODE_STRIP: i32 = 302;
pub const ID_ONTOP: i32 = 310;
pub const ID_CLICK: i32 = 311;
pub const ID_OPACITY: i32 = 312;
pub const ID_TB_CPU: i32 = 320; // +0..3 in METRICS order
pub const ID_EDGE: i32 = 330;
pub const ID_WIDTH: i32 = 331;
pub const ID_MONITOR: i32 = 332;
// Settings
pub const ID_REFRESH: i32 = 400;
pub const ID_STARTUP: i32 = 401;
pub const ID_TRAY: i32 = 402;
pub const ID_NOTIFY: i32 = 403;
pub const ID_MEM_ON: i32 = 410;
pub const ID_MEM_LIMIT: i32 = 411;
pub const ID_CPU_ON: i32 = 412;
pub const ID_CPU_LIMIT: i32 = 413;
pub const ID_DISK_ON: i32 = 414;
pub const ID_DISK_LIMIT: i32 = 415;
pub const ID_SPIKE_ON: i32 = 416;
pub const ID_SPIKE_GB: i32 = 417;
pub const ID_SPIKE_WIN: i32 = 418;
pub const ID_MEMSPIKE: i32 = 419;
pub const ID_CPUSPIKE: i32 = 420;
pub const ID_SHARE: i32 = 430;
pub const ID_EDIT_FILE: i32 = 440;
// About
pub const ID_AUTO_UPDATE: i32 = 450;
pub const ID_BETA: i32 = 451;
pub const ID_CHECK_UPDATES: i32 = 452;
pub const ID_SOURCE: i32 = 453;
const ID_ABOUT_VERSION: i32 = 454;
const ID_ABOUT_SCAN: i32 = 455;
// Help
pub const ID_SUPPORT: i32 = 460;
pub const ID_FEEDBACK: i32 = 461;
pub const ID_LIKE: i32 = 462;
pub const ID_DISLIKE: i32 = 463;
const ID_RATE_TEXT: i32 = 464;
pub const ID_SHARE_DETAILS: i32 = 467;

pub const METRICS: [Metric; 4] = [Metric::Cpu, Metric::Ram, Metric::Net, Metric::Disk];
pub const OPACITIES: [u32; 4] = [100, 85, 70, 50];
pub const WIDTHS: [u32; 4] = [180, 240, 300, 360];
pub const TRAY_SHOWS: [TrayShows; 4] = [TrayShows::Cpu, TrayShows::Ram, TrayShows::Net, TrayShows::IconOnly];
pub const FILTERS: [(&str, &str); 4] = [("all", "All"), ("storage", "Storage"), ("memory", "Memory"), ("cpu", "CPU")];

const SS_LEFT: u32 = 0x0000;
const SS_NOPREFIX: u32 = 0x0080;
const EM_LIMITTEXT: u32 = 0x00C5;
const CB_ADDSTRING: u32 = 0x0143;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CB_GETCOUNT: u32 = 0x0146;
pub const CBN_SELCHANGE: u32 = 1;
const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
pub const LBN_SELCHANGE: u32 = 1;
pub const BN_CLICKED: u32 = 0;
pub const EN_KILLFOCUS: u32 = 0x0200;
const BM_SETCHECK: u32 = 0x00F1;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Head,
    Label,
    Check,
    Radio,
    Combo,
    Edit,
    Button,
}

/// One control: page, kind, id, text, then x, y, w, h at 96 DPI, measured
/// from the top-left of the content area.
struct Spec(usize, Kind, i32, &'static str, i32, i32, i32, i32);

const NEVER_SENT: &str = "Never sent: file, folder or app names, anything you type, or any personal or financial information.";

fn specs() -> Vec<Spec> {
    use Kind::*;
    vec![
        // Display
        Spec(P_DISPLAY, Head, 0, "How do you want to see your numbers?", 0, 0, 520, 26),
        // The three radio buttons come one after another so they form one group.
        Spec(P_DISPLAY, Radio, ID_MODE_WIDGET, "Desktop widget", 0, 34, 200, 24),
        Spec(P_DISPLAY, Radio, ID_MODE_TASKBAR, "Taskbar readout", 0, 62, 200, 24),
        Spec(P_DISPLAY, Radio, ID_MODE_STRIP, "Screen-edge strip", 0, 90, 200, 24),
        Spec(P_DISPLAY, Label, 0, "A small panel you can drag anywhere.", 210, 38, 420, 20),
        Spec(P_DISPLAY, Label, 0, "One or two numbers on the taskbar, next to the clock.", 210, 66, 420, 20),
        Spec(P_DISPLAY, Label, 0, "Reserves a screen edge, so maximized windows don't cover it.", 210, 94, 420, 20),
        Spec(P_DISPLAY, Head, 0, "Desktop widget", 0, 134, 300, 24),
        Spec(P_DISPLAY, Check, ID_ONTOP, "Always on top", 0, 162, 220, 24),
        Spec(P_DISPLAY, Check, ID_CLICK, "Click-through (Ctrl+Shift+M turns it off)", 0, 188, 320, 24),
        Spec(P_DISPLAY, Label, 0, "Opacity", 0, 220, 90, 20),
        Spec(P_DISPLAY, Combo, ID_OPACITY, "100%|85%|70%|50%", 100, 216, 110, 200),
        Spec(P_DISPLAY, Head, 0, "Taskbar readout shows (pick up to two)", 0, 258, 420, 24),
        Spec(P_DISPLAY, Check, ID_TB_CPU, "CPU", 0, 286, 110, 24),
        Spec(P_DISPLAY, Check, ID_TB_CPU + 1, "Memory", 120, 286, 110, 24),
        Spec(P_DISPLAY, Check, ID_TB_CPU + 2, "Network", 240, 286, 110, 24),
        Spec(P_DISPLAY, Check, ID_TB_CPU + 3, "Disk", 360, 286, 110, 24),
        Spec(P_DISPLAY, Head, 0, "Screen-edge strip", 0, 328, 300, 24),
        Spec(P_DISPLAY, Label, 0, "Edge", 0, 362, 90, 20),
        Spec(P_DISPLAY, Combo, ID_EDGE, "Left|Right", 100, 358, 110, 200),
        Spec(P_DISPLAY, Label, 0, "Width", 230, 362, 60, 20),
        Spec(P_DISPLAY, Combo, ID_WIDTH, "180 px|240 px|300 px|360 px", 290, 358, 110, 200),
        Spec(P_DISPLAY, Label, 0, "Display", 0, 396, 90, 20),
        Spec(P_DISPLAY, Combo, ID_MONITOR, "Main display", 100, 392, 200, 200),
        // Settings: two columns
        Spec(P_SETTINGS, Head, 0, "General", 0, 0, 300, 24),
        Spec(P_SETTINGS, Label, 0, "Refresh every", 0, 34, 120, 20),
        Spec(P_SETTINGS, Combo, ID_REFRESH, "1 second|3 seconds|5 seconds|10 seconds", 130, 30, 130, 200),
        Spec(P_SETTINGS, Check, ID_STARTUP, "Start with Windows", 0, 62, 260, 24),
        Spec(P_SETTINGS, Label, 0, "Tray icon shows", 0, 98, 120, 20),
        Spec(P_SETTINGS, Combo, ID_TRAY, "CPU|Memory|Network|Icon only", 130, 94, 130, 200),
        Spec(P_SETTINGS, Check, ID_NOTIFY, "Show alert notifications", 0, 126, 260, 24),
        Spec(P_SETTINGS, Head, 0, "Privacy", 0, 168, 300, 24),
        Spec(P_SETTINGS, Check, ID_SHARE, "Share usage and diagnostic data", 0, 196, 300, 24),
        Spec(P_SETTINGS, Label, 0, NEVER_SENT, 18, 222, 300, 52),
        Spec(P_SETTINGS, Button, ID_EDIT_FILE, "Open the settings file", 0, 290, 200, 30),
        Spec(P_SETTINGS, Head, 0, "Alerts", 340, 0, 300, 24),
        Spec(P_SETTINGS, Check, ID_MEM_ON, "Memory above", 340, 30, 140, 24),
        Spec(P_SETTINGS, Edit, ID_MEM_LIMIT, "", 490, 30, 50, 24),
        Spec(P_SETTINGS, Label, 0, "%", 546, 34, 30, 20),
        Spec(P_SETTINGS, Check, ID_CPU_ON, "CPU above", 340, 60, 140, 24),
        Spec(P_SETTINGS, Edit, ID_CPU_LIMIT, "", 490, 60, 50, 24),
        Spec(P_SETTINGS, Label, 0, "% for 1 minute", 546, 64, 120, 20),
        Spec(P_SETTINGS, Check, ID_DISK_ON, "Storage above", 340, 90, 140, 24),
        Spec(P_SETTINGS, Edit, ID_DISK_LIMIT, "", 490, 90, 50, 24),
        Spec(P_SETTINGS, Label, 0, "% full", 546, 94, 120, 20),
        Spec(P_SETTINGS, Check, ID_SPIKE_ON, "Storage spike: a folder grows by", 340, 128, 240, 24),
        Spec(P_SETTINGS, Edit, ID_SPIKE_GB, "", 360, 156, 50, 24),
        Spec(P_SETTINGS, Label, 0, "GB within", 416, 160, 70, 20),
        Spec(P_SETTINGS, Combo, ID_SPIKE_WIN, "30 seconds|1 minute|5 minutes", 490, 156, 120, 200),
        Spec(P_SETTINGS, Check, ID_MEMSPIKE, "Memory spike (free RAM falls 3 GB in a minute)", 340, 192, 330, 24),
        Spec(P_SETTINGS, Check, ID_CPUSPIKE, "CPU spike (jumps 50 points and stays up)", 340, 220, 330, 24),
        Spec(P_SETTINGS, Label, 0, "There are no network alerts.", 340, 254, 300, 20),
        // Help and support
        Spec(P_HELP, Head, 0, "Help and support", 0, 0, 400, 26),
        Spec(P_HELP, Button, ID_SUPPORT, "Contact support", 0, 36, 180, 32),
        Spec(P_HELP, Label, 0, "Open a support ticket. We reply by email.", 196, 43, 400, 20),
        Spec(P_HELP, Button, ID_FEEDBACK, "Submit feedback", 0, 78, 180, 32),
        Spec(P_HELP, Label, 0, "Ideas, bugs, anything you'd change.", 196, 85, 400, 20),
        Spec(P_HELP, Head, 0, "Liking Mecres Resource Monitor so far?", 0, 136, 460, 24),
        Spec(P_HELP, Button, ID_LIKE, "\u{1F44D} Yes", 0, 168, 110, 32),
        Spec(P_HELP, Button, ID_DISLIKE, "\u{1F44E} Not really", 120, 168, 130, 32),
        Spec(P_HELP, Label, ID_RATE_TEXT, "", 0, 214, 520, 60),
        Spec(P_HELP, Button, ID_SHARE_DETAILS, "Share details", 0, 280, 160, 30),
        // About
        Spec(P_ABOUT, Head, 0, "Mecres Resource Monitor", 0, 0, 400, 26),
        Spec(P_ABOUT, Label, ID_ABOUT_VERSION, "", 0, 32, 520, 20),
        Spec(P_ABOUT, Head, 0, "Updates", 0, 70, 300, 24),
        Spec(P_ABOUT, Check, ID_AUTO_UPDATE, "Install updates automatically", 0, 98, 300, 24),
        Spec(P_ABOUT, Check, ID_BETA, "Get beta versions", 0, 124, 300, 24),
        Spec(P_ABOUT, Button, ID_CHECK_UPDATES, "Check for updates", 0, 156, 180, 30),
        Spec(P_ABOUT, Head, 0, "\u{1F512} Security", 0, 204, 300, 24),
        Spec(P_ABOUT, Label, ID_ABOUT_SCAN, "", 0, 232, 520, 40),
        Spec(P_ABOUT, Head, 0, "Open source", 0, 284, 300, 24),
        Spec(P_ABOUT, Label, 0, "The full code is public under the GNU AGPL 3.0, so anyone can check what the app does.", 0, 312, 520, 40),
        Spec(P_ABOUT, Button, ID_SOURCE, "View source code", 0, 356, 180, 30),
        Spec(P_ABOUT, Label, 0, "\u{a9} 2026 Mecres LLC", 0, 402, 300, 20),
    ]
}

struct Ctl {
    page: usize,
    hwnd: HWND,
    id: i32,
    kind: Kind,
    rect: (i32, i32, i32, i32),
}

/// What the canvas draws. Kept apart from the app state so painting never
/// waits on it.
#[derive(Default, Clone)]
pub struct View {
    pub snap: Option<Snapshot>,
    /// (cpu %, memory %, down B/s, up B/s), oldest first.
    pub hist: Vec<(f64, f64, f64, f64)>,
    pub mem_limit: u32,
    pub cpu_limit: u32,
    pub disk_limit: u32,
    pub mode_text: String,
    pub spike_text: String,
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
    static PAGE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The open main window, for keyboard handling (Tab between controls)
    /// in the message loop. Null when closed.
    pub static OPEN: std::cell::Cell<HWND> = const { std::cell::Cell::new(std::ptr::null_mut()) };
}

pub fn set_view(v: View) {
    VIEW.with(|x| {
        if let Ok(mut g) = x.try_borrow_mut() {
            *g = v;
        }
    });
}

pub fn register_class(inst: HINSTANCE) {
    // SAFETY: valid class descriptions; names outlive the calls.
    unsafe {
        let name = w(CLASS);
        let icons = super::util::class_icons();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as isize as HBRUSH,
            hIcon: icons.0,
            hIconSm: icons.1,
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let cname = w(CANVAS_CLASS);
        let cc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(canvas_proc),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: cname.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&cc);
    }
}

pub struct Ui {
    pub hwnd: HWND,
    nav: HWND,
    canvas: HWND,
    filter: HWND,
    list: HWND,
    details: HWND,
    ctls: Vec<Ctl>,
    font: HFONT,
    bold: HFONT,
    pub page: usize,
    monitors_shown: usize,
}

fn fonts(dpi: i32) -> (HFONT, HFONT) {
    let face = w("Segoe UI");
    // SAFETY: plain font creation; the caller owns and deletes them.
    unsafe {
        (
            CreateFontW(-(14 * dpi / 96), 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 5, 0, face.as_ptr()),
            CreateFontW(-(16 * dpi / 96), 0, 0, 0, 600, 0, 0, 0, 0, 0, 0, 5, 0, face.as_ptr()),
        )
    }
}

pub fn create(inst: HINSTANCE, version_text: &str, scan_text: &str) -> Option<Ui> {
    let class = w(CLASS);
    let title = w("Mecres Resource Monitor");
    // SAFETY: classes registered; every child gets our window as parent.
    unsafe {
        // CONTROLPARENT lets Tab move between the controls on each page.
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return None;
        }
        let d = GetDpiForWindow(hwnd).max(96) as i32;
        // 1000x680 at 100%, scaled, and never bigger than the work area
        // of the monitor it opens on.
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        let ww = (1000 * d / 96).min(wa.right - wa.left);
        let wh = (680 * d / 96).min(wa.bottom - wa.top);
        SetWindowPos(hwnd, std::ptr::null_mut(), wa.left + (wa.right - wa.left - ww) / 2,
            wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh, SWP_NOZORDER);

        let mk = |cls: &str, text: &str, style: u32, ex: u32, id: i32| {
            let c = w(cls);
            let t = w(text);
            CreateWindowExW(ex, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_CLIPSIBLINGS | style,
                0, 0, 10, 10, hwnd, id as isize as _, inst, std::ptr::null())
        };
        let nav = mk("LISTBOX", "", WS_VISIBLE | WS_TABSTOP | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32, 0, ID_NAV);
        let canvas = mk(CANVAS_CLASS, "", 0, 0, 0);
        let filter = mk("COMBOBOX", "", WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL, 0, ID_FILTER);
        let list = mk("LISTBOX", "", WS_TABSTOP | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32 | WS_VSCROLL, WS_EX_CLIENTEDGE, ID_LIST);
        let details = mk("EDIT", "", WS_TABSTOP | ES_MULTILINE as u32 | ES_READONLY as u32 | WS_VSCROLL, WS_EX_CLIENTEDGE, ID_DETAILS);
        let (font, bold) = fonts(d);
        for (_, label) in FILTERS {
            let l = w(label);
            SendMessageW(filter, CB_ADDSTRING, 0, l.as_ptr() as LPARAM);
        }
        SendMessageW(filter, CB_SETCURSEL, 0, 0);
        for p in PAGES {
            let l = w(p);
            SendMessageW(nav, LB_ADDSTRING, 0, l.as_ptr() as LPARAM);
        }
        let mut ctls = Vec::new();
        let mut first_radio = true;
        for Spec(page, kind, id, text, x, y, cw, ch) in specs() {
            let (cls, style, ex) = match kind {
                Kind::Head | Kind::Label => ("STATIC", SS_LEFT | SS_NOPREFIX | WS_GROUP, 0),
                // Every control but the radio buttons starts a new group, so
                // the three display choices form one group of their own.
                Kind::Check => ("BUTTON", BS_AUTOCHECKBOX as u32 | WS_TABSTOP | WS_GROUP, 0),
                Kind::Radio => {
                    let g = if first_radio { WS_GROUP } else { 0 };
                    first_radio = false;
                    ("BUTTON", BS_AUTORADIOBUTTON as u32 | WS_TABSTOP | g, 0)
                }
                Kind::Combo => ("COMBOBOX", CBS_DROPDOWNLIST as u32 | WS_VSCROLL | WS_TABSTOP | WS_GROUP, 0),
                Kind::Edit => ("EDIT", ES_NUMBER as u32 | WS_TABSTOP | ES_CENTER as u32 | WS_GROUP, WS_EX_CLIENTEDGE),
                Kind::Button => ("BUTTON", BS_PUSHBUTTON as u32 | WS_TABSTOP | WS_GROUP, 0),
            };
            let shown = if kind == Kind::Combo { "" } else { text };
            let h = mk(cls, shown, style, ex, id);
            if kind == Kind::Combo {
                for item in text.split('|') {
                    let t = w(item);
                    SendMessageW(h, CB_ADDSTRING, 0, t.as_ptr() as LPARAM);
                }
            }
            if kind == Kind::Edit {
                SendMessageW(h, EM_LIMITTEXT, 3, 0); // Every number here is under 1000.
            }
            ctls.push(Ctl { page, hwnd: h, id, kind, rect: (x, y, cw, ch) });
        }
        let mut ui = Ui { hwnd, nav, canvas, filter, list, details, ctls, font, bold, page: P_OVERVIEW, monitors_shown: 1 };
        ui.apply_fonts();
        ui.set_text(ID_ABOUT_VERSION, version_text);
        ui.set_text(ID_ABOUT_SCAN, scan_text);
        ui.show_share_details(false);
        ui.set_page(P_OVERVIEW);
        OPEN.with(|o| o.set(hwnd));
        Some(ui)
    }
}

impl Ui {
    fn apply_fonts(&self) {
        // SAFETY: our controls and fonts.
        unsafe {
            for h in [self.nav, self.filter, self.list, self.details] {
                SendMessageW(h, WM_SETFONT, self.font as WPARAM, 1);
            }
            for c in &self.ctls {
                let f = if c.kind == Kind::Head { self.bold } else { self.font };
                SendMessageW(c.hwnd, WM_SETFONT, f as WPARAM, 1);
            }
        }
    }

    pub fn rescale(&mut self) {
        // SAFETY: our window. Old fonts are deleted only after the controls
        // have the new ones.
        let d = unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32;
        let (f, b) = fonts(d);
        let (of, ob) = (self.font, self.bold);
        self.font = f;
        self.bold = b;
        self.apply_fonts();
        unsafe {
            DeleteObject(of);
            DeleteObject(ob);
        }
        self.layout();
    }

    pub fn destroy_fonts(&self) {
        // SAFETY: fonts we created; the window is already gone.
        unsafe {
            DeleteObject(self.font);
            DeleteObject(self.bold);
        }
    }

    fn ctl(&self, id: i32) -> Option<HWND> {
        self.ctls.iter().find(|c| c.id == id).map(|c| c.hwnd)
    }

    fn set_text(&self, id: i32, text: &str) {
        if let Some(h) = self.ctl(id) {
            let t = w(text);
            // SAFETY: our control.
            unsafe { SetWindowTextW(h, t.as_ptr()) };
        }
    }

    pub fn set_page(&mut self, page: usize) {
        let page = page.min(PAGES.len() - 1);
        self.page = page;
        PAGE.with(|p| p.set(page));
        // SAFETY: our controls.
        unsafe {
            SendMessageW(self.nav, LB_SETCURSEL, page, 0);
            let show = |h: HWND, on: bool| {
                ShowWindow(h, if on { SW_SHOW } else { SW_HIDE });
            };
            show(self.canvas, painted(page));
            for h in [self.filter, self.list, self.details] {
                show(h, page == P_ACTIVITY);
            }
            for c in &self.ctls {
                let hidden_share = c.id == ID_SHARE_DETAILS && !self.share_details_visible();
                show(c.hwnd, c.page == page && !hidden_share);
            }
        }
        self.layout();
        self.invalidate();
    }

    fn share_details_visible(&self) -> bool {
        // Stored in the control's user data: 1 when shown.
        self.ctl(ID_SHARE_DETAILS).is_some_and(|h| unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } == 1)
    }

    fn show_share_details(&self, on: bool) {
        if let Some(h) = self.ctl(ID_SHARE_DETAILS) {
            // SAFETY: our control.
            unsafe {
                SetWindowLongPtrW(h, GWLP_USERDATA, on as isize);
                ShowWindow(h, if on && self.page == P_HELP { SW_SHOW } else { SW_HIDE });
            }
        }
    }

    pub fn rated(&self, liked: bool) {
        let text = if liked {
            "Thank you for the feedback, and for your continued trust and support! If you're feeling generous, \
             a review on TrustRadius or Capterra helps other people find us."
        } else {
            "We're sorry it isn't working well for you. Do you want to share more details? It helps us fix it."
        };
        self.set_text(ID_RATE_TEXT, text);
        self.show_share_details(!liked);
    }

    pub fn invalidate(&self) {
        if painted(self.page) {
            // SAFETY: our window.
            unsafe { InvalidateRect(self.canvas, std::ptr::null(), 0) };
        }
    }

    pub fn layout(&self) {
        // SAFETY: our windows.
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut rc);
            let d = GetDpiForWindow(self.hwnd).max(96) as i32;
            let s = |v: i32| v * d / 96;
            let pad = s(16);
            let nav_w = s(180);
            MoveWindow(self.nav, 0, 0, nav_w, rc.bottom, 1);
            let x0 = nav_w + pad;
            let y0 = pad;
            let cw = (rc.right - x0 - pad).max(s(200));
            let ch = (rc.bottom - y0 - pad).max(s(100));
            MoveWindow(self.canvas, nav_w, 0, rc.right - nav_w, rc.bottom, 1);
            // Activity: filter on top, list on the left, details on the right.
            let lw = (cw * 45 / 100).max(s(160));
            MoveWindow(self.filter, x0, y0, s(160), s(200), 1);
            let top = y0 + s(34);
            MoveWindow(self.list, x0, top, lw, (ch - s(34)).max(s(40)), 1);
            MoveWindow(self.details, x0 + lw + s(10), top, (cw - lw - s(10)).max(s(80)), (ch - s(34)).max(s(40)), 1);
            for c in &self.ctls {
                let (x, y, w_, h) = c.rect;
                MoveWindow(c.hwnd, x0 + s(x), y0 + s(y), s(w_), s(h), 1);
            }
        }
    }

    /// Puts every control in step with the settings. Number boxes the user
    /// is typing in are left alone.
    pub fn sync(&mut self, c: &Settings, monitor_count: usize) {
        // SAFETY: our controls.
        unsafe {
            let focus = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus();
            let check = |s: &Self, id: i32, on: bool| {
                if let Some(h) = s.ctl(id) {
                    SendMessageW(h, BM_SETCHECK, on as usize, 0);
                }
            };
            let combo = |s: &Self, id: i32, i: usize| {
                if let Some(h) = s.ctl(id) {
                    SendMessageW(h, CB_SETCURSEL, i, 0);
                }
            };
            let num = |s: &Self, id: i32, v: u32| {
                if let Some(h) = s.ctl(id) {
                    if h != focus {
                        let t = w(&v.to_string());
                        SetWindowTextW(h, t.as_ptr());
                    }
                }
            };
            let enable = |s: &Self, id: i32, on: bool| {
                if let Some(h) = s.ctl(id) {
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(h, on as i32);
                }
            };
            check(self, ID_MODE_WIDGET, c.display_mode == DisplayMode::Widget);
            check(self, ID_MODE_TASKBAR, c.display_mode == DisplayMode::Taskbar);
            check(self, ID_MODE_STRIP, c.display_mode == DisplayMode::Sidebar);
            check(self, ID_ONTOP, c.widget_on_top);
            check(self, ID_CLICK, c.widget_click_through);
            combo(self, ID_OPACITY, OPACITIES.iter().position(|o| *o == c.widget_opacity).unwrap_or(1));
            for (i, m) in METRICS.iter().enumerate() {
                check(self, ID_TB_CPU + i as i32, c.taskbar_metrics.contains(m));
                enable(self, ID_TB_CPU + i as i32, !picks::is_disabled(&c.taskbar_metrics, *m));
            }
            combo(self, ID_EDGE, if c.sidebar_edge == Edge::Left { 0 } else { 1 });
            let wi = WIDTHS.iter().enumerate().min_by_key(|(_, x)| x.abs_diff(c.sidebar_width)).map(|(i, _)| i).unwrap_or(1);
            combo(self, ID_WIDTH, wi);
            if let Some(h) = self.ctl(ID_MONITOR) {
                let n = monitor_count.max(1);
                if n != self.monitors_shown || SendMessageW(h, CB_GETCOUNT, 0, 0) as usize != n {
                    SendMessageW(h, CB_RESETCONTENT, 0, 0);
                    for i in 0..n {
                        let t = w(&if i == 0 { "Main display".to_string() } else { format!("Display {}", i + 1) });
                        SendMessageW(h, CB_ADDSTRING, 0, t.as_ptr() as LPARAM);
                    }
                    self.monitors_shown = n;
                }
                // A saved display that's gone shows as the main one, which is where the strip goes.
                let mi = if (c.sidebar_monitor as usize) < n { c.sidebar_monitor as usize } else { 0 };
                SendMessageW(h, CB_SETCURSEL, mi, 0);
            }
            combo(self, ID_REFRESH, REFRESH_CHOICES.iter().position(|r| *r == c.refresh_secs).unwrap_or(1));
            check(self, ID_STARTUP, c.start_with_os);
            combo(self, ID_TRAY, TRAY_SHOWS.iter().position(|t| *t == c.tray_shows).unwrap_or(0));
            check(self, ID_NOTIFY, c.notifications);
            check(self, ID_MEM_ON, c.mem_alert);
            num(self, ID_MEM_LIMIT, c.mem_limit);
            check(self, ID_CPU_ON, c.cpu_alert);
            num(self, ID_CPU_LIMIT, c.cpu_limit);
            check(self, ID_DISK_ON, c.disk_alert);
            num(self, ID_DISK_LIMIT, c.disk_limit);
            check(self, ID_SPIKE_ON, c.storage_spike);
            num(self, ID_SPIKE_GB, c.spike_gb);
            combo(self, ID_SPIKE_WIN, SPIKE_WINDOWS.iter().position(|x| *x == c.spike_window_secs).unwrap_or(0));
            check(self, ID_MEMSPIKE, c.mem_spike);
            check(self, ID_CPUSPIKE, c.cpu_spike);
            check(self, ID_SHARE, c.share_data);
            check(self, ID_AUTO_UPDATE, c.auto_update);
            check(self, ID_BETA, c.beta);
            for id in [ID_MEM_LIMIT, ID_CPU_LIMIT, ID_DISK_LIMIT] {
                let on = match id {
                    ID_MEM_LIMIT => c.mem_alert,
                    ID_CPU_LIMIT => c.cpu_alert,
                    _ => c.disk_alert,
                };
                enable(self, id, on);
            }
            enable(self, ID_SPIKE_GB, c.storage_spike);
            enable(self, ID_SPIKE_WIN, c.storage_spike);
        }
    }

    pub fn combo_index(&self, id: i32) -> Option<usize> {
        let h = self.ctl(id)?;
        // SAFETY: our control. CB_ERR is -1.
        let i = unsafe { SendMessageW(h, CB_GETCURSEL, 0, 0) };
        (i >= 0).then_some(i as usize)
    }

    pub fn number(&self, id: i32) -> Option<u32> {
        let h = self.ctl(id)?;
        let mut buf = [0u16; 8];
        // SAFETY: buffer length passed matches.
        let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().parse().ok()
    }

    pub fn nav_index(&self) -> Option<usize> {
        // SAFETY: our list box.
        let i = unsafe { SendMessageW(self.nav, LB_GETCURSEL, 0, 0) };
        (i >= 0).then_some(i as usize)
    }

    // Activity page (same behaviour as the old Activity window).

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
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            super::ui_event(super::UiEvent::Resize);
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            super::ui_event(super::UiEvent::Command(id, code));
            0
        }
        // Statics and check boxes on the window's own background colour.
        WM_CTLCOLORSTATIC => {
            let dc = wp as HDC;
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, GetSysColor(COLOR_WINDOWTEXT));
            GetSysColorBrush(COLOR_WINDOW) as LRESULT
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            super::ui_event(super::UiEvent::Dpi);
            0
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp as *mut MINMAXINFO);
            let d = GetDpiForWindow(hwnd).max(96) as i32;
            mm.ptMinTrackSize = POINT { x: 760 * d / 96, y: 480 * d / 96 };
            0
        }
        WM_DESTROY => {
            OPEN.with(|o| o.set(std::ptr::null_mut()));
            super::ui_event(super::UiEvent::Closed);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---- Canvas: the pages with numbers and graphs ----

const C_TEXT: u32 = 0x0020_2020;
const C_MUTED: u32 = 0x0070_6A66;
const C_CARD: u32 = 0x00F7_F5F3;
const C_LINE: u32 = 0x00E2_DED9;
const C_BLUE: u32 = 0x00D0_7020; // BGR for a calm blue
const C_GREEN: u32 = 0x0050_A030;
const C_AMBER: u32 = 0x0010_A0E0;
const C_RED: u32 = 0x0030_40D0;

unsafe extern "system" fn canvas_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

struct Painter {
    dc: HDC,
    d: i32,
    font: HFONT,
    small: HFONT,
    big: HFONT,
    head: HFONT,
}

impl Painter {
    fn s(&self, v: i32) -> i32 {
        v * self.d / 96
    }

    unsafe fn rect(&self, r: RECT, color: u32) {
        let b = CreateSolidBrush(color);
        FillRect(self.dc, &r, b);
        DeleteObject(b);
    }

    unsafe fn card(&self, r: RECT) {
        let b = CreateSolidBrush(C_CARD);
        let p = CreatePen(PS_SOLID, 1, C_LINE);
        let ob = SelectObject(self.dc, b);
        let op = SelectObject(self.dc, p);
        RoundRect(self.dc, r.left, r.top, r.right, r.bottom, self.s(12), self.s(12));
        SelectObject(self.dc, ob);
        SelectObject(self.dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn text(&self, font: HFONT, color: u32, x: i32, y: i32, w_: i32, h: i32, t: &str) {
        let of = SelectObject(self.dc, font);
        SetTextColor(self.dc, color);
        let mut r = RECT { left: x, top: y, right: x + w_, bottom: y + h };
        let mut v: Vec<u16> = t.encode_utf16().collect();
        DrawTextW(self.dc, v.as_mut_ptr(), v.len() as i32, &mut r, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
        SelectObject(self.dc, of);
    }

    /// A progress bar, coloured by how close the value is to its limit.
    unsafe fn bar(&self, x: i32, y: i32, w_: i32, pct: f64, limit: u32) {
        let h = self.s(8);
        self.rect(RECT { left: x, top: y, right: x + w_, bottom: y + h }, C_LINE);
        let fill = ((w_ as f64) * pct.clamp(0.0, 100.0) / 100.0) as i32;
        let l = limit as f64;
        let color = if pct >= l { C_RED } else if pct >= l - 10.0 { C_AMBER } else { C_BLUE };
        self.rect(RECT { left: x, top: y, right: x + fill, bottom: y + h }, color);
    }

    /// A line graph of the values, oldest on the left. `max` of None scales
    /// to the largest value (for network speeds).
    unsafe fn graph(&self, r: RECT, values: &[f64], max: Option<f64>, color: u32) {
        self.rect(r, 0x00FF_FFFF);
        let pen = CreatePen(PS_SOLID, 1, C_LINE);
        let op = SelectObject(self.dc, pen);
        for i in 1..4 {
            let y = r.top + (r.bottom - r.top) * i / 4;
            MoveToEx(self.dc, r.left, y, std::ptr::null_mut());
            LineTo(self.dc, r.right, y);
        }
        SelectObject(self.dc, op);
        DeleteObject(pen);
        if values.len() < 2 {
            return;
        }
        let top = max.unwrap_or_else(|| values.iter().cloned().fold(0.0, f64::max)).max(1e-9);
        let n = values.len();
        let pts: Vec<POINT> = values
            .iter()
            .enumerate()
            .map(|(i, v)| POINT {
                x: r.left + ((r.right - r.left - 1) as f64 * i as f64 / (n - 1) as f64) as i32,
                y: r.bottom - 1 - (((r.bottom - r.top - 2) as f64) * (v / top).clamp(0.0, 1.0)) as i32,
            })
            .collect();
        let pen = CreatePen(PS_SOLID, self.s(2), color);
        let op = SelectObject(self.dc, pen);
        Polyline(self.dc, pts.as_ptr(), pts.len() as i32);
        SelectObject(self.dc, op);
        DeleteObject(pen);
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let (wd, ht) = (rc.right, rc.bottom);
    if wd > 0 && ht > 0 {
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, wd, ht);
        let old = SelectObject(mem, bmp);
        let d = GetDpiForWindow(hwnd).max(96) as i32;
        let face = w("Segoe UI");
        let mkf = |px: i32, weight: i32| CreateFontW(-(px * d / 96), 0, 0, 0, weight, 0, 0, 0, 0, 0, 0, 5, 0, face.as_ptr());
        let p = Painter { dc: mem, d, font: mkf(14, 400), small: mkf(12, 400), big: mkf(30, 600), head: mkf(20, 600) };
        SetBkMode(mem, TRANSPARENT as i32);
        p.rect(rc, GetSysColor(COLOR_WINDOW));
        let view = VIEW.with(|v| v.try_borrow().map(|g| g.clone()).unwrap_or_default());
        let page = PAGE.with(|x| x.get());
        draw_page(&p, page, &view, wd, ht);
        for f in [p.font, p.small, p.big, p.head] {
            DeleteObject(f);
        }
        BitBlt(hdc, 0, 0, wd, ht, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
    EndPaint(hwnd, &ps);
}

unsafe fn draw_page(p: &Painter, page: usize, v: &View, wd: i32, ht: i32) {
    let pad = p.s(16);
    let x0 = pad;
    let cw = wd - pad * 2;
    p.text(p.head, C_TEXT, x0, pad, cw, p.s(28), PAGES[page]);
    let Some(s) = &v.snap else {
        p.text(p.font, C_MUTED, x0, pad + p.s(40), cw, p.s(20), "Reading your system...");
        return;
    };
    let y0 = pad + p.s(44);
    let cpu: Vec<f64> = v.hist.iter().map(|h| h.0).collect();
    let mem: Vec<f64> = v.hist.iter().map(|h| h.1).collect();
    let down: Vec<f64> = v.hist.iter().map(|h| h.2).collect();
    let up: Vec<f64> = v.hist.iter().map(|h| h.3).collect();
    let secs = v.hist.len();
    match page {
        P_OVERVIEW => {
            // Four cards in a 2x2 grid.
            let gap = p.s(14);
            let cwid = (cw - gap) / 2;
            let chgt = ((ht - y0 - pad - p.s(30) - gap) / 2).max(p.s(150));
            let cards = [(0, 0), (1, 0), (0, 1), (1, 1)];
            for (i, (cx, cy)) in cards.iter().enumerate() {
                let r = RECT {
                    left: x0 + cx * (cwid + gap),
                    top: y0 + cy * (chgt + gap),
                    right: x0 + cx * (cwid + gap) + cwid,
                    bottom: y0 + cy * (chgt + gap) + chgt,
                };
                p.card(r);
                let ix = r.left + p.s(14);
                let iw = cwid - p.s(28);
                let gy = r.top + p.s(84);
                let graph = RECT { left: ix, top: gy, right: ix + iw, bottom: (r.bottom - p.s(14)).max(gy + p.s(20)) };
                match i {
                    0 => {
                        p.text(p.font, C_MUTED, ix, r.top + p.s(12), iw, p.s(20), "CPU");
                        p.text(p.big, C_TEXT, ix, r.top + p.s(32), iw, p.s(40), &format::percent(s.cpu_percent));
                        p.graph(graph, &cpu, Some(100.0), C_BLUE);
                    }
                    1 => {
                        p.text(p.font, C_MUTED, ix, r.top + p.s(12), iw, p.s(20), "Memory");
                        p.text(p.big, C_TEXT, ix, r.top + p.s(32), p.s(110), p.s(40), &format::percent(s.mem_percent()));
                        p.text(p.font, C_MUTED, ix + p.s(110), r.top + p.s(44), iw - p.s(110), p.s(20),
                            &format!("{} free of {}", format::bytes(s.mem_free()), format::bytes(s.mem_total)));
                        p.graph(graph, &mem, Some(100.0), C_GREEN);
                    }
                    2 => {
                        p.text(p.font, C_MUTED, ix, r.top + p.s(12), iw, p.s(20), "Network");
                        p.text(p.head, C_TEXT, ix, r.top + p.s(36), iw, p.s(30),
                            &format!("\u{2193} {}   \u{2191} {}", format::mbps(s.net_down_bps), format::mbps(s.net_up_bps)));
                        p.graph(graph, &down, None, C_BLUE);
                    }
                    _ => {
                        p.text(p.font, C_MUTED, ix, r.top + p.s(12), iw, p.s(20), "Disks");
                        let mut y = r.top + p.s(38);
                        for vol in s.volumes.iter().take(((r.bottom - y) / p.s(38)).max(1) as usize) {
                            p.text(p.font, C_TEXT, ix, y, iw, p.s(20),
                                &format!("{}   {} used, {} free", vol.label, format::percent(vol.used_percent()), format::bytes(vol.free)));
                            p.bar(ix, y + p.s(22), iw, vol.used_percent(), v.disk_limit);
                            y += p.s(38);
                        }
                        if s.volumes.is_empty() {
                            p.text(p.font, C_MUTED, ix, y, iw, p.s(20), "No drives found.");
                        }
                    }
                }
            }
            let foot = y0 + (chgt + gap) * 2;
            p.text(p.small, C_MUTED, x0, foot, cw, p.s(20), &format!("{}   Graphs show the last {} readings.", v.mode_text, secs));
        }
        P_MEMORY => {
            p.text(p.big, C_TEXT, x0, y0, p.s(130), p.s(40), &format::percent(s.mem_percent()));
            p.text(p.font, C_MUTED, x0 + p.s(140), y0 + p.s(12), cw, p.s(20),
                &format!("{} in use, {} free, {} in total", format::bytes(s.mem_used), format::bytes(s.mem_free()), format::bytes(s.mem_total)));
            p.bar(x0, y0 + p.s(52), cw, s.mem_percent(), v.mem_limit);
            p.text(p.small, C_MUTED, x0, y0 + p.s(66), cw, p.s(18), &format!("Alert above {}%", v.mem_limit));
            p.graph(RECT { left: x0, top: y0 + p.s(96), right: x0 + cw, bottom: (ht - pad).max(y0 + p.s(140)) }, &mem, Some(100.0), C_GREEN);
        }
        P_CPU => {
            p.text(p.big, C_TEXT, x0, y0, p.s(130), p.s(40), &format::percent(s.cpu_percent));
            p.text(p.font, C_MUTED, x0 + p.s(140), y0 + p.s(12), cw, p.s(20), "of all processor cores together");
            p.bar(x0, y0 + p.s(52), cw, s.cpu_percent, v.cpu_limit);
            p.text(p.small, C_MUTED, x0, y0 + p.s(66), cw, p.s(18), &format!("Alert above {}% for 1 minute", v.cpu_limit));
            p.graph(RECT { left: x0, top: y0 + p.s(96), right: x0 + cw, bottom: (ht - pad).max(y0 + p.s(140)) }, &cpu, Some(100.0), C_BLUE);
        }
        P_NETWORK => {
            p.text(p.head, C_TEXT, x0, y0, cw, p.s(30), &format!("\u{2193} {}  download", format::mbps(s.net_down_bps)));
            p.text(p.head, C_TEXT, x0, y0 + p.s(32), cw, p.s(30), &format!("\u{2191} {}  upload", format::mbps(s.net_up_bps)));
            let gh = ((ht - pad - (y0 + p.s(80))) / 2 - p.s(24)).max(p.s(60));
            let g1 = y0 + p.s(80);
            p.text(p.small, C_MUTED, x0, g1, cw, p.s(18), "Download");
            p.graph(RECT { left: x0, top: g1 + p.s(20), right: x0 + cw, bottom: g1 + p.s(20) + gh }, &down, None, C_BLUE);
            let g2 = g1 + p.s(28) + gh;
            p.text(p.small, C_MUTED, x0, g2, cw, p.s(18), "Upload");
            p.graph(RECT { left: x0, top: g2 + p.s(20), right: x0 + cw, bottom: g2 + p.s(20) + gh }, &up, None, C_AMBER);
        }
        P_DISKS => {
            let mut y = y0;
            for vol in &s.volumes {
                p.text(p.font, C_TEXT, x0, y, cw, p.s(20),
                    &format!("{}   {} used   {} free of {}", vol.label, format::percent(vol.used_percent()), format::bytes(vol.free), format::bytes(vol.total)));
                p.bar(x0, y + p.s(24), cw, vol.used_percent(), v.disk_limit);
                y += p.s(46);
                if y > ht - p.s(120) {
                    break;
                }
            }
            if s.volumes.is_empty() {
                p.text(p.font, C_MUTED, x0, y, cw, p.s(20), "No drives found.");
                y += p.s(30);
            }
            p.text(p.small, C_MUTED, x0, y, cw, p.s(18), &format!("Alert when a drive is above {}% full.", v.disk_limit));
            y += p.s(34);
            p.text(p.head, C_TEXT, x0, y, cw, p.s(28), "Sudden growth alerts");
            p.text(p.font, C_MUTED, x0, y + p.s(32), cw, p.s(20), &v.spike_text);
            p.text(p.small, C_MUTED, x0, y + p.s(56), cw, p.s(18), "Change these in Settings.");
        }
        _ => {}
    }
}
