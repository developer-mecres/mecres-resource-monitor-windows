//! The Windows app: one UI thread that owns all state, plus one folder
//! watcher thread per fixed drive that only sends messages over a channel.
//!
//! Thread safety: `App` lives in a thread-local on the UI thread and is never
//! shared. Window procedures reach it with `try_borrow_mut`, so a message
//! that arrives while the state is busy (Windows can call a window procedure
//! again from inside some API calls) is skipped or re-posted instead of
//! panicking. Message boxes and menus run with no borrow held.

mod activitypage;
mod foldercache;
mod hoverinfo;
mod netinfo;
mod folderscan;
mod feedback;
mod hovertip;
mod http;
mod iowrites;
mod mainwin;
mod menu;
mod panel;
mod proctip;
mod users;
mod report;
mod sampler;
mod secret_store;
mod sensors;
mod signing;
mod store;
mod style;
mod support;
mod system;
mod tasks;
mod tickets;
mod tray;
mod updater;
mod usn;
mod util;
mod watcher;
mod welcome;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::SystemTime;

use monitor_core::activity::{self, Entry};
use monitor_core::chart;
use monitor_core::usage::{self, History};
use monitor_core::feedback::Rating;
use monitor_core::folders::Totals;
use monitor_core::tasks::{KillAction, OsPaths, Proc, Target};
use monitor_core::alerts::{self, AlertEngine, AlertKind};
use monitor_core::settings::{Consent, DisplayMode, Edge, Metric, Settings, TrayShows, REFRESH_CHOICES};
use monitor_core::episode::Episode;
use monitor_core::spike::{SpikeDetector, SpikeInfo};
use monitor_core::writers::SETTLE_SECS;
use monitor_core::update;
use monitor_core::{consent, format, picks, sensors as sensor_logic, Snapshot};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT};
use windows_sys::Win32::UI::Shell::{NIN_BALLOONUSERCLICK, NIN_POPUPCLOSE, NIN_POPUPOPEN, NIN_SELECT};
// NIN_SELECT | NINF_KEY: the user picked the icon with the keyboard.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use panel::Line;
use util::{now_secs, w};
use watcher::{Watch, WatchMsg};

const MAIN_CLASS: &str = "MecresResourceMonitorMain";
const WM_SHOW_ACTIVITY: u32 = WM_APP + 3;
/// The ticket status worker finished.
const WM_TICKETS: u32 = WM_APP + 8;
const TIMER_ID: usize = 1;
/// One quick second reading of the processes when the CPU screen opens
/// (CPU % needs two readings).
const TIMER_PROCS: usize = 2;
/// Asks the support relay about open tickets every 15 minutes.
const TIMER_TICKETS: usize = 3;
const TICKETS_EVERY_MS: u32 = 15 * 60 * 1000;
/// One quick check soon after the app starts.
const TIMER_TICKETS_FIRST: usize = 4;
/// Opening Help asks again only when the last check is older than this.
const TICKETS_MIN_GAP_SECS: u64 = 30;
const HOTKEY_ID: i32 = 1;
const WATCH_RETRY_SECS: u64 = 60;
/// Readings kept for the graphs (2 minutes at the default 3 seconds... and
/// 10 minutes at 5 seconds); small enough to never matter for memory.
const HISTORY: usize = 120;
/// Storage alerts that can still get more spikes or findings.
const MAX_EPISODES: usize = 16;
/// What each app used is written to disk this often, and when the app quits.
const USAGE_SAVE_SECS: u64 = 3600;
const ID_OPEN_MAIN: u16 = 2;
const REPO: &str = "https://github.com/developer-mecres/mecres-resource-monitor-windows";

// Menu command ids.
const ID_HELP: u16 = 4;
const ID_MODE: u16 = 10; // +0 widget, +1 taskbar, +2 sidebar
const ID_ABOUT: u16 = 93;
const ID_EXIT: u16 = 99;

struct App {
    inst: HINSTANCE,
    hwnd: HWND,
    cfg: Settings,
    settings_mtime: Option<SystemTime>,
    told_save_failed: bool,
    needs_consent: bool,
    sampler: sampler::Sampler,
    alerts: AlertEngine,
    spikes: SpikeDetector,
    io: iowrites::IoReader,
    /// What each app used over the last week, for the Activity graphs.
    usage: History,
    usage_saved: u64,
    /// Saving it failed; said once per run.
    usage_unsaved: bool,
    /// Which app has which colour in those graphs.
    colors: chart::Colors,
    last: Option<Snapshot>,
    /// Every drive found, turned-off ones included, for the Settings list.
    all_volumes: Vec<monitor_core::Volume>,
    paused_until: Option<u64>,
    entries: Vec<Entry>,
    next_id: u64,
    tray: tray::Tray,
    balloon_entry: Option<u64>,
    panel: HWND,
    panel_mode: DisplayMode,
    act: Option<mainwin::Ui>,
    /// Recent readings for the graphs.
    hist: std::collections::VecDeque<mainwin::Point>,
    /// GPU use and temperature (a thread runs only while they're shown).
    sensors: sensors::Sensors,
    /// This copy runs as administrator.
    elevated: bool,
    /// Processes for the Memory and CPU screens, read only while one shows.
    procs: tasks::ProcReader,
    net: netinfo::Net,
    procs_now: Vec<Proc>,
    procs_prev: Option<(std::time::Instant, Vec<Proc>)>,
    os_paths: OsPaths,
    /// Memory groups opened by the user, by group key.
    open_groups: HashSet<String>,
    /// Folder sizes on the Disks screen: the scan, what it found, and the
    /// folders above it (finished ones are shown again without a rescan).
    scanner: folderscan::Scanner,
    /// Folder sizes kept up to date in the background (docs/FOLDER-CACHE.md).
    cache: foldercache::FolderCache,
    /// Recent storage spikes by alert, so later findings and further spikes
    /// go into the alert they belong to.
    episodes: Vec<Episode>,
    /// A storage spike's notification, waiting a moment for its cause: the
    /// alert, how many others came with it and when to stop waiting.
    spike_note: Option<(u64, usize, std::time::Instant)>,
    folder_now: Option<Totals>,
    /// `folder_now` was counted directly and is complete: nothing updates it.
    folder_counted: bool,
    folder_up: Vec<(String, Option<Totals>)>,
    /// The CPU list with every process, filtered for "Show all processes".
    cpu_all: Vec<monitor_core::tasks::CpuRow>,
    proc_note: String,
    can_elevate: bool,
    /// The lines under Settings' GPU and temperature switches, as shown.
    sensor_notes: (String, String),
    act_ids: Vec<u64>,
    tx: Sender<WatchMsg>,
    rx: Receiver<WatchMsg>,
    watch_tried: HashMap<String, u64>,
    /// Alerts appended to the log file since it was last rewritten.
    appended: usize,
    /// False until the first real reading (the first tick only primes rates).
    primed: bool,
    upd: updater::Updater,
    upd_sched: update::Schedule,
    /// An update found while "Install updates automatically" is off, waiting for the user.
    upd_offer: Option<update::Plan>,
    /// One line for Settings > Updates.
    upd_status: String,
    /// Support tickets with a reply not yet opened, and when the relay was last asked.
    tickets_unread: usize,
    tickets_last: u64,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    // Kept apart from APP so painting never waits on, or fails for, the state.
    static LINES: RefCell<Vec<Line>> = const { RefCell::new(Vec::new()) };
    static MODE: Cell<Option<DisplayMode>> = const { Cell::new(None) };
    // Also apart from APP, so a drive-removal request or an Explorer restart
    // is never missed just because the state was busy at that moment.
    static WATCHES: RefCell<Vec<(Watch, isize)>> = const { RefCell::new(Vec::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

/// A ticket status check is running (only one at a time), and its answer.
static TICKETS_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TICKETS_RESULT: std::sync::Mutex<Option<Vec<monitor_core::support::ListItem>>> = std::sync::Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

pub fn run() {
    // After an update, wait for the old copy to quit before taking its place.
    let updated = updater::after_start();
    // After "Restart as administrator", wait for the old copy to quit.
    system::wait_after_restart();
    let Some(_mutex) = system::single_instance() else {
        // Already running: ask that copy to show its window, then leave.
        let class = w(MAIN_CLASS);
        // SAFETY: plain window lookup and post.
        unsafe {
            let other = FindWindowW(class.as_ptr(), std::ptr::null());
            if !other.is_null() {
                PostMessageW(other, WM_SHOW_ACTIVITY, 0, 0);
            }
        }
        return;
    };
    // Only the copy that runs may clean up an earlier update's files.
    updater::remove_leftovers();
    // SAFETY: process-wide setting made before any window exists. Fails
    // harmlessly on Windows versions without per-monitor v2.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // SAFETY: handle of our own exe.
    let inst = unsafe { GetModuleHandleW(std::ptr::null()) } as HINSTANCE;

    let mut cfg = store::load_settings();
    let needs_consent = consent::needs_consent(system::region().as_deref(), system::time_zone().as_deref());
    if needs_consent && cfg.consent == Consent::Unknown {
        let yes = ask_consent();
        cfg.consent = if yes { Consent::Granted } else { Consent::Denied };
        cfg.share_data = yes;
    }
    let first_run = !cfg.display_chosen;
    if first_run {
        welcome::register_class(inst);
        feedback::register_class(inst);
        if let Some(m) = welcome::ask(inst, cfg.display_mode, std::ptr::null_mut()) {
            cfg.display_mode = m;
        }
        // Asked once. Closing it keeps the widget; Display modes can change it.
        cfg.display_chosen = true;
    }
    let saved = store::save_settings(&cfg);
    system::set_start_with_windows(cfg.start_with_os);
    report::start(&cfg, needs_consent);
    report::app_opened(&cfg, first_run);

    let class = w(MAIN_CLASS);
    // SAFETY: standard class registration and window creation.
    let hwnd = unsafe {
        let (icon, icon_sm) = util::class_icons();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_proc),
            hInstance: inst,
            hIcon: icon,
            hIconSm: icon_sm,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        panel::register_class(inst);
        mainwin::register_class(inst);
        welcome::register_class(inst);
        feedback::register_class(inst);
        support::register_class(inst);
        tickets::register_class(inst);
        hovertip::register_class(inst);
        proctip::register_class(inst);
        // A hidden top-level window (not message-only) so it also receives
        // broadcasts such as TaskbarCreated and WM_DEVICECHANGE.
        CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0,
            std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null())
    };
    if hwnd.is_null() {
        return;
    }
    let tc = w("TaskbarCreated");
    let (tx, rx) = channel();
    let now = now_secs();
    let entries = store::load_activity(now);
    let next_id = activity::next_id(&entries);
    let (usage, damaged) = store::load_usage(now);
    if damaged {
        report::log("warn", "The usage history was damaged and starts again");
    }
    let app = App {
        inst,
        hwnd,
        settings_mtime: settings_mtime(),
        told_save_failed: !saved,
        needs_consent,
        sampler: sampler::Sampler::new(),
        alerts: AlertEngine::new(),
        spikes: SpikeDetector::new(),
        io: iowrites::IoReader::new(),
        usage,
        usage_saved: now,
        usage_unsaved: false,
        colors: Default::default(),
        last: None,
        all_volumes: Vec::new(),
        paused_until: None,
        entries,
        next_id,
        tray: tray::Tray::new(hwnd),
        balloon_entry: None,
        panel: std::ptr::null_mut(),
        panel_mode: cfg.display_mode,
        act: None,
        hist: std::collections::VecDeque::new(),
        sensors: sensors::Sensors::new(),
        elevated: tasks::is_elevated(),
            can_elevate: tasks::can_elevate(),
        procs: tasks::ProcReader::new(),
        net: Default::default(),
        procs_now: Vec::new(),
        procs_prev: None,
        os_paths: tasks::os_paths(),
        open_groups: HashSet::new(),
        scanner: folderscan::Scanner::new(),
        cache: foldercache::FolderCache::new(hwnd),
        episodes: Vec::new(),
        spike_note: None,
        folder_now: None,
        folder_counted: false,
        folder_up: Vec::new(),
        cpu_all: Vec::new(),
        proc_note: String::new(),
        sensor_notes: (String::new(), String::new()),
        act_ids: Vec::new(),
        tx,
        rx,
        watch_tried: HashMap::new(),
        appended: 0,
        primed: false,
        upd: updater::Updater::new(hwnd),
        upd_sched: update::Schedule::new(now),
        upd_offer: None,
        upd_status: "Checks GitHub for a new version".to_string(),
        tickets_unread: 0,
        tickets_last: 0,
        cfg,
    };
    // SAFETY: valid string.
    let tc_msg = unsafe { RegisterWindowMessageW(tc.as_ptr()) };
    TASKBAR_CREATED.with(|c| c.set(tc_msg));
    // When the app runs as administrator, Windows blocks messages from
    // normal programs. Let through only Explorer's restart notice, the tray
    // icon's clicks and a second copy's "show yourself"; none carry pointers.
    // SAFETY: our window.
    unsafe {
        for m in [tc_msg, tray::WM_TRAY, WM_SHOW_ACTIVITY] {
            if m != 0 {
                ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, std::ptr::null_mut());
            }
        }
    }
    APP.with(|c| *c.borrow_mut() = Some(app));
    with(|a| {
        a.make_panel();
        // Take a first reading now so the first shown numbers are real
        // (CPU and network need two readings), then tick in half a second.
        a.sampler.sample();
        // SAFETY: our window.
        unsafe {
            SetTimer(a.hwnd, TIMER_ID, 500, None);
            SetTimer(a.hwnd, TIMER_TICKETS, TICKETS_EVERY_MS, None);
            SetTimer(a.hwnd, TIMER_TICKETS_FIRST, 8000, None);
        }
        if !saved {
            a.tray.balloon("Settings can't be saved", "The app's data folder can't be written. Changes last until you quit.");
        } else if updated {
            a.tray.balloon(
                "Mecres Resource Monitor was updated",
                &format!("You now have version {}.", updater::current_version().display()),
            );
        } else if first_run {
            // Windows 11 hides new tray icons, so say where the app went.
            a.tray.balloon(
                "Mecres Resource Monitor is running",
                "Click its icon next to the clock to open it, or right-click for options. If it's hidden, click the ^ arrow.",
            );
        }
        // Open the main window, except when Windows starts the app at sign-in.
        if !std::env::args().any(|x| x == "--autostart") {
            a.open_main(mainwin::P_OVERVIEW, None);
        }
    });
    // Ctrl+Shift+M always gets you out of click-through. If another app
    // already owns the shortcut, Display modes in the app still works.
    // SAFETY: our window; 'M' is the virtual key for M.
    unsafe { RegisterHotKey(hwnd, HOTKEY_ID, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, b'M' as u32) };

