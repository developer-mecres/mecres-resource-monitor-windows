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

mod arrange;
mod caption;
mod events;
mod nav;
mod pages;
mod rows;

use std::cell::{Cell, RefCell};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{SetScrollInfo, DRAWITEMSTRUCT, MEASUREITEMSTRUCT, NMHDR};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, GetKeyState, TrackMouseEvent, TME_HOVER, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, VK_BACK, VK_ADD, VK_CONTROL, VK_DELETE, VK_DOWN, VK_OEM_MINUS, VK_OEM_PLUS, VK_SUBTRACT, VK_UP, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::activity::{self, Action, Entry, Suggestion};
use monitor_core::chart;
use monitor_core::logtext;
use monitor_core::feedback::Rating;
use monitor_core::i18n::{n_, tr, tr_ctx, trf, trn};
use monitor_core::folders::{self, Totals};
use monitor_core::settings::{DisplayMode, Edge, Metric, Settings, TrayShows, REFRESH_CHOICES, SPIKE_WINDOWS};
use monitor_core::tasks::{self, CpuRow, Group, KillAction};
use monitor_core::{format, picks, sensors, Snapshot, Volume};

use super::style::*;
use super::util::{local_time_text, w};
use super::activitypage::{self, ID_RANGE, ID_TAB};
use super::{proctip, welcome};

use caption::*;
use events::*;
pub use events::{pretranslate, ListEvent};
pub use nav::draw_icon;
use nav::*;
use pages::*;
use rows::*;

// ---- Sizes at 96 DPI: the left list and the title bar, half again as large
// as Windows' own (owner, 23 Dec) ----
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
/// The screens' names, in English; shown with `tr`.
pub const PAGES: [&str; N_PAGES] = [
    n_("Overview"),
    n_("Activity"),
    n_("Memory"),
    n_("CPU"),
    n_("GPU"),
    n_("Network"),
    n_("Disks"),
    n_("Display modes"),
    n_("Help and support"),
    n_("About"),
    n_("Settings"),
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
/// listed only while "Show GPU" is on (owner, 21 Dec).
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
pub const ID_NET_LIST: i32 = 216;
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
const ID_TEMP_NOTE: i32 = 446;
pub const ID_AUTO_UPDATE: i32 = 450;
pub const ID_BETA: i32 = 451;
pub const ID_CHECK_UPDATES: i32 = 452;
pub const ID_UPDATE_STATUS: i32 = 456;
pub const ID_SOURCE: i32 = 453;
pub const ID_POLICY: i32 = 459;
const ID_ABOUT_VERSION: i32 = 454;
const ID_ABOUT_SCAN: i32 = 455;
/// Settings > General: the language in use (it follows Windows).
const ID_LANGUAGE: i32 = 457;
pub const ID_SUPPORT: i32 = 460;
pub const ID_TICKETS_BTN: i32 = 465;
pub const ID_FEEDBACK: i32 = 461;
/// Width of the Help page's buttons (px): the same for each, so they line up.
const HELP_BUTTON_W: i32 = 170;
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
        for (i, t) in [n_("CPU"), n_("Memory"), n_("Network"), n_("Disk"), n_("GPU"), n_("Temperature")].iter().enumerate() {
            let (col, row) = (i as i32 % 3, i as i32 / 3);
            self.sp(Kind::Check, first + i as i32, tr(t), 16 + col * 132, self.y + 10 + row * 30, 124, 24);
        }
        self.y += 80;
    }
}

/// A drop-down's choice as `layout_table` writes it, in the language in
/// use: "Left", "5 seconds", "85%", "240 px".
fn combo_item(item: &str) -> String {
    const ITEMS: &[&str] = &[
        n_("screen edge\u{4}Left"),
        n_("screen edge\u{4}Right"),
        n_("CPU %"),
        n_("Memory %"),
        n_("Network"),
        n_("Temperature"),
        n_("Icon only"),
    ];
    let digits = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    if let Some(n) = item.strip_suffix(" px").filter(|n| digits(n)) {
        return trf("{0} px", &[&n]);
    }
    if let Some(v) = monitor_core::logtext::amount(item) {
        return v;
    }
    ITEMS.iter().find(|k| k.rsplit('\u{4}').next() == Some(item)).map_or_else(|| item.to_string(), |k| tr(k).to_string())
}

