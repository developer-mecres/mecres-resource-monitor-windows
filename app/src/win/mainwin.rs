//! The main window, drawn to look like the mockup: a 240 px list of
//! screens on the left with icons and a blue marker on the chosen one, and
//! the chosen screen on the right on a light panel with white cards.
//!
//! Screens with numbers and graphs are painted. Screens with settings use
//! ordinary Windows controls laid out in cards from a table, and scroll
//! when the window is short. Runs only on the UI thread.

use std::cell::{Cell, RefCell};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{SetScrollInfo, DRAWITEMSTRUCT, MEASUREITEMSTRUCT};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::activity::Entry;
use monitor_core::settings::{DisplayMode, Edge, Metric, Settings, TrayShows, REFRESH_CHOICES, SPIKE_WINDOWS};
use monitor_core::{format, picks, Snapshot, Volume};

use super::style::*;
use super::util::{local_time_text, w};

const CLASS: &str = "MecresResourceMonitorMain2";
const PANEL_CLASS: &str = "MecresResourceMonitorPanelHost";

pub const PAGES: [&str; 10] = [
    "Overview", "Activity", "Memory", "CPU", "Network", "Disks", "Display modes", "Help and support", "About", "Settings",
];
/// Page names as sent in usage events (identifiers, same order as PAGES).
pub const PAGE_IDS: [&str; 10] = ["overview", "activity", "memory", "cpu", "network", "disks", "display", "help", "about", "settings"];
pub const P_OVERVIEW: usize = 0;
pub const P_ACTIVITY: usize = 1;
pub const P_MEMORY: usize = 2;
pub const P_CPU: usize = 3;
pub const P_NETWORK: usize = 4;
pub const P_DISKS: usize = 5;
pub const P_DISPLAY: usize = 6;
pub const P_HELP: usize = 7;
pub const P_ABOUT: usize = 8;
pub const P_SETTINGS: usize = 9;

/// Help, About and Settings sit at the bottom of the list, as in the
/// mockup. A blank item between the two groups pushes them down.
const SPACER: usize = 7;
fn item_of(page: usize) -> usize {
    if page < SPACER { page } else { page + 1 }
}
fn page_of(item: usize) -> Option<usize> {
    match item {
        i if i < SPACER => Some(i),
        SPACER => None,
        i => Some(i - 1),
    }
}

fn painted(p: usize) -> bool {
    matches!(p, P_OVERVIEW | P_MEMORY | P_CPU | P_NETWORK | P_DISKS)
}

pub const ID_NAV: i32 = 200;
pub const ID_FILTER: i32 = 201;
pub const ID_LIST: i32 = 202;
pub const ID_DETAILS: i32 = 203;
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
pub const ID_SHOW_CPU: i32 = 340; // +0..3: what the widget and strip show
pub const ID_WELCOME: i32 = 350;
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
pub const ID_AUTO_UPDATE: i32 = 450;
pub const ID_BETA: i32 = 451;
pub const ID_CHECK_UPDATES: i32 = 452;
pub const ID_UPDATE_STATUS: i32 = 456;
pub const ID_SOURCE: i32 = 453;
const ID_ABOUT_VERSION: i32 = 454;
const ID_ABOUT_SCAN: i32 = 455;
pub const ID_SUPPORT: i32 = 460;
pub const ID_FEEDBACK: i32 = 461;
pub const ID_LIKE: i32 = 462;
pub const ID_DISLIKE: i32 = 463;
const ID_RATE_TEXT: i32 = 464;
pub const ID_SHARE_DETAILS: i32 = 467;
pub const ID_DRIVE: i32 = 480; // +0..MAX_DRIVES
pub const MAX_DRIVES: usize = 12;

pub const METRICS: [Metric; 4] = [Metric::Cpu, Metric::Ram, Metric::Net, Metric::Disk];
pub const OPACITIES: [u32; 4] = [100, 85, 70, 50];
pub const WIDTHS: [u32; 4] = [180, 240, 300, 360];
pub const TRAY_SHOWS: [TrayShows; 4] = [TrayShows::Cpu, TrayShows::Ram, TrayShows::Net, TrayShows::IconOnly];
pub const FILTERS: [(&str, &str); 4] = [("all", "All"), ("storage", "Storage"), ("memory", "Memory"), ("cpu", "CPU")];

const SS_NOPREFIX: u32 = 0x0080;
const SS_LEFT: u32 = 0;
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
const LB_SETITEMHEIGHT: u32 = 0x01A0;
pub const LBN_SELCHANGE: u32 = 1;
pub const BN_CLICKED: u32 = 0;
pub const EN_KILLFOCUS: u32 = 0x0200;
const BM_SETCHECK: u32 = 0x00F1;
const ODS_SELECTED: u32 = 0x0001;
const ODS_FOCUS: u32 = 0x0010;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Head,
    Label,
    Sub,
    Check,
    Radio,
    Combo,
    Edit,
    Button,
}