    // SAFETY: standard message loop.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            // Shortcut keys and clicks on the lists (Del, Shift+Del, Space
            // on a drive, Enter on a folder), before the dialog manager.
            if let Some((e, stop)) = mainwin::pretranslate(&msg) {
                ui_event(UiEvent::List(e));
                if stop {
                    continue;
                }
            }
            let main = mainwin::OPEN.with(|o| o.get());
            if !main.is_null() && IsDialogMessageW(main, &msg) != 0 {
                continue; // Tab, Shift+Tab and arrow keys between controls.
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

const CONSENT_BODY: &str = "This helps us fix crashes and see which features people use. It never sends \
    file, folder or app names, anything you type, or any personal or financial information.\n\n\
    The app is open source, so anyone can check the code:\n{REPO}\n\n\
    You can change this later in the app under Settings.";

/// Shows a task dialog and returns the id of the button picked, or None if
/// task dialogs aren't available. Closing it with Esc or X returns Some(2)
/// (IDCANCEL).
fn task_dialog(main: &str, body: &str, buttons: &[(i32, &str)], default: i32, command_links: bool) -> Option<i32> {
    task_dialog_ex(main, body, buttons, default, command_links, None, std::ptr::null_mut()).map(|(p, _)| p)
}

/// The same, with an optional check box under the buttons ("Don't show
/// this again") and an owner window. Returns the button and the check box.
fn task_dialog_ex(main: &str, body: &str, buttons: &[(i32, &str)], default: i32, command_links: bool, verify: Option<&str>, owner: HWND) -> Option<(i32, bool)> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::Controls::{
        TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_USE_COMMAND_LINKS,
    };
    type TaskDialogFn = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut i32) -> i32;
    let title = w("Mecres Resource Monitor");
    let main_w = w(main);
    let body_w = w(body);
    let texts: Vec<Vec<u16>> = buttons.iter().map(|(_, t)| w(t)).collect();
    let verify_w = verify.map(w);
    let btns: Vec<TASKDIALOG_BUTTON> = buttons
        .iter()
        .zip(&texts)
        .map(|((id, _), t)| TASKDIALOG_BUTTON { nButtonID: *id, pszButtonText: t.as_ptr() })
        .collect();
    // SAFETY: every pointer refers to a buffer that lives until the call returns.
    unsafe {
        let mut c: TASKDIALOGCONFIG = std::mem::zeroed();
        c.cbSize = std::mem::size_of::<TASKDIALOGCONFIG>() as u32;
        c.hwndParent = owner;
        c.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | if command_links { TDF_USE_COMMAND_LINKS } else { 0 };
        if let Some(v) = &verify_w {
            c.pszVerificationText = v.as_ptr();
        }
        c.pszWindowTitle = title.as_ptr();
        c.pszMainInstruction = main_w.as_ptr();
        c.pszContent = body_w.as_ptr();
        c.cButtons = btns.len() as u32;
        c.pButtons = btns.as_ptr();
        c.nDefaultButton = default;
        if owner.is_null() {
            c.pfCallback = Some(task_dialog_icon);
        }
        // Looked up at run time, not linked: the function only exists in the
        // modern controls library, and linking it would stop the app from
        // starting at all if that library weren't loaded.
        let lib = w("comctl32.dll");
        let module = LoadLibraryW(lib.as_ptr());
        if module.is_null() {
            return None;
        }
        let f = GetProcAddress(module, c"TaskDialogIndirect".as_ptr() as *const u8)?;
        // SAFETY: the documented signature of TaskDialogIndirect.
        let td = std::mem::transmute::<unsafe extern "system" fn() -> isize, TaskDialogFn>(f);
        let mut picked = 0i32;
        let mut checked = 0i32;
        // None only when task dialogs aren't there at all (callers then use
        // a message box). A dialog that failed or was closed by its owner
        // going away counts as Cancel, never as a yes.
        if td(&c, &mut picked, std::ptr::null_mut(), &mut checked) < 0 {
            return Some((2, false));
        }
        Some((picked, checked != 0))
    }
}

/// Puts the Mecres icon on a dialog that has no window behind it; its title
/// bar and taskbar button would otherwise show the generic one.
unsafe extern "system" fn task_dialog_icon(hwnd: HWND, msg: i32, _: WPARAM, _: LPARAM, _: isize) -> i32 {
    if msg == windows_sys::Win32::UI::Controls::TDN_CREATED {
        let (big, small) = util::class_icons();
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big as LPARAM);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, small as LPARAM);
    }
    0 // S_OK: carry on as usual.
}

/// The one-time EU/UK question, with "Share data" as the default button
/// (Enter picks it). Nothing is pre-ticked.
fn ask_consent() -> bool {
    let body = CONSENT_BODY.replace("{REPO}", REPO);
    match task_dialog("Share usage and diagnostic data?", &body, &[(100, "Share data"), (101, "Don't share")], 100, false) {
        // Closing the dialog (Esc or X) counts as "Don't share".
        Some(picked) => picked == 100,
        None => {
            // Task dialogs need the modern controls manifest; fall back if absent.
            let t = w(&format!("{body}\n\nYes shares data. No doesn't."));
            let c = w("Share usage and diagnostic data?");
            // SAFETY: modal box with no owner.
            unsafe {
                MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON1 | MB_SETFOREGROUND) == IDYES
            }
        }
    }
}

const MODES: [DisplayMode; 3] = [DisplayMode::Widget, DisplayMode::Taskbar, DisplayMode::Sidebar];

fn settings_mtime() -> Option<SystemTime> {
    store::data_dir().and_then(|d| std::fs::metadata(d.join("settings.json")).ok()).and_then(|m| m.modified().ok())
}

/// The text under a notification's title.
fn note_text(why: Option<String>, more: usize) -> String {
    let why = why.map(|w| format!("{w} ")).unwrap_or_default();
    if more > 0 {
        format!("{why}And {more} more. Click to see details.")
    } else {
        format!("{why}Click to see details.")
    }
}

impl App {
    fn save(&mut self) {
        let ok = store::save_settings(&self.cfg);
        self.settings_mtime = settings_mtime();
        if !ok && !self.told_save_failed {
            self.told_save_failed = true;
            self.balloon_entry = None;
            self.tray.balloon("Settings can't be saved", "The app's data folder can't be written. Changes last until you quit.");
        }
    }

    fn set_timer(&self) {
        let ms = self.cfg.refresh_secs.max(1) * 1000;
        // SAFETY: our window; same id replaces the old timer.
        unsafe { SetTimer(self.hwnd, TIMER_ID, ms, None) };
    }

    fn make_panel(&mut self) {
        let old = self.panel;
        self.panel = std::ptr::null_mut();
        panel::destroy(old, self.panel_mode);
        self.panel_mode = self.cfg.display_mode;
        MODE.with(|m| m.set(Some(self.panel_mode)));
        self.panel = panel::create(self.inst, &self.cfg);
        self.refresh_lines();
        self.place_panel();
    }

    fn place_panel(&self) {
        let n = LINES.with(|l| l.borrow().len());
        panel::place(self.panel, &self.cfg, n);
    }

