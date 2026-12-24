//! The main window, drawn to look like the mockup: a title bar of its own
//! (so its text and icon can be larger than Windows'), a list of screens on
//! the left with icons and a marker on the chosen one, and the chosen screen
//! on the right on a light panel with white cards.
//!
//! Screens with numbers and graphs are painted; their lists (processes,
//! drives, folders, alerts) are owner-drawn list boxes with rows in
//! alternating colours. Screens with settings use ordinary Windows controls
//! laid out in cards from a table, and scroll when the window is short.
//! Runs only on the UI thread.

use std::cell::{Cell, RefCell};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{SetScrollInfo, DRAWITEMSTRUCT, MEASUREITEMSTRUCT, NMHDR};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, GetKeyState, TrackMouseEvent, TME_HOVER, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, VK_BACK, VK_ADD, VK_CONTROL, VK_DELETE, VK_DOWN, VK_OEM_MINUS, VK_OEM_PLUS, VK_SUBTRACT, VK_UP, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::activity::{self, Action, Entry, Suggestion};
use monitor_core::chart;
use monitor_core::folders::{self, Totals};
use monitor_core::settings::{DisplayMode, Edge, Metric, Settings, TrayShows, REFRESH_CHOICES, SPIKE_WINDOWS};
use monitor_core::tasks::{self, CpuRow, Group, KillAction};
use monitor_core::{format, picks, sensors, Snapshot, Volume};

use super::style::*;
use super::util::{local_time_text, w};
use super::activitypage::{self, ID_RANGE, ID_TAB};
use super::{proctip, welcome};

// ---- Sizes at 96 DPI: the left list and the title bar, half again as large
// as Windows' own (Arif, 23 Dec) ----
const NAV_W: i32 = 272;
/// A row of the left list; shorter only when the window can't hold them all.
const NAV_ITEM: i32 = 52;
const NAV_ITEM_MIN: i32 = 32;
/// The separator, icon and two-line name under the left list.
const NAV_FONT: i32 = 21;
const NAV_ICON: i32 = 24;
const CAP_H: i32 = 48;
const CAP_ICON: i32 = 24;
const CAP_FONT: i32 = 18;
const CAP_BTN_W: i32 = 69;
const WM_MOUSEHOVER: u32 = 0x02A1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_NCMOUSELEAVE: u32 = 0x02A2;
/// Display modes: the narrowest the choices can be, the preview beside them,
/// and the height of the preview when it has to sit on top instead.
const CHOICES_MIN: i32 = 464;
const SIDE_MIN: i32 = 200;
const SIDE_MAX: i32 = 440;
const TOP_PREVIEW: i32 = 240;

const CLASS: &str = "MecresResourceMonitorMain2";
const PANEL_CLASS: &str = "MecresResourceMonitorPanelHost";

pub const N_PAGES: usize = 11;
pub const PAGES: [&str; N_PAGES] = [
    "Overview", "Activity", "Memory", "CPU", "GPU", "Network", "Disks", "Display modes", "Help and support", "About", "Settings",
];
/// Page names as sent in usage events (identifiers, same order as PAGES).
pub const PAGE_IDS: [&str; N_PAGES] =
    ["overview", "activity", "memory", "cpu", "gpu", "network", "disks", "display", "help", "about", "settings"];
pub const P_OVERVIEW: usize = 0;
pub const P_ACTIVITY: usize = 1;
pub const P_MEMORY: usize = 2;
pub const P_CPU: usize = 3;
pub const P_GPU: usize = 4;
pub const P_NETWORK: usize = 5;
pub const P_DISKS: usize = 6;
pub const P_DISPLAY: usize = 7;
pub const P_HELP: usize = 8;
pub const P_ABOUT: usize = 9;
pub const P_SETTINGS: usize = 10;

/// The screens in the left list. Help, About and Settings sit at the
/// bottom, as in the mockup: a blank item (None) pushes them down. GPU is
/// listed only while "Show GPU" is on (Arif, 21 Dec).
fn nav_items(gpu: bool) -> Vec<Option<usize>> {
    let mut v: Vec<Option<usize>> = (0..P_HELP).filter(|p| gpu || *p != P_GPU).map(Some).collect();
    v.push(None);
    v.extend((P_HELP..N_PAGES).map(Some));
    v
}

fn painted(p: usize) -> bool {
    matches!(p, P_OVERVIEW | P_MEMORY | P_CPU | P_GPU | P_NETWORK | P_DISKS)
}

pub const ID_NAV: i32 = 200;
pub const ID_LIST: i32 = 202;
pub const ID_DETAILS: i32 = 203;
pub const ID_DRIVE_FILTER: i32 = 204;
pub const ID_SUGGEST1: i32 = 205;
pub const ID_SUGGEST2: i32 = 206;
pub const ID_MEM_LIST: i32 = 210;
pub const ID_CPU_LIST: i32 = 211;
pub const ID_NET_LIST: i32 = 215;
pub const ID_END_TASK: i32 = 212;
pub const ID_KILL: i32 = 213;
pub const ID_KILL_TREE: i32 = 214;
pub const ID_SHOW_ALL: i32 = 215;
pub const ID_DRIVES: i32 = 220;
pub const ID_FOLDERS: i32 = 221;
pub const ID_FOLDER_UP: i32 = 222;
const ID_FOLDER_PATH: i32 = 223;
const ID_FOLDER_STATUS: i32 = 224;
pub const ID_MODE_WIDGET: i32 = 300;
pub const ID_MODE_TASKBAR: i32 = 301;
pub const ID_MODE_STRIP: i32 = 302;
pub const ID_ONTOP: i32 = 310;
pub const ID_CLICK: i32 = 311;
pub const ID_OPACITY: i32 = 312;
pub const ID_TB_CPU: i32 = 320; // +0..5 in METRICS order
pub const ID_EDGE: i32 = 330;
pub const ID_WIDTH: i32 = 331;
pub const ID_MONITOR: i32 = 332;
pub const ID_SHOW_CPU: i32 = 340; // +0..5: what the widget and strip show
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
/// The - and + beside a number: STEP_BASE + 2 * (its place in STEPPED), + 1 for +.
pub const STEP_BASE: i32 = 600;
pub const STEPPED: [i32; 4] = [ID_MEM_LIMIT, ID_CPU_LIMIT, ID_DISK_LIMIT, ID_SPIKE_GB];
pub const ID_MEMSPIKE: i32 = 419;
pub const ID_CPUSPIKE: i32 = 420;
pub const ID_SHARE: i32 = 430;
pub const ID_PAUSE_ALERTS: i32 = 445;
pub const ID_OPEN_DISKS: i32 = 441;
pub const ID_SHOW_GPU: i32 = 442;
pub const ID_SHOW_TEMP: i32 = 443;
const ID_GPU_NOTE: i32 = 444;
const ID_TEMP_NOTE: i32 = 445;
pub const ID_AUTO_UPDATE: i32 = 450;
pub const ID_BETA: i32 = 451;
pub const ID_CHECK_UPDATES: i32 = 452;
pub const ID_UPDATE_STATUS: i32 = 456;
pub const ID_SOURCE: i32 = 453;
const ID_ABOUT_VERSION: i32 = 454;
const ID_ABOUT_SCAN: i32 = 455;
pub const ID_SUPPORT: i32 = 460;
pub const ID_TICKETS_BTN: i32 = 465;
pub const ID_FEEDBACK: i32 = 461;
pub const ID_LIKE: i32 = 462;
pub const ID_DISLIKE: i32 = 463;

pub const METRICS: [Metric; 6] = [Metric::Cpu, Metric::Ram, Metric::Net, Metric::Disk, Metric::Gpu, Metric::Temp];
pub const OPACITIES: [u32; 4] = [100, 85, 70, 50];
pub const WIDTHS: [u32; 4] = [180, 240, 300, 360];
pub const TRAY_SHOWS: [TrayShows; 5] = [TrayShows::Cpu, TrayShows::Ram, TrayShows::Net, TrayShows::Temp, TrayShows::IconOnly];

const SS_NOPREFIX: u32 = 0x0080;
const SS_LEFT: u32 = 0;
const SS_ENDELLIPSIS: u32 = 0x4000;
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
pub const LBN_DBLCLK: u32 = 2;
pub const BN_CLICKED: u32 = 0;
pub const EN_KILLFOCUS: u32 = 0x0200;
const BM_SETCHECK: u32 = 0x00F1;
const ODS_SELECTED: u32 = 0x0001;
const ODS_FOCUS: u32 = 0x0010;

// Row flags kept in each list row's item data (bits 0..7), with a number
// above them (bits 8 and up: a bar length in thousandths).
const ROW_GROUP: isize = 1; // Memory: a row with processes under it.
const ROW_OPEN: isize = 2; // Memory: its processes are shown.
const ROW_CHILD: isize = 4; // Memory: a process under a group.
const ROW_OS: isize = 8; // Memory: the Windows row.
const ROW_NOTE: isize = 16; // Any list: a line of text, not an item.
const ROW_ON: isize = 1; // Drives: monitored. Bits 5-6: near or over the limit.
const ROW_DENIED: isize = 1; // Folders: couldn't be read.
const ROW_COUNTING: isize = 2; // Folders: still counting.
const ROW_LOOSE: isize = 4; // Folders: the files directly in it.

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
    /// Not part of the page now (options of a display mode not chosen).
    hidden: bool,
    /// On a white card.
    in_card: bool,
    page: usize,
    kind: Kind,
    id: i32,
    text: &'static str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// A white card behind some controls.
#[derive(Clone, Copy)]
struct CardSpec {
    page: usize,
    x: i32,
    y: i32,
    h: i32,
}

struct Layout {
    specs: Vec<Spec>,
    cards: Vec<CardSpec>,
    bottoms: [i32; N_PAGES],
}

/// Builds the settings-style pages row by row, as cards, like the mockup.
struct B {
    page: usize,
    y: i32,
    /// How far the current block is indented.
    indent: i32,
    /// The current block is not shown.
    hide: bool,
    /// The last card's top and height.
    last: (i32, i32),
    out: Layout,
}

impl B {
    fn page(&mut self, p: usize) {
        self.page = p;
        self.y = 0;
    }
    #[allow(clippy::too_many_arguments)]
    fn sp(&mut self, kind: Kind, id: i32, text: &'static str, x: i32, y: i32, w: i32, h: i32) {
        let x = if x >= 0 { x + self.indent } else { x };
        let in_card = y >= self.last.0 && y < self.last.0 + self.last.1;
        self.out.specs.push(Spec { hidden: self.hide, in_card, page: self.page, kind, id, text, x, y, w, h });
    }
    fn card(&mut self, h: i32) {
        self.last = (self.y, h);
        if !self.hide {
            self.out.cards.push(CardSpec { page: self.page, x: self.indent, y: self.y, h });
            self.out.bottoms[self.page] = self.out.bottoms[self.page].max(self.y + h);
        }
    }
    fn head(&mut self, t: &'static str) {
        if self.y > 0 {
            self.y += 12;
        }
        self.sp(Kind::Head, 0, t, 0, self.y, -1, 24);
        self.y += 30;
    }
    /// A check box with an optional grey line under it. `sub_id` names the
    /// line when the app changes its text.
    fn check_with(&mut self, id: i32, t: &'static str, sub_id: i32, sub: &'static str) {
        let h = if sub.is_empty() && sub_id == 0 { 44 } else { 60 };
        self.card(h);
        self.sp(Kind::Check, id, t, 16, self.y + 10, -1, 24);
        if h == 60 {
            self.sp(Kind::Sub, sub_id, sub, 37, self.y + 34, -1, 18);
        }
        self.y += h + 4;
    }
    fn check(&mut self, id: i32, t: &'static str, sub: &'static str) {
        self.check_with(id, t, 0, sub);
    }
    fn radio(&mut self, id: i32, t: &'static str, sub: &'static str) {
        self.card(60);
        self.sp(Kind::Radio, id, t, 16, self.y + 10, -1, 24);
        self.sp(Kind::Sub, 0, sub, 37, self.y + 34, -1, 18);
        self.y += 64;
    }
    fn combo(&mut self, id: i32, t: &'static str, sub: &'static str, items: &'static str, cw: i32) {
        self.card(60);
        self.sp(Kind::Label, 0, t, 16, self.y + 10, 0, 22);
        self.sp(Kind::Sub, 0, sub, 16, self.y + 32, 0, 18);
        self.sp(Kind::Combo, id, items, -(cw + 16), self.y + 14, cw, 300);
        self.y += 64;
    }
    fn number(&mut self, check: i32, t: &'static str, edit: i32, unit: &'static str) {
        self.card(48);
        self.sp(Kind::Check, check, t, 16, self.y + 12, 0, 24);
        let step = STEP_BASE + 2 * STEPPED.iter().position(|e| *e == edit).unwrap_or(0) as i32;
        self.sp(Kind::Button, step, "\u{2212}", -200, self.y + 9, 30, 30);
        self.sp(Kind::Edit, edit, "", -164, self.y + 11, 48, 26);
        self.sp(Kind::Button, step + 1, "+", -110, self.y + 9, 30, 30);
        self.sp(Kind::Label, 0, unit, -72, self.y + 15, 64, 20);
        self.y += 52;
    }
    fn button(&mut self, id: i32, label: &'static str, t: &'static str, sub: &'static str, bw: i32) {
        self.card(60);
        self.sp(Kind::Label, 0, t, 16, self.y + 10, 0, 22);
        self.sp(Kind::Sub, 0, sub, 16, self.y + 32, 0, 18);
        self.sp(Kind::Button, id, label, -(bw + 16), self.y + 14, bw, 32);
        self.y += 64;
    }
    /// Options shown, indented, only under the chosen display mode. A
    /// hidden block takes no room, but its controls still exist.
    fn block(&mut self, shown: bool, build: impl FnOnce(&mut B)) {
        let y = self.y;
        (self.indent, self.hide) = (24, !shown);
        build(self);
        (self.indent, self.hide, self.last) = (0, false, (0, 0));
        if shown {
            self.y += 8;
        } else {
            self.y = y;
        }
    }
    /// The six numbers, three to a row.
    fn metrics(&mut self, first: i32) {
        self.card(76);
        for (i, t) in ["CPU", "Memory", "Network", "Disk", "GPU", "Temperature"].iter().enumerate() {
            let (col, row) = (i as i32 % 3, i as i32 / 3);
            self.sp(Kind::Check, first + i as i32, t, 16 + col * 132, self.y + 10 + row * 30, 124, 24);
        }
        self.y += 80;
    }
}

const NEVER_SENT: &str = "Never sent: file, folder or app names, anything you type, or any personal or financial information.";
pub const GPU_OFF_NOTE: &str = "Adds a GPU screen, an Overview graph and a widget and taskbar choice.";
pub const TEMP_OFF_NOTE: &str = "Adds an Overview graph and a widget, taskbar and tray icon choice.";