/// One control. x: from the card's left (or from its right if negative).
/// w: width, 0 = up to 200 px before the card's right edge, -1 = to the
/// card's right edge. y is from the top of the page, all at 96 DPI.
struct Spec {
    page: usize,
    kind: Kind,
    id: i32,
    text: &'static str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// A white card behind some controls. `vis` names a control: the card is
/// drawn only while that control is shown (used for the drive list).
#[derive(Clone, Copy)]
struct CardSpec {
    page: usize,
    y: i32,
    h: i32,
    vis: i32,
}

struct Layout {
    specs: Vec<Spec>,
    cards: Vec<CardSpec>,
    bottoms: [i32; 10],
}

/// Builds the settings-style pages row by row, as cards, like the mockup.
struct B {
    page: usize,
    y: i32,
    out: Layout,
}

impl B {
    fn page(&mut self, p: usize) {
        self.page = p;
        self.y = 0;
    }
    #[allow(clippy::too_many_arguments)]
    fn sp(&mut self, kind: Kind, id: i32, text: &'static str, x: i32, y: i32, w: i32, h: i32) {
        self.out.specs.push(Spec { page: self.page, kind, id, text, x, y, w, h });
    }
    fn card(&mut self, h: i32, vis: i32) {
        self.out.cards.push(CardSpec { page: self.page, y: self.y, h, vis });
        self.out.bottoms[self.page] = self.out.bottoms[self.page].max(self.y + h);
    }
    fn head(&mut self, t: &'static str) {
        if self.y > 0 {
            self.y += 12;
        }
        self.sp(Kind::Head, 0, t, 0, self.y, -1, 24);
        self.y += 30;
    }
    fn check(&mut self, id: i32, t: &'static str, sub: &'static str) {
        let h = if sub.is_empty() { 44 } else { 60 };
        self.card(h, if id >= ID_DRIVE { id } else { 0 });
        self.sp(Kind::Check, id, t, 16, self.y + 10, -1, 24);
        if !sub.is_empty() {
            self.sp(Kind::Sub, 0, sub, 37, self.y + 34, -1, 18);
        }
        self.y += h + 4;
    }
    fn radio(&mut self, id: i32, t: &'static str, sub: &'static str) {
        self.card(60, 0);
        self.sp(Kind::Radio, id, t, 16, self.y + 10, -1, 24);
        self.sp(Kind::Sub, 0, sub, 37, self.y + 34, -1, 18);
        self.y += 64;
    }
    fn combo(&mut self, id: i32, t: &'static str, sub: &'static str, items: &'static str, cw: i32) {
        self.card(60, 0);
        self.sp(Kind::Label, 0, t, 16, self.y + 10, 0, 22);
        self.sp(Kind::Sub, 0, sub, 16, self.y + 32, 0, 18);
        self.sp(Kind::Combo, id, items, -(cw + 16), self.y + 14, cw, 300);
        self.y += 64;
    }
    fn number(&mut self, check: i32, t: &'static str, edit: i32, unit: &'static str) {
        self.card(48, 0);
        self.sp(Kind::Check, check, t, 16, self.y + 12, 0, 24);
        self.sp(Kind::Edit, edit, "", -176, self.y + 11, 56, 26);
        self.sp(Kind::Label, 0, unit, -112, self.y + 15, 104, 20);
        self.y += 52;
    }
    fn button(&mut self, id: i32, label: &'static str, t: &'static str, sub: &'static str, bw: i32) {
        self.card(60, 0);
        self.sp(Kind::Label, 0, t, 16, self.y + 10, 0, 22);
        self.sp(Kind::Sub, 0, sub, 16, self.y + 32, 0, 18);
        self.sp(Kind::Button, id, label, -(bw + 16), self.y + 14, bw, 32);
        self.y += 64;
    }
    fn four(&mut self, first: i32) {
        self.card(44, 0);
        for (i, t) in ["CPU", "Memory", "Network", "Disk"].iter().enumerate() {
            self.sp(Kind::Check, first + i as i32, t, 16 + i as i32 * 130, self.y + 10, 120, 24);
        }
        self.y += 48;
    }
}

const NEVER_SENT: &str = "Never sent: file, folder or app names, anything you type, or any personal or financial information.";

fn layout_table() -> Layout {
    let mut b = B { page: 0, y: 0, out: Layout { specs: Vec::new(), cards: Vec::new(), bottoms: [0; 10] } };

    b.page(P_DISPLAY);
    b.head("How do you want to see your numbers?");
    // The three radio buttons come first, one after another, so they form one group.
    b.radio(ID_MODE_WIDGET, "1 \u{b7} Desktop widget", "A small panel you can drag anywhere on the desktop.");
    b.radio(ID_MODE_TASKBAR, "2 \u{b7} Taskbar readout", "One or two numbers on the taskbar, next to the clock.");
    b.radio(ID_MODE_STRIP, "3 \u{b7} Screen-edge strip", "Reserves a screen edge, so maximized windows don't cover it.");
    b.button(ID_WELCOME, "See previews", "Not sure which?", "Shows what each one looks like.", 130);
    b.head("Widget and strip show");
    b.four(ID_SHOW_CPU);
    b.head("Desktop widget");
    b.check(ID_ONTOP, "Always on top", "Stays above other windows");
    b.check(ID_CLICK, "Click-through", "Clicks go to the window below. Ctrl+Shift+M turns it off.");
    b.combo(ID_OPACITY, "Opacity", "How see-through the widget is", "100%|85%|70%|50%", 120);
    b.head("Taskbar readout shows (pick up to two)");
    b.four(ID_TB_CPU);
    b.head("Screen-edge strip");
    b.combo(ID_EDGE, "Edge", "Which side of the screen", "Left|Right", 120);
    b.combo(ID_WIDTH, "Width", "Wider fits longer drive names", "180 px|240 px|300 px|360 px", 120);
    b.combo(ID_MONITOR, "Display", "Which screen it sits on", "Main display", 180);

    b.page(P_SETTINGS);
    b.head("General");
    b.combo(ID_REFRESH, "Update every", "How often the numbers refresh", "1 second|3 seconds|5 seconds|10 seconds", 140);
    b.check(ID_STARTUP, "Start with Windows", "Opens to the tray when you sign in");
    b.combo(ID_TRAY, "Tray icon shows", "The live number next to the clock", "CPU %|Memory %|Network|Icon only", 140);
    b.head("Alerts");
    b.check(ID_NOTIFY, "Show Windows notifications", "When a limit below is crossed");
    b.number(ID_MEM_ON, "Alert me when memory use goes above", ID_MEM_LIMIT, "%");
    b.number(ID_CPU_ON, "Alert me when CPU use stays above", ID_CPU_LIMIT, "% for 1 minute");
    b.number(ID_DISK_ON, "Alert me when a drive is fuller than", ID_DISK_LIMIT, "%");
    b.card(84, 0);
    let y = b.y;
    b.sp(Kind::Check, ID_SPIKE_ON, "Storage spike: a folder suddenly grows", 16, y + 10, -1, 24);
    b.sp(Kind::Sub, 0, "Alert when it grows by", 37, y + 50, 140, 18);
    b.sp(Kind::Edit, ID_SPIKE_GB, "", 180, y + 46, 56, 26);
    b.sp(Kind::Label, 0, "GB within", 244, y + 50, 70, 20);
    b.sp(Kind::Combo, ID_SPIKE_WIN, "30 seconds|1 minute|5 minutes", 318, y + 46, 130, 300);
    b.y += 88;
    b.check(ID_MEMSPIKE, "Memory spike", "Free RAM falls by 3 GB within a minute");
    b.check(ID_CPUSPIKE, "CPU spike", "CPU jumps by 50 points and stays up");
    b.sp(Kind::Sub, 0, "There are no network alerts.", 0, b.y + 2, -1, 18);
    b.y += 24;
    b.head("Drives to monitor");
    b.sp(Kind::Sub, 0, "Turned-off drives leave the screens, the readouts and the alerts. New drives start on.", 0, b.y, -1, 18);
    b.y += 24;
    const DRIVE_LABELS: [&str; MAX_DRIVES] = ["", "", "", "", "", "", "", "", "", "", "", ""];
    for (i, t) in DRIVE_LABELS.iter().enumerate() {
        b.check(ID_DRIVE + i as i32, t, "");
    }
    b.head("Privacy");
    b.check(ID_SHARE, "Share usage and diagnostic data", NEVER_SENT);
    b.button(ID_EDIT_FILE, "Open", "Settings file", "Every setting, in a file you can edit in Notepad", 100);

    b.page(P_HELP);
    b.head("Get help");
    b.button(ID_SUPPORT, "Contact support", "Open a support ticket", "We reply by email.", 150);
    b.button(ID_FEEDBACK, "Submit feedback", "Tell us what you think", "Ideas, bugs, anything you'd change.", 150);
    b.head("Liking Mecres Resource Monitor so far?");
    b.card(150, 0);
    let y = b.y;
    b.sp(Kind::Button, ID_LIKE, "\u{1F44D}  Yes", 16, y + 16, 110, 34);
    b.sp(Kind::Button, ID_DISLIKE, "\u{1F44E}  Not really", 136, y + 16, 140, 34);
    b.sp(Kind::Label, ID_RATE_TEXT, "", 16, y + 62, -1, 40);
    b.sp(Kind::Button, ID_SHARE_DETAILS, "Share details", 16, y + 106, 140, 32);
    b.y += 154;

    b.page(P_ABOUT);
    b.card(96, 0);
    let y = b.y;
    b.sp(Kind::Head, 0, "Mecres Resource Monitor", 84, y + 22, -1, 26);
    b.sp(Kind::Sub, ID_ABOUT_VERSION, "", 84, y + 52, -1, 18);
    b.y += 100;
    b.head("Updates");
    b.check(ID_AUTO_UPDATE, "Install updates automatically", "New versions come from GitHub Releases");
    b.check(ID_BETA, "Get beta versions", "Try new features before everyone else");
    b.card(60, 0);
    b.sp(Kind::Label, 0, "Check for updates", 16, b.y + 10, 0, 22);
    b.sp(Kind::Sub, ID_UPDATE_STATUS, "Checks GitHub for a new version", 16, b.y + 32, 0, 18);
    b.sp(Kind::Button, ID_CHECK_UPDATES, "Check now", -(120 + 16), b.y + 14, 120, 32);
    b.y += 64;
    b.head("\u{1F512}  Security");
    b.card(60, 0);
    b.sp(Kind::Label, ID_ABOUT_SCAN, "", 16, b.y + 10, -1, 42);
    b.y += 64;
    b.head("Open source");
    b.button(ID_SOURCE, "View code", "The full code is public", "GNU AGPL 3.0, so anyone can check what the app does", 120);
    b.sp(Kind::Sub, 0, "\u{a9} 2026 Mecres LLC", 0, b.y + 8, -1, 18);
    b.y += 30;
    for p in 0..10 {
        b.out.bottoms[p] = b.out.bottoms[p].max(if p == b.page { b.y } else { 0 });
    }
    b.out
}

struct Ctl {
    page: usize,
    hwnd: HWND,
    id: i32,
    kind: Kind,
    spec: (i32, i32, i32, i32),
}

/// What the painted screens draw. Kept apart from the app state so
/// painting never waits on it.
#[derive(Default, Clone)]
pub struct View {
    pub snap: Option<Snapshot>,
    /// (cpu %, memory %, down B/s, up B/s), oldest first.
    pub hist: Vec<(f64, f64, f64, f64)>,
    pub refresh_secs: u32,
    pub mem_limit: u32,
    pub cpu_limit: u32,
    pub disk_limit: u32,
    pub mem_on: bool,
    pub cpu_on: bool,
    pub disk_on: bool,
    pub spike_text: String,
    /// Newest alerts: (title, when).
    pub recent: Vec<(String, u64)>,
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
    static PAGE: Cell<usize> = const { Cell::new(0) };
    static SCROLL: Cell<i32> = const { Cell::new(0) };
    static CARDS: RefCell<Vec<(usize, RECT)>> = const { RefCell::new(Vec::new()) };
    /// The open main window, for Tab handling in the message loop.
    pub static OPEN: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
}

pub fn set_view(v: View) {
    VIEW.with(|x| {
        if let Ok(mut g) = x.try_borrow_mut() {
            *g = v;
        }
    });
}

pub fn register_class(inst: HINSTANCE) {
    let icons = super::util::class_icons();
    // SAFETY: valid class descriptions; names outlive the calls. The
    // brushes live for the whole run.
    unsafe {
        let name = w(CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: CreateSolidBrush(WINDOW_BG),
            hIcon: icons.0,
            hIconSm: icons.1,
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let pname = w(PANEL_CLASS);
        let pc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(panel_proc),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: pname.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&pc);
    }
}

pub struct Ui {
    pub hwnd: HWND,
    nav: HWND,
    panel: HWND,
    filter: HWND,
    list: HWND,
    details: HWND,
    ctls: Vec<Ctl>,
    cards: Vec<CardSpec>,
    bottoms: [i32; 10],
    font: HFONT,
    small: HFONT,
    head: HFONT,
    pub page: usize,
    monitors_shown: usize,
    drives: Vec<String>,
}

pub fn create(inst: HINSTANCE, version_text: &str, scan_text: &str) -> Option<Ui> {
    let class = w(CLASS);
    let title = w("Mecres Resource Monitor");
    // SAFETY: classes registered; every child gets one of our windows as parent.
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return None;
        }
        match_title_bar(hwnd, WINDOW_BG);
        let d = GetDpiForWindow(hwnd).max(96) as i32;
        // 1180x760 at 100%, like the mockup, never bigger than the work area.
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        let ww = (1180 * d / 96).min(wa.right - wa.left);
        let wh = (760 * d / 96).min(wa.bottom - wa.top);
        SetWindowPos(hwnd, std::ptr::null_mut(), wa.left + (wa.right - wa.left - ww) / 2,
            wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh, SWP_NOZORDER);