    fn tick(&mut self) {
        if !self.primed {
            self.primed = true;
            self.set_timer(); // From now on, the user's refresh rate.
        }
        self.reload_if_edited();
        while let Ok(m) = self.rx.try_recv() {
            match m {
                WatchMsg::Growth(g) => self.spikes.record_growth(g),
                WatchMsg::Stopped(v) => self.drop_watch(&v),
            }
        }
        // A gap far longer than the refresh rate means the PC slept (or the
        // clock moved): restart network rates and delay an overdue update
        // check until Wi-Fi is back.
        let woke = now_secs();
        if self.last.as_ref().is_some_and(|p| woke < p.at || woke - p.at > alerts::MAX_GAP_SECS) {
            self.resumed(woke);
        }
        self.maybe_check_updates();
        self.sensors.poll();
        let mut snap = self.sampler.sample();
        if self.last.as_ref().is_some_and(|p| !p.net_connected) && snap.net_connected {
            // The network is back: don't sit out a long backoff.
            self.upd_sched.network_back(snap.at);
            report::network_back();
        }
        snap.gpu_percent = self.sensors.gpu.value();
        snap.temp_c = self.sensors.temp.value();
        // Drives the user turned off leave everything: screens, readouts,
        // alerts and growth tracking. New drives start on.
        let list_changed = snap.volumes.iter().map(|v| &v.id).ne(self.all_volumes.iter().map(|v| &v.id));
        self.all_volumes = snap.volumes.clone();
        snap.volumes.retain(|v| self.cfg.monitors_volume(&v.id));
        // Spikes, folder watching and the graphs are for real disks only: a
        // cloud drive's letter repeats what happens on C:.
        let mut disks = snap.clone();
        disks.volumes.retain(|v| sampler::has_disk(&v.id));
        self.start_watchers(&disks);
        if list_changed {
            self.sync_main();
        }

        let new_minute = self.record_usage(&disks);
        let mut fired = self.alerts.evaluate(&snap, &self.cfg);
        if self.cfg.storage_spike {
            // Write totals, to name the app that most likely caused a spike.
            // Skipped while spike alerts are off, so they cost nothing then.
            let io = self.io.read();
            self.spikes.record_writes(snap.at, io, &self.cfg);
            self.spikes.record_swap(snap.at, iowrites::page_files(), &self.cfg);
        }
        let spikes = self.spikes.check(&disks, &self.cfg);
        let mut infos = Vec::new();
        for (a, i) in spikes {
            // It goes on from an alert already in the list: no new one.
            if i.continues && self.spike_goes_on(&i, snap.at) {
                continue;
            }
            fired.push(a);
            infos.push(i);
        }
        let notify = alerts::should_notify(&self.cfg, snap.at, self.paused_until);
        let mut last_id = None;
        let mut why = None;
        if !fired.is_empty() {
            // A drive that stays full alerts once a day, not at every sign-in.
            fired.retain(|a| !activity::is_repeat(&self.entries, a));
            for a in &fired {
                report::track("alert_shown", &[("kind", report::kind_name(a.kind))]);
                let mut e = Entry::from_alert(self.next_id, a);
                // Memory and CPU alerts name the app behind them.
                if !matches!(a.kind, AlertKind::Storage | AlertKind::StorageSpike) {
                    let memory = matches!(a.kind, AlertKind::Memory | AlertKind::MemorySpike);
                    if let Some((what, who)) = self.usage.cause(memory, tasks::cores()) {
                        why = Some(format!("{what}: {who}."));
                        e.details.insert(0, (what.into(), who));
                    }
                }
                self.next_id += 1;
                if let Some(i) = infos.iter().find(|i| e.kind == AlertKind::StorageSpike && e.drive.as_ref() == Some(&i.volume)) {
                    self.episodes.push(Episode::new(e.id, i.clone()));
                    if self.episodes.len() > MAX_EPISODES {
                        self.episodes.remove(0);
                    }
                }
                store::append_activity(&e);
                self.appended += 1;
                last_id = Some(e.id);
                self.entries.insert(0, e);
            }
            self.entries.truncate(activity::MAX_ENTRIES);
            // Keep the file near the limit too, without rewriting it often.
            if self.appended > activity::MAX_ENTRIES / 4 && self.entries.len() >= activity::MAX_ENTRIES {
                store::rewrite_activity(&self.entries);
                self.appended = 0;
            }
        }
        if !fired.is_empty() {
            if notify {
                let more = fired.len() - 1;
                match (fired.last(), last_id) {
                    // Its cause is known within a few seconds.
                    (Some(a), Some(id)) if a.kind == AlertKind::StorageSpike => self.note_spike(id, more),
                    (Some(a), _) => {
                        self.balloon_entry = last_id;
                        self.tray.balloon(&a.title, &note_text(why, more));
                    }
                    _ => {}
                }
            }
            self.refill_activity(None);
        }
        self.settle_spikes();
        self.hist.push_back(mainwin::Point {
            cpu: snap.cpu_percent,
            mem: snap.mem_percent(),
            down: snap.net_down_bps,
            up: snap.net_up_bps,
            gpu: snap.gpu_percent.unwrap_or(f64::NAN),
            temp: snap.temp_c.unwrap_or(f64::NAN),
        });
        while self.hist.len() > HISTORY {
            self.hist.pop_front();
        }
        self.last = Some(snap);
        if new_minute {
            self.refresh_chart();
        }
        if let Some(ui) = self.act.as_mut().filter(|u| u.page == mainwin::P_DISKS) {
            // Free space changes: keep the drive list's numbers fresh.
            ui.refresh_drives(&self.cfg, &self.all_volumes);
        }
        self.show_first_drive();
        self.refresh_procs();
        if let Some(n) = self.spike_note.as_ref().filter(|n| std::time::Instant::now() >= n.2) {
            self.show_spike_note(n.0);
        }
        self.cache_step();
        self.sync_pause();
        self.update_sensor_wants();
        self.sync_sensor_notes();
        self.push_view();
        self.update_tray();
        let height = || panel::content_height(&panel_lines(), 96);
        let before = height();
        self.refresh_lines();
        // The widget is created before the first reading, so it has to grow
        // when its rows change. Only then, so a drag isn't interrupted.
        if self.panel_mode == DisplayMode::Taskbar
            || (self.panel_mode == DisplayMode::Widget && height() != before)
        {
            self.place_panel();
        }
        if !self.panel.is_null() {
            // SAFETY: our window; repaint later from the message loop.
            unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.panel, std::ptr::null(), 0) };
        }
    }

    /// Picks up changes made by hand in settings.json (Settings > Settings
    /// file). A file that doesn't parse only resets the bad fields.
    fn reload_if_edited(&mut self) {
        let m = settings_mtime();
        if m.is_none() || m == self.settings_mtime {
            return;
        }
        self.settings_mtime = m;
        let Some(text) = store::data_dir().and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok()) else { return };
        let new = Settings::from_json(&text);
        if new != self.cfg {
            let old = std::mem::replace(&mut self.cfg, new);
            self.apply(&old);
        }
    }

    /// Side effects of a settings change.
    fn apply(&mut self, old: &Settings) {
        report::settings_changed(&self.cfg, self.needs_consent);
        if self.cfg.hidden_volumes != old.hidden_volumes {
            // A drive turned off leaves the readout now, not at the next reading.
            let cfg = &self.cfg;
            if let Some(s) = self.last.as_mut() {
                s.volumes.retain(|v| cfg.monitors_volume(&v.id));
            }
            self.push_view();
        }
        if self.cfg.beta != old.beta {
            // Leaving beta drops a waiting pre-release; joining checks soon.
            if !self.cfg.beta && self.upd_offer.as_ref().is_some_and(|p| p.prerelease) {
                self.upd_offer = None;
                self.upd_status = "Checks GitHub for a new version".into();
                self.sync_update_ui();
            }
            self.upd_sched.check_soon(now_secs());
        }
        let c = &self.cfg;
        if c.refresh_secs != old.refresh_secs {
            self.set_timer();
        }
        if c.start_with_os != old.start_with_os {
            system::set_start_with_windows(c.start_with_os);
        }
        let panel_changed = c.display_mode != old.display_mode
            || c.widget_on_top != old.widget_on_top
            || c.widget_opacity != old.widget_opacity
            || c.sidebar_edge != old.sidebar_edge
            || c.sidebar_width != old.sidebar_width
            || c.sidebar_monitor != old.sidebar_monitor;
        if panel_changed {
            self.make_panel();
        } else {
            if c.widget_click_through != old.widget_click_through && self.panel_mode == DisplayMode::Widget {
                panel::set_click_through(self.panel, c.widget_click_through);
            }
            // Every change shows at once: new lines, new size, and a repaint
            // now rather than at the next reading (Arif, 21 Dec: picking what
            // the taskbar readout shows used to wait for the next refresh).
            self.refresh_lines();
            self.place_panel();
            if !self.panel.is_null() {
                // SAFETY: our window.
                unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.panel, std::ptr::null(), 0) };
            }
        }
        if self.cfg.cpu_show_all != old.cpu_show_all {
            self.show_cpu_rows();
        }
        let (g, t) = (self.cfg.show_gpu && !old.show_gpu, self.cfg.show_temp && !old.show_temp);
        if g || t {
            self.sensors.look_again(g, t);
        }
        self.update_sensor_wants();
        self.update_tray();
        self.sync_main();
    }

    fn start_watchers(&mut self, snap: &Snapshot) {
        if !self.cfg.storage_spike {
            // Nothing needs folder events: stop watching and free the threads.
            stop_all_watches();
            return;
        }
        // A drive that was turned off stops being watched.
        let stale: Vec<String> = WATCHES.with(|w_| {
            w_.borrow().iter().filter(|(x, _)| !snap.volumes.iter().any(|v| v.id == x.volume)).map(|(x, _)| x.volume.clone()).collect()
        });
        for vol in stale {
            WATCHES.with(|w_| {
                for (x, _) in w_.borrow().iter().filter(|(x, _)| x.volume == vol) {
                    x.cancel();
                }
            });
            self.drop_watch(&vol);
            // Turned back on, it is watched again at once.
            self.watch_tried.remove(&vol);
        }
        let now = snap.at;
        for v in &snap.volumes {
            if WATCHES.with(|w_| w_.borrow().iter().any(|(x, _)| x.volume == v.id)) {
                continue;
            }
            let tried = self.watch_tried.get(&v.id).copied();
            if tried.is_some_and(|t| now.saturating_sub(t) < WATCH_RETRY_SECS && now >= t) {
                continue;
            }
            self.watch_tried.insert(v.id.clone(), now);
            if !sampler::is_fixed(&v.id) {
                continue;
            }
            if let Some(watch) = watcher::start(&v.id, self.tx.clone()) {
                let dn = register_handle_notify(self.hwnd, watch.raw());
                WATCHES.with(|w_| w_.borrow_mut().push((watch, dn)));
            }
        }
    }

    fn drop_watch(&mut self, vol: &str) {
        WATCHES.with(|w_| {
            w_.borrow_mut().retain(|(x, dn)| {
                if x.volume == vol {
                    unregister_handle_notify(*dn);
                    false
                } else {
                    true
                }
            })
        });
    }

    fn update_tray(&mut self) {
        let Some(s) = &self.last else { return };
        let icon = match self.cfg.tray_shows {
            TrayShows::Cpu => format!("{:.0}", s.cpu_percent.clamp(0.0, 100.0)),
            TrayShows::Ram => format!("{:.0}", s.mem_percent().clamp(0.0, 100.0)),
            TrayShows::Net => {
                let v = (s.net_down_bps.max(0.0) * 8.0 / 1_000_000.0).round().min(999.0);
                format!("{v:.0}")
            }
            // No reading (yet): the Mecres icon.
            TrayShows::Temp => s.temp_c.map(|t| format!("{:.0}", t.clamp(0.0, 999.0))).unwrap_or_default(),
            TrayShows::IconOnly => String::new(),
        };
        let net = if s.net_connected {
            format!("Down {}  Up {}", format::mbps(s.net_down_bps), format::mbps(s.net_up_bps))
        } else {
            "No network connection".to_string()
        };
        let mut tip = format!("Mecres Resource Monitor\nCPU {}  Memory {}\n{net}", format::percent(s.cpu_percent), format::percent(s.mem_percent()));
        if let Some(g) = s.gpu_percent {
            tip.push_str(&format!("\nGPU {}", format::percent(g)));
        }
        if let Some(t) = s.temp_c {
            tip.push_str(&format!("\nTemperature {}", format::celsius(t)));
        }
        if self.paused_until.is_some_and(|p| p > s.at) {
            tip.push_str("\nAlerts paused");
        }
        self.tray.update(&icon, &tip);
    }

    fn refresh_lines(&self) {
        let lines = match &self.last {
            None => {
                let mut out = vec![Line::text("Reading...", 0)];
                if self.cfg.display_mode != DisplayMode::Taskbar {
                    out.push(Line::brand());
                }
                out
            }
            Some(s) => {
                let (metrics, compact) = match self.cfg.display_mode {
                    DisplayMode::Widget => (&self.cfg.widget_metrics, false),
                    DisplayMode::Sidebar => (&self.cfg.sidebar_metrics, false),
                    DisplayMode::Taskbar => (&self.cfg.taskbar_metrics, true),
                };
                // A taskbar at the left or right: numbers only (Arif, 21 Dec).
                let vertical = compact && panel::taskbar_vertical();
                let mut out = Vec::new();
                for m in metrics.iter() {
                    // A number this PC doesn't report isn't shown at all.
                    let missing = match m {
                        Metric::Gpu => self.sensors.gpu == sensors::Sensor::Missing,
                        Metric::Temp => self.sensors.temp == sensors::Sensor::Missing,
                        _ => false,
                    };
                    if missing {
                        continue;
                    }
                    if !compact && !out.is_empty() {
                        out.push(Line::pair(panel::Kind::Separator, "", "", 0));
                    }
                    metric_lines(*m, s, &self.cfg, compact, vertical, &mut out);
                }
                if metrics.is_empty() {
                    out.push(Line::text("Nothing picked. Pick under Display.", 0));
                }
                // The widget and strip carry the app's name at the bottom.
                if !compact {
                    out.push(Line::pair(panel::Kind::Separator, "", "", 0));
                    let sidebar = self.cfg.display_mode == DisplayMode::Sidebar;
                    out.push(if sidebar { Line::brand_big() } else { Line::brand() });
                }
                out
            }
        };
        LINES.with(|l| *l.borrow_mut() = lines);
    }

    /// Opens the main window on a page. `select` picks an alert on the
    /// Activity page (for a clicked notification).
    fn open_main(&mut self, page: usize, select: Option<u64>) {
        let alive = self.act.as_ref().is_some_and(|u| unsafe { IsWindow(u.hwnd) } != 0);
        if !alive {
            self.act = mainwin::create(self.inst, &version_text(self.cfg.beta), &scan_text());
            self.act_ids.clear();
            // A new window shows its own first texts: fill them in again.
            self.sensor_notes = (String::new(), String::new());
            self.sync_update_ui();
            self.sync_tickets_badge();
        }
        let n = panel::monitors().len();
        let Some(ui) = self.act.as_mut() else { return };
        ui.sync(&self.cfg, n, &self.all_volumes);
        ui.set_paused(self.paused_until.is_some_and(|p| p > now_secs()));
        if let Some(id) = select {
            // Go to the tab the alert is on, and to its drive if another one
            // is picked.
            if let Some(e) = self.entries.iter().find(|e| e.id == id) {
                ui.set_tab(chart::Metric::of(e.kind));
                if ui.drive_key() != activity::drive_of(e) {
                    ui.clear_drive();
                }
            }
        }
        if !alive && ui.page == page {
            // A new window starts on this page, so set_page sees no change.
            report::track("screen_viewed", &[("screen", monitor_core::telemetry::Value::Text(mainwin::PAGE_IDS[page.min(mainwin::N_PAGES - 1)].into()))]);
        }
        ui.set_page(page);
        let hwnd = ui.hwnd;
        self.refill_activity(select);
        // SAFETY: our window.
        unsafe {
            ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(hwnd);
        }
        self.sync_sensor_notes();
        self.page_changed();
    }

    /// Hands the latest numbers to the canvas and repaints it if shown.
    fn push_view(&self) {
        let Some(ui) = &self.act else { return };
        let c = &self.cfg;
        let spike = if c.storage_spike {
            format!("On: alert when a folder grows by {} GB within {}.", c.spike_gb, format::window(c.spike_window_secs))
        } else {
            "Off.".to_string()
        };
        mainwin::set_view(mainwin::View {
            snap: self.last.clone(),
            hist: self.hist.iter().copied().collect(),
            refresh_secs: c.refresh_secs,
            mem_limit: c.mem_limit,
            cpu_limit: c.cpu_limit,
            disk_limit: c.disk_limit,
            mem_on: c.mem_alert,
            cpu_on: c.cpu_alert,
            disk_on: c.disk_alert,
            spike_text: spike,
            recent: self.entries.iter().take(3).map(|e| (e.title.clone(), e.at)).collect(),
            show_gpu: self.gpu_shown(),
            show_temp: self.temp_shown(),
            gpu_note: view_note(self.sensors.gpu, "This PC doesn't report GPU use the app can read."),
            temp_note: view_note(self.sensors.temp, "This PC doesn't report a temperature the app can read."),
            mem_graph: c.mem_graph,
            proc_note: self.proc_note.clone(),
            can_elevate: self.can_elevate,
        });
        ui.invalidate();
    }

    fn sync_main(&mut self) {
        let n = panel::monitors().len();
        if let Some(ui) = self.act.as_mut() {
            ui.sync(&self.cfg, n, &self.all_volumes);
        }
        self.sync_sensor_notes();
        self.push_view();
    }

    /// GPU and temperature are read only while something shows them: the
    /// main window, the readout, or the tray icon's number.
    fn update_sensor_wants(&mut self) {
        let c = &self.cfg;
        // SAFETY: our window.
        let main = self.act.as_ref().is_some_and(|u| unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 });
        let list = match c.display_mode {
            DisplayMode::Widget => &c.widget_metrics,
            DisplayMode::Sidebar => &c.sidebar_metrics,
            DisplayMode::Taskbar => &c.taskbar_metrics,
        };
        let gpu = c.show_gpu && (main || list.contains(&Metric::Gpu));
        let temp = c.show_temp && (main || list.contains(&Metric::Temp) || c.tray_shows == TrayShows::Temp);
        self.sensors.set_wanted(gpu, temp, c.refresh_secs);
    }

    /// GPU shows when switched on, unless this PC doesn't report it.
    fn gpu_shown(&self) -> bool {
        self.cfg.show_gpu && self.sensors.gpu != sensors::Sensor::Missing
    }

    fn temp_shown(&self) -> bool {
        self.cfg.show_temp && self.sensors.temp != sensors::Sensor::Missing
    }

    /// The grey lines under Settings' GPU and temperature switches, and the
    /// GPU screen in the left list.
    fn sync_sensor_notes(&mut self) {
        let gpu_page = self.gpu_shown();
        if let Some(ui) = self.act.as_mut() {
            ui.show_gpu_page(gpu_page);
        }
        let gpu = match (self.cfg.show_gpu, self.sensors.gpu) {
            (false, _) => mainwin::GPU_OFF_NOTE.to_string(),
            (true, sensors::Sensor::Value(v)) => format!("On. GPU use now: {}.", format::percent(v)),
            (true, sensors::Sensor::Missing) => "This PC doesn't report GPU use the app can read, so GPU isn't shown.".to_string(),
            (true, _) => "On. Reading GPU use...".to_string(),
        };
        let temp = match (self.cfg.show_temp, self.sensors.temp) {
            (false, _) => mainwin::TEMP_OFF_NOTE.to_string(),
            (true, sensors::Sensor::Value(v)) => format!("On. The hottest sensor is at {} now.", format::celsius(v)),
            (true, sensors::Sensor::Missing) => "This PC doesn't report a temperature the app can read.".to_string(),
            (true, _) => "On. Reading the temperature...".to_string(),
        };
        if (gpu.as_str(), temp.as_str()) != (self.sensor_notes.0.as_str(), self.sensor_notes.1.as_str()) {
            if let Some(ui) = &self.act {
                ui.set_sensor_notes(&gpu, &temp);
                self.sensor_notes = (gpu, temp);
            }
        }
    }

    /// The main window moved to another screen (or opened): start or stop
    /// what that screen needs.
    fn page_changed(&mut self) {
        let page = self.act.as_ref().map(|u| u.page);
        if page == Some(mainwin::P_HELP) && now_secs().saturating_sub(self.tickets_last) >= TICKETS_MIN_GAP_SECS {
            self.refresh_tickets();
        }
        self.refresh_chart();
        if page != Some(mainwin::P_DISKS) {
            // A folder is counted for the user only while the Disks screen shows.
            self.scanner.stop();
        }
        self.show_first_drive();
        self.cache_step();
        self.refresh_procs();
        self.update_sensor_wants();
        self.push_view();
    }

    /// The Disks screen opens with the first drive already picked, so its
    /// folders show without a click.
    fn show_first_drive(&mut self) {
        if self.folder_now.is_some() {
            return;
        }
        // SAFETY: our window.
        let Some(ui) = self.act.as_ref().filter(|u| u.page == mainwin::P_DISKS && unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 }) else {
            return;
        };
        let Some(id) = ui.drive_at(0) else { return };
        ui.select_drive(0);
        self.open_drive(&id);
    }
    /// Tells the folder cache about the drives and how busy the PC is, and
    /// keeps the folder on screen up to date.
    fn cache_step(&mut self) {
        // SAFETY: our window.
        let visible = self.act.as_ref().is_some_and(|u| unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 });
        let on_disks = visible && self.act.as_ref().is_some_and(|u| u.page == mainwin::P_DISKS);
        let Some(s) = &self.last else { return };
        // Fixed drives only: a count would hold a USB stick open.
        let roots: Vec<String> = s.volumes.iter().filter(|v| sampler::is_fixed(&v.id)).map(|v| format!("{}\\", v.id)).collect();
        self.cache.tick(roots, s.cpu_percent, self.scanner.running());
        if !on_disks {
            self.cache.unview();
        } else if !self.cache.viewing() && !self.scanner.running() && !self.folder_counted {
            // Back on the screen: carry on with the folder it shows.
            if let Some(t) = self.folder_now.take() {
                self.start_folder(t.path.clone(), Some(t));
            }
        }
    }

    /// Reads processes for the Memory or CPU screen, only while one shows.
    fn refresh_procs(&mut self) {
        // SAFETY: our window.
        let visible = self.act.as_ref().is_some_and(|u| unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 });
        let page = self.act.as_ref().map(|u| u.page).unwrap_or(0);
        if !(visible && matches!(page, mainwin::P_MEMORY | mainwin::P_CPU | mainwin::P_NETWORK)) {
            if !self.procs_now.is_empty() || self.procs_prev.is_some() {
                // Nothing is kept once the screens close.
                self.procs_now = Vec::new();
                self.procs_prev = None;
                self.cpu_all = Vec::new();
                self.procs.clear();
                if let Some(ui) = self.act.as_mut() {
                    ui.clear_processes();
                }
            }
            return;
        }
        let now = self.procs.read(true);
        let at = std::time::Instant::now();
        let unreadable = now.iter().filter(|p| p.pid != 0 && p.mem.is_none() && p.cpu_secs.is_none()).count();
        let count = now.iter().filter(|p| p.pid != 0).count();
        let mut note = format!("{count} processes");
        if unreadable > 0 && !self.elevated {
            note.push_str(&format!("  \u{b7}  {unreadable} can't be read without administrator rights"));
        }
        self.proc_note = note;
        let mut measuring = false;
        if page == mainwin::P_MEMORY {
            let groups = monitor_core::tasks::group_memory(&now, &self.os_paths);
            if let Some(ui) = self.act.as_mut() {
                ui.fill_memory(&groups, &self.open_groups, false);
            }
        } else if page == mainwin::P_NETWORK {
            let open = self.net.read(self.elevated);
            let mut list: Vec<mainwin::NetRow> = now
                .iter()
                .filter(|p| p.pid != 0)
                .filter_map(|p| {
                    let n = open.get(&p.pid)?;
                    Some(mainwin::NetRow {
                        pid: p.pid,
                        created: p.created,
                        name: p.name.clone(),
                        user: p.user.clone(),
                        count: n.count,
                        address: self.net.address(n),
                        down: n.down,
                        up: n.up,
                    })
                })
                .collect();
            let speed = |r: &mainwin::NetRow| r.down.unwrap_or(0) + r.up.unwrap_or(0);
            list.sort_by(|a, b| speed(b).cmp(&speed(a)).then(b.count.cmp(&a.count)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            if let Some(ui) = self.act.as_mut() {
                ui.fill_net(&list);
            }
        } else {
            match &self.procs_prev {
                Some((t, before)) => {
                    let secs = at.duration_since(*t).as_secs_f64();
                    self.cpu_all = monitor_core::tasks::cpu_rows(before, &now, secs, tasks::cores(), true);
                }
                None => {
                    measuring = true;
                    self.cpu_all = Vec::new();
                }
            }
            self.show_cpu_rows_measuring(measuring);
        }
        self.procs_prev = Some((at, now.clone()));
        self.procs_now = now;
        self.sync_kill_buttons();
        if self.procs.checking() || measuring {
            // CPU % needs a second reading: take it soon, not a full refresh later.
            // The same while signatures are being checked, to show whose each process is.
            // SAFETY: our window; a one-shot timer, killed when it fires.
            unsafe { SetTimer(self.hwnd, TIMER_PROCS, 700, None) };
        }
    }

    fn show_cpu_rows(&mut self) {
        self.show_cpu_rows_measuring(false);
    }

    fn show_cpu_rows_measuring(&mut self, measuring: bool) {
        let show_all = self.cfg.cpu_show_all;
        let rows = monitor_core::tasks::visible_cpu(self.cpu_all.clone(), show_all);
        if let Some(ui) = self.act.as_mut() {
            if ui.page == mainwin::P_CPU {
                ui.fill_cpu(&rows, measuring, show_all);
            }
        }
    }

    /// Opens or closes a Memory group, and redraws the list from the last
    /// reading (no new reading needed).
    fn set_group(&mut self, row: usize, open: Option<bool>) {
        let Some(r) = self.act.as_ref().and_then(|u| u.mem_row(row)) else { return };
        let is_open = self.open_groups.contains(&r.key);
        let want = match open {
            Some(o) => o,
            None if r.group => !is_open,
            None => return,
        };
        if want == is_open {
            return;
        }
        if want {
            self.open_groups.insert(r.key.clone());
        } else {
            self.open_groups.remove(&r.key);
        }
        let groups = monitor_core::tasks::group_memory(&self.procs_now, &self.os_paths);
        if let Some(ui) = self.act.as_mut() {
            ui.fill_memory(&groups, &self.open_groups, false);
        }
    }

    /// Whether the picked Memory or CPU row is part of Windows.
    fn os_picked(&self) -> bool {
        let Some(ui) = self.act.as_ref() else { return false };
        if ui.os_row_selected() {
            return true;
        }
        if ui.page != mainwin::P_CPU && ui.page != mainwin::P_NETWORK {
            return false;
        }
        let Some(pids) = ui.selected_pids() else { return false };
        monitor_core::tasks::group_memory(&self.procs_now, &self.os_paths).iter().any(|g| g.os && g.members.iter().any(|m| pids.contains(&m.pid)))
    }

    /// Shows or hides the End task and Kill buttons for the picked row.
    fn sync_kill_buttons(&self) {
        let os = self.os_picked();
        if let Some(ui) = self.act.as_ref() {
            ui.set_os_picked(os);
        }
    }

    /// End task, Kill process or Kill process tree on the picked row. The
    /// shortcuts do nothing unless the Memory or CPU screen shows and a
    /// process is picked.
    fn kill_request(&mut self, action: KillAction) -> Option<Deferred> {
        let ui = self.act.as_ref()?;
        if !matches!(ui.page, mainwin::P_MEMORY | mainwin::P_CPU | mainwin::P_NETWORK) {
            return None;
        }
        let pids = ui.selected_pids()?;
        let owner = ui.hwnd;
        if self.os_picked() {
            return Some(Deferred::Message(
                format!("Can't {}", action.label().to_lowercase()),
                "These are Windows' own processes. Ending them could make Windows stop working or restart, so this app won't end them.".into(),
            ));
        }
        match monitor_core::tasks::plan(action, &pids, &self.procs_now, &self.os_paths, std::process::id()) {
            Err(r) => Some(Deferred::Message(format!("Can't {}", action.label().to_lowercase()), monitor_core::tasks::refusal_text(&r))),
            Ok(targets) => {
                let set: HashSet<u32> = targets.iter().map(|t| t.pid).collect();
                let wins = tasks::windows_of(&set);
                Some(Deferred::ConfirmKill { action, targets, wins, warn: self.cfg.kill_warning, owner })
            }
        }
    }

    // ---- Folder sizes on the Disks screen ----

    /// Shows `path`: from the folder cache when it has it, else counted now.
    /// `earlier` is shown until the first answer.
    fn start_folder(&mut self, path: String, earlier: Option<Totals>) {
        self.scanner.stop();
        self.folder_counted = false;
        if !self.cache.view(&path) {
            self.scanner.start(self.hwnd, &path);
        }
        self.folder_now = Some(earlier.unwrap_or_else(|| Totals { path, ..Default::default() }));
        if let Some(ui) = self.act.as_mut() {
            ui.show_folders(self.folder_now.as_ref(), "");
        }
    }

    /// A drive was clicked: show its folders.
    fn open_drive(&mut self, id: &str) {
        let root = format!("{}\\", id.trim_end_matches(['\\', '/']));
        if self.folder_now.as_ref().is_some_and(|t| t.path.eq_ignore_ascii_case(&root)) {
            return;
        }
        self.folder_up.clear();
        self.start_folder(root, None);
    }

    fn open_folder(&mut self) {
        let Some(name) = self.act.as_ref().and_then(|u| u.selected_folder()) else { return };
        let Some(cur) = self.folder_now.take() else { return };
        let path = monitor_core::folders::join(&cur.path, &name);
        // A finished folder is kept, to show again at once on the way back.
        let keep = cur.finished.then(|| cur.clone());
        self.folder_up.push((cur.path, keep));
        // At most this many levels kept; deeper ones are counted again.
        if self.folder_up.len() > 32 {
            self.folder_up.remove(0);
        }
        self.start_folder(path, None);
    }

    fn folder_up(&mut self) {
        let Some(cur) = &self.folder_now else { return };
        let Some(parent) = monitor_core::folders::parent(&cur.path) else { return };
        match self.folder_up.pop() {
            Some((p, Some(t))) if p.eq_ignore_ascii_case(&parent) => self.start_folder(p, Some(t)),
            _ => self.start_folder(parent, None),
        }
    }

    /// The five apps using most memory, Windows itself left out.
    fn memory_card(&mut self) -> String {
        let now = self.procs.read(true);
        let rows: Vec<_> = monitor_core::tasks::group_memory(&now, &self.os_paths)
            .into_iter()
            .filter(|g| !g.os)
            .take(5)
            .map(|g| {
                let n = g.members.len();
                let name = if n > 1 { format!("{} ({n})", g.label) } else { g.label };
                (name, format::bytes(g.mem), None)
            })
            .collect();
        hoverinfo::list("Top memory, apps", &rows, "Nothing to show yet.")
    }

    /// The three apps moving the most data, or without the rights to measure
    /// that, holding the most connections.
    fn network_card(&mut self) -> String {
        let now = self.procs.read(true);
        let open = self.net.read(self.elevated);
        let mut apps: Vec<(u64, u32, String)> = monitor_core::tasks::group_memory(&now, &self.os_paths)
            .into_iter()
            .map(|g| {
                let used = || g.members.iter().filter_map(|m| open.get(&m.pid));
                let bytes = used().map(|n| n.down.unwrap_or(0) + n.up.unwrap_or(0)).sum();
                (bytes, used().map(|n| n.count).sum(), g.label)
            })
            .filter(|a| a.1 > 0)
            .collect();
        apps.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
        let rows: Vec<_> = apps
            .into_iter()
            .take(3)
            .map(|(bytes, count, name)| {
                let value = if self.elevated { format::mbps(bytes as f64) } else { format!("{count} connections") };
                (name, value, None)
            })
            .collect();
        hoverinfo::list("Top network", &rows, "No program has an open connection.")
    }

    /// Answers from the folder cache's thread.
    fn cache_msgs(&mut self) {
        while let Some(r) = self.cache.poll() {
            match r {
                foldercache::Reply::View(_, Some(t)) => {
                    self.folder_now = Some(t);
                    if let Some(ui) = self.act.as_mut() {
                        ui.show_folders(self.folder_now.as_ref(), "");
                    }
                }
                // A small folder deep down, or a USB drive: count it now.
                foldercache::Reply::View(path, None) => self.scanner.start(self.hwnd, &path),
                foldercache::Reply::Growth { spike, found } => {
                    let Some(i) = self.episodes.iter().position(|e| e.has(spike)) else { continue };
                    if let Some(g) = found {
                        self.episodes[i].set_growth(spike, g);
                        self.save_episode(i);
                    }
                    self.show_spike_note(self.episodes[i].entry);
                }
            }
        }
    }

    /// Adds a spike to the alert it goes on from. False when that alert is
    /// gone from the list.
    fn spike_goes_on(&mut self, info: &SpikeInfo, now: u64) -> bool {
        let Some(i) = self.episodes.iter().rposition(|e| e.volume() == info.volume) else { return false };
        let id = self.episodes[i].entry;
        if !self.entries.iter().any(|e| e.id == id) {
            return false;
        }
        let again = self.episodes[i].add(info.clone());
        self.save_episode(i);
        if again && alerts::should_notify(&self.cfg, now, self.paused_until) {
            self.note_spike(id, 0);
        }
        true
    }

    /// Writes what is known now into the alert's entry.
    fn save_episode(&mut self, i: usize) {
        let ep = &self.episodes[i];
        let Some(e) = self.entries.iter_mut().find(|e| e.id == ep.entry) else { return };
        let (title, details) = ep.text();
        if e.title == title && e.details == details {
            return;
        }
        (e.title, e.details) = (title, details);
        store::rewrite_activity(&self.entries);
        self.appended = 0;
        self.refill_activity(None);
    }

    /// Storage spikes whose late evidence is in: correct their alerts, then
    /// ask the folder cache which folders grew.
    fn settle_spikes(&mut self) {
        for info in self.spikes.take_settled() {
            let Some(i) = self.episodes.iter().position(|e| e.has(info.id)) else { continue };
            let id = self.episodes[i].entry;
            if info.ignored {
                if self.episodes[i].remove(info.id) {
                    self.episodes.remove(i);
                    self.entries.retain(|e| e.id != id);
                    self.spike_note.take_if(|n| n.0 == id);
                    store::rewrite_activity(&self.entries);
                    self.appended = 0;
                    self.refill_activity(None);
                } else {
                    self.save_episode(i);
                }
                continue;
            }
            let ask = foldercache::Ask { spike: info.id, root: format!("{}\\", info.volume), grew: info.grew, since: info.from };
            self.episodes[i].settle(info);
            self.save_episode(i);
            if !self.cache.ask_growth(ask) {
                self.show_spike_note(id);
            }
        }
    }

    /// Notifies about a storage spike once its cause is known, or after
    /// waiting long enough. One already waiting for another alert goes first.
    fn note_spike(&mut self, id: u64, more: usize) {
        if let Some(n) = self.spike_note.as_ref().filter(|n| n.0 != id) {
            self.show_spike_note(n.0);
        }
        let wait = std::time::Duration::from_secs(SETTLE_SECS + 12);
        self.spike_note.get_or_insert((id, more, std::time::Instant::now() + wait));
    }

    /// Shows the notification waiting for this alert, if there is one.
    fn show_spike_note(&mut self, id: u64) {
        let Some((_, more, _)) = self.spike_note.take_if(|n| n.0 == id) else { return };
        let Some(e) = self.entries.iter().find(|e| e.id == id) else { return };
        let why = self.episodes.iter().find(|e| e.entry == id).and_then(|e| e.line());
        self.balloon_entry = Some(id);
        self.tray.balloon(&e.title, &note_text(why, more));
    }

    /// Newer folder totals from the scan thread.
    fn folder_msg(&mut self, gen: usize) {
        if let Some(t) = self.scanner.poll(gen) {
            self.folder_counted = t.finished;
            self.folder_now = Some(t);
            if let Some(ui) = self.act.as_mut() {
                ui.show_folders(self.folder_now.as_ref(), "");
            }
        }
    }

    /// A control on the main window was used.
    fn ui_command(&mut self, id: i32, code: u32) -> Option<Deferred> {
        use mainwin::*;
        let ui = self.act.as_ref()?;
        match (id, code) {
            (ID_NAV, LBN_SELCHANGE) => {
                // The blank gap in the list puts the selection back.
                let p = ui.nav_index().unwrap_or(ui.page);
                self.go_to(p);
                return None;
            }
            (ID_MEM_LIST, LBN_SELCHANGE) | (ID_CPU_LIST, LBN_SELCHANGE) | (ID_NET_LIST, LBN_SELCHANGE) => {
                self.sync_kill_buttons();
                return None;
            }
            (ID_DRIVE_FILTER, CBN_SELCHANGE) => {
                self.refill_activity(None);
                return None;
            }
            (id, BN_CLICKED) if (activitypage::ID_TAB..activitypage::ID_TAB + 3).contains(&id) => {
                let screen = ["activity_disk", "activity_memory", "activity_cpu"][(id - activitypage::ID_TAB) as usize];
                report::track("screen_viewed", &[("screen", monitor_core::telemetry::Value::Text(screen.into()))]);
                self.refill_activity(None);
                return None;
            }
            (id, BN_CLICKED) if (activitypage::ID_RANGE..activitypage::ID_RANGE + 3).contains(&id) => {
                self.refresh_chart();
                return None;
            }
            (ID_LIST, LBN_SELCHANGE) => {
                let entry = ui.selected_index().and_then(|i| self.act_ids.get(i)).and_then(|id| self.entries.iter().find(|e| e.id == *id));
                let sug = entry.map(|e| activity::suggestion(e, self.elevated, REPO));
                let empty = self.act_ids.is_empty();
                if let Some(ui) = self.act.as_mut() {
                    ui.show_details(entry, empty, sug.as_ref());
                    activitypage::pick(entry.map(|e| e.id));
                    ui.invalidate();
                }
                return None;
            }
            (ID_SUGGEST1, BN_CLICKED) | (ID_SUGGEST2, BN_CLICKED) => {
                return match ui.suggestion_action(id) {
                    Some(activity::Action::OpenMemory) => {
                        self.go_to(P_MEMORY);
                        None
                    }
                    Some(activity::Action::OpenCpu) => {
                        self.go_to(P_CPU);
                        None
                    }
                    Some(activity::Action::OpenDisks) => {
                        // Open the alert's drive, when it names one.
                        let drive = ui
                            .selected_index()
                            .and_then(|i| self.act_ids.get(i))
                            .and_then(|id| self.entries.iter().find(|e| e.id == *id))
                            .and_then(activity::drive_of);
                        self.go_to(P_DISKS);
                        if let Some(d) = drive {
                            self.open_drive(&d);
                        }
                        None
                    }
                    Some(activity::Action::RestartAsAdmin) => Some(Deferred::RestartAdmin),
                    None => None,
                };
            }
            (ID_OPEN_DISKS, BN_CLICKED) => {
                self.go_to(P_DISKS);
                return None;
            }
            (ID_DRIVES, LBN_SELCHANGE) => {
                if let Some(d) = ui.selected_drive() {
                    self.open_drive(&d);
                }
                return None;
            }
            (ID_FOLDERS, LBN_DBLCLK) => {
                self.open_folder();
                return None;
            }
            (ID_FOLDER_UP, BN_CLICKED) => {
                self.folder_up();
                return None;
            }
            (ID_MEM_LIST, LBN_DBLCLK) => {
                if let Some(i) = ui.mem_selected() {
                    self.set_group(i, None);
                }
                return None;
            }
            (ID_END_TASK, BN_CLICKED) => return self.kill_request(KillAction::EndTask),
            (ID_KILL, BN_CLICKED) => return self.kill_request(KillAction::Kill),
            (ID_KILL_TREE, BN_CLICKED) => return self.kill_request(KillAction::KillTree),
            (ID_SUPPORT, BN_CLICKED) => return Some(Deferred::Support),
            (ID_TICKETS_BTN, BN_CLICKED) => return Some(Deferred::Tickets),
            (ID_FEEDBACK, BN_CLICKED) => return Some(Deferred::Feedback(None)),
            (ID_LIKE, BN_CLICKED) => return Some(Deferred::Feedback(Some(Rating::Up))),
            (ID_DISLIKE, BN_CLICKED) => return Some(Deferred::Feedback(Some(Rating::Down))),
            (ID_CHECK_UPDATES, BN_CLICKED) => {
                self.check_or_install();
                return None;
            }
            (ID_SOURCE, BN_CLICKED) => return Some(Deferred::Url(REPO.to_string())),
            (ID_PAUSE_ALERTS, BN_CLICKED) => {
                self.toggle_pause();
                return None;
            }
            _ => {}
        }
        let old = self.cfg.clone();
        let combo = ui.combo_index(id);
        let num = ui.number(id);
        let c = &mut self.cfg;
        match (id, code) {
            (ID_MODE_WIDGET, BN_CLICKED) => c.display_mode = DisplayMode::Widget,
            (ID_MODE_TASKBAR, BN_CLICKED) => c.display_mode = DisplayMode::Taskbar,
            (ID_MODE_STRIP, BN_CLICKED) => c.display_mode = DisplayMode::Sidebar,
            (ID_ONTOP, BN_CLICKED) => c.widget_on_top = !c.widget_on_top,
            (ID_CLICK, BN_CLICKED) => c.widget_click_through = !c.widget_click_through,
            (ID_OPACITY, CBN_SELCHANGE) => c.widget_opacity = combo.and_then(|i| OPACITIES.get(i)).copied().unwrap_or(c.widget_opacity),
            (x, BN_CLICKED) if (ID_TB_CPU..ID_TB_CPU + METRICS.len() as i32).contains(&x) => {
                picks::toggle_taskbar_metric(&mut c.taskbar_metrics, METRICS[(x - ID_TB_CPU) as usize]);
            }
            (x, BN_CLICKED) if (ID_SHOW_CPU..ID_SHOW_CPU + METRICS.len() as i32).contains(&x) => {
                // One choice for both the widget and the strip. The last
                // one can't be turned off, or they would show nothing.
                let m = METRICS[(x - ID_SHOW_CPU) as usize];
                let on = c.widget_metrics.contains(&m);
                if !(on && c.widget_metrics.len() == 1) {
                    for list in [&mut c.widget_metrics, &mut c.sidebar_metrics] {
                        list.retain(|y| *y != m);
                        if !on {
                            list.push(m);
                            // Keep the usual order: CPU, memory, network, disk.
                            list.sort_by_key(|y| METRICS.iter().position(|z| z == y));
                        }
                    }
                }
            }
            (ID_SHOW_GPU, BN_CLICKED) => {
                let on = !c.show_gpu;
                c.set_extra(Metric::Gpu, on);
            }
            (ID_SHOW_TEMP, BN_CLICKED) => {
                let on = !c.show_temp;
                c.set_extra(Metric::Temp, on);
            }
            (ID_SHOW_ALL, BN_CLICKED) => c.cpu_show_all = !c.cpu_show_all,
            (ID_EDGE, CBN_SELCHANGE) => c.sidebar_edge = if combo == Some(0) { Edge::Left } else { Edge::Right },
            (ID_WIDTH, CBN_SELCHANGE) => c.sidebar_width = combo.and_then(|i| WIDTHS.get(i)).copied().unwrap_or(c.sidebar_width),
            (ID_MONITOR, CBN_SELCHANGE) => c.sidebar_monitor = combo.unwrap_or(0) as u32,
            (ID_REFRESH, CBN_SELCHANGE) => c.refresh_secs = combo.and_then(|i| REFRESH_CHOICES.get(i)).copied().unwrap_or(c.refresh_secs),
            (ID_STARTUP, BN_CLICKED) => c.start_with_os = !c.start_with_os,
            (ID_TRAY, CBN_SELCHANGE) => c.tray_shows = combo.and_then(|i| TRAY_SHOWS.get(i)).copied().unwrap_or(c.tray_shows),
            (ID_NOTIFY, BN_CLICKED) => c.notifications = !c.notifications,
            (ID_MEM_ON, BN_CLICKED) => c.mem_alert = !c.mem_alert,
            (ID_CPU_ON, BN_CLICKED) => c.cpu_alert = !c.cpu_alert,
            (ID_DISK_ON, BN_CLICKED) => c.disk_alert = !c.disk_alert,
            (ID_SPIKE_ON, BN_CLICKED) => c.storage_spike = !c.storage_spike,
            (ID_MEMSPIKE, BN_CLICKED) => c.mem_spike = !c.mem_spike,
            (ID_CPUSPIKE, BN_CLICKED) => c.cpu_spike = !c.cpu_spike,
            (ID_SPIKE_WIN, CBN_SELCHANGE) => {
                c.spike_window_secs = combo.and_then(|i| monitor_core::settings::SPIKE_WINDOWS.get(i)).copied().unwrap_or(c.spike_window_secs)
            }
            // Numbers are applied when the box loses focus; an empty or
            // non-number box goes back to the saved value.
            (ID_MEM_LIMIT, EN_KILLFOCUS) => c.mem_limit = num.unwrap_or(c.mem_limit),
            (ID_CPU_LIMIT, EN_KILLFOCUS) => c.cpu_limit = num.unwrap_or(c.cpu_limit),
            (ID_DISK_LIMIT, EN_KILLFOCUS) => c.disk_limit = num.unwrap_or(c.disk_limit),
            (ID_SPIKE_GB, EN_KILLFOCUS) => c.spike_gb = ui.decimal(ID_SPIKE_GB).unwrap_or(c.spike_gb),
            (b, BN_CLICKED) if (STEP_BASE..STEP_BASE + 8).contains(&b) => {
                let up = (b - STEP_BASE) % 2 == 1;
                let by = |v: u32| if up { v + 1 } else { v.saturating_sub(1) };
                match (b - STEP_BASE) / 2 {
                    0 => c.mem_limit = by(c.mem_limit),
                    1 => c.cpu_limit = by(c.cpu_limit),
                    2 => c.disk_limit = by(c.disk_limit),
                    // Half a GB at a time; the settings clamp keeps it in range.
                    _ => c.spike_gb += if up { 0.5 } else { -0.5 },
                }
            }
            (ID_SHARE, BN_CLICKED) => {
                c.share_data = !c.share_data;
                if self.needs_consent {
                    c.consent = if c.share_data { Consent::Granted } else { Consent::Denied };
                }
            }
            (ID_AUTO_UPDATE, BN_CLICKED) => c.auto_update = !c.auto_update,
            (ID_BETA, BN_CLICKED) => c.beta = !c.beta,
            _ => return None,
        }
        if matches!(id, ID_MODE_WIDGET | ID_MODE_TASKBAR | ID_MODE_STRIP) {
            self.cfg.display_chosen = true;
        }
        self.cfg.sanitize();
        if self.cfg != old {
            self.save();
            self.apply(&old);
        } else {
            // Nothing changed (a refused pick or a clamped number): put the
            // controls back to what is saved.
            self.sync_main();
        }
        None
    }

    /// Fills the list, keeping the selection (by id, not position) when
    /// new alerts arrive while the window is open.
    fn refill_activity(&mut self, select: Option<u64>) {
        let vols: Vec<String> = self.all_volumes.iter().map(|v| v.id.clone()).collect();
        let choices = activity::drive_choices(&vols, &self.entries);
        let Some(ui) = self.act.as_mut() else { return };
        ui.set_drive_choices(choices);
        let keep = select.or_else(|| ui.selected_index().and_then(|i| self.act_ids.get(i).copied()));
        let drive = ui.drive_key();
        let shown = activity::filter_drive(&self.entries, ui.tab().filter(), drive.as_deref());
        self.act_ids = shown.iter().map(|e| e.id).collect();
        // The newest is picked at first, so there is always something to do.
        let idx = keep.and_then(|id| self.act_ids.iter().position(|x| *x == id)).or((!shown.is_empty()).then_some(0));
        ui.fill(&shown, idx);
        let entry = idx.and_then(|i| shown.get(i).copied());
        let sug = entry.map(|e| activity::suggestion(e, self.elevated, REPO));
        ui.show_details(entry, shown.is_empty(), sug.as_ref());
        self.refresh_chart();
    }

    /// Adds what each app used to the history, every ten seconds. True when
    /// the graphs have something new to show.
    fn record_usage(&mut self, snap: &Snapshot) -> bool {
        self.usage.cpu(snap.cpu_percent);
        if !self.usage.due(snap.at) {
            return false;
        }
        let page_files = iowrites::page_files();
        let size = |id: &str| page_files.iter().filter(|p| p.0.eq_ignore_ascii_case(id)).map(|p| p.1).sum();
        let drives: Vec<usage::DriveNow> =
            snap.volumes.iter().map(|v| usage::DriveNow { id: v.id.clone(), free: v.free, page_file: size(&v.id) }).collect();
        let new = self.usage.record(snap.at, snap.mem_used, tasks::cores(), &drives, &self.io.usage());
        if snap.at.abs_diff(self.usage_saved) >= USAGE_SAVE_SECS {
            self.usage_saved = snap.at;
            self.save_usage();
        }
        new
    }

    fn save_usage(&mut self) {
        if !store::save_usage(&mut self.usage) && !self.usage_unsaved {
            self.usage_unsaved = true;
            report::log("warn", "The usage history can't be saved");
        }
    }

    /// Works out the Activity graph again. Only while that screen shows.
    fn refresh_chart(&mut self) {
        let Some(ui) = self.act.as_ref().filter(|u| u.page == mainwin::P_ACTIVITY) else { return };
        let (tab, range, now) = (ui.tab(), ui.range(), now_secs());
        let drive = ui.drive_key().or_else(|| chart::busiest_drive(&self.usage, range, now)).unwrap_or_default();
        let mut c = chart::chart(&self.usage, &mut self.colors, tab, range, &drive, now);
        if let Some(c) = &mut c {
            c.mark(&activity::filter_drive(&self.entries, tab.filter(), Some(&drive)));
        }
        activitypage::show(activitypage::Shown {
            chart: c,
            mem_total: self.last.as_ref().map_or(0, |s| s.mem_total),
            cpu_limit: self.cfg.cpu_alert.then_some(self.cfg.cpu_limit),
            picked: ui.selected_index().and_then(|i| self.act_ids.get(i).copied()),
        });
        ui.invalidate();
    }

    /// Shows another screen of the main window.
    fn go_to(&mut self, page: usize) {
        if let Some(ui) = self.act.as_mut() {
            ui.set_page(page);
        }
        self.page_changed();
    }

    /// A pick from the right-click menu (or the mode chooser).
    fn command(&mut self, id: u16) -> Option<Deferred> {
        match id {
            ID_OPEN_MAIN => self.open_main(mainwin::P_OVERVIEW, None),
            ID_HELP => self.open_main(mainwin::P_HELP, None),
            ID_ABOUT => self.open_main(mainwin::P_ABOUT, None),
            ID_EXIT => return Some(Deferred::Exit),
            x if (ID_MODE..ID_MODE + 3).contains(&x) => {
                let old = self.cfg.clone();
                self.cfg.display_mode = MODES[(x - ID_MODE) as usize];
                self.cfg.display_chosen = true;
                self.cfg.sanitize();
                if self.cfg != old {
                    self.save();
                    self.apply(&old);
                }
            }
            _ => {}
        }
        None
    }

    /// "Pause alerts" in Settings, or resume them.
    fn toggle_pause(&mut self) {
        let paused = self.paused_until.is_some_and(|p| p > now_secs());
        self.paused_until = (!paused).then(|| now_secs() + 3600);
        self.update_tray();
        self.sync_pause();
    }

    fn sync_pause(&mut self) {
        let paused = self.paused_until.is_some_and(|p| p > now_secs());
        if let Some(ui) = self.act.as_mut() {
            ui.set_paused(paused);
        }
    }

    /// After sleep or hibernate (seen as a long gap between ticks).
    fn resumed(&mut self, now: u64) {
        self.sampler.reset_network();
        self.upd_sched.resumed(now);
        report::network_back();
    }

    /// Starts the daily check when it's due. Runs whether or not "Install
    /// updates automatically" is on: when off, a new version is only offered.
    fn maybe_check_updates(&mut self) {
        let now = now_secs();
        self.upd_sched.clock_moved(now);
        if self.upd_offer.is_none() && self.upd_sched.due(now) && !self.upd.busy() {
            let install = update::action(self.cfg.auto_update) == update::Action::Install;
            self.upd.check(false, self.cfg.beta, install);
        }
    }

    /// "Check now" (or "Install") under Updates on the About screen.
    fn check_or_install(&mut self) {
        if self.upd.busy() {
            self.upd_status = "Already checking...".into();
        } else if let Some(plan) = self.upd_offer.take() {
            if self.upd.install(plan.clone(), true) {
                self.upd_status = format!("Downloading version {}...", plan.version.display());
            } else {
                self.upd_offer = Some(plan);
            }
        } else {
            self.upd.check(true, self.cfg.beta, self.cfg.auto_update);
            self.upd_status = "Checking GitHub for a new version...".into();
        }
        self.sync_update_ui();
    }

    fn update_failed(&mut self, manual: bool, text: &str) {
        self.upd_status = text.to_string();
        self.sync_update_ui();
        if manual {
            self.balloon_entry = None;
            self.tray.balloon("Couldn't update", text);
        }
    }

    /// Results from the update worker.
    fn update_msgs(&mut self) -> Option<Deferred> {
        let mut deferred = None;
        while let Some(m) = self.upd.try_recv() {
            let now = now_secs();
            match m {
                updater::Msg::Checked { manual, result: Ok(None) } => {
                    self.upd_sched.succeeded(now);
                    self.upd_status = format!("You have the newest version, {}.", updater::current_version().display());
                    if manual {
                        self.balloon_entry = None;
                        self.tray.balloon("No update needed", &self.upd_status.clone());
                    }
                }
                updater::Msg::Checked { manual, result: Ok(Some(plan)) } => {
                    self.upd_sched.succeeded(now);
                    let v = plan.version.display();
                    self.upd_status = format!("Version {v} is ready to install.");
                    if manual {
                        deferred = Some(Deferred::AskInstall(plan.clone()));
                    } else {
                        self.balloon_entry = None;
                        self.tray.balloon(
                            &format!("Version {v} is available"),
                            "To install it, open the app, go to About and click Install.",
                        );
                    }
                    self.upd_offer = Some(plan);
                }
                updater::Msg::Checked { manual, result: Err(text) } => {
                    // "Check now" offline doesn't grow the automatic backoff.
                    if manual {
                        self.upd_sched.manual_failed(now);
                    } else {
                        self.upd_sched.failed(now);
                    }
                    self.update_failed(manual, &text);
                }
                updater::Msg::Staged { version, path } => {
                    self.upd_sched.succeeded(now);
                    self.upd_offer = None;
                    self.upd_status = format!("Installing version {}...", version.display());
                    deferred = Some(Deferred::Restart(path));
                }
                updater::Msg::Failed { manual, text } => {
                    // A download that failed is tried again later, not at once.
                    if manual {
                        self.upd_sched.manual_failed(now);
                    } else {
                        self.upd_sched.failed(now);
                    }
                    self.update_failed(manual, &text);
                }
            }
        }
        self.sync_update_ui();
        deferred
    }

    fn sync_update_ui(&self) {
        if let Some(ui) = &self.act {
            let button = if self.upd_offer.is_some() { "Install" } else { "Check now" };
            ui.set_update(&self.upd_status, button, !self.upd.busy());
        }
    }

    /// Asks the support relay about open tickets, on a worker thread. Does
    /// nothing (and makes no network call) when no ticket needs a check.
    fn refresh_tickets(&mut self) {
        use std::sync::atomic::Ordering;
        if TICKETS_BUSY.swap(true, Ordering::SeqCst) {
            return;
        }
        self.tickets_last = now_secs();
        let Some(body) = tickets::refresh_request() else {
            TICKETS_BUSY.store(false, Ordering::SeqCst);
            self.sync_tickets_badge();
            return;
        };
        let hwnd = self.hwnd as usize;
        let started = std::thread::Builder::new().name("tickets".into()).stack_size(256 * 1024).spawn(move || {
            let items = tickets::fetch_status(&body);
            if let Ok(mut r) = TICKETS_RESULT.lock() {
                *r = items;
            }
            // SAFETY: posts to our own window; harmless if it is gone.
            unsafe { PostMessageW(hwnd as HWND, WM_TICKETS, 0, 0) };
        });
        if started.is_err() {
            TICKETS_BUSY.store(false, Ordering::SeqCst);
        }
    }

    /// The worker finished: keep what it found. A failure changes nothing.
    fn tickets_arrived(&mut self) {
        TICKETS_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        let items = TICKETS_RESULT.lock().ok().and_then(|mut r| r.take());
        if let Some(items) = items {
            tickets::apply_status(&items);
        }
        self.sync_tickets_badge();
    }

    /// Counts the unread replies again and shows the number on Help's button.
    fn sync_tickets_badge(&mut self) {
        self.tickets_unread = tickets::unread_count();
        if let Some(ui) = &self.act {
            ui.set_tickets_label(self.tickets_unread);
        }
    }

    fn cleanup(&mut self) {
        self.save_usage();
        report::shutdown();
        let p = self.panel;
        self.panel = std::ptr::null_mut();
        panel::destroy(p, self.panel_mode);
        if let Some(ui) = self.act.take() {
            // SAFETY: our window.
            unsafe { DestroyWindow(ui.hwnd) };
            ui.destroy_fonts();
        }
        stop_all_watches();
        self.tray.remove();
        // SAFETY: our window.
        unsafe {
            UnregisterHotKey(self.hwnd, HOTKEY_ID);
            KillTimer(self.hwnd, TIMER_ID);
            KillTimer(self.hwnd, TIMER_TICKETS);
            KillTimer(self.hwnd, TIMER_TICKETS_FIRST);
        }
    }
}