/// Every control of the settings-style pages. `mode`: the chosen display,
/// whose options show under its choice. The order of the controls is the
/// same for every mode.
fn layout_table(mode: DisplayMode) -> Layout {
    let mut b = B { page: 0, y: 0, indent: 0, hide: false, last: (0, 0), out: Layout { specs: Vec::new(), cards: Vec::new(), bottoms: [0; N_PAGES] } };

    b.page(P_DISPLAY);
    b.head("How do you want to see your numbers?");
    // The widget and the strip share one choice of numbers: room is left for
    // it under whichever is chosen, and it is placed there at the end.
    const SHARED: i32 = 30 + 80 + 22;
    let mut shared_at = 0;
    b.radio(ID_MODE_WIDGET, "1 \u{b7} Desktop widget", "A small panel you can drag anywhere on the desktop.");
    b.block(mode == DisplayMode::Widget, |b| {
        b.check(ID_ONTOP, "Always on top", "Stays above other windows");
        b.check(ID_CLICK, "Click-through", "Clicks go to the window below. Ctrl+Shift+M turns it off.");
        b.combo(ID_OPACITY, "Opacity", "How see-through the widget is", "100%|85%|70%|50%", 120);
        if mode == DisplayMode::Widget {
            shared_at = b.y;
            b.y += SHARED;
        }
    });
    b.radio(ID_MODE_TASKBAR, "2 \u{b7} Taskbar readout", "One or two numbers on the taskbar, next to the clock.");
    b.block(mode == DisplayMode::Taskbar, |b| {
        b.sp(Kind::Head, 0, "Taskbar readout shows (pick up to two)", 0, b.y, -1, 24);
        b.y += 30;
        b.metrics(ID_TB_CPU);
        b.sp(Kind::Sub, 0, "Changes show at once. On a vertical taskbar, only the numbers show.", 0, b.y, -1, 18);
        b.y += 22;
    });
    b.radio(ID_MODE_STRIP, "3 \u{b7} Screen-edge strip", "Reserves a screen edge, so maximized windows don't cover it.");
    b.block(mode == DisplayMode::Sidebar, |b| {
        b.combo(ID_EDGE, "Edge", "Which side of the screen", "Left|Right", 120);
        b.combo(ID_WIDTH, "Width", "Wider fits longer drive names", "180 px|240 px|300 px|360 px", 120);
        b.combo(ID_MONITOR, "Display", "Which screen it sits on", "Main display", 180);
        if mode == DisplayMode::Sidebar {
            shared_at = b.y;
            b.y += SHARED;
        }
    });
    let end = b.y;
    b.y = shared_at;
    b.block(mode != DisplayMode::Taskbar, |b| {
        b.sp(Kind::Head, 0, "Widget and strip show", 0, b.y, -1, 24);
        b.y += 30;
        b.metrics(ID_SHOW_CPU);
        b.sp(Kind::Sub, 0, "GPU and temperature need turning on in Settings first.", 0, b.y, -1, 18);
        b.y += 22;
    });
    b.y = end;

    b.page(P_SETTINGS);
    b.head("General");
    b.combo(ID_REFRESH, "Update every", "How often the numbers refresh", "1 second|3 seconds|5 seconds|10 seconds", 140);
    b.check(ID_STARTUP, "Start with Windows", "Opens to the tray when you sign in");
    b.combo(ID_TRAY, "Tray icon shows", "The live number next to the clock", "CPU %|Memory %|Network|Temperature|Icon only", 140);
    b.head("GPU and temperature");
    b.check_with(ID_SHOW_GPU, "Show GPU use", ID_GPU_NOTE, GPU_OFF_NOTE);
    b.check_with(ID_SHOW_TEMP, "Show temperature", ID_TEMP_NOTE, TEMP_OFF_NOTE);
    b.head("Alerts");
    b.check(ID_NOTIFY, "Show Windows notifications", "When a limit below is crossed");
    b.button(ID_PAUSE_ALERTS, "Pause", "Pause alerts", "No notifications for 1 hour", 100);
    b.number(ID_MEM_ON, "Alert me when memory use goes above", ID_MEM_LIMIT, "%");
    b.number(ID_CPU_ON, "Alert me when CPU is above, 1 minute", ID_CPU_LIMIT, "%");
    b.number(ID_DISK_ON, "Alert me when a drive is fuller than", ID_DISK_LIMIT, "%");
    b.card(84);
    let y = b.y;
    b.sp(Kind::Check, ID_SPIKE_ON, "Storage spike: a folder suddenly grows", 16, y + 10, -1, 24);
    b.sp(Kind::Sub, 0, "Alert when it grows by", 37, y + 50, 140, 18);
    b.sp(Kind::Button, STEP_BASE + 6, "\u{2212}", 180, y + 44, 30, 30);
    b.sp(Kind::Edit, ID_SPIKE_GB, "", 214, y + 46, 48, 26);
    b.sp(Kind::Button, STEP_BASE + 7, "+", 266, y + 44, 30, 30);
    b.sp(Kind::Label, 0, "GB within", 304, y + 50, 70, 20);
    b.sp(Kind::Combo, ID_SPIKE_WIN, "30 seconds|1 minute|5 minutes", 378, y + 46, 130, 300);
    b.y += 88;
    b.check(ID_MEMSPIKE, "Memory spike", "Free RAM falls by 3 GB within a minute");
    b.check(ID_CPUSPIKE, "CPU spike", "CPU jumps by 50 points and stays up");
    b.sp(Kind::Sub, 0, "There are no network alerts.", 0, b.y + 2, -1, 18);
    b.y += 24;
    // The drive switches moved to the Disks screen, where people look for
    // them (Arif, 21 Dec). This points there.
    b.head("Drives to monitor");
    b.button(ID_OPEN_DISKS, "Open Disks", "Turn drives on or off", "Each drive has its own check box on the Disks screen.", 120);
    b.head("Privacy");
    b.check(ID_SHARE, "Share usage and diagnostic data", NEVER_SENT);

    b.page(P_HELP);
    b.head("Get help");
    b.button(ID_SUPPORT, "Contact support", "Send a support request", "We reply by email.", 150);
    b.button(ID_TICKETS_BTN, "My tickets", "Your support requests", "Replies from Mecres Support show here.", 170);
    b.button(ID_FEEDBACK, "Submit feedback", "Tell us what you think", "Ideas, bugs, anything you'd change.", 150);
    b.head("How is Mecres Resource Monitor working for you?");
    b.card(52);
    let y = b.y;
    b.sp(Kind::Button, ID_LIKE, "Happy", 12, y + 10, 96, 32);
    b.sp(Kind::Button, ID_DISLIKE, "Angry", 116, y + 10, 96, 32);
    b.y += 56;

    b.page(P_ABOUT);
    b.card(92);
    let y = b.y;
    // The name is painted beside the icon.
    b.sp(Kind::Sub, ID_ABOUT_VERSION, "", 94, y + 50, -1, 20);
    b.y += 96;
    b.head("Updates");
    b.check(ID_AUTO_UPDATE, "Install updates automatically", "New versions come from GitHub Releases");
    b.check(ID_BETA, "Get beta versions", "Try new features before everyone else");
    b.card(60);
    b.sp(Kind::Label, 0, "Check for updates", 16, b.y + 10, 0, 22);
    b.sp(Kind::Sub, ID_UPDATE_STATUS, "Checks GitHub for a new version", 16, b.y + 32, 0, 18);
    b.sp(Kind::Button, ID_CHECK_UPDATES, "Check now", -(120 + 16), b.y + 14, 120, 32);
    b.y += 64;
    b.head("Security");
    b.card(60);
    b.sp(Kind::Label, ID_ABOUT_SCAN, "", 16, b.y + 10, -1, 42);
    b.y += 64;
    b.head("Open source");
    b.button(ID_SOURCE, "View code", "The full code is public", "GNU AGPL 3.0, so anyone can check what the app does", 120);
    b.sp(Kind::Sub, 0, "\u{a9} 2026 Mecres LLC", 0, b.y + 8, -1, 18);
    b.y += 30;
    for p in 0..N_PAGES {
        b.out.bottoms[p] = b.out.bottoms[p].max(if p == b.page { b.y } else { 0 });
    }
    b.out
}

struct Ctl {
    page: usize,
    hwnd: HWND,
    id: i32,
    kind: Kind,
    hidden: bool,
    spec: (i32, i32, i32, i32),
}

/// One point of the graphs. GPU and temperature are NaN when not read.
#[derive(Clone, Copy, Default)]
pub struct Point {
    pub cpu: f64,
    pub mem: f64,
    pub down: f64,
    pub up: f64,
    pub gpu: f64,
    pub temp: f64,
}

/// What the painted screens draw. Kept apart from the app state so
/// painting never waits on it.
#[derive(Default, Clone)]
pub struct View {
    pub snap: Option<Snapshot>,
    pub hist: Vec<Point>,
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
    /// GPU and temperature are switched on (they may still be unreadable).
    pub show_gpu: bool,
    pub show_temp: bool,
    /// Why GPU or temperature shows no number ("This PC doesn't report...").
    pub gpu_note: String,
    pub temp_note: String,
    pub mem_graph: bool,
    /// Above the Memory and CPU lists: how many processes, and how many
    /// couldn't be read.
    pub proc_note: String,
    /// The person is an administrator but this copy isn't elevated.
    pub can_elevate: bool,
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
    static PAGE: Cell<usize> = const { Cell::new(0) };
    static SCROLL: Cell<i32> = const { Cell::new(0) };
    static CARDS: RefCell<Vec<RECT>> = const { RefCell::new(Vec::new()) };
    /// The open main window, for Tab handling in the message loop.
    pub static OPEN: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    /// The left list's items, for drawing them (None = the blank gap).
    static NAV: RefCell<Vec<Option<usize>>> = RefCell::new(nav_items(true));
    /// The lists that take shortcut keys: (memory, cpu, drives, folders).
    static LISTS: Cell<[HWND; 4]> = const { Cell::new([std::ptr::null_mut(); 4]) };
    /// Who each row of the memory and CPU lists is: (name, its processes).
    static PROC_ROWS: RefCell<[Vec<ProcRow>; 3]> = const { RefCell::new([Vec::new(), Vec::new(), Vec::new()]) };
    static NET: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    /// Display modes (set by layout): the three choice cards, where the
    /// preview goes, the chosen mode and the one the pointer is over.
    static CHOICES: Cell<[RECT; 3]> = const { Cell::new([RECT { left: 0, top: 0, right: 0, bottom: 0 }; 3]) };
    static PREVIEW: Cell<RECT> = const { Cell::new(RECT { left: 0, top: 0, right: 0, bottom: 0 }) };
    static PICKED: Cell<usize> = const { Cell::new(0) };
    static HOVERED: Cell<Option<usize>> = const { Cell::new(None) };
    static PANEL_HWND: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    /// The title bar button under the pointer, and the one pressed (HT codes).
    static CAP_HOT: Cell<u32> = const { Cell::new(0) };
    static CAP_DOWN: Cell<u32> = const { Cell::new(0) };
    /// Where the Disks screen's growth-alert line is drawn (set by layout).
    static DISK_LINE: Cell<i32> = const { Cell::new(0) };
}

pub fn set_view(v: View) {
    VIEW.with(|x| {
        if let Ok(mut g) = x.try_borrow_mut() {
            *g = v;
        }
    });
}

/// The page showing in the main window (painting and key handling read it).
pub fn current_page() -> usize {
    PAGE.with(|p| p.get())
}

/// A Network row: pid, start time, name, open connections, account.
pub struct NetRow {
    pub pid: u32,
    pub created: Option<u64>,
    pub name: String,
    pub user: Option<String>,
    pub count: u32,
    /// Who it talks to: a name or an address.
    pub address: String,
    /// Bytes per second; None when not measured.
    pub down: Option<u64>,
    pub up: Option<u64>,
}

/// A process row's name and process ids.
type ProcRow = Option<(String, Vec<u32>)>;

/// Who is in this row of the memory or CPU list.
pub fn proc_row(list: HWND, row: usize) -> Option<(String, Vec<u32>)> {
    let [mem, cpu, _, _] = LISTS.with(|l| l.get());
    let i = if list == mem { 0 } else if list == cpu { 1 } else if list == NET.with(|n| n.get()) { 2 } else { return None };
    PROC_ROWS.with(|r| r.borrow()[i].get(row).cloned().flatten())
}

/// Right-to-left Windows display language: the graph's close button goes
/// to the top left (Arif, 21 Dec).
fn rtl() -> bool {
    use std::sync::OnceLock;
    static RTL: OnceLock<bool> = OnceLock::new();
    // SAFETY: plain query.
    *RTL.get_or_init(|| sensors::is_rtl_language(unsafe { GetUserDefaultUILanguage() }))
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

/// One row of the Memory list: a group, or one process.
#[derive(Clone, Debug, PartialEq)]
pub struct MemRow {
    pub key: String,
    pub pid: Option<u32>,
    pub pids: Vec<u32>,
    pub group: bool,
}

pub struct Ui {
    pub hwnd: HWND,
    nav: HWND,
    panel: HWND,
    /// Activity's tabs (Disk, Memory, CPU) and ranges: radio buttons.
    tabs: [HWND; 3],
    ranges: [HWND; 3],
    drive_filter: HWND,
    list: HWND,
    details: HWND,
    sug: [HWND; 2],
    mem_list: HWND,
    cpu_list: HWND,
    kill_btns: [HWND; 3],
    /// The picked process is part of Windows: no buttons to end it.
    os_picked: std::cell::Cell<bool>,
    show_all: HWND,
    drives_list: HWND,
    folders_list: HWND,
    folder_up: HWND,
    folder_path: HWND,
    folder_status: HWND,
    ctls: Vec<Ctl>,
    cards: Vec<CardSpec>,
    bottoms: [i32; N_PAGES],
    font: HFONT,
    small: HFONT,
    head: HFONT,
    pub page: usize,
    /// The display mode whose options the Display modes screen shows.
    mode: DisplayMode,
    monitors_shown: usize,
    /// Every drive found, in list order.
    drives: Vec<String>,
    gpu_listed: bool,
    mem_graph: bool,
    drive_choices: Vec<String>,
    drive_picker: bool,
    sug_actions: Vec<Action>,
    mem_rows: Vec<Option<MemRow>>,
    cpu_rows: Vec<Option<(u32, Option<u64>)>>,
    net_list: HWND,
    net_rows: Vec<Option<(u32, Option<u64>)>>,
    /// Folder rows: Some(name) for a folder that can be opened.
    folder_rows: Vec<Option<String>>,
    folder_up_shown: bool,
    /// The Pause alerts button reads "Resume".
    paused_shown: bool,
    folders_shown: bool,
    /// The folder the list shows, to keep its scroll while it refreshes.
    shown_path: String,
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
        let ww = (1220 * d / 96).min(wa.right - wa.left);
        let wh = (800 * d / 96).min(wa.bottom - wa.top);
        // SWP_FRAMECHANGED: ask again for the frame, now without a caption.
        SetWindowPos(hwnd, std::ptr::null_mut(), wa.left + (wa.right - wa.left - ww) / 2,
            wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh, SWP_NOZORDER | SWP_FRAMECHANGED);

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
        // Lists with coloured rows: owner-drawn, fixed height, keeping their strings.
        let rows = (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32 | WS_VSCROLL | WS_TABSTOP | WS_GROUP;
        let btn = BS_PUSHBUTTON as u32 | WS_TABSTOP | WS_GROUP;
        // Each three are one group: Tab goes to the chosen one, the arrow
        // keys choose.
        let three = |id: i32, label: fn(usize) -> &'static str| {
            [0, 1, 2].map(|i| {
                let first = if i == 0 { WS_GROUP | WS_TABSTOP } else { 0 };
                let h = mk(panel, "BUTTON", label(i), (BS_AUTORADIOBUTTON | BS_PUSHLIKE) as u32 | first, 0, id + i as i32);
                SendMessageW(h, BM_SETCHECK, (i == 0) as usize, 0);
                h
            })
        };
        let tabs = three(ID_TAB, activitypage::tab_label);
        let ranges = three(ID_RANGE, activitypage::range_label);
        let drive_filter = mk(panel, "COMBOBOX", "", WS_TABSTOP | WS_GROUP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL, 0, ID_DRIVE_FILTER);
        let list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_LIST);
        let details = mk(panel, "EDIT", "", WS_TABSTOP | WS_GROUP | (ES_MULTILINE | ES_READONLY) as u32 | WS_VSCROLL, 0, ID_DETAILS);
        let sug = [mk(panel, "BUTTON", "", btn, 0, ID_SUGGEST1), mk(panel, "BUTTON", "", btn, 0, ID_SUGGEST2)];
        let mem_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_MEM_LIST);
        let cpu_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_CPU_LIST);
        let net_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_NET_LIST);
        let kill_btns = [
            mk(panel, "BUTTON", "End task", btn, 0, ID_END_TASK),
            mk(panel, "BUTTON", "Kill process (Del)", btn, 0, ID_KILL),
            mk(panel, "BUTTON", "Kill process tree (Shift+Del)", btn, 0, ID_KILL_TREE),
        ];
        let show_all = mk(panel, "BUTTON", "Show all processes", BS_AUTOCHECKBOX as u32 | WS_TABSTOP | WS_GROUP, 0, ID_SHOW_ALL);
        let drives_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_DRIVES);
        let folder_path = mk(panel, "STATIC", "", SS_LEFT | SS_NOPREFIX | SS_ENDELLIPSIS, 0, ID_FOLDER_PATH);
        let folder_up = mk(panel, "BUTTON", "Up one folder", btn, 0, ID_FOLDER_UP);
        let folder_status = mk(panel, "STATIC", "", SS_LEFT | SS_NOPREFIX | SS_ENDELLIPSIS, 0, ID_FOLDER_STATUS);
        let folders_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_FOLDERS);
        // Grey status line (user data bit 1).
        SetWindowLongPtrW(folder_status, GWLP_USERDATA, 2);
        // The details sit on a white card (bit 0).
        SetWindowLongPtrW(details, GWLP_USERDATA, 1);
        LISTS.with(|l| l.set([mem_list, cpu_list, drives_list, folders_list]));
        NET.with(|l| l.set(net_list));
        PANEL_HWND.with(|p| p.set(panel));
        let mode = DisplayMode::Widget;
        let table = layout_table(mode);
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
                Kind::Edit => {
                    // The storage spike takes halves, so it can't be digits only.
                    let digits = if sp.id == ID_SPIKE_GB { 0 } else { ES_NUMBER };
                    ("EDIT", (digits | ES_CENTER) as u32 | WS_TABSTOP | WS_GROUP | WS_BORDER, 0)
                }
                Kind::Button => ("BUTTON", btn, 0),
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
            // User data bit 0: on a white card; bit 1: grey sub text.
            SetWindowLongPtrW(h, GWLP_USERDATA, (sp.in_card as isize) | (((sp.kind == Kind::Sub) as isize) << 1));
            ctls.push(Ctl { page: sp.page, hwnd: h, id: sp.id, kind: sp.kind, hidden: sp.hidden, spec: (sp.x, sp.y, sp.w, sp.h) });
        }
        let mut ui = Ui {
            hwnd,
            nav,
            panel,
            tabs,
            ranges,
            drive_filter,
            list,
            details,
            sug,
            mem_list,
            cpu_list,
            net_list,
            net_rows: Vec::new(),
            kill_btns,
            os_picked: Default::default(),
            show_all,
            drives_list,
            folders_list,
            folder_up,
            folder_path,
            folder_status,
            ctls,
            cards: table.cards,
            bottoms: table.bottoms,
            // The screens' text: the content DPI, like their positions.
            font: ui_font(content_dpi(hwnd), 14, 400),
            small: ui_font(content_dpi(hwnd), 12, 400),
            head: ui_font(content_dpi(hwnd), 14, 600),
            page: P_OVERVIEW,
            mode,
            monitors_shown: 1,
            drives: Vec::new(),
            // Built for the "on" list first, then set to the setting.
            gpu_listed: true,
            mem_graph: true,
            drive_choices: Vec::new(),
            drive_picker: false,
            sug_actions: Vec::new(),
            mem_rows: Vec::new(),
            cpu_rows: Vec::new(),
            folder_rows: Vec::new(),
            folder_up_shown: false,
            paused_shown: false,
            folders_shown: false,
            shown_path: String::new(),
        };
        ui.fill_nav();
        ui.rebuild_nav(false);
        ui.apply_fonts();
        ui.set_text(ID_ABOUT_VERSION, version_text);
        ui.set_text(ID_ABOUT_SCAN, scan_text);
        ui.show_folders(None, "Click a drive to see its folders, largest first.");
        ui.set_page(P_OVERVIEW);
        OPEN.with(|o| o.set(hwnd));
        Some(ui)
    }
}