const NEVER_SENT: &str = n_("Never sent: file, folder or app names, anything you type, or any personal or financial information.");
/// Shown with `tr`.
pub const GPU_OFF_NOTE: &str = n_("Adds a GPU screen, an Overview graph and a widget and taskbar choice.");
pub const TEMP_OFF_NOTE: &str = n_("Adds an Overview graph and a widget, taskbar and tray icon choice.");

/// Every control of the settings-style pages. `mode`: the chosen display,
/// whose options show under its choice. The order of the controls is the
/// same for every mode.
fn layout_table(mode: DisplayMode) -> Layout {
    let mut b = B { page: 0, y: 0, indent: 0, hide: false, last: (0, 0), out: Layout { specs: Vec::new(), cards: Vec::new(), bottoms: [0; N_PAGES] } };

    b.page(P_DISPLAY);
    b.head(tr("How do you want to see your numbers?"));
    // The widget and the strip share one choice of numbers: room is left for
    // it under whichever is chosen, and it is placed there at the end.
    const SHARED: i32 = 30 + 80 + 22;
    let mut shared_at = 0;
    b.radio(ID_MODE_WIDGET, tr("1 \u{b7} Desktop widget"), tr("A small panel you can drag anywhere on the desktop."));
    b.block(mode == DisplayMode::Widget, |b| {
        b.check(ID_ONTOP, tr("Always on top"), tr("Stays above other windows"));
        b.check(ID_CLICK, tr("Click-through"), tr("Clicks go to the window below. Ctrl+Shift+M turns it off."));
        b.combo(ID_OPACITY, tr("Opacity"), tr("How see-through the widget is"), "100%|85%|70%|50%", 120);
        if mode == DisplayMode::Widget {
            shared_at = b.y;
            b.y += SHARED;
        }
    });
    b.radio(ID_MODE_TASKBAR, tr("2 \u{b7} Taskbar readout"), tr("One or two numbers on the taskbar, next to the clock."));
    b.block(mode == DisplayMode::Taskbar, |b| {
        b.sp(Kind::Head, 0, tr("Taskbar readout shows (pick up to two)"), 0, b.y, -1, 24);
        b.y += 30;
        b.metrics(ID_TB_CPU);
        b.sp(Kind::Sub, 0, tr("Changes show at once. On a vertical taskbar, only the numbers show."), 0, b.y, -1, 18);
        b.y += 22;
    });
    b.radio(ID_MODE_STRIP, tr("3 \u{b7} Screen-edge strip"), tr("Reserves a screen edge, so maximized windows don't cover it."));
    b.block(mode == DisplayMode::Sidebar, |b| {
        b.combo(ID_EDGE, tr("Edge"), tr("Which side of the screen"), "Left|Right", 120);
        b.combo(ID_WIDTH, tr("Width"), tr("Wider fits longer drive names"), "180 px|240 px|300 px|360 px", 120);
        b.combo(ID_MONITOR, tr_ctx("monitor\u{4}Display"), tr("Which screen it sits on"), tr("Main display"), 180);
        if mode == DisplayMode::Sidebar {
            shared_at = b.y;
            b.y += SHARED;
        }
    });
    let end = b.y;
    b.y = shared_at;
    b.block(mode != DisplayMode::Taskbar, |b| {
        b.sp(Kind::Head, 0, tr("Widget and strip show"), 0, b.y, -1, 24);
        b.y += 30;
        b.metrics(ID_SHOW_CPU);
        b.sp(Kind::Sub, 0, tr("GPU and temperature need turning on in Settings first."), 0, b.y, -1, 18);
        b.y += 22;
    });
    b.y = end;

    b.page(P_SETTINGS);
    b.head(tr("General"));
    b.combo(ID_REFRESH, tr("Update every"), tr("How often the numbers refresh"), "1 second|3 seconds|5 seconds|10 seconds", 140);
    b.check(ID_STARTUP, tr("Start with Windows"), tr("Opens to the tray when you sign in"));
    b.combo(ID_TRAY, tr("Tray icon shows"), tr("The live number next to the clock"), "CPU %|Memory %|Network|Temperature|Icon only", 140);
    // Read-only: the app follows Windows' display language (no picker).
    b.card(60);
    b.sp(Kind::Label, ID_LANGUAGE, "", 16, b.y + 10, -1, 22);
    b.sp(Kind::Sub, 0, tr("Follows your Windows display language"), 16, b.y + 32, -1, 18);
    b.y += 64;
    b.head(tr("GPU and temperature"));
    b.check_with(ID_SHOW_GPU, tr("Show GPU use"), ID_GPU_NOTE, tr(GPU_OFF_NOTE));
    b.check_with(ID_SHOW_TEMP, tr("Show temperature"), ID_TEMP_NOTE, tr(TEMP_OFF_NOTE));
    b.head(tr("Alerts"));
    b.check(ID_NOTIFY, tr("Show Windows notifications"), tr("When a limit below is crossed"));
    b.button(ID_PAUSE_ALERTS, tr("Pause"), tr("Pause alerts"), tr("No notifications for 1 hour"), 100);
    b.number(ID_MEM_ON, tr("Alert me when memory use goes above"), ID_MEM_LIMIT, "%");
    b.number(ID_CPU_ON, tr("Alert me when CPU is above, 1 minute"), ID_CPU_LIMIT, "%");
    b.number(ID_DISK_ON, tr("Alert me when a drive is fuller than"), ID_DISK_LIMIT, "%");
    b.card(84);
    let y = b.y;
    b.sp(Kind::Check, ID_SPIKE_ON, tr("Storage spike: a folder suddenly grows"), 16, y + 10, -1, 24);
    b.sp(Kind::Sub, 0, tr("Alert when it grows by"), 37, y + 50, 140, 18);
    b.sp(Kind::Button, STEP_BASE + 6, "\u{2212}", 180, y + 44, 30, 30);
    b.sp(Kind::Edit, ID_SPIKE_GB, "", 214, y + 46, 48, 26);
    b.sp(Kind::Button, STEP_BASE + 7, "+", 266, y + 44, 30, 30);
    b.sp(Kind::Label, 0, tr("GB within"), 304, y + 50, 70, 20);
    b.sp(Kind::Combo, ID_SPIKE_WIN, "30 seconds|1 minute|5 minutes", 378, y + 46, 130, 300);
    b.y += 88;
    b.check(ID_MEMSPIKE, tr("Memory spike"), tr("Free RAM falls by 3 GB within a minute"));
    b.check(ID_CPUSPIKE, tr("CPU spike"), tr("CPU jumps by 50 points and stays up"));
    b.sp(Kind::Sub, 0, tr("There are no network alerts."), 0, b.y + 2, -1, 18);
    b.y += 24;
    // The drive switches moved to the Disks screen, where people look for
    // them (owner, 21 Dec). This points there.
    b.head(tr("Drives to monitor"));
    b.button(ID_OPEN_DISKS, tr("Open Disks"), tr("Turn drives on or off"), tr("Each drive has its own check box on the Disks screen."), 120);
    b.head(tr("Privacy"));
    b.check(ID_SHARE, tr("Share usage and diagnostic data"), tr(NEVER_SENT));

    b.page(P_HELP);
    b.head(tr("Get help"));
    // All three buttons on this page share one width, so they line up.
    b.button(ID_SUPPORT, tr("Contact support"), tr("Send a support request"), tr("We reply by email."), HELP_BUTTON_W);
    b.button(ID_TICKETS_BTN, tr("My tickets"), tr("Your support requests"), tr("Replies from Mecres Support show here."), HELP_BUTTON_W);
    b.button(ID_FEEDBACK, tr("Submit feedback"), tr("Tell us what you think"), tr("Ideas, bugs, anything you'd change."), HELP_BUTTON_W);
    b.head(tr("How is Mecres Resource Monitor working for you?"));
    b.card(52);
    let y = b.y;
    b.sp(Kind::Button, ID_LIKE, Rating::Up.label(), 12, y + 10, 96, 32);
    b.sp(Kind::Button, ID_DISLIKE, Rating::Down.label(), 116, y + 10, 96, 32);
    b.y += 56;

    b.page(P_ABOUT);
    b.card(92);
    let y = b.y;
    // The name is painted beside the icon.
    b.sp(Kind::Sub, ID_ABOUT_VERSION, "", 94, y + 50, -1, 20);
    b.y += 96;
    b.head(tr("Updates"));
    if super::system::packaged() {
        b.card(48);
        b.sp(Kind::Label, 0, tr("Updates arrive through the Microsoft Store"), 16, b.y + 13, -1, 22);
        b.y += 52;
    } else {
        b.check(ID_AUTO_UPDATE, tr("Install updates automatically"), tr("New versions come from GitHub Releases"));
        b.check(ID_BETA, tr("Get beta versions"), tr("Try new features before everyone else"));
        b.card(60);
        b.sp(Kind::Label, 0, tr("Check for updates"), 16, b.y + 10, 0, 22);
        b.sp(Kind::Sub, ID_UPDATE_STATUS, tr("Checks GitHub for a new version"), 16, b.y + 32, 0, 18);
        b.sp(Kind::Button, ID_CHECK_UPDATES, tr("Check now"), -(120 + 16), b.y + 14, 120, 32);
        b.y += 64;
    }
    b.head(tr("Security"));
    b.card(60);
    b.sp(Kind::Label, ID_ABOUT_SCAN, "", 16, b.y + 10, -1, 42);
    b.y += 64;
    b.head(tr("Open source"));
    b.button(ID_SOURCE, tr("View code"), tr("The full code is public"), tr("GNU AGPL 3.0, so anyone can check what the app does"), 120);
    b.button(ID_POLICY, tr("Privacy policy"), tr("How your data is handled"), tr("Opens mecres.com in your browser"), 120);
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
    tabs: Vec<HWND>,
    ranges: Vec<HWND>,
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
    drive_choices: Vec<String>,
    drive_picker: bool,
    /// The chosen Activity tab has a list of alerts.
    list_shown: bool,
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
        // The tabs are one group and the ranges another: Tab goes to the
        // chosen one, the arrow keys choose.
        let group = |id: i32, n: usize, label: fn(usize) -> &'static str| -> Vec<HWND> {
            (0..n).map(|i| {
                let first = if i == 0 { WS_GROUP | WS_TABSTOP } else { 0 };
                let h = mk(panel, "BUTTON", label(i), (BS_AUTORADIOBUTTON | BS_PUSHLIKE) as u32 | first, 0, id + i as i32);
                SendMessageW(h, BM_SETCHECK, (i == 0) as usize, 0);
                h
            }).collect()
        };
        let tabs = group(ID_TAB, activitypage::TABS, activitypage::tab_label);
        let ranges = group(ID_RANGE, activitypage::RANGES, activitypage::range_label);
        let drive_filter = mk(panel, "COMBOBOX", "", WS_TABSTOP | WS_GROUP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL, 0, ID_DRIVE_FILTER);
        let list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_LIST);
        let details = mk(panel, "EDIT", "", WS_TABSTOP | WS_GROUP | (ES_MULTILINE | ES_READONLY) as u32 | WS_VSCROLL, 0, ID_DETAILS);
        let sug = [mk(panel, "BUTTON", "", btn, 0, ID_SUGGEST1), mk(panel, "BUTTON", "", btn, 0, ID_SUGGEST2)];
        let mem_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_MEM_LIST);
        let cpu_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_CPU_LIST);
        let net_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_NET_LIST);
        let kill_btns = [
            mk(panel, "BUTTON", tr("End task"), btn, 0, ID_END_TASK),
            mk(panel, "BUTTON", tr("Kill process (Del)"), btn, 0, ID_KILL),
            mk(panel, "BUTTON", tr("Kill process tree (Shift+Del)"), btn, 0, ID_KILL_TREE),
        ];
        let show_all = mk(panel, "BUTTON", tr("Show all processes"), BS_AUTOCHECKBOX as u32 | WS_TABSTOP | WS_GROUP, 0, ID_SHOW_ALL);
        let drives_list = mk(panel, "LISTBOX", "", rows, WS_EX_CLIENTEDGE, ID_DRIVES);
        let folder_path = mk(panel, "STATIC", "", SS_LEFT | SS_NOPREFIX | SS_ENDELLIPSIS, 0, ID_FOLDER_PATH);
        let folder_up = mk(panel, "BUTTON", tr("Up one folder"), btn, 0, ID_FOLDER_UP);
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
                // One line each, cut with "..." when a translation is longer
                // than the room; the taller ones wrap.
                Kind::Head | Kind::Label | Kind::Sub => {
                    let cut = if sp.h <= 24 { SS_ENDELLIPSIS } else { 0 };
                    ("STATIC", SS_LEFT | SS_NOPREFIX | WS_GROUP | cut, 0)
                }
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
                    let t = w(&combo_item(item));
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
            drive_choices: Vec::new(),
            drive_picker: false,
            list_shown: true,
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
        ui.set_text(ID_LANGUAGE, &trf("Language: {0}", &[&monitor_core::i18n::language().native]));
        ui.show_folders(None, tr("Click a drive to see its folders, largest first."));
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
                let l = w(it.map(|p| tr(PAGES[p])).unwrap_or(""));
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
        let Some(c) = self.ctls.iter().find(|c| c.id == id) else { return };
        // A right-aligned button is as wide as its words: new words, new place.
        let resize = c.kind == Kind::Button && c.spec.0 < 0 && c.spec.2 > 0 && window_text(c.hwnd) != text;
        set_window_text(c.hwnd, text);
        if resize {
            self.layout();
        }
    }

    /// Help: the My tickets button, with how many replies are waiting.
    /// Settings > Alerts: the button says what pressing it does.
    pub fn set_paused(&mut self, paused: bool) {
        if paused != self.paused_shown {
            self.paused_shown = paused;
            self.set_text(ID_PAUSE_ALERTS, if paused { tr("Resume") } else { tr("Pause") });
        }
    }

    pub fn set_tickets_label(&self, unread: usize) {
        let text = if unread > 0 { trn("My tickets ({0} new)", "My tickets ({0} new)", unread as u64) } else { tr("My tickets").to_string() };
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

    /// Puts every control in step with the settings. A number box being
    /// typed in is left alone.
    pub fn sync(&mut self, c: &Settings, monitor_count: usize, volumes: &[Volume]) {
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
                        let t = w(&if i == 0 { tr("Main display").to_string() } else { trf("Display {0}", &[&(i + 1)]) });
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
            self.set_text(ID_SPIKE_GB, &monitor_core::i18n::num(c.spike_gb, if c.spike_gb.fract() == 0.0 { 0 } else { 1 }));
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

    /// Shows or hides the list of alerts, as the chosen tab needs.
    pub fn sync_tab(&mut self) {
        let list = activitypage::has_list(self.tab());
        if list != self.list_shown {
            self.list_shown = list;
            self.show_controls();
            self.layout();
            // The controls moved over each other: draw them all afresh.
            // SAFETY: our window.
            unsafe { RedrawWindow(self.panel, std::ptr::null(), std::ptr::null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN) };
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
                let all = w(tr("All drives"));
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
                // Stored in English; shown in the language in use.
                let mut s = format!("{}\r\n{}\r\n\r\n", logtext::title(&e.title), local_time_text(e.at));
                for (k, v) in &e.details {
                    s.push_str(&trf("{0}: {1}", &[&logtext::label(k), &logtext::value_of(k, v)]));
                    s.push_str("\r\n");
                }
                if let Some(g) = sug {
                    s.push_str("\r\n");
                    s.push_str(tr("What you can do"));
                    s.push_str("\r\n");
                    s.push_str(&g.text.replace("\r\n", "\n").replace('\n', "\r\n"));
                }
                s
            }
            None if sug.is_some() => sug.map(|g| g.text.replace("\r\n", "\n").replace('\n', "\r\n")).unwrap_or_default(),
            None if empty => tr("No alerts here yet. Alerts you get show up in the list.").to_string(),
            None => tr("Pick an alert to see its details.").to_string(),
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

    /// Empties both process lists (when their screens close).
    pub fn clear_processes(&mut self) {
        fill_list(self.mem_list, &[], None, false);
        fill_list(self.cpu_list, &[], None, false);
        fill_list(self.net_list, &[], None, false);
        self.net_rows.clear();
        self.mem_rows.clear();
        self.cpu_rows.clear();
        PROC_ROWS.with(|p| *p.borrow_mut() = Default::default());
        proctip::set_starters(&[]);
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

// ---- Keys and clicks on the lists, seen before the dialog manager ----

// ---- The title bar, drawn by us inside the window ----

// ---- The left list of screens, drawn like the mockup ----

thread_local! {
    /// The row of the left list under the pointer, or -1.
    static NAV_HOT: Cell<i32> = const { Cell::new(-1) };
}

// ---- The coloured list rows ----

// ---- The panel: background, cards, painted screens, scrolling ----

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

    /// Two controls with one number: text meant for one goes to the other.
    #[test]
    fn every_control_has_its_own_number() {
        let mut seen = std::collections::HashMap::new();
        for line in include_str!("mainwin.rs").lines().chain(include_str!("activitypage.rs").lines()) {
            let line = line.trim_start_matches("pub ").trim_start_matches("(super) ");
            let Some((name, n)) = line.strip_prefix("const ID_").and_then(|l| l.split_once(": i32 = ")) else { continue };
            let n: i32 = n.split(';').next().unwrap().parse().unwrap();
            assert_eq!(seen.insert(n, name.to_string()), None, "{n} is used twice, by {name} too");
        }
        assert!(seen.len() > 50, "{}", seen.len());
    }
}