enum Deferred {
    Url(String),
    /// Ask whether to install this update now.
    AskInstall(update::Plan),
    /// Swap in the staged exe and restart.
    Restart(std::path::PathBuf),
    /// The feedback form, after a Happy or Angry tap or without one.
    Feedback(Option<Rating>),
    Support,
    Tickets,
    Exit,
    /// A short message box: (heading, text).
    Message(String, String),
    /// The right-click menu on the Memory or CPU list, at this screen point.
    ProcMenu(i32, i32),
    /// Warn (unless turned off), then end the processes.
    ConfirmKill { action: KillAction, targets: Vec<Target>, wins: Vec<tasks::Win>, warn: bool, owner: HWND },
    /// Start again as administrator (Windows asks first).
    RestartAdmin,
}

fn main_owner() -> HWND {
    with(|a| a.act.as_ref().map(|u| u.hwnd)).flatten().unwrap_or(std::ptr::null_mut())
}

fn message(main: &str, body: &str) {
    let owner = main_owner();
    if task_dialog_ex(main, body, &[(100, "OK")], 100, false, None, owner).is_none() {
        let (t, c) = (w(&format!("{main}\n\n{body}")), w("Mecres Resource Monitor"));
        // SAFETY: modal box; strings live through the call.
        unsafe { MessageBoxW(owner, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION) };
    }
}