/// The DPI the screens are laid out at: 1.2 times the real one, so their
/// text and controls are about 80% of the left list's size. The title bar
/// and left list use the real DPI.
unsafe fn content_dpi(h: HWND) -> i32 {
    GetDpiForWindow(h).max(96) as i32 * 6 / 5
}

/// Row heights at 96 DPI, by list.
fn row_height(id: i32) -> i32 {
    match id {
        ID_LIST => 50,
        ID_DRIVES => 54,
        ID_FOLDERS => 36,
        _ => 30,
    }
}

impl Ui {
    fn dpi(&self) -> i32 {
        // SAFETY: our window.
        unsafe { content_dpi(self.hwnd) }
    }

    fn row_lists(&self) -> [(HWND, i32); 6] {
        [(self.list, ID_LIST), (self.mem_list, ID_MEM_LIST), (self.cpu_list, ID_CPU_LIST), (self.net_list, ID_NET_LIST), (self.drives_list, ID_DRIVES), (self.folders_list, ID_FOLDERS)]
    }

    fn apply_fonts(&self) {
        let d = self.dpi();
        // SAFETY: our controls and fonts.
        unsafe {
            // A copy, so no borrow is held while the list box works.
            let items = NAV.with(|n| n.borrow().clone());
            for (i, it) in items.iter().enumerate() {
                if it.is_some() {
                    SendMessageW(self.nav, LB_SETITEMHEIGHT, i, (NAV_ITEM * d / 96) as LPARAM);
                }
            }
            for (h, id) in self.row_lists() {
                SendMessageW(h, LB_SETITEMHEIGHT, 0, (row_height(id) * d / 96) as LPARAM);
            }
            let mut all = vec![self.nav, self.drive_filter, self.details, self.show_all, self.folder_up];
            all.extend(self.sug);
            all.extend(self.ranges);
            all.extend(self.kill_btns);
            all.extend(self.row_lists().iter().map(|(h, _)| *h));
            for h in all {
                SendMessageW(h, WM_SETFONT, self.font as WPARAM, 1);
            }
            SendMessageW(self.folder_path, WM_SETFONT, self.head as WPARAM, 1);
            SendMessageW(self.folder_status, WM_SETFONT, self.small as WPARAM, 1);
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
        LISTS.with(|l| l.set([std::ptr::null_mut(); 4]));
    }

    /// Fills the left list from NAV.
    fn fill_nav(&self) {
        let items = NAV.with(|n| n.borrow().clone());
        let d = self.dpi();
        // SAFETY: our list box; strings live through each call.
        unsafe {
            SendMessageW(self.nav, WM_SETREDRAW, 0, 0);
            SendMessageW(self.nav, LB_RESETCONTENT, 0, 0);
            for (i, it) in items.iter().enumerate() {
                let l = w(it.map(|p| PAGES[p]).unwrap_or(""));
                SendMessageW(self.nav, LB_ADDSTRING, 0, l.as_ptr() as LPARAM);
                if it.is_some() {
                    SendMessageW(self.nav, LB_SETITEMHEIGHT, i, (NAV_ITEM * d / 96) as LPARAM);
                }
            }
            SendMessageW(self.nav, WM_SETREDRAW, 1, 0);
            InvalidateRect(self.nav, std::ptr::null(), 1);
        }
    }

    /// Lists the GPU screen in the left list, or takes it out: it shows
    /// only while "Show GPU" is on and the PC reports GPU use.
    pub fn show_gpu_page(&mut self, on: bool) {
        self.rebuild_nav(on);
    }

    fn rebuild_nav(&mut self, gpu: bool) {
        if gpu == self.gpu_listed {
            return;
        }
        self.gpu_listed = gpu;
        NAV.with(|n| *n.borrow_mut() = nav_items(gpu));
        self.fill_nav();
        if !gpu && self.page == P_GPU {
            self.set_page(P_OVERVIEW);
        } else {
            self.select_nav();
            self.layout();
        }
    }

    fn select_nav(&self) {
        let i = NAV.with(|n| n.borrow().iter().position(|x| *x == Some(self.page)));
        // SAFETY: our list box.
        unsafe { SendMessageW(self.nav, LB_SETCURSEL, i.unwrap_or(0), 0) };
    }

    fn ctl(&self, id: i32) -> Option<HWND> {
        self.ctls.iter().find(|c| c.id == id).map(|c| c.hwnd)
    }

    /// About > Updates: the status line and the button ("Check now" or "Install").
    pub fn set_update(&self, status: &str, button: &str, enabled: bool) {
        self.set_text(ID_UPDATE_STATUS, status);
        self.set_text(ID_CHECK_UPDATES, button);
        if let Some(h) = self.ctl(ID_CHECK_UPDATES) {
            // SAFETY: our control.
            unsafe { EnableWindow(h, enabled as i32) };
        }
    }

    fn set_text(&self, id: i32, text: &str) {
        if let Some(h) = self.ctl(id) {
            set_window_text(h, text);
        }
    }

    /// Help: the My tickets button, with how many replies are waiting.
    /// Settings > Alerts: the button says what pressing it does.
    pub fn set_paused(&mut self, paused: bool) {
        if paused != self.paused_shown {
            self.paused_shown = paused;
            self.set_text(ID_PAUSE_ALERTS, if paused { "Resume" } else { "Pause" });
        }
    }

    pub fn set_tickets_label(&self, unread: usize) {
        let text = if unread > 0 { format!("My tickets ({unread} new)") } else { "My tickets".to_string() };
        self.set_text(ID_TICKETS_BTN, &text);
    }

    /// Settings > GPU and temperature: the grey line under each switch.
    pub fn set_sensor_notes(&self, gpu: &str, temp: &str) {
        self.set_text(ID_GPU_NOTE, gpu);
        self.set_text(ID_TEMP_NOTE, temp);
    }

    fn visible_in_page(&self, c: &Ctl) -> bool {
        c.page == self.page && !c.hidden
    }

    fn show_page_ctls(&self) {
        // SAFETY: our controls.
        unsafe {
            for c in &self.ctls {
                ShowWindow(c.hwnd, if self.visible_in_page(c) { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }

    /// Moves the Display modes options under the newly chosen mode.
    fn set_mode(&mut self, mode: DisplayMode) {
        PICKED.with(|p| p.set(mode_index(mode)));
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        let table = layout_table(mode);
        for (c, sp) in self.ctls.iter_mut().zip(&table.specs) {
            c.hidden = sp.hidden;
            c.spec = (sp.x, sp.y, sp.w, sp.h);
        }
        self.cards = table.cards;
        self.bottoms = table.bottoms;
        if self.page == P_DISPLAY {
            self.show_page_ctls();
        }
        self.layout();
        self.invalidate();
    }

    /// The controls of the list pages, with whether each shows now.
    fn page_controls(&self) -> Vec<(HWND, bool)> {
        let p = self.page;
        let act = p == P_ACTIVITY;
        let procs = matches!(p, P_MEMORY | P_CPU | P_NETWORK);
        let disks = p == P_DISKS;
        let mut v = vec![
            (self.drive_filter, act && self.drive_picker),
            (self.list, act),
            (self.details, act),
            (self.sug[0], act && !self.sug_actions.is_empty()),
            (self.sug[1], act && self.sug_actions.len() > 1),
            (self.mem_list, p == P_MEMORY),
            (self.cpu_list, p == P_CPU),
            (self.net_list, p == P_NETWORK),
            (self.show_all, p == P_CPU),
            (self.drives_list, disks),
            (self.folder_path, disks),
            (self.folder_status, disks),
            (self.folders_list, disks && self.folders_shown),
            (self.folder_up, disks && self.folder_up_shown),
        ];
        v.extend(self.tabs.iter().chain(&self.ranges).map(|h| (*h, act)));
        v.extend(self.kill_btns.iter().map(|h| (*h, procs && !self.os_picked.get())));
        v
    }

    fn show_controls(&self) {
        // SAFETY: our controls.
        unsafe {
            for (h, on) in self.page_controls() {
                ShowWindow(h, if on { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }

    pub fn set_page(&mut self, page: usize) {
        let mut page = page.min(N_PAGES - 1);
        if page == P_GPU && !self.gpu_listed {
            page = P_OVERVIEW;
        }
        if page != self.page {
            super::report::track("screen_viewed", &[("screen", monitor_core::telemetry::Value::Text(PAGE_IDS[page].into()))]);
        }
        self.page = page;
        PAGE.with(|p| p.set(page));
        SCROLL.with(|s| s.set(0));
        proctip::hide();
        HOVERED.with(|h| h.set(None));
        self.select_nav();
        self.show_controls();
        self.show_page_ctls();
        self.layout();
        self.invalidate();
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
        let top = if self.page == P_DISPLAY && display_columns((rc.right * 96 / d) - 56).1.is_none() { TOP_PREVIEW } else { 0 };
        let content = (self.page_bottom() + top + 120) * d / 96;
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
            // The title bar and left list: the real DPI.
            let d = GetDpiForWindow(self.hwnd).max(96) as i32;
            let s = |v: i32| v * d / 96;
            let cap = s(CAP_H);
            let nav_w = s(NAV_W);
            let (count, spacer) = NAV.with(|n| {
                let n = n.borrow();
                (n.iter().filter(|x| x.is_some()).count() as i32, n.iter().position(|x| x.is_none()).unwrap_or(0))
            });
            let nav_h = rc.bottom - cap - s(16);
            MoveWindow(self.nav, s(8), cap + s(4), nav_w - s(16), nav_h, 1);
            InvalidateRect(self.hwnd, &RECT { left: 0, top: cap, right: nav_w, bottom: rc.bottom }, 1);
            let item = nav_item_height(nav_h, count, d);
            for i in 0..=count as usize {
                let h = if i == spacer { (nav_h - item * count).max(1) } else { item };
                SendMessageW(self.nav, LB_SETITEMHEIGHT, i, h as LPARAM);
            }
            InvalidateRect(self.nav, std::ptr::null(), 1);
            MoveWindow(self.panel, nav_w, cap, (rc.right - nav_w).max(s(200)), (rc.bottom - cap).max(1), 1);
            // Everything inside the panel: the larger content DPI.
            let d = self.dpi();
            let s = |v: i32| v * d / 96;
            let mut pr: RECT = std::mem::zeroed();
            GetClientRect(self.panel, &mut pr);
            let scroll = SCROLL.with(|x| x.get());
            let x0 = s(28);
            let y0 = s(8 + 24 + 52) - scroll;
            let mut card_w = (pr.right - s(56)).min(s(900)).max(s(300));
            // Display modes: the preview beside the choices, or above them
            // when the window is too narrow for both.
            let mut y0c = y0;
            if self.page == P_DISPLAY {
                let (choices, side) = display_columns(pr.right * 96 / d - 56);
                card_w = s(choices);
                let top = s(8 + 24 + 52);
                PREVIEW.with(|p| {
                    p.set(match side {
                        Some((x, w)) => RECT { left: x0 + s(x), top, right: x0 + s(x + w), bottom: (pr.bottom - s(16)).max(top + s(260)) },
                        None => RECT { left: x0, top: y0, right: x0 + card_w, bottom: y0 + s(TOP_PREVIEW - 16) },
                    })
                });
                if side.is_none() {
                    y0c += s(TOP_PREVIEW);
                }
                let mut radios = [RECT { left: 0, top: 0, right: 0, bottom: 0 }; 3];
                for c in self.ctls.iter().filter(|c| c.kind == Kind::Radio) {
                    if let Some(r) = radios.get_mut((c.id - ID_MODE_WIDGET) as usize) {
                        let top = y0c + s(c.spec.1 - 10);
                        *r = RECT { left: x0, top, right: x0 + card_w, bottom: top + s(60) };
                    }
                }
                CHOICES.with(|c| c.set(radios));
            }
            let mv = |h: HWND, r: RECT| {
                MoveWindow(h, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), 1);
            };
            let aw = pr.right - s(56);
            if self.page == P_ACTIVITY {
                let g = activitypage::geo(pr.right, pr.bottom, d, self.sug_actions.len());
                let all = self.tabs.iter().chain(&self.ranges).chain(&self.sug);
                for (h, r) in all.zip(g.tabs.into_iter().chain(g.ranges).chain(g.buttons)) {
                    mv(*h, r);
                }
                mv(self.drive_filter, g.drive);
                mv(self.list, g.list);
                mv(self.details, g.details);
            }
            // Memory and CPU: the number card and graph on the left, the
            // process list on the right using the whole height.
            if matches!(self.page, P_MEMORY | P_CPU | P_NETWORK) {
                let (list, b) = if self.page == P_NETWORK {
                    let g = net_geo(pr.right, pr.bottom, d);
                    (self.net_list, (g.list, g.buttons))
                } else {
                    let g = proc_geo(pr.right, pr.bottom, d, self.page == P_CPU || self.mem_graph);
                    (if self.page == P_MEMORY { self.mem_list } else { self.cpu_list }, (g.list, g.buttons))
                };
                let (area, b) = b;
                mv(list, area);
                // Narrow lists: the three buttons shrink together.
                let mut widths = [s(96), s(148), s(214)];
                let (want, room) = (widths.iter().sum::<i32>(), b.right - b.left - 2 * s(8));
                if want > room {
                    widths = widths.map(|w| w * room / want);
                }
                let mut right = b.right;
                for (i, h) in self.kill_btns.iter().enumerate().rev() {
                    mv(*h, RECT { left: (right - widths[i]).max(b.left), top: b.top, right, bottom: b.bottom });
                    right -= widths[i] + s(8);
                }
                // "Show all processes" sits at the bottom, under the CPU list.
                mv(self.show_all, RECT { left: area.left, top: b.bottom + s(6), right: area.right, bottom: b.bottom + s(30) });
            }
            // Disks: the drives (each with its check box), then the folders
            // of the one clicked.
            if self.page == P_DISKS {
                let n = self.drives.len().clamp(1, 4) as i32;
                let lh = n * s(row_height(ID_DRIVES)) + s(4);
                // Below the help line, clear of the title above it.
                let top = s(8 + 24 + 62);
                mv(self.drives_list, RECT { left: x0, top, right: x0 + aw, bottom: top + lh });
                let line = top + lh + s(8);
                DISK_LINE.with(|c| c.set(line));
                let ft = line + s(30);
                let up_w = if self.folder_up_shown { s(140) } else { 0 };
                mv(self.folder_path, RECT { left: x0, top: ft, right: x0 + aw - up_w - s(8), bottom: ft + s(22) });
                mv(self.folder_up, RECT { left: x0 + aw - up_w, top: ft - s(4), right: x0 + aw, bottom: ft + s(26) });
                mv(self.folder_status, RECT { left: x0, top: ft + s(26), right: x0 + aw, bottom: ft + s(44) });
                let lt = ft + s(50);
                mv(self.folders_list, RECT { left: x0, top: lt, right: x0 + aw, bottom: (pr.bottom - s(24)).max(lt + s(60)) });
            }
            let mut cards = Vec::new();
            for c in &self.cards {
                if c.page == self.page {
                    cards.push(RECT { left: x0 + s(c.x), top: y0c + s(c.y), right: x0 + card_w, bottom: y0c + s(c.y + c.h) });
                }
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
                let top = if c.page == P_DISPLAY { y0c } else { y0 };
                MoveWindow(c.hwnd, left, top + s(y), width, s(h), 1);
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
        if self.mem_graph != c.mem_graph {
            self.mem_graph = c.mem_graph;
            self.layout();
            self.invalidate();
        }
        self.set_mode(c.display_mode);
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
                        set_window_text(h, &v.to_string());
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
                // GPU and temperature can be picked only once they're switched on.
                let allowed = match m {
                    Metric::Gpu => c.show_gpu,
                    Metric::Temp => c.show_temp,
                    _ => true,
                };
                check(self, ID_TB_CPU + i as i32, c.taskbar_metrics.contains(m));
                enable(self, ID_TB_CPU + i as i32, allowed && !picks::is_disabled(&c.taskbar_metrics, *m));
                check(self, ID_SHOW_CPU + i as i32, c.widget_metrics.contains(m));
                enable(self, ID_SHOW_CPU + i as i32, allowed);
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
            combo(self, ID_TRAY, TRAY_SHOWS.iter().position(|t| *t == c.tray_shows).unwrap_or(TRAY_SHOWS.len() - 1));
            check(self, ID_NOTIFY, c.notifications);
            check(self, ID_MEM_ON, c.mem_alert);
            num(self, ID_MEM_LIMIT, c.mem_limit);
            check(self, ID_CPU_ON, c.cpu_alert);
            num(self, ID_CPU_LIMIT, c.cpu_limit);
            check(self, ID_DISK_ON, c.disk_alert);
            num(self, ID_DISK_LIMIT, c.disk_limit);
            check(self, ID_SPIKE_ON, c.storage_spike);
            if self.ctl(ID_SPIKE_GB).is_some_and(|h| h != focus) {
            self.set_text(ID_SPIKE_GB, &c.spike_gb.to_string());
        }
            combo(self, ID_SPIKE_WIN, SPIKE_WINDOWS.iter().position(|x| *x == c.spike_window_secs).unwrap_or(0));
            check(self, ID_MEMSPIKE, c.mem_spike);
            check(self, ID_CPUSPIKE, c.cpu_spike);
            check(self, ID_SHARE, c.share_data);
            check(self, ID_AUTO_UPDATE, c.auto_update);
            check(self, ID_BETA, c.beta);
            check(self, ID_SHOW_GPU, c.show_gpu);
            check(self, ID_SHOW_TEMP, c.show_temp);
            SendMessageW(self.show_all, BM_SETCHECK, c.cpu_show_all as usize, 0);
            enable(self, ID_MEM_LIMIT, c.mem_alert);
            enable(self, ID_CPU_LIMIT, c.cpu_alert);
            enable(self, ID_DISK_LIMIT, c.disk_alert);
            enable(self, ID_SPIKE_GB, c.storage_spike);
        for (i, on) in [c.mem_alert, c.cpu_alert, c.disk_alert, c.storage_spike].into_iter().enumerate() {
            enable(self, STEP_BASE + 2 * i as i32, on);
            enable(self, STEP_BASE + 2 * i as i32 + 1, on);
        }
            enable(self, ID_SPIKE_WIN, c.storage_spike);
        }
        self.fill_drives(c, volumes);
    }

    /// The Disks screen's drive list: every drive found, turned-off ones
    /// included, each with its check box (moved here from Settings).
    fn fill_drives(&mut self, c: &Settings, volumes: &[Volume]) {
        let ids: Vec<String> = volumes.iter().map(|v| v.id.clone()).collect();
        let relayout = ids.len() != self.drives.len();
        let mut rows: Vec<(String, isize)> = volumes
            .iter()
            .map(|v| {
                let on = c.monitors_volume(&v.id);
                let pct = v.used_percent();
                let level: isize = if pct >= c.disk_limit as f64 { 2 } else if pct >= c.disk_limit as f64 - 10.0 { 1 } else { 0 };
                let text = format!("{}\t{} free of {}\t{}", v.label, format::bytes(v.free), format::bytes(v.total), format::percent(pct));
                (text, (on as isize * ROW_ON) | (level << 5) | (((pct.clamp(0.0, 100.0) * 10.0) as isize) << 8))
            })
            .collect();
        if rows.is_empty() {
            rows.push(("No drives found".to_string(), ROW_NOTE));
        }
        let sel = list_sel(self.drives_list).filter(|i| *i < ids.len());
        fill_list(self.drives_list, &rows, sel, true);
        self.drives = ids;
        if relayout {
            self.layout();
        }
    }

    /// Fresh free-space numbers on the Disks screen.
    pub fn refresh_drives(&mut self, c: &Settings, volumes: &[Volume]) {
        self.fill_drives(c, volumes);
    }

    /// The drive behind a row of the drive list.
    pub fn drive_at(&self, row: usize) -> Option<String> {
        self.drives.get(row).cloned()
    }

    pub fn select_drive(&self, row: usize) {
        // SAFETY: our list box.
        unsafe { SendMessageW(self.drives_list, LB_SETCURSEL, row, 0) };
    }

    pub fn selected_drive(&self) -> Option<String> {
        list_sel(self.drives_list).and_then(|i| self.drive_at(i))
    }

    /// The folder list: `t` is what's counted so far (None: nothing picked).
    pub fn show_folders(&mut self, t: Option<&Totals>, empty_text: &str) {
        let (path, status, up) = match t {
            Some(t) => (t.path.clone(), folders::status(t), folders::parent(&t.path).is_some()),
            None => (String::new(), empty_text.to_string(), false),
        };
        set_window_text(self.folder_path, &if path.is_empty() { "Folders".to_string() } else { format!("Folders in {path}") });
        set_window_text(self.folder_status, &status);
        let mut rows: Vec<(String, isize)> = Vec::new();
        let mut names: Vec<Option<String>> = Vec::new();
        if let Some(t) = t {
            let sorted = folders::sorted(t);
            let top = sorted.first().map(|f| f.bytes).unwrap_or(0).max(t.loose_bytes).max(1);
            let bar = |b: u64| ((((b as f64 / top as f64) * 1000.0) as isize).clamp(0, 1000)) << 8;
            for f in sorted {
                let (note, flag) = if f.denied {
                    ("Can't be read without administrator rights".to_string(), ROW_DENIED)
                } else if !f.done {
                    ("Counting...".to_string(), ROW_COUNTING)
                } else if f.unreadable > 0 {
                    (format!("{} folders inside can't be read", f.unreadable), 0)
                } else {
                    (format!("{} files", f.files), 0)
                };
                let size = if f.denied { "-".to_string() } else { format::bytes(f.bytes) };
                rows.push((format!("{}\t{}\t{}", f.name, size, note), flag | bar(f.bytes)));
                names.push((!f.denied).then(|| f.name.clone()));
            }
            if t.loose_files > 0 {
                rows.push((format!("Files in this folder\t{}\t{} files", format::bytes(t.loose_bytes), t.loose_files), ROW_LOOSE | bar(t.loose_bytes)));
                names.push(None);
            }
        }
        let keep = list_sel(self.folders_list).and_then(|i| self.folder_rows.get(i).cloned().flatten());
        let sel = keep.and_then(|k| names.iter().position(|n| n.as_deref() == Some(k.as_str())));
        // The same folder refreshing keeps its scroll; a new one starts at the top.
        fill_list(self.folders_list, &rows, sel, path == self.shown_path);
        self.folder_rows = names;
        self.shown_path = path;
        let shown = t.is_some();
        if shown != self.folders_shown || up != self.folder_up_shown {
            self.folders_shown = shown;
            self.folder_up_shown = up;
            self.show_controls();
            self.layout();
        }
    }

    /// The folder picked in the folder list, if it can be opened.
    pub fn selected_folder(&self) -> Option<String> {
        list_sel(self.folders_list).and_then(|i| self.folder_rows.get(i).cloned().flatten())
    }

    pub fn combo_index(&self, id: i32) -> Option<usize> {
        let h = self.ctl(id)?;
        // SAFETY: our control. CB_ERR is -1.
        let i = unsafe { SendMessageW(h, CB_GETCURSEL, 0, 0) };
        (i >= 0).then_some(i as usize)
    }

    /// A number that may have a fraction ("1.5" or "1,5").
    pub fn decimal(&self, id: i32) -> Option<f64> {
        let h = self.ctl(id)?;
        let mut buf = [0u16; 8];
        // SAFETY: buffer length passed matches.
        let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().replace(',', ".").parse().ok().filter(|v: &f64| v.is_finite())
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
        let i = list_sel(self.nav)?;
        NAV.with(|n| n.borrow().get(i).copied().flatten())
    }

    /// Activity's chosen tab and range.
    pub fn tab(&self) -> chart::Metric {
        chart::Metric::ALL[activitypage::checked(&self.tabs)]
    }

    pub fn range(&self) -> chart::Range {
        chart::Range::ALL[activitypage::checked(&self.ranges)]
    }

    pub fn set_tab(&self, tab: chart::Metric) {
        for (h, t) in self.tabs.iter().zip(chart::Metric::ALL) {
            // SAFETY: our radio buttons.
            unsafe { SendMessageW(*h, BM_SETCHECK, (t == tab) as usize, 0) };
        }
    }

    /// Back to "All drives".
    pub fn clear_drive(&self) {
        // SAFETY: our combo box.
        unsafe { SendMessageW(self.drive_filter, CB_SETCURSEL, 0, 0) };
    }

    /// The drive picked in Activity's second drop-down; None = all drives.
    pub fn drive_key(&self) -> Option<String> {
        if !self.drive_picker {
            return None;
        }
        // SAFETY: our combo box.
        let i = unsafe { SendMessageW(self.drive_filter, CB_GETCURSEL, 0, 0) };
        if i <= 0 { None } else { self.drive_choices.get(i as usize - 1).cloned() }
    }

    /// Fills Activity's drive drop-down ("All drives" + each) and shows it
    /// only on the Disk tab with two or more drives.
    pub fn set_drive_choices(&mut self, choices: Vec<String>) {
        let show = monitor_core::activity::shows_drive_picker(self.tab().filter(), choices.len());
        if choices != self.drive_choices {
            let keep = if self.drive_picker { self.drive_key() } else { None };
            // SAFETY: our combo box; strings live through each call.
            unsafe {
                SendMessageW(self.drive_filter, CB_RESETCONTENT, 0, 0);
                let all = w("All drives");
                SendMessageW(self.drive_filter, CB_ADDSTRING, 0, all.as_ptr() as LPARAM);
                for c in &choices {
                    let t = w(c);
                    SendMessageW(self.drive_filter, CB_ADDSTRING, 0, t.as_ptr() as LPARAM);
                }
                let i = keep.and_then(|k| choices.iter().position(|c| *c == k)).map_or(0, |i| i + 1);
                SendMessageW(self.drive_filter, CB_SETCURSEL, i, 0);
            }
            self.drive_choices = choices;
        }
        if show != self.drive_picker {
            self.drive_picker = show;
            self.show_controls();
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        list_sel(self.list)
    }

    /// The Activity list: when, what, who was behind it and how much.
    pub fn fill(&self, entries: &[&Entry], select: Option<usize>) {
        let rows: Vec<(String, isize)> = entries
            .iter()
            .map(|e| {
                let cols = [local_time_text(e.at), activity::short_title(e), activity::reason(e), chart::amount(e).unwrap_or_default()];
                (cols.map(|c| c.replace('\t', " ")).join("\t"), 0)
            })
            .collect();
        fill_list(self.list, &rows, select, select.is_none());
    }

    pub fn show_details(&mut self, e: Option<&Entry>, empty: bool, sug: Option<&Suggestion>) {
        let text = match e {
            Some(e) => {
                let mut s = format!("{}\r\n{}\r\n\r\n", e.title, local_time_text(e.at));
                for (k, v) in &e.details {
                    s.push_str(&format!("{k}: {v}\r\n"));
                }
                if let Some(g) = sug {
                    s.push_str("\r\nWhat you can do\r\n");
                    s.push_str(&g.text.replace("\r\n", "\n").replace('\n', "\r\n"));
                }
                s
            }
            None if empty => "No alerts here yet. Alerts you get show up in the list.".to_string(),
            None => "Pick an alert to see its details.".to_string(),
        };
        set_window_text(self.details, &text);
        let actions: Vec<Action> = sug.map(|g| g.actions.iter().copied().take(2).collect()).unwrap_or_default();
        for (i, b) in self.sug.iter().enumerate() {
            if let Some(a) = actions.get(i) {
                set_window_text(*b, a.label());
            }
        }
        if actions != self.sug_actions {
            self.sug_actions = actions;
            self.show_controls();
            self.layout();
        }
    }

    /// What a suggestion button does.
    pub fn suggestion_action(&self, id: i32) -> Option<Action> {
        self.sug_actions.get((id - ID_SUGGEST1) as usize).copied()
    }

    /// The Memory list: apps by memory, biggest first; groups open and
    /// close to show their processes.
    pub fn fill_memory(&mut self, groups: &[Group], open: &std::collections::HashSet<String>, measuring: bool) {
        let mut rows: Vec<(String, isize)> = Vec::new();
        let mut map: Vec<Option<MemRow>> = Vec::new();
        let users = tasks::many_users(groups.iter().flat_map(|g| g.members.iter().map(|m| m.user.as_deref())));
        let owner = |u: &Option<String>| u.clone().filter(|_| users).unwrap_or_default();
        for g in groups {
            // A group of several accounts says so.
            let whole = match g.members.first() {
                Some(m) if !tasks::many_users(g.members.iter().map(|m| m.user.as_deref())) => owner(&m.user),
                _ if users => "Several".to_string(),
                _ => String::new(),
            };
            let os = if g.os { ROW_OS } else { 0 };
            let pids: Vec<u32> = g.members.iter().map(|m| m.pid).collect();
            if g.members.len() > 1 {
                let is_open = open.contains(&g.key);
                rows.push((format!("{}\t{} processes\t{}\t{whole}", g.label, g.members.len(), format::bytes(g.mem)), ROW_GROUP | os | if is_open { ROW_OPEN } else { 0 }));
                map.push(Some(MemRow { key: g.key.clone(), pid: None, pids: pids.clone(), group: true }));
                if is_open {
                    for m in &g.members {
                        let mem = m.mem.map(format::bytes).unwrap_or_else(|| "-".into());
                        rows.push((format!("{}\tPID {}\t{}\t{}", m.name, m.pid, mem, owner(&m.user)), ROW_CHILD | os));
                        map.push(Some(MemRow { key: g.key.clone(), pid: Some(m.pid), pids: vec![m.pid], group: false }));
                    }
                }
            } else if let Some(m) = g.members.first() {
                let mem = m.mem.map(format::bytes).unwrap_or_else(|| "-".into());
                rows.push((format!("{}\tPID {}\t{}\t{whole}", g.label, m.pid, mem), os));
                map.push(Some(MemRow { key: g.key.clone(), pid: Some(m.pid), pids, group: false }));
            }
        }
        if rows.is_empty() {
            rows.push((if measuring { "Reading processes..." } else { "No processes could be read" }.to_string(), ROW_NOTE));
            map.push(None);
        }
        // Keep the picked row picked (by app and pid, not position).
        let keep = list_sel(self.mem_list).and_then(|i| self.mem_rows.get(i).cloned().flatten());
        let sel = keep.and_then(|k| map.iter().position(|r| r.as_ref().is_some_and(|r| r.key == k.key && r.pid == k.pid && r.group == k.group)));
        let who = map
            .iter()
            .enumerate()
            .map(|(i, r)| r.as_ref().map(|r| (rows[i].0.split('\t').next().unwrap_or_default().to_string(), r.pids.clone())))
            .collect();
        PROC_ROWS.with(|p| p.borrow_mut()[0] = who);
        fill_list(self.mem_list, &rows, sel, true);
        self.mem_rows = map;
    }

    /// The CPU list: every process, busiest first, whole-number percent.
    pub fn fill_cpu(&mut self, list: &[CpuRow], measuring: bool, show_all: bool) {
        let users = tasks::many_users(list.iter().map(|r| r.user.as_deref()));
        let mut rows: Vec<(String, isize)> = list
            .iter()
            .map(|r| {
                let user = r.user.as_deref().filter(|_| users).unwrap_or("");
                (format!("{}\tPID {}\t{}\t{user}", r.name, r.pid, tasks::cpu_text(r.pct)), 0)
            })
            .collect();
        let mut map: Vec<Option<(u32, Option<u64>)>> = list.iter().map(|r| Some((r.pid, r.created))).collect();
        if rows.is_empty() {
            let t = if measuring {
                "Measuring..."
            } else if show_all {
                "No processes could be read"
            } else {
                "Nothing is using more than 1% right now. Tick \"Show all processes\" to see every one."
            };
            rows.push((t.to_string(), ROW_NOTE));
            map.push(None);
        }
        let keep = list_sel(self.cpu_list).and_then(|i| self.cpu_rows.get(i).copied().flatten());
        let sel = keep.and_then(|k| map.iter().position(|r| *r == Some(k)));
        let who = map.iter().zip(list).map(|(r, c)| r.map(|(pid, _)| (c.name.clone(), vec![pid]))).collect();
        PROC_ROWS.with(|p| p.borrow_mut()[1] = who);
        fill_list(self.cpu_list, &rows, sel, true);
        self.cpu_rows = map;
    }

    /// The Network list: processes with open connections, most first.
    pub fn fill_net(&mut self, list: &[NetRow]) {
        let users = tasks::many_users(list.iter().map(|r| r.user.as_deref()));
        let speed = |v: Option<u64>| v.map_or_else(|| "\u{2014}".to_string(), |b| format::mbps(b as f64));
        let mut rows: Vec<(String, isize)> = list
            .iter()
            .map(|r| {
                let user = r.user.as_deref().filter(|_| users).unwrap_or("");
                let name = if r.count > 1 { format!("{} ({})", r.name, r.count) } else { r.name.clone() };
                (format!("{name}\t{}\t\u{2193} {}\t{user}\t\u{2191} {}", r.address, speed(r.down), speed(r.up)), 0)
            })
            .collect();
        let mut map: Vec<Option<(u32, Option<u64>)>> = list.iter().map(|r| Some((r.pid, r.created))).collect();
        if rows.is_empty() {
            rows.push(("No program has an open connection right now.".to_string(), ROW_NOTE));
            map.push(None);
        }
        let keep = list_sel(self.net_list).and_then(|i| self.net_rows.get(i).copied().flatten());
        let sel = keep.and_then(|k| map.iter().position(|r| *r == Some(k)));
        let who = map.iter().zip(list).map(|(r, c)| r.map(|(pid, _)| (c.name.clone(), vec![pid]))).collect();
        PROC_ROWS.with(|p| p.borrow_mut()[2] = who);
        fill_list(self.net_list, &rows, sel, true);
        self.net_rows = map;
    }

    /// Empties both process lists (when their screens close).
    pub fn clear_processes(&mut self) {
        fill_list(self.mem_list, &[], None, false);
        fill_list(self.cpu_list, &[], None, false);
        fill_list(self.net_list, &[], None, false);
        self.net_rows.clear();
        self.mem_rows.clear();
        self.cpu_rows.clear();
        PROC_ROWS.with(|p| *p.borrow_mut() = Default::default());
        proctip::hide();
    }

    pub fn set_os_picked(&self, os: bool) {
        if self.os_picked.replace(os) != os {
            self.show_controls();
        }
    }

    /// The pids of the picked row on the Memory or CPU screen.
    pub fn selected_pids(&self) -> Option<Vec<u32>> {
        match self.page {
            P_MEMORY => list_sel(self.mem_list).and_then(|i| self.mem_rows.get(i).cloned().flatten()).map(|r| r.pids),
            P_CPU => list_sel(self.cpu_list).and_then(|i| self.cpu_rows.get(i).copied().flatten()).map(|(p, _)| vec![p]),
            P_NETWORK => list_sel(self.net_list).and_then(|i| self.net_rows.get(i).copied().flatten()).map(|(p, _)| vec![p]),
            _ => None,
        }
    }

    pub fn mem_selected(&self) -> Option<usize> {
        list_sel(self.mem_list)
    }

    /// Whether the picked Memory row is the "Windows operating system" row.
    pub fn os_row_selected(&self) -> bool {
        self.page == P_MEMORY && list_sel(self.mem_list).and_then(|i| self.mem_rows.get(i).cloned().flatten()).is_some_and(|r| r.key == "os")
    }

    /// The Memory row at this position, to open or close a group.
    pub fn mem_row(&self, i: usize) -> Option<MemRow> {
        self.mem_rows.get(i).cloned().flatten()
    }
}

fn set_window_text(h: HWND, text: &str) {
    let t = w(text);
    // SAFETY: our control; the string lives through the call.
    unsafe { SetWindowTextW(h, t.as_ptr()) };
}

fn list_sel(h: HWND) -> Option<usize> {
    // SAFETY: a list box of ours. LB_ERR is -1.
    let i = unsafe { SendMessageW(h, LB_GETCURSEL, 0, 0) };
    (i >= 0).then_some(i as usize)
}

/// Refills a list box without flicker. `keep_top`: keep the scroll position
/// (a refresh), else start at the top.
fn fill_list(h: HWND, rows: &[(String, isize)], select: Option<usize>, keep_top: bool) {
    // SAFETY: our list box; each string lives through its call.
    unsafe {
        let top = SendMessageW(h, LB_GETTOPINDEX, 0, 0);
        SendMessageW(h, WM_SETREDRAW, 0, 0);
        SendMessageW(h, LB_RESETCONTENT, 0, 0);
        for (text, data) in rows {
            let t = w(text);
            let i = SendMessageW(h, LB_ADDSTRING, 0, t.as_ptr() as LPARAM);
            if i >= 0 {
                SendMessageW(h, LB_SETITEMDATA, i as usize, *data);
            }
        }
        if let Some(i) = select {
            SendMessageW(h, LB_SETCURSEL, i, 0);
        }
        if keep_top && top > 0 && (top as usize) < rows.len() {
            SendMessageW(h, LB_SETTOPINDEX, top as usize, 0);
        }
        SendMessageW(h, WM_SETREDRAW, 1, 0);
        InvalidateRect(h, std::ptr::null(), 1);
    }
}

/// Where the Memory and CPU screens put things.
struct ProcGeo {
    head: RECT,
    graph: Option<RECT>,
    /// The X on the memory graph, or the "Show graph" button when hidden.
    toggle: RECT,
    list: RECT,
    buttons: RECT,
}

/// The Network screen: the speed, its graph, then the list and its buttons.
struct NetGeo {
    head: RECT,
    graph: RECT,
    list: RECT,
    buttons: RECT,
}

/// The orange warning on the CPU screen's title row.
fn admin_rect(wd: i32, d: i32) -> RECT {
    let s = |v: i32| v * d / 96;
    RECT { left: (wd - s(28 + 330)).max(s(110)), top: s(16), right: wd - s(28), bottom: s(48) }
}

fn net_geo(wd: i32, ht: i32, d: i32) -> NetGeo {
    let s = |v: i32| v * d / 96;
    let x0 = s(28);
    let cw = (wd - s(56)).max(s(300));
    let top = s(8 + 24 + 52);
    let bottom = (ht - s(16)).max(top + s(480));
    let head = RECT { left: x0, top, right: x0 + cw, bottom: top + s(96) };
    let graph_h = ((bottom - head.bottom) * 40 / 100).max(s(130));
    let graph = RECT { left: x0, top: head.bottom + s(12), right: x0 + cw, bottom: head.bottom + s(12) + graph_h };
    let buttons = RECT { left: x0, top: bottom - s(32), right: x0 + cw, bottom };
    let list = RECT { left: x0, top: graph.bottom + s(28), right: x0 + cw, bottom: buttons.top - s(8) };
    NetGeo { head, graph, list, buttons }
}

fn proc_geo(wd: i32, ht: i32, d: i32, graph: bool) -> ProcGeo {
    let s = |v: i32| v * d / 96;
    let x0 = s(28);
    let cw = (wd - s(56)).max(s(300));
    let top = s(8 + 24 + 52);
    // Room at the bottom for the buttons and the CPU screen's check box.
    let bottom = (ht - s(24)).max(top + s(260));
    let btn_h = s(32);
    let below = btn_h + s(8) + s(30);
    if graph {
        let lw = (cw * 40 / 100).max(s(240)).min(cw - s(280));
        let rx = x0 + lw + s(16);
        let head = RECT { left: x0, top, right: x0 + lw, bottom: top + s(120) };
        let g = RECT { left: x0, top: head.bottom + s(16), right: x0 + lw, bottom };
        let toggle = if rtl() {
            RECT { left: g.left + s(8), top: g.top + s(8), right: g.left + s(36), bottom: g.top + s(36) }
        } else {
            RECT { left: g.right - s(36), top: g.top + s(8), right: g.right - s(8), bottom: g.top + s(36) }
        };
        let list = RECT { left: rx, top: top + s(22), right: x0 + cw, bottom: bottom - below };
        let buttons = RECT { left: rx, top: list.bottom + s(8), right: x0 + cw, bottom: list.bottom + s(8) + btn_h };
        ProcGeo { head, graph: Some(g), toggle, list, buttons }
    } else {
        // The graph is closed: the number on top, the list gets the room.
        let head = RECT { left: x0, top, right: x0 + cw, bottom: top + s(120) };
        let toggle = if rtl() {
            RECT { left: head.left + s(16), top: head.top + s(14), right: head.left + s(136), bottom: head.top + s(44) }
        } else {
            RECT { left: head.right - s(136), top: head.top + s(14), right: head.right - s(16), bottom: head.top + s(44) }
        };
        let list = RECT { left: x0, top: head.bottom + s(38), right: x0 + cw, bottom: bottom - below };
        let buttons = RECT { left: x0, top: list.bottom + s(8), right: x0 + cw, bottom: list.bottom + s(8) + btn_h };
        ProcGeo { head, graph: None, toggle, list, buttons }
    }
}

// ---- Keys and clicks on the lists, seen before the dialog manager ----

/// Something a key or click on a list asks for.
pub enum ListEvent {
    /// Del or Shift+Del on the Memory or CPU screen.
    Kill(KillAction),
    /// The key was used; there is nothing more to do.
    Nothing,
    /// Turn a drive on or off (its check box was clicked, or Space).
    ToggleDrive(usize),
    /// Open (Some(true)), close (Some(false)) or flip (None) a Memory group.
    Group(usize, Option<bool>),
    /// Open the picked folder (Enter).
    OpenFolder,
    /// Up one folder (Backspace).
    FolderUp,
}

/// Looks at a message before the dialog manager does. Returns what it asks
/// for, and whether to stop the message there.
///
/// # Safety
/// `m` is a message just taken from the queue.
pub unsafe fn pretranslate(m: &MSG) -> Option<(ListEvent, bool)> {
    let main = OPEN.with(|o| o.get());
    if main.is_null() || (m.hwnd != main && IsChild(main, m.hwnd) == 0) {
        return None;
    }
    let [mem, cpu, drives, folders] = LISTS.with(|l| l.get());
    let page = current_page();
    let d = content_dpi(main);
    pointer(m, page, mem, cpu);
    match m.message {
        WM_KEYDOWN => {
            let vk = m.wParam as u16;
            // Up/right/plus and down/left/minus step the number in focus.
            if page == P_SETTINGS {
                let id = GetDlgCtrlID(GetFocus());
                let up = match vk {
                    VK_UP | VK_ADD | VK_OEM_PLUS => Some(true),
                    VK_DOWN | VK_SUBTRACT | VK_OEM_MINUS => Some(false),
                    _ => None,
                };
                if let (Some(i), Some(up)) = (STEPPED.iter().position(|e| *e == id), up) {
                    let button = STEP_BASE + 2 * i as i32 + up as i32;
                    SendMessageW(GetParent(m.hwnd), WM_COMMAND, button as usize, 0);
                    return Some((ListEvent::Nothing, true));
                }
            }
            let down = |k: u16| GetKeyState(k as i32) < 0;
            if vk == VK_DELETE && matches!(page, P_MEMORY | P_CPU | P_NETWORK) {
                // Not while typing in a box.
                let mut cls = [0u16; 16];
                let n = GetClassNameW(GetFocus(), cls.as_mut_ptr(), cls.len() as i32);
                if String::from_utf16_lossy(&cls[..n.max(0) as usize]).eq_ignore_ascii_case("Edit") {
                    return None;
                }
                let a = tasks::shortcut(true, down(VK_SHIFT), down(VK_CONTROL) || down(VK_MENU))?;
                return Some((ListEvent::Kill(a), true));
            }
            let sel = || {
                let i = SendMessageW(m.hwnd, LB_GETCURSEL, 0, 0);
                (i >= 0).then_some(i as usize)
            };
            if m.hwnd == drives && vk == VK_SPACE {
                return sel().map(|i| (ListEvent::ToggleDrive(i), true));
            }
            if m.hwnd == mem && matches!(vk, VK_RETURN | VK_LEFT | VK_RIGHT) {
                let open = match vk {
                    VK_LEFT => Some(false),
                    VK_RIGHT => Some(true),
                    _ => None,
                };
                return sel().map(|i| (ListEvent::Group(i, open), true));
            }
            if m.hwnd == folders && vk == VK_RETURN {
                return Some((ListEvent::OpenFolder, true));
            }
            if m.hwnd == folders && vk == VK_BACK {
                return Some((ListEvent::FolderUp, true));
            }
            None
        }
        WM_LBUTTONDOWN if m.hwnd == drives || m.hwnd == mem => {
            let x = (m.lParam & 0xFFFF) as i16 as i32;
            let r = SendMessageW(m.hwnd, LB_ITEMFROMPOINT, 0, m.lParam);
            if (r >> 16) & 0xFFFF != 0 {
                return None; // Below the last row.
            }
            let i = (r & 0xFFFF) as usize;
            if m.hwnd == drives && x < 40 * d / 96 {
                // The click still picks the row; the box flips too.
                return Some((ListEvent::ToggleDrive(i), false));
            }
            if m.hwnd == mem && x < 32 * d / 96 {
                let data = SendMessageW(m.hwnd, LB_GETITEMDATA, i, 0);
                if data & ROW_GROUP != 0 {
                    return Some((ListEvent::Group(i, None), false));
                }
            }
            None
        }
        _ => None,
    }
}

/// Watches the pointer: resting on a process row shows its publisher and
/// path; being over a display choice previews it. Nothing runs unless the
/// pointer moves.
unsafe fn pointer(m: &MSG, page: usize, mem: HWND, cpu: HWND) {
    let track = |flags| {
        let mut t = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: flags,
            hwndTrack: m.hwnd,
            dwHoverTime: u32::MAX, // HOVER_DEFAULT
        };
        TrackMouseEvent(&mut t);
    };
    let on_list = m.hwnd == mem || m.hwnd == cpu || m.hwnd == NET.with(|n| n.get());
    if matches!(m.message, WM_MOUSEMOVE | WM_MOUSELEAVE) && GetDlgCtrlID(m.hwnd) == ID_NAV {
        nav_hover(m.hwnd, (m.message == WM_MOUSEMOVE).then_some(m.lParam));
    }
    match m.message {
        WM_MOUSEMOVE if on_list => {
            proctip::moved(m.hwnd);
            track(TME_HOVER | TME_LEAVE);
        }
        WM_MOUSEHOVER if on_list => proctip::show(m.hwnd),
        WM_MOUSELEAVE if on_list => proctip::hide(),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MOUSEWHEEL | WM_KEYDOWN => proctip::hide(),
        WM_MOUSEMOVE if page == P_DISPLAY => {
            hover_choice();
            track(TME_LEAVE);
        }
        WM_MOUSELEAVE if page == P_DISPLAY => hover_choice(),
        _ => {}
    }
}

/// Notes which display choice the pointer is over, and repaints the preview
/// only when that changes.
unsafe fn hover_choice() {
    let panel = PANEL_HWND.with(|p| p.get());
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    let under = WindowFromPoint(p);
    let mut over = None;
    if under == panel || IsChild(panel, under) != 0 {
        ScreenToClient(panel, &mut p);
        over = CHOICES.with(|c| c.get()).iter().position(|r| PtInRect(r, p) != 0);
    }
    if HOVERED.with(|h| h.replace(over)) != over {
        InvalidateRect(panel, &PREVIEW.with(|r| r.get()), 0);
    }
}

fn mode_index(m: DisplayMode) -> usize {
    match m {
        DisplayMode::Widget => 0,
        DisplayMode::Taskbar => 1,
        DisplayMode::Sidebar => 2,
    }
}

/// Display modes, at 96 DPI, for `avail` across: the width of the choices,
/// and where the preview goes beside them (from their left, and its width).
/// None: too narrow, so it goes above.
fn display_columns(avail: i32) -> (i32, Option<(i32, i32)>) {
    const GAP: i32 = 16;
    if avail < CHOICES_MIN + GAP + SIDE_MIN {
        return (avail.max(300), None);
    }
    let side = (avail - GAP - CHOICES_MIN).min(SIDE_MAX);
    let choices = (avail - GAP - side).min(600);
    (choices, Some((choices + GAP, side)))
}

/// The preview of the display the pointer is over, else the chosen one.
unsafe fn display_preview(c: &Canvas) {
    let r = PREVIEW.with(|p| p.get());
    let i = HOVERED.with(|h| h.get()).unwrap_or_else(|| PICKED.with(|p| p.get()));
    let s = |v: i32| c.s(v);
    c.card(r, CARD, BORDER, 1);
    let inner = RECT { left: r.left + s(12), top: r.top + s(12), right: r.right - s(12), bottom: r.bottom - s(12) };
    let w_ = inner.right - inner.left;
    // Room for the name under the picture, even in the short one on top.
    let h = (w_ * 10 / 16).min(inner.bottom - inner.top - s(28));
    let pw = w_.min(h * 16 / 9);
    let left = inner.left + (w_ - pw) / 2;
    welcome::preview(c, RECT { left, top: inner.top, right: left + pw, bottom: inner.top + h }, i, c.d);
    let y = inner.top + h + s(8);
    c.text(c.strong, TEXT, RECT { left: inner.left, top: y, right: inner.right, bottom: y + s(20) }, welcome::title(i), 0);
    if y + s(44) < inner.bottom {
        c.text(c.body, MUTED, RECT { left: inner.left, top: y + s(26), right: inner.right, bottom: inner.bottom }, welcome::explain(i), DT_WORDBREAK | DT_END_ELLIPSIS);
    }
}

/// A row of the left list, when `count` rows share `avail` pixels.
fn nav_item_height(avail: i32, count: i32, d: i32) -> i32 {
    (avail / count.max(1)).clamp(NAV_ITEM_MIN * d / 96, NAV_ITEM * d / 96)
}

// ---- The title bar, drawn by us inside the window ----

/// What is at a point of the title bar, as the hit-test code Windows acts
/// on (so dragging, snapping, the system menu and snap layouts still work).
fn caption_hit(x: i32, width: i32, d: i32) -> u32 {
    let s = |v: i32| v * d / 96;
    let btn = s(CAP_BTN_W);
    if x >= width - btn {
        HTCLOSE
    } else if x >= width - 2 * btn {
        HTMAXBUTTON
    } else if x >= width - 3 * btn {
        HTMINBUTTON
    } else if x < s(12 + CAP_ICON + 4) {
        HTSYSMENU
    } else {
        HTCAPTION
    }
}

fn is_cap_button(code: u32) -> bool {
    matches!(code, HTMINBUTTON | HTMAXBUTTON | HTCLOSE)
}

unsafe fn invalidate_caption(hwnd: HWND) {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut r);
    r.bottom = CAP_H * GetDpiForWindow(hwnd).max(96) as i32 / 96;
    InvalidateRect(hwnd, &r, 0);
}

unsafe fn paint_caption(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let d = GetDpiForWindow(hwnd).max(96) as i32;
    let s = |v: i32| v * d / 96;
    let bar = RECT { left: 0, top: 0, right: rc.right, bottom: s(CAP_H) };
    if bar.right > 0 {
        let c = Canvas::begin(hdc, bar, d);
        c.fill(bar, WINDOW_BG);
        let ink = if GetForegroundWindow() == hwnd { TEXT } else { MUTED };
        let size = s(CAP_ICON);
        let icon = super::util::app_icon(size, size, false);
        if !icon.is_null() {
            DrawIconEx(c.dc, s(12), (bar.bottom - size) / 2, icon, size, size, 0, std::ptr::null_mut(), DI_NORMAL);
            DestroyIcon(icon);
        }
        let font = ui_font(d, CAP_FONT, 400);
        let title = RECT { left: s(12) + size + s(12), top: 0, right: bar.right - 3 * s(CAP_BTN_W), bottom: bar.bottom };
        c.text(font, ink, title, "Mecres Resource Monitor", DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        DeleteObject(font);
        let hot = CAP_HOT.with(|h| h.get());
        for (i, code) in [HTMINBUTTON, HTMAXBUTTON, HTCLOSE].into_iter().enumerate() {
            let left = bar.right - (3 - i as i32) * s(CAP_BTN_W);
            let b = RECT { left, top: 0, right: left + s(CAP_BTN_W), bottom: bar.bottom };
            let mut glyph = ink;
            if hot == code {
                let close = code == HTCLOSE;
                c.fill(b, if close { RED } else { BORDER });
                glyph = if close { CARD } else { TEXT };
            }
            // Windows' own 10 px glyphs, half again as large.
            let (cx, cy, k) = ((b.left + b.right) / 2, bar.bottom / 2, s(15) / 2);
            let pen = CreatePen(PS_SOLID, s(1).max(1), glyph);
            let op = SelectObject(c.dc, pen);
            let ob = SelectObject(c.dc, GetStockObject(NULL_BRUSH));
            let line = |a: i32, b_: i32, x: i32, y: i32| {
                MoveToEx(c.dc, a, b_, std::ptr::null_mut());
                LineTo(c.dc, x, y);
            };
            match code {
                HTMINBUTTON => line(cx - k, cy, cx + k + 1, cy),
                HTMAXBUTTON if IsZoomed(hwnd) != 0 => {
                    // Two overlapping squares: restore.
                    let o = s(3);
                    Rectangle(c.dc, cx - k, cy - k + o, cx + k - o, cy + k);
                    line(cx - k + o, cy - k, cx + k, cy - k);
                    line(cx + k - 1, cy - k, cx + k - 1, cy + k - o);
                }
                HTMAXBUTTON => {
                    Rectangle(c.dc, cx - k, cy - k, cx + k, cy + k);
                }
                _ => {
                    line(cx - k, cy - k, cx + k, cy + k);
                    line(cx + k - 1, cy - k, cx - k - 1, cy + k);
                }
            }
            SelectObject(c.dc, op);
            SelectObject(c.dc, ob);
            DeleteObject(pen);
        }
        c.end(hdc);
    }
    EndPaint(hwnd, &ps);
}

/// The title bar's messages; None for any other.
unsafe fn caption_msg(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let d = GetDpiForWindow(hwnd).max(96) as i32;
    match msg {
        // Windows' frame on the sides and bottom; no caption of its own.
        WM_NCCALCSIZE if wp != 0 => {
            let p = &mut *(lp as *mut NCCALCSIZE_PARAMS);
            let top = p.rgrc[0].top;
            let r = DefWindowProcW(hwnd, msg, wp, lp);
            // Maximized, a window reaches past the screen by its frame.
            let over = if IsZoomed(hwnd) != 0 {
                GetSystemMetricsForDpi(SM_CYSIZEFRAME, d as u32) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, d as u32)
            } else {
                0
            };
            p.rgrc[0].top = top + over;
            Some(r)
        }
        WM_NCHITTEST => {
            let def = DefWindowProcW(hwnd, msg, wp, lp);
            if def != HTCLIENT as LRESULT {
                return Some(def);
            }
            let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            ScreenToClient(hwnd, &mut p);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let edge = 6 * d / 96;
            let code = if IsZoomed(hwnd) == 0 && p.y < edge {
                if p.x < edge * 2 { HTTOPLEFT } else if p.x >= rc.right - edge * 2 { HTTOPRIGHT } else { HTTOP }
            } else if p.y < CAP_H * d / 96 {
                caption_hit(p.x, rc.right, d)
            } else {
                HTCLIENT
            };
            Some(code as LRESULT)
        }
        WM_NCMOUSEMOVE => {
            let code = if is_cap_button(wp as u32) { wp as u32 } else { 0 };
            if CAP_HOT.with(|h| h.replace(code)) != code {
                invalidate_caption(hwnd);
            }
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
            None
        }
        WM_NCMOUSELEAVE | WM_MOUSEMOVE => {
            CAP_DOWN.with(|c| c.set(0));
            if CAP_HOT.with(|h| h.replace(0)) != 0 {
                invalidate_caption(hwnd);
            }
            None
        }
        // Our buttons: Windows must not draw its old ones over them.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_cap_button(wp as u32) => {
            CAP_DOWN.with(|c| c.set(wp as u32));
            Some(0)
        }
        WM_NCLBUTTONUP if is_cap_button(wp as u32) => {
            if CAP_DOWN.with(|c| c.replace(0)) == wp as u32 {
                let cmd = match wp as u32 {
                    HTMINBUTTON => SC_MINIMIZE,
                    HTCLOSE => SC_CLOSE,
                    _ if IsZoomed(hwnd) != 0 => SC_RESTORE,
                    _ => SC_MAXIMIZE,
                };
                CAP_HOT.with(|h| h.set(0));
                PostMessageW(hwnd, WM_SYSCOMMAND, cmd as WPARAM, 0);
            }
            Some(0)
        }
        WM_ACTIVATE => {
            if wp & 0xFFFF == 0 {
                proctip::hide();
            }
            invalidate_caption(hwnd);
            None
        }
        WM_PAINT => {
            paint_caption(hwnd);
            Some(0)
        }
        _ => None,
    }
}

// ---- The left list of screens, drawn like the mockup ----

thread_local! {
    /// The row of the left list under the pointer, or -1.
    static NAV_HOT: Cell<i32> = const { Cell::new(-1) };
}
/// Hover on the left list, in the Mecres purples: a lilac wash and outline.
const NAV_HOVER: u32 = 0x00FE_E9ED;
const NAV_HOVER_LINE: u32 = 0x00FD_B5C4;
const NAV_HOVER_TEXT: u32 = 0x00D9_286D;

/// The pointer moved over the left list (`at`) or left it (`None`).
unsafe fn nav_hover(nav: HWND, at: Option<LPARAM>) {
    let hot = at.map_or(-1, |lp| {
        let r = SendMessageW(nav, LB_ITEMFROMPOINT, 0, lp) as u32;
        let i = (r & 0xFFFF) as usize;
        let screen = NAV.with(|n| matches!(n.borrow().get(i), Some(Some(_))));
        if r >> 16 == 0 && screen { i as i32 } else { -1 }
    });
    if NAV_HOT.with(|h| h.replace(hot)) != hot {
        InvalidateRect(nav, std::ptr::null(), 0);
        if at.is_some() {
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: nav, dwHoverTime: 0 };
            TrackMouseEvent(&mut t);
        }
    }
}

unsafe fn draw_nav_item(di: &DRAWITEMSTRUCT) {
    if di.itemID == u32::MAX {
        return;
    }
    let item = NAV.with(|n| n.borrow().get(di.itemID as usize).copied());
    let Some(Some(page)) = item else {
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
    let hot = !selected && NAV_HOT.with(|h| h.get()) == di.itemID as i32;
    if hot {
        let b = CreateSolidBrush(NAV_HOVER);
        let p = CreatePen(PS_SOLID, 1, NAV_HOVER_LINE);
        let ob = SelectObject(dc, b);
        let op = SelectObject(dc, p);
        RoundRect(dc, inner.left, inner.top, inner.right, inner.bottom, s(8), s(8));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }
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
        RoundRect(dc, inner.left, mid - s(12), inner.left + s(4), mid + s(12), s(4), s(4));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(bar);
        DeleteObject(p);
    }
    let icon = s(NAV_ICON);
    draw_icon(dc, page, inner.left + s(14), (inner.top + inner.bottom - icon) / 2, icon);
    let font = ui_font(d, NAV_FONT, if selected { 600 } else { 400 });
    let of = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, if hot { NAV_HOVER_TEXT } else { TEXT });
    let mut tr = RECT { left: inner.left + s(14) + icon + s(12), top: inner.top, right: inner.right - s(4), bottom: inner.bottom };
    let mut t: Vec<u16> = PAGES.get(page).copied().unwrap_or("").encode_utf16().collect();
    DrawTextW(dc, t.as_mut_ptr(), t.len() as i32, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
    SelectObject(dc, of);
    DeleteObject(font);
    if di.itemState & ODS_FOCUS != 0 && GetFocus() == di.hwndItem {
        DrawFocusRect(dc, &inner);
    }
}

/// Icon outline: the Mecres purple (#7c3aed).
const ICON_STROKE: u32 = 0x00ED_3A7C;
/// Icon fill: the lilac of the logo's inner ring (#c4b5fd).
const ICON_FILL: u32 = 0x00FD_B5C4;

/// The duotone icons (Mecres purple outline, lilac fill), drawn with
/// GDI. No emoji or symbol characters are used as icons anywhere (Arif,
/// 21 Dec). Help is the headset used by Battery Doctor and Family Den.
pub unsafe fn draw_icon(dc: HDC, page: usize, x: i32, y: i32, size: i32) {
    let u = |v: f64| (v * size as f64 / 16.0).round() as i32;
    let pen = CreatePen(PS_SOLID, (size / 10).max(1), ICON_STROKE);
    let fill = CreateSolidBrush(ICON_FILL);
    let solid = CreateSolidBrush(ICON_STROKE);
    let op = SelectObject(dc, pen);
    let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let with = |brush: HGDIOBJ, f: &dyn Fn()| {
        let old = SelectObject(dc, brush);
        f();
        SelectObject(dc, old);
    };
    // A rounded rectangle, filled lilac when `f` is set.
    let rect = |l: f64, t: f64, r: f64, b: f64, f: bool| {
        let brush = if f { fill } else { GetStockObject(NULL_BRUSH) };
        with(brush, &|| {
            RoundRect(dc, x + u(l), y + u(t), x + u(r), y + u(b), u(2.0), u(2.0));
        });
    };
    let line = |pts: &[(f64, f64)]| {
        if let Some((fx, fy)) = pts.first() {
            MoveToEx(dc, x + u(*fx), y + u(*fy), std::ptr::null_mut());
            for (px, py) in &pts[1..] {
                LineTo(dc, x + u(*px), y + u(*py));
            }
        }
    };
    let circle = |cx: f64, cy: f64, r: f64, f: bool| {
        let brush = if f { fill } else { GetStockObject(NULL_BRUSH) };
        with(brush, &|| {
            Ellipse(dc, x + u(cx - r), y + u(cy - r), x + u(cx + r), y + u(cy + r));
        });
    };
    let dot = |cx: f64, cy: f64, r: f64| {
        with(solid, &|| {
            Ellipse(dc, x + u(cx - r), y + u(cy - r), x + u(cx + r), y + u(cy + r));
        });
    };
    match page {
        P_OVERVIEW => {
            rect(1.5, 1.5, 7.0, 7.0, true);
            rect(9.0, 1.5, 14.5, 7.0, false);
            rect(1.5, 9.0, 7.0, 14.5, false);
            rect(9.0, 9.0, 14.5, 14.5, true);
        }
        P_ACTIVITY => {
            // A bell: filled body, rim and clapper.
            let body = [(4.0, 11.0), (4.0, 6.5), (5.2, 3.8), (8.0, 2.5), (10.8, 3.8), (12.0, 6.5), (12.0, 11.0)];
            let pts: Vec<POINT> = body.iter().map(|(px, py)| POINT { x: x + u(*px), y: y + u(*py) }).collect();
            with(fill, &|| {
                Polygon(dc, pts.as_ptr(), pts.len() as i32);
            });
            line(&[(2.5, 11.0), (13.5, 11.0)]);
            line(&[(6.5, 13.5), (9.5, 13.5)]);
            line(&[(8.0, 1.0), (8.0, 2.5)]);
        }
        P_MEMORY => {
            rect(1.0, 4.0, 15.0, 10.5, true);
            for i in 0..4 {
                let xx = 3.5 + i as f64 * 3.0;
                line(&[(xx, 10.5), (xx, 13.0)]);
            }
            line(&[(4.0, 7.2), (6.0, 7.2)]);
            line(&[(10.0, 7.2), (12.0, 7.2)]);
        }
        P_CPU => {
            rect(3.5, 3.5, 12.5, 12.5, true);
            rect(6.2, 6.2, 9.8, 9.8, false);
            for v in [6.0, 10.0] {
                line(&[(v, 1.0), (v, 3.5)]);
                line(&[(v, 12.5), (v, 15.0)]);
                line(&[(1.0, v), (3.5, v)]);
                line(&[(12.5, v), (15.0, v)]);
            }
        }
        P_GPU => {
            // A graphics card: the board, its fan and the bracket.
            rect(1.0, 4.0, 15.0, 11.5, true);
            circle(10.0, 7.8, 2.4, false);
            line(&[(4.0, 6.5), (4.0, 9.0)]);
            line(&[(6.0, 6.5), (6.0, 9.0)]);
            line(&[(3.5, 11.5), (3.5, 14.0)]);
        }
        P_NETWORK => {
            line(&[(5.0, 13.0), (5.0, 3.0)]);
            line(&[(2.5, 5.5), (5.0, 3.0), (7.5, 5.5)]);
            line(&[(11.0, 3.0), (11.0, 13.0)]);
            line(&[(8.5, 10.5), (11.0, 13.0), (13.5, 10.5)]);
        }
        P_DISKS => {
            rect(1.0, 4.5, 15.0, 11.5, true);
            line(&[(3.5, 8.0), (7.5, 8.0)]);
            dot(11.8, 8.0, 0.9);
        }
        P_DISPLAY => {
            rect(1.0, 2.0, 15.0, 11.5, true);
            rect(10.0, 4.0, 13.0, 9.5, false);
            line(&[(5.5, 14.0), (10.5, 14.0)]);
            line(&[(8.0, 11.5), (8.0, 14.0)]);
        }
        P_HELP => {
            // The support-agent headset: band over the head, two filled
            // ear cups and the microphone arm.
            let old = SetArcDirection(dc, AD_CLOCKWISE);
            Arc(dc, x + u(3.0), y + u(2.0), x + u(13.0), y + u(12.0), x + u(3.0), y + u(7.5), x + u(13.0), y + u(7.5));
            SetArcDirection(dc, old);
            rect(1.5, 7.0, 4.5, 11.5, true);
            rect(11.5, 7.0, 14.5, 11.5, true);
            line(&[(13.0, 11.5), (13.0, 13.5), (9.5, 14.5)]);
            dot(8.5, 14.5, 1.0);
        }
        P_ABOUT => {
            circle(8.0, 8.0, 6.5, true);
            line(&[(8.0, 7.2), (8.0, 11.2)]);
            dot(8.0, 4.9, 0.7);
        }
        _ => {
            // Settings: two sliders with lilac knobs.
            line(&[(2.0, 5.0), (14.0, 5.0)]);
            line(&[(2.0, 11.0), (14.0, 11.0)]);
            circle(6.0, 5.0, 2.2, true);
            circle(10.5, 11.0, 2.2, true);
        }
    }
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(pen);
    DeleteObject(fill);
    DeleteObject(solid);
}

// ---- The coloured list rows ----

unsafe fn rounded(dc: HDC, r: RECT, color: u32, radius: i32) {
    let b = CreateSolidBrush(color);
    let p = CreatePen(PS_SOLID, 1, color);
    let ob = SelectObject(dc, b);
    let op = SelectObject(dc, p);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(b);
    DeleteObject(p);
}

unsafe fn filled<const N: usize>(dc: HDC, pts: [POINT; N], color: u32) {
    let b = CreateSolidBrush(color);
    let p = CreatePen(PS_SOLID, 1, color);
    let ob = SelectObject(dc, b);
    let op = SelectObject(dc, p);
    Polygon(dc, pts.as_ptr(), N as i32);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(b);
    DeleteObject(p);
}

unsafe fn draw_text(dc: HDC, f: HFONT, color: u32, r: RECT, t: &str, flags: u32) {
    SelectObject(dc, f);
    SetTextColor(dc, color);
    let mut v: Vec<u16> = t.encode_utf16().collect();
    let mut rr = r;
    DrawTextW(dc, v.as_mut_ptr(), v.len() as i32, &mut rr, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

unsafe fn text_width(dc: HDC, f: HFONT, t: &str) -> i32 {
    SelectObject(dc, f);
    let mut v: Vec<u16> = t.encode_utf16().collect();
    let mut rr = RECT { left: 0, top: 0, right: 10_000, bottom: 100 };
    DrawTextW(dc, v.as_mut_ptr(), v.len() as i32, &mut rr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    rr.right
}

/// Draws one row of the Activity, Memory, CPU, drive or folder list: rows
/// in alternating colours so each is easy to tell apart, the picked one
/// highlighted.
unsafe fn draw_row(di: &DRAWITEMSTRUCT) {
    if di.itemID == u32::MAX {
        return;
    }
    let dc = di.hDC;
    let r = di.rcItem;
    let d = content_dpi(di.hwndItem);
    let s = |v: i32| v * d / 96;
    let id = di.CtlID as i32;
    let data = di.itemData as isize;
    let flags = data & 0xFF;
    let note = flags & ROW_NOTE != 0;
    let selected = di.itemState & ODS_SELECTED != 0 && !note;
    let bg = if selected { ROW_SELECTED } else if di.itemID % 2 == 1 { ZEBRA } else { CARD };
    let b = CreateSolidBrush(bg);
    FillRect(dc, &r, b);
    DeleteObject(b);
    // The row's text, columns split by tabs.
    let len = SendMessageW(di.hwndItem, LB_GETTEXTLEN, di.itemID as usize, 0).max(0) as usize;
    let mut buf = vec![0u16; len + 1];
    if len > 0 {
        SendMessageW(di.hwndItem, LB_GETTEXT, di.itemID as usize, buf.as_mut_ptr() as LPARAM);
    }
    let text = String::from_utf16_lossy(&buf[..len]);
    let cols: Vec<&str> = text.split('\t').collect();
    let col = |i: usize| cols.get(i).copied().unwrap_or("");
    let font = ui_font(d, 14, 400);
    let bold = ui_font(d, 14, 600);
    let small = ui_font(d, 12, 400);
    let of = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    let pad = s(12);
    let inner = RECT { left: r.left + pad, top: r.top, right: r.right - pad, bottom: r.bottom };
    if note {
        draw_text(dc, small, MUTED, inner, col(0), DT_LEFT);
    } else {
        match id {
            ID_LIST => {
                // When and how much on the sides; what and why in between.
                let up = RECT { top: r.top + s(5), bottom: r.top + s(27), ..inner };
                let low = RECT { top: r.top + s(26), bottom: r.bottom - s(4), ..inner };
                let left = inner.left + s(98);
                draw_text(dc, small, MUTED, RECT { right: left - s(6), ..up }, col(0), DT_LEFT);
                let vw = text_width(dc, bold, col(3));
                draw_text(dc, bold, TEXT, RECT { left: inner.right - vw, ..up }, col(3), DT_RIGHT);
                let right = if vw > 0 { inner.right - vw - s(10) } else { inner.right };
                draw_text(dc, bold, TEXT, RECT { left, right, ..up }, col(1), DT_LEFT);
                draw_text(dc, small, MUTED, RECT { left, ..low }, col(2), DT_LEFT);
            }
            ID_NET_LIST if !col(1).is_empty() || !col(2).is_empty() => {
                // From the right: up, down, whose, then who it talks to.
                let mut right = inner.right;
                for (text, font, ink, width) in [(col(4), bold, NET_ORANGE, 92), (col(2), bold, NET_ORANGE, 92), (col(3), small, MUTED, 70)] {
                    if !text.is_empty() {
                        draw_text(dc, font, ink, RECT { left: right - s(width), right, ..inner }, text, DT_RIGHT);
                        right -= s(width + 8);
                    }
                }
                let split = inner.left + (right - inner.left) * 45 / 100;
                draw_text(dc, small, MUTED, RECT { left: split + s(8), right, ..inner }, col(1), DT_LEFT);
                draw_text(dc, font, TEXT, RECT { right: split, ..inner }, col(0), DT_LEFT);
            }
            ID_MEM_LIST | ID_CPU_LIST | ID_NET_LIST => {
                let child = flags & ROW_CHILD != 0;
                let mut left = inner.left + if child { s(26) } else { 0 };
                if flags & ROW_GROUP != 0 {
                    // A small triangle: pointing right when closed, down when open.
                    let cx = left + s(6);
                    let cy = (r.top + r.bottom) / 2;
                    if flags & ROW_OPEN != 0 {
                        filled(dc, [POINT { x: cx - s(5), y: cy - s(3) }, POINT { x: cx + s(5), y: cy - s(3) }, POINT { x: cx, y: cy + s(3) }], MUTED);
                    } else {
                        filled(dc, [POINT { x: cx - s(3), y: cy - s(5) }, POINT { x: cx + s(3), y: cy }, POINT { x: cx - s(3), y: cy + s(5) }], MUTED);
                    }
                }
                if id == ID_MEM_LIST && !child {
                    left += s(20);
                }
                let value = col(2);
                let vw = text_width(dc, bold, value);
                let value_r = RECT { left: inner.right - vw, ..inner };
                let ink = match id {
                    ID_CPU_LIST => CPU_BLUE,
                    ID_NET_LIST => NET_ORANGE,
                    _ => RAM_PURPLE,
                };
                draw_text(dc, bold, ink, value_r, value, DT_RIGHT);
                let mut mid_r = RECT { left: value_r.left - s(12) - s(80), right: value_r.left - s(12), ..inner };
                draw_text(dc, small, MUTED, mid_r, col(1), DT_RIGHT);
                // Whose it is, when the list has more than one account.
                if !col(3).is_empty() {
                    let user_r = RECT { left: mid_r.left - s(100), right: mid_r.left - s(8), ..inner };
                    draw_text(dc, small, MUTED, user_r, col(3), DT_RIGHT);
                    mid_r.left = user_r.left;
                }
                let name_font = if flags & (ROW_GROUP | ROW_OS) != 0 && !child { bold } else { font };
                draw_text(dc, name_font, TEXT, RECT { left, right: mid_r.left - s(8), ..inner }, col(0), DT_LEFT);
            }
            ID_DRIVES => {
                let on = flags & ROW_ON != 0;
                let level = (flags >> 5) & 3;
                let pct = (data >> 8) as f64 / 10.0;
                let cb = s(18);
                let top = r.top + s(8);
                // A check box drawn like Windows 11's: blue with a white tick
                // when on, an outline when off.
                let box_ = RECT { left: inner.left, top, right: inner.left + cb, bottom: top + cb };
                if on {
                    rounded(dc, box_, ACCENT, s(6));
                    let p = CreatePen(PS_SOLID, s(2).max(1), CARD);
                    let op = SelectObject(dc, p);
                    MoveToEx(dc, box_.left + s(4), box_.top + s(9), std::ptr::null_mut());
                    LineTo(dc, box_.left + s(7), box_.top + s(12));
                    LineTo(dc, box_.left + s(14), box_.top + s(5));
                    SelectObject(dc, op);
                    DeleteObject(p);
                } else {
                    rounded(dc, box_, MUTED, s(6));
                    rounded(dc, RECT { left: box_.left + 1, top: box_.top + 1, right: box_.right - 1, bottom: box_.bottom - 1 }, CARD, s(5));
                }
                let tx = inner.left + cb + s(12);
                let line1 = RECT { left: tx, top: r.top + s(6), right: inner.right, bottom: r.top + s(28) };
                let sizes = if on { format!("{}   {} used", col(1), col(2)) } else { "Not monitored".to_string() };
                let sw = text_width(dc, small, &sizes);
                draw_text(dc, small, MUTED, RECT { left: line1.right - sw, ..line1 }, &sizes, DT_RIGHT);
                draw_text(dc, bold, if on { TEXT } else { MUTED }, RECT { right: line1.right - sw - s(12), ..line1 }, col(0), DT_LEFT);
                // A bar like the Overview's, coloured by how close it is to the limit.
                let by = r.top + s(36);
                let bw = inner.right - tx;
                rounded(dc, RECT { left: tx, top: by, right: inner.right, bottom: by + s(6) }, ROW_LINE, s(4));
                let c = if !on {
                    BORDER
                } else {
                    match level {
                        2 => RED,
                        1 => WARN_FG,
                        _ => DISK_GREEN,
                    }
                };
                let fw = (bw as f64 * pct / 100.0) as i32;
                if fw > 0 {
                    rounded(dc, RECT { left: tx, top: by, right: tx + fw.max(s(6)), bottom: by + s(6) }, c, s(4));
                }
            }
            ID_FOLDERS => {
                let frac = (data >> 8) as f64 / 1000.0;
                let sw = s(90);
                let note_w = s(250);
                let top = RECT { bottom: r.bottom - s(8), ..inner };
                draw_text(dc, bold, TEXT, RECT { left: top.right - sw, ..top }, col(1), DT_RIGHT);
                let note_color = if flags & ROW_DENIED != 0 { WARN_FG } else { MUTED };
                draw_text(dc, small, note_color, RECT { left: top.right - sw - s(12) - note_w, right: top.right - sw - s(12), ..top }, col(2), DT_RIGHT);
                let name_r = RECT { right: top.right - sw - note_w - s(24), ..top };
                draw_text(dc, if flags & ROW_LOOSE != 0 { small } else { font }, TEXT, name_r, col(0), DT_LEFT);
                // How big it is next to the largest, as a thin bar.
                let by = r.bottom - s(9);
                let bw = ((inner.right - inner.left) as f64 * frac) as i32;
                if bw > 0 && flags & ROW_DENIED == 0 {
                    let c = tint(DISK_GREEN, if flags & ROW_COUNTING != 0 { 0.35 } else { 0.8 });
                    rounded(dc, RECT { left: inner.left, top: by, right: inner.left + bw.max(s(3)), bottom: by + s(4) }, c, s(4));
                }
            }
            _ => draw_text(dc, font, TEXT, inner, col(0), DT_LEFT),
        }
    }
    SelectObject(dc, of);
    for f in [font, bold, small] {
        DeleteObject(f);
    }
    if di.itemState & ODS_FOCUS != 0 && GetFocus() == di.hwndItem {
        DrawFocusRect(dc, &r);
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(r) = caption_msg(hwnd, msg, wp, lp) {
        return r;
    }
    match msg {
        WM_SIZE => {
            proctip::hide();
            invalidate_caption(hwnd);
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
            let gap = NAV.with(|n| n.borrow().get(mi.itemID as usize).is_some_and(|x| x.is_none()));
            mi.itemHeight = if gap { 1 } else { (NAV_ITEM as u32 * GetDpiForWindow(hwnd).max(96)) / 96 };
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
            mm.ptMinTrackSize = POINT { x: 1000 * d / 96, y: 620 * d / 96 };
            0
        }
        WM_DESTROY => {
            proctip::hide();
            PROC_ROWS.with(|p| *p.borrow_mut() = Default::default());
            HOVERED.with(|h| h.set(None));
            OPEN.with(|o| o.set(std::ptr::null_mut()));
            LISTS.with(|l| l.set([std::ptr::null_mut(); 4]));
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
        WM_MEASUREITEM => {
            let mi = &mut *(lp as *mut MEASUREITEMSTRUCT);
            mi.itemHeight = (row_height(mi.CtlID as i32) * content_dpi(hwnd) / 96) as u32;
            1
        }
        WM_DRAWITEM => {
            draw_row(&*(lp as *const DRAWITEMSTRUCT));
            1
        }
        WM_CONTEXTMENU => {
            // Right-click on the Memory or CPU list: pick the row under the
            // pointer, then show End task / Kill process / Kill process tree.
            let list = wp as HWND;
            let [mem, cpu, _, _] = LISTS.with(|l| l.get());
            if list.is_null() || (list != mem && list != cpu && list != NET.with(|n| n.get())) {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            if lp == -1 {
                // From the keyboard: under the picked row.
                let i = SendMessageW(list, LB_GETCURSEL, 0, 0);
                let mut r: RECT = std::mem::zeroed();
                if i < 0 || SendMessageW(list, LB_GETITEMRECT, i as usize, &mut r as *mut RECT as LPARAM) < 0 {
                    return 0;
                }
                p = POINT { x: r.left + 24, y: r.bottom };
                ClientToScreen(list, &mut p);
            } else {
                let mut c = p;
                ScreenToClient(list, &mut c);
                let hit = SendMessageW(list, LB_ITEMFROMPOINT, 0, (((c.y as u16) as isize) << 16) | (c.x as u16) as isize);
                if (hit >> 16) & 0xFFFF != 0 {
                    return 0;
                }
                SendMessageW(list, LB_SETCURSEL, (hit & 0xFFFF) as usize, 0);
            }
            super::ui_event(super::UiEvent::ProcMenu(p.x, p.y));
            0
        }
        // The two rating buttons get a coloured face; Activity's tabs and
        // buttons are drawn in the app's own style.
        WM_NOTIFY => {
            let sug = matches!((*(lp as *const NMHDR)).idFrom as i32, ID_SUGGEST1 | ID_SUGGEST2);
            rating_draw(lp, ID_LIKE, ID_DISLIKE)
                .or_else(|| activitypage::segment_draw(lp))
                .or_else(|| if sug { button_draw(lp, ID_SUGGEST1) } else { None })
                .unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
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
            match hit(hwnd, p) {
                Some(Hit::Page(page)) => super::ui_event(super::UiEvent::Nav(page)),
                Some(Hit::Graph) => super::ui_event(super::UiEvent::ToggleGraph),
                Some(Hit::Elevate) => super::ui_event(super::UiEvent::Elevate),
                None => {}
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

/// The Overview's number cards, in order: (label, page they open).
fn overview_cards(v: &View) -> Vec<(&'static str, usize)> {
    let mut c = vec![("CPU", P_CPU), ("Free RAM", P_MEMORY), ("Network", P_NETWORK), ("Disk", P_DISKS)];
    if v.show_gpu {
        c.push(("GPU", P_GPU));
    }
    if v.show_temp {
        c.push(("Temperature", P_SETTINGS));
    }
    c
}

struct OverviewGeo {
    cards: Vec<RECT>,
    disks: RECT,
    alerts: RECT,
    display_button: RECT,
}

fn overview_geo(wd: i32, ht: i32, d: i32, n: usize) -> OverviewGeo {
    let s = |v: i32| v * d / 96;
    let x0 = s(28);
    let cw = wd - s(56);
    let gap = s(16);
    let top = s(8 + 24 + 52);
    // Four cards across, as in the mockup; three with GPU or temperature;
    // two on narrow windows.
    let cols = sensors::overview_columns(n, cw >= s(760), cw >= s(560)).max(1) as i32;
    let card_w = (cw - gap * (cols - 1)) / cols;
    let card_h = if n > 4 { s(150) } else { s(176) };
    let mut cards = Vec::with_capacity(n);
    for i in 0..n as i32 {
        let col = i % cols;
        let row = i / cols;
        let l = x0 + col * (card_w + gap);
        let t = top + row * (card_h + gap);
        cards.push(RECT { left: l, top: t, right: l + card_w, bottom: t + card_h });
    }
    let below = cards.iter().map(|r| r.bottom).max().unwrap_or(top) + gap;
    let bottom = (ht - s(24)).max(below + s(140));
    let split = x0 + (cw - gap) * 2 / 3;
    OverviewGeo {
        cards,
        disks: RECT { left: x0, top: below, right: split, bottom },
        alerts: RECT { left: split + gap, top: below, right: x0 + cw, bottom },
        display_button: RECT { left: x0 + cw - s(130), top: s(8 + 26), right: x0 + cw, bottom: s(8 + 26 + 32) },
    }
}

enum Hit {
    Page(usize),
    /// The memory graph's X, or "Show graph".
    Graph,
    Elevate,
}

/// What a click on a painted screen does.
unsafe fn hit(hwnd: HWND, p: POINT) -> Option<Hit> {
    let page = current_page();
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let d = content_dpi(hwnd);
    if page == P_MEMORY {
        let graph = VIEW.with(|v| v.try_borrow().map(|g| g.mem_graph).unwrap_or(true));
        let g = proc_geo(rc.right, rc.bottom, d, graph);
        return (PtInRect(&g.toggle, p) != 0).then_some(Hit::Graph);
    }
    if matches!(page, P_CPU | P_NETWORK) && VIEW.with(|v| v.try_borrow().map(|g| g.can_elevate).unwrap_or(false)) && PtInRect(&admin_rect(rc.right, d), p) != 0 {
        return Some(Hit::Elevate);
    }
    if page != P_OVERVIEW {
        return None;
    }
    let cards = VIEW.with(|v| v.try_borrow().map(|g| overview_cards(&g)).unwrap_or_default());
    let g = overview_geo(rc.right, rc.bottom, d, cards.len());
    let mut targets: Vec<(RECT, usize)> = cards.iter().zip(&g.cards).map(|((_, pg), r)| (*r, *pg)).collect();
    targets.extend([(g.disks, P_DISKS), (g.alerts, P_ACTIVITY), (g.display_button, P_DISPLAY)]);
    targets.iter().find(|(r, _)| PtInRect(r, p) != 0).map(|(_, pg)| Hit::Page(*pg))
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    if rc.right > 0 && rc.bottom > 0 {
        let d = content_dpi(hwnd);
        let c = Canvas::begin(hdc, rc, d);
        let s = |v: i32| c.s(v);
        // The panel: lighter than the window, with a rounded top-left corner.
        c.fill(rc, WINDOW_BG);
        c.card(RECT { left: 0, top: s(8), right: rc.right + s(16), bottom: rc.bottom + s(16) }, PANEL, BORDER, 1);
        let page = current_page();
        let scroll = if painted(page) || page == P_ACTIVITY { 0 } else { SCROLL.with(|x| x.get()) };
        c.text(c.title, TEXT, RECT { left: s(28), top: s(8 + 24) - scroll, right: rc.right - s(28), bottom: s(8 + 24 + 40) - scroll }, PAGES[page], 0);
        CARDS.with(|cards| {
            for r in cards.borrow().iter() {
                c.card(*r, CARD, BORDER, 1);
            }
        });
        let view = VIEW.with(|v| v.try_borrow().map(|g| g.clone()).unwrap_or_default());
        let subtitle_r = RECT { left: s(28), top: s(8 + 24 + 40) - s(10), right: rc.right - s(28), bottom: s(8 + 24 + 52) };
        match page {
            P_OVERVIEW => overview(&c, &view, rc),
            P_MEMORY | P_CPU => proc_page(&c, &view, rc, page),
            P_GPU | P_NETWORK => metric_page(&c, &view, rc, page),
            P_DISKS => {
                let help = RECT { top: s(8 + 24 + 40) - s(4), bottom: s(8 + 24 + 60), ..subtitle_r };
                c.text(c.body, MUTED, help, "Tick a drive to monitor it. Click a drive to see its folders, largest first; double-click a folder to open it.", 0);
                let y = DISK_LINE.with(|l| l.get());
                if y > 0 {
                    c.text(c.small, MUTED, RECT { left: s(28), top: y, right: rc.right - s(28), bottom: y + s(18) },
                        &format!("Sudden growth alerts: {}  A drive fuller than {}% also alerts.", view.spike_text, view.disk_limit), 0);
                }
            }
            P_ACTIVITY => activitypage::paint(&c, rc),
            P_DISPLAY => display_preview(&c),
            P_ABOUT => {
                let (size, top) = (s(60), s(8 + 24 + 52 + 16) - scroll);
                let icon = super::util::app_icon(size, size, false);
                if !icon.is_null() {
                    DrawIconEx(c.dc, s(28 + 18), top, icon, size, size, 0, std::ptr::null_mut(), DI_NORMAL);
                    DestroyIcon(icon);
                }
                let font = ui_font(c.d, 20, 600);
                let name = RECT { left: s(28 + 94), top: top + s(4), right: rc.right - s(36), bottom: top + s(34) };
                c.text(font, TEXT, name, "Mecres Resource Monitor", DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                DeleteObject(font);
            }
            _ => {}
        }
        c.end(hdc);
    }
    EndPaint(hwnd, &ps);
}

fn hist(v: &View, f: fn(&Point) -> f64) -> Vec<f64> {
    v.hist
        .iter()
        .map(|p| {
            let x = f(p);
            if x.is_finite() { x } else { 0.0 }
        })
        .collect()
}

/// label, big number, small line, graph values, graph top, colour.
type OverviewCard = (&'static str, String, String, Vec<f64>, Option<f64>, u32);

unsafe fn overview(c: &Canvas, v: &View, rc: RECT) {
    let s = |x: i32| c.s(x);
    let names = overview_cards(v);
    let g = overview_geo(rc.right, rc.bottom, c.d, names.len());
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
    let mut cards: Vec<OverviewCard> = vec![
        ("CPU", format::percent(snap.cpu_percent), "All processor cores together".into(), hist(v, |h| h.cpu), Some(100.0), CPU_BLUE),
        ("Free RAM", format::bytes(snap.mem_free()), format!("{} of {} in use ({})", format::bytes(snap.mem_used), format::bytes(snap.mem_total), format::percent(snap.mem_percent())), hist(v, |h| h.mem), Some(100.0), RAM_PURPLE),
        ("Network", format!("\u{2193} {}", format::mbps(snap.net_down_bps)), format::net_detail(snap.net_connected, snap.net_up_bps), hist(v, |h| h.down), None, NET_ORANGE),
        (
            "Disk",
            main_disk.map(|x| format::bytes(x.free)).unwrap_or_else(|| "-".into()),
            main_disk.map(|x| format!("free of {} on {}", format::bytes(x.total), x.id)).unwrap_or_else(|| "No drives monitored".into()),
            Vec::new(),
            None,
            DISK_GREEN,
        ),
    ];
    if v.show_gpu {
        let (big, sub) = match snap.gpu_percent {
            Some(p) => (format::percent(p), "The busiest part of the GPU".to_string()),
            None => ("-".to_string(), v.gpu_note.clone()),
        };
        cards.push(("GPU", big, sub, hist(v, |h| h.gpu), Some(100.0), GPU_TEAL));
    }
    if v.show_temp {
        let (big, sub) = match snap.temp_c {
            Some(t) => (format::celsius(t), "The hottest sensor".to_string()),
            None => ("-".to_string(), v.temp_note.clone()),
        };
        cards.push(("Temperature", big, sub, hist(v, |h| h.temp), Some(100.0), TEMP_RED));
    }
    let tall = names.len() <= 4;
    for (i, (label, big, sub, values, max, color)) in cards.iter().enumerate() {
        let Some(&r) = g.cards.get(i) else { break };
        c.card(r, CARD, BORDER, 1);
        let ix = r.left + s(16);
        let iw = r.right - r.left - s(32);
        c.text(c.small, MUTED, RECT { left: ix, top: r.top + s(14), right: ix + iw, bottom: r.top + s(32) }, label, 0);
        c.text(c.big, *color, RECT { left: ix, top: r.top + s(32), right: ix + iw, bottom: r.top + s(74) }, big, 0);
        c.text(c.small, MUTED, RECT { left: ix, top: r.top + s(76), right: ix + iw, bottom: r.top + s(94) }, sub, 0);
        let gr = RECT { left: ix, top: r.top + s(if tall { 104 } else { 100 }), right: ix + iw, bottom: r.bottom - s(12) };
        if i == 3 {
            if let Some(dk) = main_disk {
                let (bar_y, text_y) = if tall { (20, 34) } else { (8, 20) };
                c.bar(ix, gr.top + s(bar_y), iw, dk.used_percent(), v.disk_limit, *color);
                c.text(c.small, MUTED, RECT { left: ix, top: gr.top + s(text_y), right: ix + iw, bottom: gr.top + s(text_y + 18) }, &format!("{} used", format::percent(dk.used_percent())), 0);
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
        c.text(c.body, MUTED, RECT { left: r.left + s(16), top: y, right: r.right, bottom: y + s(20) }, "No drives monitored. Turn them on on the Disks screen.", 0);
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

/// The big number card: number, a line under it, and a bar.
unsafe fn number_card(c: &Canvas, r: RECT, big: &str, sub: &str, color: u32, pct: Option<f64>, limit: u32) {
    let s = |x: i32| c.s(x);
    c.card(r, CARD, BORDER, 1);
    c.text(c.big, color, RECT { left: r.left + s(20), top: r.top + s(18), right: r.right - s(20), bottom: r.top + s(60) }, big, 0);
    c.text(c.body, MUTED, RECT { left: r.left + s(20), top: r.top + s(62), right: r.right - s(20), bottom: r.top + s(82) }, sub, 0);
    if let Some(p) = pct {
        c.bar(r.left + s(20), r.top + s(92), r.right - r.left - s(40), p, limit, color);
    }
}

/// The graph card: a title, "The last N readings", and the graph.
/// `right_pad` keeps the title clear of a button in the corner.
#[allow(clippy::too_many_arguments)]
unsafe fn graph_card(c: &Canvas, r: RECT, label: &str, readings: usize, values: &[f64], max: Option<f64>, color: u32, right_pad: i32) -> RECT {
    let s = |x: i32| c.s(x);
    c.card(r, CARD, BORDER, 1);
    let left = if rtl() { r.left + s(20) + right_pad } else { r.left + s(20) };
    let right = if rtl() { r.right - s(20) } else { r.right - s(20) - right_pad };
    c.text(c.strong, TEXT, RECT { left, top: r.top + s(14), right, bottom: r.top + s(34) }, label, 0);
    c.text(c.small, MUTED, RECT { left, top: r.top + s(34), right, bottom: r.top + s(52) }, &format!("The last {readings} readings"), 0);
    let inner = RECT { left: r.left + s(20), top: r.top + s(60), right: r.right - s(20), bottom: r.bottom - s(20) };
    if !values.is_empty() {
        c.area(inner, values, max, color);
    }
    inner
}

/// The Memory and CPU screens: number and graph on the left, the process
/// list (a real control) on the right.
unsafe fn proc_page(c: &Canvas, v: &View, rc: RECT, page: usize) {
    let s = |x: i32| c.s(x);
    let graph = page == P_CPU || v.mem_graph;
    let g = proc_geo(rc.right, rc.bottom, c.d, graph);
    let Some(snap) = &v.snap else { return };
    if page == P_MEMORY {
        number_card(c, g.head, &format::bytes(snap.mem_free()),
            &format!("free  \u{b7}  {} of {} in use", format::bytes(snap.mem_used), format::bytes(snap.mem_total)), RAM_PURPLE, Some(snap.mem_percent()), v.mem_limit);
        if let Some(gr) = g.graph {
            graph_card(c, gr, &format!("Memory use: alert above {}%", v.mem_limit), v.hist.len(), &hist(v, |h| h.mem), Some(100.0), RAM_PURPLE, s(32));
            // The X that closes the graph (top right; top left in
            // right-to-left languages), drawn as two lines, not a character.
            let x = g.toggle;
            c.round(x, ZEBRA, s(6));
            let m = s(9);
            let p = CreatePen(PS_SOLID, s(2).max(1), MUTED);
            let op = SelectObject(c.dc, p);
            MoveToEx(c.dc, x.left + m, x.top + m, std::ptr::null_mut());
            LineTo(c.dc, x.right - m, x.bottom - m);
            MoveToEx(c.dc, x.right - m, x.top + m, std::ptr::null_mut());
            LineTo(c.dc, x.left + m, x.bottom - m);
            SelectObject(c.dc, op);
            DeleteObject(p);
        } else {
            c.button(g.toggle, "Show graph");
        }
    } else {
        number_card(c, g.head, &format::percent(snap.cpu_percent), "all processor cores together", CPU_BLUE, Some(snap.cpu_percent), v.cpu_limit);
        if let Some(gr) = g.graph {
            graph_card(c, gr, &format!("CPU alert: above {}% for 1 minute", v.cpu_limit), v.hist.len(), &hist(v, |h| h.cpu), Some(100.0), CPU_BLUE, 0);
        }
    }
    if page == P_CPU && v.can_elevate {
        admin_bar(c, rc, "Run as admin to see all processes");
    }
    // The count, above the list.
    if !v.proc_note.is_empty() {
        c.text(c.small, MUTED, RECT { left: g.list.left, top: g.list.top - s(22), right: g.list.right, bottom: g.list.top - s(4) }, &v.proc_note, 0);
    }
}

/// The orange bar that restarts the app as administrator.
unsafe fn admin_bar(c: &Canvas, rc: RECT, words: &str) {
    let r = admin_rect(rc.right, c.d);
    c.round(r, NET_ORANGE, c.s(8));
    let font = ui_font(c.d, 14, 600);
    c.text(font, CARD, r, words, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    DeleteObject(font);
}

unsafe fn metric_page(c: &Canvas, v: &View, rc: RECT, page: usize) {
    let s = |x: i32| c.s(x);
    let Some(snap) = &v.snap else { return };
    let x0 = s(28);
    let cw = rc.right - s(56);
    let top = s(8 + 24 + 52);
    let mut head = RECT { left: x0, top, right: x0 + cw, bottom: top + s(120) };
    let mut graph = RECT { left: x0, top: head.bottom + s(16), right: x0 + cw, bottom: (rc.bottom - s(24)).max(head.bottom + s(120)) };
    if page == P_NETWORK {
        let g = net_geo(rc.right, rc.bottom, c.d);
        (head, graph) = (g.head, g.graph);
        if v.can_elevate {
            admin_bar(c, rc, "Run as admin to see each speed");
        }
        let label = RECT { left: g.list.left, top: g.list.top - s(22), right: g.list.right, bottom: g.list.top - s(4) };
        c.text(c.small, MUTED, label, "Programs with open connections, their speed and who they talk to. Only administrators can measure speed.", 0);
    }
    if page == P_GPU {
        let (big, sub) = match snap.gpu_percent {
            Some(p) => (format::percent(p), "the busiest part of the GPU (3D, video, copy...), as Task Manager shows it".to_string()),
            None => ("-".to_string(), if v.gpu_note.is_empty() { "Reading...".to_string() } else { v.gpu_note.clone() }),
        };
        number_card(c, head, &big, &sub, GPU_TEAL, snap.gpu_percent, 100);
        graph_card(c, graph, "GPU use", v.hist.len(), &hist(v, |h| h.gpu), Some(100.0), GPU_TEAL, 0);
        return;
    }
    number_card(c, head, &format!("\u{2193} {}", format::mbps(snap.net_down_bps)), &format::net_detail(snap.net_connected, snap.net_up_bps), NET_ORANGE, None, 0);
    let inner = graph_card(c, graph, "Download speed. There are no network alerts.", v.hist.len(), &[], None, NET_ORANGE, 0);
    let half = (inner.bottom - inner.top) / 2;
    c.area(RECT { bottom: inner.top + half - s(8), ..inner }, &hist(v, |h| h.down), None, NET_ORANGE);
    c.text(c.small, MUTED, RECT { left: inner.left, top: inner.top + half, right: inner.right, bottom: inner.top + half + s(18) }, "Upload speed", 0);
    c.area(RECT { top: inner.top + half + s(22), ..inner }, &hist(v, |h| h.up), None, CPU_BLUE);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [DisplayMode; 3] = [DisplayMode::Widget, DisplayMode::Taskbar, DisplayMode::Sidebar];

    fn display(mode: DisplayMode) -> Vec<Spec> {
        layout_table(mode).specs.into_iter().filter(|s| s.page == P_DISPLAY).collect()
    }

    #[test]
    fn options_show_only_under_their_display_mode() {
        let ids = |m| display(m).iter().map(|s| s.id).collect::<Vec<_>>();
        assert!(MODES.iter().all(|&m| ids(m) == ids(MODES[0])), "one order for every mode");
        for (i, &mode) in MODES.iter().enumerate() {
            let specs = display(mode);
            let find = |id: i32| specs.iter().find(|s| s.id == id).unwrap();
            let shown = |id: i32| !find(id).hidden;
            assert_eq!(shown(ID_ONTOP), mode == DisplayMode::Widget);
            assert_eq!(shown(ID_OPACITY), mode == DisplayMode::Widget);
            assert_eq!(shown(ID_TB_CPU), mode == DisplayMode::Taskbar);
            assert_eq!(shown(ID_EDGE), mode == DisplayMode::Sidebar);
            assert_eq!(shown(ID_MONITOR), mode == DisplayMode::Sidebar);
            assert_eq!(shown(ID_SHOW_CPU), mode != DisplayMode::Taskbar);
            // Every option sits under the chosen choice and above the next.
            let radio = [ID_MODE_WIDGET, ID_MODE_TASKBAR, ID_MODE_STRIP].map(|id| find(id).y);
            let next = radio.get(i + 1).copied().unwrap_or(i32::MAX);
            for s in specs.iter().filter(|s| !s.hidden && s.x >= 24 && s.kind != Kind::Sub) {
                assert!(s.y > radio[i] && s.y < next, "{mode:?} {} {}", s.id, s.y);
            }
            // Nothing shown is on top of anything else.
            let boxes: Vec<_> = specs.iter().filter(|s| !s.hidden && s.kind == Kind::Radio).map(|s| (s.y - 10, s.y + 50)).collect();
            for c in layout_table(mode).cards.iter().filter(|c| c.page == P_DISPLAY && c.x > 0) {
                assert!(boxes.iter().all(|&(a, b)| c.y >= b || c.y + c.h <= a), "{mode:?} card {}", c.y);
            }
        }
    }

    #[test]
    fn preview_goes_beside_or_above() {
        assert_eq!(display_columns(500), (500, None));
        for avail in [680, 900, 1400] {
            let (choices, side) = display_columns(avail);
            let (x, w_) = side.unwrap();
            assert!(choices >= CHOICES_MIN && w_ >= SIDE_MIN && x >= choices && x + w_ <= avail, "{avail}");
        }
    }

    #[test]
    fn left_list_and_title_bar_at_any_scale() {
        for d in [96, 120, 144, 192] {
            let s = |v: i32| v * d / 96;
            assert_eq!(nav_item_height(s(700), 11, d), s(NAV_ITEM));
            assert_eq!(nav_item_height(s(440), 11, d), s(440) / 11);
            assert_eq!(caption_hit(s(1000) - 1, s(1000), d), HTCLOSE);
            assert_eq!(caption_hit(s(1000 - CAP_BTN_W) - 1, s(1000), d), HTMAXBUTTON);
            assert_eq!(caption_hit(s(10), s(1000), d), HTSYSMENU);
            assert_eq!(caption_hit(s(300), s(1000), d), HTCAPTION);
        }
    }
}