        let mk = |parent: HWND, cls: &str, text: &str, style: u32, ex: u32, id: i32| {
            let c = w(cls);
            let t = w(text);
            CreateWindowExW(ex, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_CLIPSIBLINGS | style,
                0, 0, 10, 10, parent, id as isize as _, inst, std::ptr::null())
        };
        let nav = mk(hwnd, "LISTBOX", "", WS_VISIBLE | WS_TABSTOP | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWVARIABLE | LBS_HASSTRINGS) as u32, 0, ID_NAV);
        // The panel holds every page's controls, paints the light panel and
        // the cards, and scrolls.
        let panel = mk(hwnd, PANEL_CLASS, "", WS_VISIBLE | WS_VSCROLL | WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, 0);
        let filter = mk(panel, "COMBOBOX", "", WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL, 0, ID_FILTER);
        let list = mk(panel, "LISTBOX", "", WS_TABSTOP | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32 | WS_VSCROLL, 0, ID_LIST);
        let details = mk(panel, "EDIT", "", WS_TABSTOP | (ES_MULTILINE | ES_READONLY) as u32 | WS_VSCROLL, 0, ID_DETAILS);
        for (_, label) in FILTERS {
            let l = w(label);
            SendMessageW(filter, CB_ADDSTRING, 0, l.as_ptr() as LPARAM);
        }
        SendMessageW(filter, CB_SETCURSEL, 0, 0);
        for (i, p) in PAGES.iter().enumerate() {
            if i == SPACER {
                let l = w("");
                SendMessageW(nav, LB_ADDSTRING, 0, l.as_ptr() as LPARAM);
            }
            let l = w(p);
            SendMessageW(nav, LB_ADDSTRING, 0, l.as_ptr() as LPARAM);
        }
        let table = layout_table();
        let mut ctls = Vec::new();
        let mut first_radio = true;
        for sp in &table.specs {
            let (cls, style, ex) = match sp.kind {
                Kind::Head | Kind::Label | Kind::Sub => ("STATIC", SS_LEFT | SS_NOPREFIX | WS_GROUP, 0),
                // Every control but the radio buttons starts a group, so the
                // three display choices form one group of their own.
                Kind::Check => ("BUTTON", BS_AUTOCHECKBOX as u32 | WS_TABSTOP | WS_GROUP, 0),
                Kind::Radio => {
                    let g = if first_radio { WS_GROUP } else { 0 };
                    first_radio = false;
                    ("BUTTON", BS_AUTORADIOBUTTON as u32 | WS_TABSTOP | g, 0)
                }
                Kind::Combo => ("COMBOBOX", CBS_DROPDOWNLIST as u32 | WS_VSCROLL | WS_TABSTOP | WS_GROUP, 0),
                Kind::Edit => ("EDIT", (ES_NUMBER | ES_CENTER) as u32 | WS_TABSTOP | WS_GROUP | WS_BORDER, 0),
                Kind::Button => ("BUTTON", BS_PUSHBUTTON as u32 | WS_TABSTOP | WS_GROUP, 0),
            };
            let shown = if sp.kind == Kind::Combo { "" } else { sp.text };
            let h = mk(panel, cls, shown, style, ex, sp.id);
            if sp.kind == Kind::Combo {
                for item in sp.text.split('|') {
                    let t = w(item);
                    SendMessageW(h, CB_ADDSTRING, 0, t.as_ptr() as LPARAM);
                }
            }
            if sp.kind == Kind::Edit {
                SendMessageW(h, EM_LIMITTEXT, 3, 0); // Every number here is under 1000.
            }
            let in_card = table.cards.iter().any(|c| c.page == sp.page && sp.y >= c.y && sp.y < c.y + c.h);
            // User data bit 0: on a white card; bit 1: grey sub text.
            SetWindowLongPtrW(h, GWLP_USERDATA, (in_card as isize) | (((sp.kind == Kind::Sub) as isize) << 1));
            ctls.push(Ctl { page: sp.page, hwnd: h, id: sp.id, kind: sp.kind, spec: (sp.x, sp.y, sp.w, sp.h) });
        }
        let mut ui = Ui {
            hwnd,
            nav,
            panel,
            filter,
            list,
            details,
            ctls,
            cards: table.cards,
            bottoms: table.bottoms,
            font: ui_font(d, 14, 400),
            small: ui_font(d, 12, 400),
            head: ui_font(d, 14, 600),
            page: P_OVERVIEW,
            monitors_shown: 1,
            drives: Vec::new(),
        };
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
    fn dpi(&self) -> i32 {
        // SAFETY: our window.
        unsafe { GetDpiForWindow(self.hwnd) }.max(96) as i32
    }

    fn apply_fonts(&self) {
        let d = self.dpi();
        // SAFETY: our controls and fonts.
        unsafe {
            for i in 0..=PAGES.len() {
                if i != SPACER {
                    SendMessageW(self.nav, LB_SETITEMHEIGHT, i, (40 * d / 96) as LPARAM);
                }
            }
            for h in [self.nav, self.filter, self.list, self.details] {
                SendMessageW(h, WM_SETFONT, self.font as WPARAM, 1);
            }
            for c in &self.ctls {
                let f = match c.kind {
                    Kind::Head => self.head,
                    Kind::Sub => self.small,
                    _ => self.font,
                };
                SendMessageW(c.hwnd, WM_SETFONT, f as WPARAM, 1);
            }
        }
    }

    pub fn rescale(&mut self) {
        let d = self.dpi();
        let old = [self.font, self.small, self.head];
        self.font = ui_font(d, 14, 400);
        self.small = ui_font(d, 12, 400);
        self.head = ui_font(d, 14, 600);
        self.apply_fonts();
        // SAFETY: the controls now hold the new fonts.
        unsafe {
            for f in old {
                DeleteObject(f);
            }
        }
        self.layout();
    }

    pub fn destroy_fonts(&self) {
        // SAFETY: fonts we created; the window is already gone.
        unsafe {
            for f in [self.font, self.small, self.head] {
                DeleteObject(f);
            }
        }
    }

    fn ctl(&self, id: i32) -> Option<HWND> {
        self.ctls.iter().find(|c| c.id == id).map(|c| c.hwnd)
    }

    /// Settings > Updates: the status line and the button ("Check now" or "Install").
    pub fn set_update(&self, status: &str, button: &str, enabled: bool) {
        self.set_text(ID_UPDATE_STATUS, status);
        self.set_text(ID_CHECK_UPDATES, button);
        if let Some(h) = self.ctl(ID_CHECK_UPDATES) {
            // SAFETY: our control.
            unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(h, enabled as i32) };
        }
    }

    fn set_text(&self, id: i32, text: &str) {
        if let Some(h) = self.ctl(id) {
            let t = w(text);
            // SAFETY: our control.
            unsafe { SetWindowTextW(h, t.as_ptr()) };
        }
    }

    fn visible_in_page(&self, c: &Ctl) -> bool {
        if c.page != self.page {
            return false;
        }
        if c.id == ID_SHARE_DETAILS {
            // SAFETY: our control; user data bit 2 says "shown".
            return unsafe { GetWindowLongPtrW(c.hwnd, GWLP_USERDATA) } & 4 != 0;
        }
        if c.id >= ID_DRIVE && c.id < ID_DRIVE + MAX_DRIVES as i32 {
            return ((c.id - ID_DRIVE) as usize) < self.drives.len();
        }
        true
    }

    pub fn set_page(&mut self, page: usize) {
        let page = page.min(PAGES.len() - 1);
        if page != self.page {
            super::report::track("screen_viewed", &[("screen", monitor_core::telemetry::Value::Text(PAGE_IDS[page].into()))]);
        }
        self.page = page;
        PAGE.with(|p| p.set(page));
        SCROLL.with(|s| s.set(0));
        // SAFETY: our controls.
        unsafe {
            SendMessageW(self.nav, LB_SETCURSEL, item_of(page), 0);
            for h in [self.filter, self.list, self.details] {
                ShowWindow(h, if page == P_ACTIVITY { SW_SHOW } else { SW_HIDE });
            }
            for c in &self.ctls {
                ShowWindow(c.hwnd, if self.visible_in_page(c) { SW_SHOW } else { SW_HIDE });
            }
        }
        self.layout();
        self.invalidate();
    }

    fn show_share_details(&self, on: bool) {
        if let Some(h) = self.ctl(ID_SHARE_DETAILS) {
            // SAFETY: our control; bit 0 (on a card) is kept.
            unsafe {
                let v = GetWindowLongPtrW(h, GWLP_USERDATA) & !4;
                SetWindowLongPtrW(h, GWLP_USERDATA, v | if on { 4 } else { 0 });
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
        // SAFETY: our window.
        unsafe { InvalidateRect(self.panel, std::ptr::null(), 0) };
    }

    /// Scroll the settings-style pages (they can be taller than the window).
    pub fn scroll_by(&mut self, dy: i32) {
        if painted(self.page) || self.page == P_ACTIVITY {
            return;
        }
        let max = self.scroll_max();
        let cur = SCROLL.with(|s| s.get());
        let new = (cur + dy).clamp(0, max);
        if new != cur {
            SCROLL.with(|s| s.set(new));
            self.layout();
            self.invalidate();
        }
    }

    pub fn scroll_to(&mut self, pos: i32) {
        let cur = SCROLL.with(|s| s.get());
        self.scroll_by(pos - cur);
    }

    fn scroll_max(&self) -> i32 {
        // SAFETY: our window.
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(self.panel, &mut rc) };
        let d = self.dpi();
        let content = (self.page_bottom() + 120) * d / 96;
        (content - rc.bottom).max(0)
    }

    fn page_bottom(&self) -> i32 {
        let mut b = self.bottoms[self.page];
        for c in &self.ctls {
            if c.page == self.page && self.visible_in_page(c) {
                b = b.max(c.spec.1 + c.spec.3);
            }
        }
        b
    }

    pub fn layout(&self) {
        // SAFETY: our windows.
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut rc);
            let d = self.dpi();
            let s = |v: i32| v * d / 96;
            let nav_w = s(240);
            let nav_h = rc.bottom - s(16);
            MoveWindow(self.nav, s(8), s(4), nav_w - s(16), nav_h, 1);
            let spacer = (nav_h - s(40) * PAGES.len() as i32).max(1);
            SendMessageW(self.nav, LB_SETITEMHEIGHT, SPACER, spacer as LPARAM);
            MoveWindow(self.panel, nav_w, 0, (rc.right - nav_w).max(s(200)), rc.bottom, 1);
            let mut pr: RECT = std::mem::zeroed();
            GetClientRect(self.panel, &mut pr);
            let scroll = SCROLL.with(|x| x.get());
            let x0 = s(28);
            let y0 = s(8 + 24 + 52) - scroll;
            let card_w = (pr.right - s(56)).min(s(900)).max(s(300));
            // Activity: filter top right of the title, list and details below.
            let aw = pr.right - s(56);
            MoveWindow(self.filter, x0 + aw - s(160), s(8 + 26), s(160), s(240), 1);
            let lw = aw * 58 / 100;
            let ah = (pr.bottom - y0 - s(24)).max(s(80));
            MoveWindow(self.list, x0, y0, lw, ah, 1);
            MoveWindow(self.details, x0 + lw + s(16), y0, aw - lw - s(16), ah, 1);
            let mut cards = Vec::new();
            for c in &self.cards {
                if c.page != self.page {
                    continue;
                }
                if c.vis != 0 {
                    let shown = self.ctls.iter().any(|x| x.id == c.vis && self.visible_in_page(x));
                    if !shown {
                        continue;
                    }
                }
                cards.push((c.page, RECT { left: x0, top: y0 + s(c.y), right: x0 + card_w, bottom: y0 + s(c.y + c.h) }));
            }
            CARDS.with(|x| *x.borrow_mut() = cards);
            for c in &self.ctls {
                let (x, y, w_, h) = c.spec;
                let left = if x >= 0 { x0 + s(x) } else { x0 + card_w + s(x) };
                let width = match w_ {
                    0 => (x0 + card_w - s(200) - left).max(s(60)),
                    -1 => (x0 + card_w - s(16) - left).max(s(60)),
                    v => s(v),
                };
                MoveWindow(c.hwnd, left, y0 + s(y), width, s(h), 1);
            }
            // The scroll bar shows only when the page is taller than the window.
            let max = if painted(self.page) || self.page == P_ACTIVITY { 0 } else { self.scroll_max() };
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
            si.nMin = 0;
            si.nMax = if max > 0 { max + pr.bottom - 1 } else { 0 };
            si.nPage = if max > 0 { pr.bottom as u32 } else { 0 };
            si.nPos = scroll;
            SetScrollInfo(self.panel, SB_VERT, &si, 1);
        }
    }

    /// Puts every control in step with the settings. A number box being
    /// typed in is left alone.
    pub fn sync(&mut self, c: &Settings, monitor_count: usize, volumes: &[Volume]) {
        // SAFETY: our controls.
        unsafe {
            let focus = GetFocus();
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
                    EnableWindow(h, on as i32);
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
                check(self, ID_SHOW_CPU + i as i32, c.widget_metrics.contains(m));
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
                // A saved display that's gone shows as the main one, where the strip goes.
                SendMessageW(h, CB_SETCURSEL, if (c.sidebar_monitor as usize) < n { c.sidebar_monitor as usize } else { 0 }, 0);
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
            enable(self, ID_MEM_LIMIT, c.mem_alert);
            enable(self, ID_CPU_LIMIT, c.cpu_alert);
            enable(self, ID_DISK_LIMIT, c.disk_alert);
            enable(self, ID_SPIKE_GB, c.storage_spike);
            enable(self, ID_SPIKE_WIN, c.storage_spike);
            // The drive list: every drive found, turned-off ones included.
            let ids: Vec<String> = volumes.iter().take(MAX_DRIVES).map(|v| v.id.clone()).collect();
            let relayout = ids != self.drives;
            self.drives = ids;
            for (i, v) in volumes.iter().take(MAX_DRIVES).enumerate() {
                let id = ID_DRIVE + i as i32;
                // The sizes come first, so a long name is the part that is cut.
                self.set_text(id, &format!("{} free of {}   \u{b7}   {}", format::bytes(v.free), format::bytes(v.total), v.label));
                check(self, id, c.monitors_volume(&v.id));
            }
            if relayout {
                for ctl in &self.ctls {
                    if ctl.id >= ID_DRIVE && ctl.id < ID_DRIVE + MAX_DRIVES as i32 {
                        ShowWindow(ctl.hwnd, if self.visible_in_page(ctl) { SW_SHOW } else { SW_HIDE });
                    }
                }
                self.layout();
                self.invalidate();
            }
        }
    }

    /// The drive behind a drive check box.
    pub fn drive_id(&self, ctl_id: i32) -> Option<String> {
        self.drives.get((ctl_id - ID_DRIVE) as usize).cloned()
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

    /// The screen picked in the list. None for the blank gap; the caller
    /// then puts the selection back on the current screen.
    pub fn nav_index(&self) -> Option<usize> {
        // SAFETY: our list box.
        let i = unsafe { SendMessageW(self.nav, LB_GETCURSEL, 0, 0) };
        if i < 0 { None } else { page_of(i as usize) }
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

    pub fn fill(&self, entries: &[&Entry], select: Option<usize>) {
        // SAFETY: our list box; strings live through each call.
        unsafe {
            SendMessageW(self.list, WM_SETREDRAW, 0, 0);
            SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
            for e in entries {
                let t = w(&format!("{}    {}", local_time_text(e.at), e.title));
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

// ---- The left list of screens, drawn like the mockup ----

unsafe fn draw_nav_item(di: &DRAWITEMSTRUCT) {
    if di.itemID == u32::MAX {
        return;
    }
    let Some(page) = page_of(di.itemID as usize) else {
        let bg = CreateSolidBrush(WINDOW_BG);
        FillRect(di.hDC, &di.rcItem, bg);
        DeleteObject(bg);
        return;
    };
    let dc = di.hDC;
    let r = di.rcItem;
    let d = GetDpiForWindow(di.hwndItem).max(96) as i32;
    let s = |v: i32| v * d / 96;
    let bg = CreateSolidBrush(WINDOW_BG);
    FillRect(dc, &r, bg);
    DeleteObject(bg);
    let selected = di.itemState & ODS_SELECTED != 0;
    let inner = RECT { left: r.left, top: r.top + s(2), right: r.right, bottom: r.bottom - s(2) };
    if selected {
        let b = CreateSolidBrush(NAV_SELECTED);
        let p = CreatePen(PS_SOLID, 1, NAV_SELECTED);
        let ob = SelectObject(dc, b);
        let op = SelectObject(dc, p);
        RoundRect(dc, inner.left, inner.top, inner.right, inner.bottom, s(8), s(8));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
        // The blue marker on the left of the chosen screen.
        let mid = (inner.top + inner.bottom) / 2;
        let bar = CreateSolidBrush(ACCENT);
        let p = CreatePen(PS_SOLID, 1, ACCENT);
        let ob = SelectObject(dc, bar);
        let op = SelectObject(dc, p);
        RoundRect(dc, inner.left, mid - s(8), inner.left + s(3), mid + s(8), s(3), s(3));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(bar);
        DeleteObject(p);
    }
    draw_icon(dc, page, inner.left + s(12), (inner.top + inner.bottom) / 2 - s(8), s(16));
    let font = ui_font(d, 14, if selected { 600 } else { 400 });
    let of = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, TEXT);
    let mut tr = RECT { left: inner.left + s(40), top: inner.top, right: inner.right - s(4), bottom: inner.bottom };
    let mut t: Vec<u16> = PAGES.get(page).copied().unwrap_or("").encode_utf16().collect();
    DrawTextW(dc, t.as_mut_ptr(), t.len() as i32, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
    SelectObject(dc, of);
    DeleteObject(font);
    if di.itemState & ODS_FOCUS != 0 && GetFocus() == di.hwndItem {
        DrawFocusRect(dc, &inner);
    }
}

/// The mockup's 16 px line icons, drawn with GDI.
unsafe fn draw_icon(dc: HDC, page: usize, x: i32, y: i32, size: i32) {
    let u = |v: f64| (v * size as f64 / 16.0).round() as i32;
    let pen = CreatePen(PS_SOLID, (size / 12).max(1), TEXT);
    let op = SelectObject(dc, pen);
    let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let rect = |l: f64, t: f64, r: f64, b: f64| {
        RoundRect(dc, x + u(l), y + u(t), x + u(r), y + u(b), u(2.0), u(2.0));
    };
    let line = |pts: &[(f64, f64)]| {
        if let Some((fx, fy)) = pts.first() {
            MoveToEx(dc, x + u(*fx), y + u(*fy), std::ptr::null_mut());
            for (px, py) in &pts[1..] {
                LineTo(dc, x + u(*px), y + u(*py));
            }
        }
    };
    let circle = |cx: f64, cy: f64, r: f64| {
        Ellipse(dc, x + u(cx - r), y + u(cy - r), x + u(cx + r), y + u(cy + r));
    };
    match page {
        P_OVERVIEW => {
            rect(1.5, 1.5, 7.0, 7.0);
            rect(9.0, 1.5, 14.5, 7.0);
            rect(1.5, 9.0, 7.0, 14.5);
            rect(9.0, 9.0, 14.5, 14.5);
        }
        P_ACTIVITY => {
            line(&[(4.0, 11.5), (4.0, 6.0), (6.0, 2.5), (10.0, 2.5), (12.0, 6.0), (12.0, 11.5)]);
            line(&[(2.5, 11.5), (13.5, 11.5)]);
            line(&[(6.5, 13.5), (9.5, 13.5)]);
        }
        P_MEMORY => {
            rect(1.5, 4.0, 14.5, 11.0);
            for i in 0..4 {
                let xx = 4.0 + i as f64 * 3.0;
                line(&[(xx, 11.0), (xx, 13.5)]);
            }
        }
        P_CPU => {
            rect(3.5, 3.5, 12.5, 12.5);
            rect(6.0, 6.0, 10.0, 10.0);
            for v in [6.0, 10.0] {
                line(&[(v, 1.0), (v, 3.5)]);
                line(&[(v, 12.5), (v, 15.0)]);
                line(&[(1.0, v), (3.5, v)]);
                line(&[(12.5, v), (15.0, v)]);
            }
        }
        P_NETWORK => {
            line(&[(5.0, 13.0), (5.0, 3.0)]);
            line(&[(2.5, 5.5), (5.0, 3.0), (7.5, 5.5)]);
            line(&[(11.0, 3.0), (11.0, 13.0)]);
            line(&[(8.5, 10.5), (11.0, 13.0), (13.5, 10.5)]);
        }
        P_DISKS => {
            rect(1.5, 4.5, 14.5, 11.5);
            line(&[(4.0, 8.0), (8.0, 8.0)]);
            circle(11.5, 8.0, 0.8);
        }
        P_DISPLAY => {
            rect(1.5, 2.5, 14.5, 11.5);
            rect(10.0, 4.0, 13.0, 10.0);
            line(&[(5.5, 14.0), (10.5, 14.0)]);
        }
        P_HELP => {
            circle(8.0, 8.0, 6.5);
            line(&[(6.2, 6.4), (7.0, 5.2), (9.0, 5.2), (9.8, 6.4), (8.0, 8.4), (8.0, 9.6)]);
            circle(8.0, 11.8, 0.5);
        }
        P_ABOUT => {
            circle(8.0, 8.0, 6.5);
            line(&[(8.0, 7.2), (8.0, 11.2)]);
            circle(8.0, 4.9, 0.5);
        }
        _ => {
            circle(8.0, 8.0, 2.3);
            for (a, b, c, d2) in [(8.0, 1.5, 8.0, 3.5), (8.0, 12.5, 8.0, 14.5), (1.5, 8.0, 3.5, 8.0), (12.5, 8.0, 14.5, 8.0),
                (3.4, 3.4, 4.8, 4.8), (11.2, 11.2, 12.6, 12.6), (3.4, 12.6, 4.8, 11.2), (11.2, 4.8, 12.6, 3.4)] {
                line(&[(a, b), (c, d2)]);
            }
        }
    }
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(pen);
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
        WM_MEASUREITEM => {
            let mi = &mut *(lp as *mut MEASUREITEMSTRUCT);
            mi.itemHeight = if mi.itemID as usize == SPACER { 1 } else { (40 * GetDpiForWindow(hwnd).max(96) / 96) as u32 };
            1
        }
        WM_DRAWITEM => {
            let di = &*(lp as *const DRAWITEMSTRUCT);
            if di.CtlID == ID_NAV as u32 {
                draw_nav_item(di);
                return 1;
            }
            0
        }
        WM_CTLCOLORLISTBOX => {
            if lp as HWND == GetDlgItem(hwnd, ID_NAV) {
                return nav_brush() as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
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
            mm.ptMinTrackSize = POINT { x: 820 * d / 96, y: 520 * d / 96 };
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

fn nav_brush() -> HBRUSH {
    use std::sync::OnceLock;
    static B: OnceLock<usize> = OnceLock::new();
    // SAFETY: one brush for the whole run.
    *B.get_or_init(|| unsafe { CreateSolidBrush(WINDOW_BG) } as usize) as HBRUSH
}

fn brush(color: u32) -> HBRUSH {
    use std::sync::OnceLock;
    static PANEL_B: OnceLock<usize> = OnceLock::new();
    static CARD_B: OnceLock<usize> = OnceLock::new();
    // SAFETY: two brushes for the whole run.
    let cell = if color == CARD { &CARD_B } else { &PANEL_B };
    *cell.get_or_init(|| unsafe { CreateSolidBrush(color) } as usize) as HBRUSH
}

// ---- The panel: background, cards, painted screens, scrolling ----

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            super::ui_event(super::UiEvent::Command(id, code));
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let dc = wp as HDC;
            let flags = GetWindowLongPtrW(lp as HWND, GWLP_USERDATA);
            let bg = if flags & 1 != 0 { CARD } else { PANEL };
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, if flags & 2 != 0 { MUTED } else { TEXT });
            SetBkColor(dc, bg);
            brush(bg) as LRESULT
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xFFFF) as i16 as i32;
            let d = GetDpiForWindow(hwnd).max(96) as i32;
            super::ui_event(super::UiEvent::Scroll(-delta * 60 * d / 96 / 120));
            0
        }
        WM_VSCROLL => {
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_ALL;
            GetScrollInfo(hwnd, SB_VERT, &mut si);
            let d = GetDpiForWindow(hwnd).max(96) as i32;
            let pos = match (wp & 0xFFFF) as i32 {
                x if x == SB_LINEUP => si.nPos - 40 * d / 96,
                x if x == SB_LINEDOWN => si.nPos + 40 * d / 96,
                x if x == SB_PAGEUP => si.nPos - si.nPage as i32,
                x if x == SB_PAGEDOWN => si.nPos + si.nPage as i32,
                x if x == SB_THUMBTRACK || x == SB_THUMBPOSITION => si.nTrackPos,
                x if x == SB_TOP => 0,
                x if x == SB_BOTTOM => si.nMax,
                _ => si.nPos,
            };
            super::ui_event(super::UiEvent::ScrollTo(pos));
            0
        }
        WM_LBUTTONDOWN => {
            let p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            if let Some(page) = hit(hwnd, p) {
                super::ui_event(super::UiEvent::Nav(page));
            }
            0
        }
        WM_SETCURSOR => {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            ScreenToClient(hwnd, &mut p);
            if (lp & 0xFFFF) as u32 == HTCLIENT && hit(hwnd, p).is_some() {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

struct OverviewGeo {
    cards: [RECT; 4],
    disks: RECT,
    alerts: RECT,
    display_button: RECT,
}

fn overview_geo(wd: i32, ht: i32, d: i32) -> OverviewGeo {
    let s = |v: i32| v * d / 96;
    let x0 = s(28);
    let cw = wd - s(56);
    let gap = s(16);
    let top = s(8 + 24 + 52);
    // Four cards across, as in the mockup; two by two on narrow windows.
    let cols = if cw >= s(760) { 4 } else { 2 };
    let card_w = (cw - gap * (cols - 1)) / cols;
    let card_h = s(176);
    let mut cards = [RECT { left: 0, top: 0, right: 0, bottom: 0 }; 4];
    for (i, c) in cards.iter_mut().enumerate() {
        let col = i as i32 % cols;
        let row = i as i32 / cols;
        let l = x0 + col * (card_w + gap);
        let t = top + row * (card_h + gap);
        *c = RECT { left: l, top: t, right: l + card_w, bottom: t + card_h };
    }
    let below = cards[3].bottom + gap;
    let bottom = (ht - s(24)).max(below + s(140));
    let split = x0 + (cw - gap) * 2 / 3;
    OverviewGeo {
        cards,
        disks: RECT { left: x0, top: below, right: split, bottom },
        alerts: RECT { left: split + gap, top: below, right: x0 + cw, bottom },
        display_button: RECT { left: x0 + cw - s(130), top: s(8 + 26), right: x0 + cw, bottom: s(8 + 26 + 32) },
    }
}

/// Which screen a click on a painted card opens.
unsafe fn hit(hwnd: HWND, p: POINT) -> Option<usize> {
    if PAGE.with(|x| x.get()) != P_OVERVIEW {
        return None;
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let g = overview_geo(rc.right, rc.bottom, GetDpiForWindow(hwnd).max(96) as i32);
    let targets = [
        (g.cards[0], P_CPU),
        (g.cards[1], P_MEMORY),
        (g.cards[2], P_NETWORK),
        (g.cards[3], P_DISKS),
        (g.disks, P_DISKS),
        (g.alerts, P_ACTIVITY),
        (g.display_button, P_DISPLAY),
    ];
    targets.iter().find(|(r, _)| PtInRect(r, p) != 0).map(|(_, pg)| *pg)
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    if rc.right > 0 && rc.bottom > 0 {
        let d = GetDpiForWindow(hwnd).max(96) as i32;
        let c = Canvas::begin(hdc, rc, d);
        let s = |v: i32| c.s(v);
        // The panel: lighter than the window, with a rounded top-left corner.
        c.fill(rc, WINDOW_BG);
        c.card(RECT { left: 0, top: s(8), right: rc.right + s(16), bottom: rc.bottom + s(16) }, PANEL, BORDER, 1);
        let page = PAGE.with(|x| x.get());
        let scroll = if painted(page) || page == P_ACTIVITY { 0 } else { SCROLL.with(|x| x.get()) };
        c.text(c.title, TEXT, RECT { left: s(28), top: s(8 + 24) - scroll, right: rc.right - s(28), bottom: s(8 + 24 + 40) - scroll }, PAGES[page], 0);
        CARDS.with(|cards| {
            for (_, r) in cards.borrow().iter() {
                c.card(*r, CARD, BORDER, 1);
            }
        });
        let view = VIEW.with(|v| v.try_borrow().map(|g| g.clone()).unwrap_or_default());
        match page {
            P_OVERVIEW => overview(&c, &view, rc),
            P_MEMORY | P_CPU | P_NETWORK => metric_page(&c, &view, rc, page),
            P_DISKS => disks_page(&c, &view, rc),
            P_ACTIVITY => {
                c.text(c.body, MUTED, RECT { left: s(28), top: s(8 + 24 + 40) - s(10), right: rc.right - s(220), bottom: s(8 + 24 + 52) },
                    "Every storage, memory and CPU alert, newest first. Pick one to see what happened.", 0);
            }
            P_ABOUT => {
                let icon = super::util::app_icon(s(48), s(48), false);
                if !icon.is_null() {
                    DrawIconEx(c.dc, s(28 + 18), s(8 + 24 + 52 + 24) - scroll, icon, s(48), s(48), 0, std::ptr::null_mut(), DI_NORMAL);
                    DestroyIcon(icon);
                }
            }
            _ => {}
        }
        c.end(hdc);
    }
    EndPaint(hwnd, &ps);
}

fn hist(v: &View, f: fn(&(f64, f64, f64, f64)) -> f64) -> Vec<f64> {
    v.hist.iter().map(f).collect()
}

/// label, big number, small line, graph values, graph top, colour.
type OverviewCard<'a> = (&'a str, String, String, Vec<f64>, Option<f64>, u32);

unsafe fn overview(c: &Canvas, v: &View, rc: RECT) {
    let s = |x: i32| c.s(x);
    let g = overview_geo(rc.right, rc.bottom, c.d);
    c.button(g.display_button, "Display modes");
    let upd = format!("Updates every {} s", v.refresh_secs.max(1));
    let uw = c.measure(c.small, &upd);
    c.text(c.small, MUTED, RECT { left: g.display_button.left - uw - s(14), top: g.display_button.top, right: g.display_button.left - s(10), bottom: g.display_button.bottom },
        &upd, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    let Some(snap) = &v.snap else {
        c.text(c.body, MUTED, RECT { left: s(28), top: g.cards[0].top, right: rc.right, bottom: g.cards[0].top + s(24) }, "Reading your PC...", 0);
        return;
    };
    let main_disk = snap.volumes.iter().find(|x| x.id.eq_ignore_ascii_case("C:")).or(snap.volumes.first());
    let cards: [OverviewCard; 4] = [
        ("CPU", format::percent(snap.cpu_percent), "All processor cores together".into(), hist(v, |h| h.0), Some(100.0), CPU_BLUE),
        ("Free RAM", format::bytes(snap.mem_free()), format!("{} of {} in use ({})", format::bytes(snap.mem_used), format::bytes(snap.mem_total), format::percent(snap.mem_percent())), hist(v, |h| h.1), Some(100.0), RAM_PURPLE),
        ("Network", format!("\u{2193} {}", format::mbps(snap.net_down_bps)), format!("down  \u{b7}  \u{2191} {} up", format::mbps(snap.net_up_bps)), hist(v, |h| h.2), None, NET_ORANGE),
        (
            "Disk",
            main_disk.map(|x| format::bytes(x.free)).unwrap_or_else(|| "-".into()),
            main_disk.map(|x| format!("free of {} on {}", format::bytes(x.total), x.id)).unwrap_or_else(|| "No drives monitored".into()),
            Vec::new(),
            None,
            DISK_GREEN,
        ),
    ];
    for (i, (label, big, sub, values, max, color)) in cards.iter().enumerate() {
        let r = g.cards[i];
        c.card(r, CARD, BORDER, 1);
        let ix = r.left + s(16);
        let iw = r.right - r.left - s(32);
        c.text(c.small, MUTED, RECT { left: ix, top: r.top + s(14), right: ix + iw, bottom: r.top + s(32) }, label, 0);
        c.text(c.big, *color, RECT { left: ix, top: r.top + s(32), right: ix + iw, bottom: r.top + s(74) }, big, 0);
        c.text(c.small, MUTED, RECT { left: ix, top: r.top + s(76), right: ix + iw, bottom: r.top + s(94) }, sub, 0);
        let gr = RECT { left: ix, top: r.top + s(104), right: ix + iw, bottom: r.bottom - s(14) };
        if i == 3 {
            if let Some(dk) = main_disk {
                c.bar(ix, gr.top + s(20), iw, dk.used_percent(), v.disk_limit, *color);
                c.text(c.small, MUTED, RECT { left: ix, top: gr.top + s(34), right: ix + iw, bottom: gr.top + s(52) }, &format!("{} used", format::percent(dk.used_percent())), 0);
            }
        } else {
            c.area(gr, values, *max, *color);
        }
    }
    // Every monitored drive. The free space is drawn first on the right, so
    // a long name (a Google Drive folder, say) is the part that gets cut.
    let r = g.disks;
    c.card(r, CARD, BORDER, 1);
    c.text(c.h2, TEXT, RECT { left: r.left + s(16), top: r.top + s(14), right: r.right - s(16), bottom: r.top + s(38) }, "Drives", 0);
    let mut y = r.top + s(48);
    let iw = r.right - r.left - s(32);
    for vol in &snap.volumes {
        if y + s(36) > r.bottom {
            break;
        }
        let right = format!("{} free of {}", format::bytes(vol.free), format::bytes(vol.total));
        let rw = c.measure(c.body, &right);
        c.text(c.body, MUTED, RECT { left: r.right - s(16) - rw, top: y, right: r.right - s(16), bottom: y + s(20) }, &right, DT_RIGHT | DT_SINGLELINE);
        c.text(c.body, TEXT, RECT { left: r.left + s(16), top: y, right: r.right - s(28) - rw, bottom: y + s(20) }, &vol.label, 0);
        c.bar(r.left + s(16), y + s(24), iw, vol.used_percent(), v.disk_limit, DISK_GREEN);
        y += s(42);
    }
    if snap.volumes.is_empty() {
        c.text(c.body, MUTED, RECT { left: r.left + s(16), top: y, right: r.right, bottom: y + s(20) }, "No drives monitored. Turn them on in Settings.", 0);
    }
    // Alerts: what is over a limit right now, and the newest alert.
    let r = g.alerts;
    c.card(r, CARD, BORDER, 1);
    c.text(c.h2, TEXT, RECT { left: r.left + s(16), top: r.top + s(14), right: r.right - s(16), bottom: r.top + s(38) }, "Alerts", 0);
    // A short title and the limit on the line under it, so neither is cut
    // in the narrow Alerts card.
    let mut over: Vec<(String, String)> = Vec::new();
    if v.mem_on && snap.mem_percent() > v.mem_limit as f64 {
        over.push((format!("Memory {}", format::percent(snap.mem_percent())), format!("Over your {}% limit", v.mem_limit)));
    }
    if v.cpu_on && snap.cpu_percent > v.cpu_limit as f64 {
        over.push((format!("CPU {}", format::percent(snap.cpu_percent)), format!("Over your {}% limit", v.cpu_limit)));
    }
    if v.disk_on {
        for vol in snap.volumes.iter().filter(|x| x.used_percent() > v.disk_limit as f64) {
            over.push((format!("{} {} full", vol.id, format::percent(vol.used_percent())), format!("Over your {}% limit", v.disk_limit)));
        }
    }
    let mut y = r.top + s(48);
    let box_ = |y: i32, bg: u32, dot: u32, t: &str, sub: &str| {
        let b = RECT { left: r.left + s(16), top: y, right: r.right - s(16), bottom: y + s(54) };
        c.round(b, bg, s(6));
        c.circle(b.left + s(18), b.top + s(18), s(7), dot, dot);
        c.text(c.strong, TEXT, RECT { left: b.left + s(34), top: b.top + s(8), right: b.right - s(8), bottom: b.top + s(28) }, t, 0);
        c.text(c.small, MUTED, RECT { left: b.left + s(34), top: b.top + s(28), right: b.right - s(8), bottom: b.bottom - s(4) }, sub, 0);
    };
    if over.is_empty() {
        box_(y, OK_BG, DISK_GREEN, "All within your limits", "Memory, CPU and drives are fine.");
        y += s(62);
    } else {
        for (t, sub) in over.iter().take(2) {
            box_(y, WARN_BG, WARN_FG, t, sub);
            y += s(62);
        }
    }
    if let Some((t, at)) = v.recent.first() {
        if y + s(40) < r.bottom {
            c.text(c.small, MUTED, RECT { left: r.left + s(16), top: y + s(4), right: r.right - s(16), bottom: y + s(22) }, &format!("Last alert, {}", local_time_text(*at)), 0);
            // Up to three lines, so a long alert title is not cut off.
            let bottom = (y + s(22) + s(60)).min(r.bottom - s(8));
            c.text(c.body, TEXT, RECT { left: r.left + s(16), top: y + s(22), right: r.right - s(16), bottom }, t, DT_WORDBREAK | DT_END_ELLIPSIS);
        }
    }
}

unsafe fn metric_page(c: &Canvas, v: &View, rc: RECT, page: usize) {
    let s = |x: i32| c.s(x);
    let Some(snap) = &v.snap else { return };
    let x0 = s(28);
    let cw = rc.right - s(56);
    let top = s(8 + 24 + 52);
    let head = RECT { left: x0, top, right: x0 + cw, bottom: top + s(120) };
    c.card(head, CARD, BORDER, 1);
    let (big, sub, color, pct, limit, values, max, label) = match page {
        P_MEMORY => (format::bytes(snap.mem_free()), format!("free  \u{b7}  {} of {} in use", format::bytes(snap.mem_used), format::bytes(snap.mem_total)),
            RAM_PURPLE, Some(snap.mem_percent()), v.mem_limit, hist(v, |h| h.1), Some(100.0), format!("Memory use: alert above {}%", v.mem_limit)),
        P_CPU => (format::percent(snap.cpu_percent), "all processor cores together".to_string(), CPU_BLUE, Some(snap.cpu_percent), v.cpu_limit,
            hist(v, |h| h.0), Some(100.0), format!("CPU use: alert when above {}% for 1 minute", v.cpu_limit)),
        _ => (format!("\u{2193} {}", format::mbps(snap.net_down_bps)), format!("down  \u{b7}  \u{2191} {} up", format::mbps(snap.net_up_bps)),
            NET_ORANGE, None, 0, hist(v, |h| h.2), None, "Download speed. There are no network alerts.".to_string()),
    };
    c.text(c.big, color, RECT { left: x0 + s(20), top: top + s(18), right: x0 + cw, bottom: top + s(60) }, &big, 0);
    c.text(c.body, MUTED, RECT { left: x0 + s(20), top: top + s(62), right: x0 + cw - s(20), bottom: top + s(82) }, &sub, 0);
    if let Some(p) = pct {
        c.bar(x0 + s(20), top + s(92), cw - s(40), p, limit, color);
    }
    let graph = RECT { left: x0, top: head.bottom + s(16), right: x0 + cw, bottom: (rc.bottom - s(24)).max(head.bottom + s(120)) };
    c.card(graph, CARD, BORDER, 1);
    c.text(c.strong, TEXT, RECT { left: graph.left + s(20), top: graph.top + s(14), right: graph.right - s(20), bottom: graph.top + s(34) }, &label, 0);
    c.text(c.small, MUTED, RECT { left: graph.left + s(20), top: graph.top + s(34), right: graph.right - s(20), bottom: graph.top + s(52) },
        &format!("The last {} readings", v.hist.len()), 0);
    let inner = RECT { left: graph.left + s(20), top: graph.top + s(60), right: graph.right - s(20), bottom: graph.bottom - s(20) };
    if page == P_NETWORK {
        let half = (inner.bottom - inner.top) / 2;
        c.area(RECT { bottom: inner.top + half - s(8), ..inner }, &values, max, color);
        c.text(c.small, MUTED, RECT { left: inner.left, top: inner.top + half, right: inner.right, bottom: inner.top + half + s(18) }, "Upload speed", 0);
        c.area(RECT { top: inner.top + half + s(22), ..inner }, &hist(v, |h| h.3), None, CPU_BLUE);
    } else {
        c.area(inner, &values, max, color);
    }
}

unsafe fn disks_page(c: &Canvas, v: &View, rc: RECT) {
    let s = |x: i32| c.s(x);
    let x0 = s(28);
    let cw = rc.right - s(56);
    let mut y = s(8 + 24 + 52);
    let Some(snap) = &v.snap else { return };
    for vol in &snap.volumes {
        if y + s(80) > rc.bottom - s(150) {
            break;
        }
        let r = RECT { left: x0, top: y, right: x0 + cw, bottom: y + s(72) };
        c.card(r, CARD, BORDER, 1);
        let right = format!("{} free of {}", format::bytes(vol.free), format::bytes(vol.total));
        let rw = c.measure(c.body, &right);
        c.text(c.body, MUTED, RECT { left: r.right - s(20) - rw, top: r.top + s(14), right: r.right - s(20), bottom: r.top + s(34) }, &right, DT_RIGHT | DT_SINGLELINE);
        c.text(c.strong, TEXT, RECT { left: r.left + s(20), top: r.top + s(14), right: r.right - s(32) - rw, bottom: r.top + s(34) }, &vol.label, 0);
        c.bar(r.left + s(20), r.top + s(44), cw - s(40), vol.used_percent(), v.disk_limit, DISK_GREEN);
        y += s(84);
    }
    if snap.volumes.is_empty() {
        c.text(c.body, MUTED, RECT { left: x0, top: y, right: x0 + cw, bottom: y + s(20) }, "No drives monitored. Turn them on in Settings.", 0);
        y += s(32);
    }
    let r = RECT { left: x0, top: y + s(8), right: x0 + cw, bottom: y + s(8) + s(110) };
    c.card(r, CARD, BORDER, 1);
    c.text(c.h2, TEXT, RECT { left: r.left + s(20), top: r.top + s(16), right: r.right - s(20), bottom: r.top + s(40) }, "Sudden growth alerts", 0);
    c.text(c.body, TEXT, RECT { left: r.left + s(20), top: r.top + s(46), right: r.right - s(20), bottom: r.top + s(66) }, &v.spike_text, 0);
    c.text(c.small, MUTED, RECT { left: r.left + s(20), top: r.top + s(72), right: r.right - s(20), bottom: r.top + s(92) },
        &format!("A drive fuller than {}% also alerts. Change these, or which drives are watched, in Settings.", v.disk_limit), 0);
}