/// Ends the processes after the warning (with no borrow of the state held,
/// as the dialog runs its own message loop).
fn confirm_and_kill(action: KillAction, targets: Vec<Target>, wins: Vec<tasks::Win>, warn: bool, owner: HWND) {
    if warn {
        let name = |pid: u32| targets.iter().find(|t| t.pid == pid).map(|t| t.name.clone()).unwrap_or_default();
        let pairs: Vec<(String, String)> = wins.iter().map(|x| (x.title.clone(), name(x.pid))).collect();
        let (main, body) = monitor_core::tasks::warning(action, &targets, &pairs);
        // Cancel is the default button: Enter alone never ends anything.
        let r = task_dialog_ex(&main, &body, &[(100, action.label()), (101, "Cancel")], 101, false, Some("Don't show this again"), owner);
        match r {
            Some((100, dont_show)) => {
                if dont_show {
                    with(|a| {
                        let old = a.cfg.clone();
                        a.cfg.kill_warning = false;
                        a.save();
                        a.apply(&old);
                    });
                }
            }
            Some(_) => return,
            None => {
                let (t, c) = (w(&format!("{main}\n\n{body}")), w("Mecres Resource Monitor"));
                // SAFETY: modal box; strings live through the call.
                let ok = unsafe { MessageBoxW(owner, t.as_ptr(), c.as_ptr(), MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2) } == IDOK;
                if !ok {
                    return;
                }
            }
        }
    }
    let with_windows: HashSet<u32> = wins.iter().map(|x| x.pid).collect();
    let steps = monitor_core::tasks::steps(action, &targets, &with_windows);
    let out = tasks::execute(&steps, &targets, &wins);
    let elevated = with(|a| {
        a.refresh_procs();
        a.push_view();
        a.elevated
    })
    .unwrap_or(true);
    if !out.denied.is_empty() {
        let mut names: Vec<String> = out.denied.clone();
        names.sort();
        names.dedup();
        let main = "Windows needs administrator rights to end this process.";
        let body = format!("Not ended: {}.", names.join(", "));
        if elevated {
            message(main, &body);
        } else {
            let pick = task_dialog_ex(main, &body, &[(100, "Restart as administrator"), (101, "Close")], 101, false, None, owner);
            if pick.map(|p| p.0) == Some(100) {
                run_deferred(Deferred::RestartAdmin);
            }
        }
    } else if !out.failed.is_empty() {
        message("Couldn't end every process.", &format!("Not ended: {}.", out.failed.join(", ")));
    }
}

fn run_deferred(d: Deferred) {
    match d {
        Deferred::Url(u) => system::open_url(&u),
        Deferred::AskInstall(plan) => {
            let main = format!("Version {} is ready to install", plan.version.display());
            let body = "The app restarts in a second or two. Your settings and Activity list stay as they are.";
            if task_dialog(&main, body, &[(100, "Install and restart"), (101, "Later")], 100, false) == Some(100) {
                with(|a| {
                    if a.upd.install(plan, true) {
                        a.upd_status = "Downloading the update...".into();
                        a.sync_update_ui();
                    }
                });
            }
        }
        Deferred::Restart(path) => {
            // Quiet (no main window) unless the main window is open now.
            let quiet = with(|a| a.act.is_none()).unwrap_or(true);
            match updater::swap_and_restart(&path, quiet) {
                Ok(()) => {
                    with(|a| a.cleanup());
                    // SAFETY: ends the message loop; the new copy is starting.
                    unsafe { PostQuitMessage(0) };
                }
                Err(text) => {
                    let _ = std::fs::remove_file(&path);
                    with(|a| a.update_failed(true, &text));
                }
            }
        }
        Deferred::Feedback(rating) => {
            let (inst, owner) = with(|a| (a.inst, a.act.as_ref().map(|u| u.hwnd).unwrap_or(std::ptr::null_mut()))).unwrap_or((std::ptr::null_mut(), std::ptr::null_mut()));
            feedback::ask(inst, owner, rating);
        }
        Deferred::Support => {
            let (inst, owner) = with(|a| (a.inst, a.act.as_ref().map(|u| u.hwnd).unwrap_or(std::ptr::null_mut()))).unwrap_or((std::ptr::null_mut(), std::ptr::null_mut()));
            support::ask(inst, owner);
            // A new ticket was saved: refresh the label (no borrow is held here).
            with(|a| a.sync_tickets_badge());
        }
        Deferred::Tickets => {
            let (inst, owner) = with(|a| (a.inst, a.act.as_ref().map(|u| u.hwnd).unwrap_or(std::ptr::null_mut()))).unwrap_or((std::ptr::null_mut(), std::ptr::null_mut()));
            tickets::show(inst, owner);
            // Opening a ticket marks its reply as seen: update the badge.
            with(|a| a.sync_tickets_badge());
        }
        Deferred::Exit => {
            with(|a| a.cleanup());
            // SAFETY: ends the message loop.
            unsafe { PostQuitMessage(0) };
        }
        Deferred::Message(main, body) => message(&main, &body),
        Deferred::ProcMenu(x, y) => {
            // Windows' own processes get no menu.
            if with(|a| {
                a.sync_kill_buttons();
                a.os_picked()
            }) == Some(true)
            {
                return;
            }
            let owner = main_owner();
            // SAFETY: the menu is ours and destroyed here; no borrow is held
            // while it runs its own message loop.
            let cmd = unsafe {
                let m = CreatePopupMenu();
                add(m, 1, "End task", false, false);
                add(m, 2, "Kill process\tDel", false, false);
                add(m, 3, "Kill process tree\tShift+Del", false, false);
                let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, owner, std::ptr::null());
                DestroyMenu(m);
                cmd
            };
            let action = match cmd {
                1 => KillAction::EndTask,
                2 => KillAction::Kill,
                3 => KillAction::KillTree,
                _ => return,
            };
            if let Some(Some(d)) = with(|a| a.kill_request(action)) {
                run_deferred(d);
            }
        }
        Deferred::ConfirmKill { action, targets, wins, warn, owner } => confirm_and_kill(action, targets, wins, warn, owner),
        Deferred::RestartAdmin => match tasks::restart_as_admin(main_owner()) {
            tasks::Elevate::Started => {
                with(|a| a.cleanup());
                // SAFETY: ends the message loop; the new copy waits for this one.
                unsafe { PostQuitMessage(0) };
            }
            // The user said no to Windows' question: stay as we are.
            tasks::Elevate::Cancelled => {}
            tasks::Elevate::Failed => message("Couldn't restart as administrator.", "The app keeps running as it is."),
        },
    }
}

unsafe fn add(m: HMENU, id: u16, text: &str, checked: bool, disabled: bool) {
    let t = w(text);
    let mut f = MF_STRING;
    if checked {
        f |= MF_CHECKED;
    }
    if disabled {
        f |= MF_GRAYED;
    }
    AppendMenuW(m, f, id as usize, t.as_ptr());
}

fn level(value: f64, limit: u32, on: bool) -> u8 {
    if !on {
        return 0;
    }
    let l = limit as f64;
    if value >= l {
        2
    } else if value >= l - 10.0 {
        1
    } else {
        0
    }
}

fn metric_lines(m: Metric, s: &Snapshot, c: &Settings, compact: bool, vertical: bool, out: &mut Vec<Line>) {
    use panel::Kind;
    use picks::Reading;
    let color = c.taskbar_color_on_limit || !compact;
    if compact {
        // The taskbar readout: only the numbers, each with its short name,
        // or the bare number on a vertical taskbar.
        let (reading, lvl) = match m {
            Metric::Cpu => (Reading::Percent(s.cpu_percent), level(s.cpu_percent, c.cpu_limit, color)),
            Metric::Ram => (Reading::Percent(s.mem_percent()), level(s.mem_percent(), c.mem_limit, color)),
            Metric::Net => (Reading::Speed(s.net_down_bps), 0),
            Metric::Disk => {
                // The fullest drive is the one worth a glance.
                let Some(v) = s.volumes.iter().max_by(|a, b| a.used_percent().total_cmp(&b.used_percent())) else { return };
                (Reading::Drive(&v.id, v.used_percent()), level(v.used_percent(), c.disk_limit, color))
            }
            Metric::Gpu => match s.gpu_percent {
                Some(g) => (Reading::Percent(g), 0),
                None => return,
            },
            Metric::Temp => match s.temp_c {
                Some(t) => (Reading::Celsius(t), if color { sensor_logic::temp_level(t) } else { 0 }),
                None => return,
            },
        };
        out.push(Line::text(picks::taskbar_text(m, reading, vertical), lvl));
        return;
    }
    // The widget and the strip. Each number has its own row with the value
    // on the right, so nothing is cut off even on the 180 px strip.
    match m {
        Metric::Cpu => out.push(Line::pair(Kind::Label, "CPU", format::percent(s.cpu_percent), level(s.cpu_percent, c.cpu_limit, color)).with_icon(mainwin::P_CPU)),
        Metric::Ram => {
            out.push(Line::pair(Kind::Label, "Memory", format::percent(s.mem_percent()), level(s.mem_percent(), c.mem_limit, color)).with_icon(mainwin::P_MEMORY));
            out.push(Line::pair(Kind::Sub, "Free", format::bytes(s.mem_free()), 0));
        }
        Metric::Net => {
            out.push(Line::pair(Kind::Label, "Network", "", 0).with_icon(mainwin::P_NETWORK));
            if s.net_connected {
                out.push(Line::pair(Kind::Text, "\u{2193} Down", format::mbps(s.net_down_bps), 0));
                out.push(Line::pair(Kind::Text, "\u{2191} Up", format::mbps(s.net_up_bps), 0));
            } else {
                out.push(Line::pair(Kind::Sub, "No network", "", 0));
            }
        }
        Metric::Disk => {
            out.push(Line::pair(Kind::Label, "Disks", "", 0).with_icon(mainwin::P_DISKS));
            if s.volumes.is_empty() {
                out.push(Line::pair(Kind::Sub, "None monitored", "", 0));
            }
            for v in &s.volumes {
                out.push(Line::pair(Kind::Text, v.id.clone(), format!("{} used", format::percent(v.used_percent())), level(v.used_percent(), c.disk_limit, color)));
                out.push(Line::pair(Kind::Sub, "Free", format::bytes(v.free), 0));
            }
        }
        Metric::Gpu => {
            let v = s.gpu_percent.map(format::percent).unwrap_or_else(|| "...".into());
            out.push(Line::pair(Kind::Label, "GPU", v, 0));
        }
        Metric::Temp => {
            let (v, lvl) = match s.temp_c {
                Some(t) => (format::celsius(t), sensor_logic::temp_level(t)),
                None => ("...".to_string(), 0),
            };
            out.push(Line::pair(Kind::Label, "Temperature", v, lvl));
        }
    }
}

/// What the Overview and GPU screen say when a sensor has no number.
fn view_note(s: sensors::Sensor, missing: &str) -> String {
    match s {
        sensors::Sensor::Missing => missing.to_string(),
        sensors::Sensor::Value(_) => String::new(),
        _ => "Reading...".to_string(),
    }
}

/// Cancels every watcher. Each thread then closes its handle and sends
/// Stopped, which the next tick handles (a no-op once the list is empty).
fn stop_all_watches() {
    WATCHES.with(|w_| {
        for (x, dn) in w_.borrow_mut().drain(..) {
            x.cancel();
            unregister_handle_notify(dn);
        }
    });
}

fn register_handle_notify(hwnd: HWND, handle: Option<isize>) -> isize {
    let Some(h) = handle else { return 0 };
    // SAFETY: filter struct for a file handle, as documented.
    unsafe {
        let mut f: DEV_BROADCAST_HANDLE = std::mem::zeroed();
        f.dbch_size = std::mem::size_of::<DEV_BROADCAST_HANDLE>() as u32;
        f.dbch_devicetype = DBT_DEVTYP_HANDLE;
        f.dbch_handle = h as _;
        RegisterDeviceNotificationW(hwnd as _, &f as *const _ as *const _, DEVICE_NOTIFY_WINDOW_HANDLE) as isize
    }
}

fn unregister_handle_notify(dn: isize) {
    if dn != 0 {
        // SAFETY: handle returned by RegisterDeviceNotificationW.
        unsafe { UnregisterDeviceNotification(dn as _) };
    }
}

// Called from the panel and Activity window procedures.

fn panel_mode() -> Option<DisplayMode> {
    MODE.with(|m| m.get())
}

fn panel_lines() -> Vec<Line> {
    LINES.with(|l| l.try_borrow().map(|v| v.clone()).unwrap_or_default())
}

fn widget_moved(x: i32, y: i32) {
    with(|a| {
        if a.cfg.widget_pos != Some((x, y)) {
            a.cfg.widget_pos = Some((x, y));
            a.save();
        }
    });
}

fn replace_panel() {
    with(|a| a.place_panel());
}

/// The text of a sidebar card that isn't the plain CPU and memory one. None
/// while the app is busy; the card keeps what it had.
fn hover_text(topic: hoverinfo::Topic) -> Option<String> {
    use hoverinfo::Topic;
    match topic {
        Topic::Storage => Some(hoverinfo::storage()),
        Topic::Memory => with(|a| a.memory_card()),
        Topic::Network => with(|a| a.network_card()),
        Topic::All | Topic::Cpu => None,
    }
}

/// The pointer rests on the widget, strip or taskbar readout.
fn panel_hover(on: bool) {
    if !on {
        hovertip::hide();
        return;
    }
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: plain out-struct; handle of our own exe.
    unsafe {
        GetCursorPos(&mut p);
        let above = panel_mode() == Some(DisplayMode::Taskbar);
        // On the sidebar the card is about the part under the pointer.
        let topic = if panel_mode() == Some(DisplayMode::Sidebar) { panel::topic_at(&panel_lines(), p) } else { Default::default() };
        hovertip::show(GetModuleHandleW(std::ptr::null()) as HINSTANCE, p, above, topic);
    }
}

/// The right-click menu of the widget, strip, taskbar readout and tray icon.
const MENU: [Option<(u16, &str)>; 5] = [
    Some((ID_OPEN_MAIN, "Open Mecres Resource Monitor")),
    Some((ID_HELP, "Help and support")),
    Some((ID_ABOUT, "About")),
    None,
    Some((ID_EXIT, "Exit")),
];

fn show_menu_at(p: POINT) {
    hovertip::hide();
    let Some(hwnd) = with(|a| a.hwnd) else { return };
    let cmd = menu::show(hwnd, p, &MENU);
    if cmd > 0 {
        if let Some(Some(d)) = with(|a| a.command(cmd)) {
            run_deferred(d);
        }
    }
}

enum UiEvent {
    Resize,
    Dpi,
    Command(i32, u32),
    /// Scroll a settings page by this many pixels, or to a spot.
    Scroll(i32),
    ScrollTo(i32),
    /// A card on the Overview was clicked: open that screen.
    Nav(usize),
    /// The memory graph's X or "Show graph" was clicked.
    ToggleGraph,
    Elevate,
    /// Right-click on the Memory or CPU list, at this screen point.
    ProcMenu(i32, i32),
    /// A shortcut key or click on one of the lists.
    List(mainwin::ListEvent),
    Closed,
}

fn ui_event(e: UiEvent) {
    let deferred = with(|a| match e {
        UiEvent::Resize => {
            if let Some(ui) = &a.act {
                ui.layout();
            }
            None
        }
        UiEvent::Dpi => {
            if let Some(ui) = a.act.as_mut() {
                ui.rescale();
            }
            None
        }
        UiEvent::Command(id, code) => a.ui_command(id, code),
        UiEvent::Scroll(dy) => {
            if let Some(ui) = a.act.as_mut() {
                ui.scroll_by(dy);
            }
            None
        }
        UiEvent::ScrollTo(y) => {
            if let Some(ui) = a.act.as_mut() {
                ui.scroll_to(y);
            }
            None
        }
        UiEvent::Nav(page) => {
            a.go_to(page);
            None
        }
        UiEvent::Elevate => Some(Deferred::RestartAdmin),
        UiEvent::ToggleGraph => {
            let old = a.cfg.clone();
            a.cfg.mem_graph = !a.cfg.mem_graph;
            a.save();
            a.apply(&old);
            None
        }
        UiEvent::ProcMenu(x, y) => Some(Deferred::ProcMenu(x, y)),
        UiEvent::List(e) => match e {
            mainwin::ListEvent::Kill(k) => a.kill_request(k),
            mainwin::ListEvent::Nothing => None,
            mainwin::ListEvent::ToggleDrive(i) => {
                if let Some(id) = a.act.as_ref().and_then(|u| u.drive_at(i)) {
                    let old = a.cfg.clone();
                    let on = a.cfg.monitors_volume(&id);
                    a.cfg.set_volume_monitored(&id, !on);
                    a.save();
                    a.apply(&old);
                }
                None
            }
            mainwin::ListEvent::Group(i, open) => {
                a.set_group(i, open);
                None
            }
            mainwin::ListEvent::OpenFolder => {
                a.open_folder();
                None
            }
            mainwin::ListEvent::FolderUp => {
                a.folder_up();
                None
            }
        },
        UiEvent::Closed => {
            if let Some(ui) = a.act.take() {
                ui.destroy_fonts();
            }
            a.act_ids.clear();
            // Nothing runs or is kept for screens that are gone.
            a.scanner.stop();
            a.cache.unview();
            a.folder_now = None;
            a.folder_up.clear();
            a.refresh_procs();
            a.update_sensor_wants();
            None
        }
    });
    if let Some(Some(d)) = deferred {
        run_deferred(d);
    }
}

fn version_text(beta: bool) -> String {
    format!("Version {} ({})", updater::current_version().display(), if beta { "beta" } else { "stable" })
}

fn scan_text() -> String {
    match option_env!("MRM_SEMGREP_DATE") {
        Some(d) if !d.is_empty() => format!("Security scanned with Semgrep. This version was scanned on {d} before release. No high-risk findings."),
        _ => "This copy was built on your own computer, so it wasn't security scanned. Release builds are.".to_string(),
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MEASUREITEM if menu::measure(lp) => 1,
        WM_DRAWITEM if menu::draw(lp) => 1,
        WM_TIMER if wp == TIMER_ID => {
            // If the state is busy (re-entered), skip this tick; the next comes soon.
            with(|a| a.tick());
            0
        }
        WM_TIMER if wp == TIMER_PROCS => {
            KillTimer(hwnd, TIMER_PROCS);
            with(|a| {
                a.refresh_procs();
                a.push_view();
            });
            0
        }
        WM_TIMER if wp == TIMER_TICKETS => {
            with(|a| a.refresh_tickets());
            0
        }
        WM_TIMER if wp == TIMER_TICKETS_FIRST => {
            KillTimer(hwnd, TIMER_TICKETS_FIRST);
            with(|a| a.refresh_tickets());
            0
        }
        WM_TICKETS => {
            if with(|a| a.tickets_arrived()).is_none() {
                PostMessageW(hwnd, msg, wp, lp); // Busy: try again shortly.
            }
            0
        }
        folderscan::WM_FOLDERS => {
            if with(|a| a.folder_msg(wp)).is_none() {
                PostMessageW(hwnd, msg, wp, lp); // Busy: try again shortly.
            }
            0
        }
        foldercache::WM_FOLDER_CACHE => {
            if with(|a| a.cache_msgs()).is_none() {
                PostMessageW(hwnd, msg, wp, lp); // Busy: try again shortly.
            }
            0
        }
        tray::WM_TRAY => {
            let event = (lp & 0xFFFF) as u32;
            let x = (wp & 0xFFFF) as i16 as i32;
            let y = ((wp >> 16) & 0xFFFF) as i16 as i32;
            match event {
                NIN_BALLOONUSERCLICK => {
                    report::track("alert_clicked", &[]);
                    if with(|a| { let id = a.balloon_entry; a.open_main(mainwin::P_ACTIVITY, id); }).is_none() {
                        PostMessageW(hwnd, msg, wp, lp); // Busy: try again shortly.
                    }
                }
                NIN_SELECT | NIN_KEYSELECT => {
                    hovertip::hide();
                    if with(|a| a.open_main(mainwin::P_OVERVIEW, None)).is_none() {
                        PostMessageW(hwnd, msg, wp, lp);
                    }
                }
                WM_CONTEXTMENU => {
                    hovertip::hide();
                    show_menu_at(POINT { x, y })
                }
                NIN_POPUPOPEN => {
                    let mut p = POINT { x, y };
                    GetCursorPos(&mut p);
                    hovertip::show(GetModuleHandleW(std::ptr::null()) as HINSTANCE, p, true, Default::default());
                }
                NIN_POPUPCLOSE => hovertip::hide(),
                _ => {}
            }
            0
        }
        updater::WM_UPDATE => {
            match with(|a| a.update_msgs()) {
                Some(Some(d)) => run_deferred(d),
                Some(None) => {}
                None => {
                    PostMessageW(hwnd, msg, wp, lp); // Busy: try again shortly.
                }
            }
            0
        }
        WM_SHOW_ACTIVITY => {
            with(|a| a.open_main(mainwin::P_OVERVIEW, None));
            0
        }
        WM_HOTKEY if wp == HOTKEY_ID as usize => {
            with(|a| {
                if a.cfg.display_mode != DisplayMode::Widget {
                    return; // Click-through only applies to the widget.
                }
                let old = a.cfg.clone();
                a.cfg.widget_click_through = !a.cfg.widget_click_through;
                a.save();
                a.apply(&old);
                a.balloon_entry = None;
                let (t, b) = if a.cfg.widget_click_through {
                    ("Click-through is on", "Clicks now go to the window under the widget. Press Ctrl+Shift+M to turn it off.")
                } else {
                    ("Click-through is off", "You can drag the widget again.")
                };
                a.tray.balloon(t, b);
            });
            0
        }
        WM_DEVICECHANGE => {
            let event = wp as u32;
            if event == DBT_DEVICEQUERYREMOVE && lp != 0 {
                let hdr = &*(lp as *const DEV_BROADCAST_HDR);
                if hdr.dbch_devicetype == DBT_DEVTYP_HANDLE {
                    let b = &*(lp as *const DEV_BROADCAST_HANDLE);
                    let dn = b.dbch_hdevnotify as isize;
                    // Let go of the drive so "Safely remove" succeeds. This
                    // never waits on the app state, so it works even mid-tick.
                    let mut vols = Vec::new();
                    WATCHES.with(|w_| {
                        if let Ok(list) = w_.try_borrow() {
                            for (x, d) in list.iter() {
                                if *d == dn {
                                    x.cancel();
                                    vols.push(x.volume.clone());
                                }
                            }
                        }
                    });
                    // Don't restart the watcher on that drive for a minute.
                    let now = now_secs();
                    with(|a| {
                        for v in vols {
                            a.watch_tried.insert(v, now);
                        }
                    });
                }
            }
            1 // TRUE: allow the removal.
        }
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION => {
            if wp != 0 {
                with(|a| a.cleanup());
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => {
            let tc = TASKBAR_CREATED.with(|c| c.get());
            if tc != 0 && msg == tc {
                // Explorer restarted: it lost our tray icon and AppBar.
                let done = with(|a| {
                    a.tray.add();
                    a.make_panel();
                    a.update_tray();
                });
                if done.is_none() {
                    PostMessageW(hwnd, msg, wp, lp); // Busy: try again shortly.
                }
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_gets_its_icons_when_it_is_created() {
        // SAFETY: a hidden window of our own, on this thread, destroyed below.
        unsafe {
            let class = w("STATIC");
            let hwnd = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), WS_POPUP, 0, 0, 10, 10,
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            assert!(!hwnd.is_null());
            let icon = |which: u32| SendMessageW(hwnd, WM_GETICON, which as WPARAM, 0);
            task_dialog_icon(hwnd, windows_sys::Win32::UI::Controls::TDN_TIMER, 0, 0, 0);
            assert_eq!((icon(ICON_BIG), icon(ICON_SMALL)), (0, 0));
            assert_eq!(task_dialog_icon(hwnd, windows_sys::Win32::UI::Controls::TDN_CREATED, 0, 0, 0), 0);
            assert!(icon(ICON_BIG) != 0 && icon(ICON_SMALL) != 0);
            DestroyWindow(hwnd);
        }
    }
}
