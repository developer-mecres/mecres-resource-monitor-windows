//! The Windows app: one UI thread that owns all state, plus one folder
//! watcher thread per fixed drive that only sends messages over a channel.
//!
//! Thread safety: `App` lives in a thread-local on the UI thread and is never
//! shared. Window procedures reach it with `try_borrow_mut`, so a message
//! that arrives while the state is busy (Windows can call a window procedure
//! again from inside some API calls) is skipped or re-posted instead of
//! panicking. Message boxes and menus run with no borrow held.

mod activitypage;
mod episodes;
mod dialogs;
mod foldercache;
mod hoverinfo;
mod netinfo;
mod folderscan;
mod guard;
mod crashlog;
mod feedback;
mod hovertip;
mod http;
mod iowrites;
mod mainwin;
mod menu;
mod panel;
mod proctip;
mod users;
mod outbox;
mod procpages;
mod readout;
mod report;
mod sampler;
mod secret_store;
mod sendlater;
mod sensors;
mod settingsfile;
mod settingsof;
mod signing;
mod store;
mod style;
mod support;
mod supportlater;
mod system;
mod tasks;
mod tickets;
mod tray;
mod unsentfile;
mod updater;
mod usn;
mod util;
mod watcher;
mod updateui;
mod welcome;
mod workers;

use episodes::*;
use dialogs::*;
use procpages::*;
use readout::*;
use workers::*;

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
use monitor_core::i18n::{n_, tr, tr_ctx, trf};
use monitor_core::logtext;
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
const USAGE_SAVE_SECS: u64 = 900;
const ID_OPEN_MAIN: u16 = 2;
const REPO: &str = "https://github.com/developer-mecres/mecres-resource-monitor-windows";
const PRIVACY_POLICY_URL: &str = "https://mecres.com/privacy-resource-monitor";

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
    /// Who started each program, kept after the starter closes.
    starters: monitor_core::starters::Starters,
    settings_of: settingsof::SettingsOf,
    /// What each app used over the last week, for the Activity graphs.
    usage: History,
    usage_saved: u64,
    /// Saving it failed; said once per run.
    usage_unsaved: bool,
    /// `cleanup` ran: the app is quitting.
    cleaned: bool,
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
    /// What each process moved over the network, for the Activity graph.
    net_moved: netinfo::Moved,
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
    /// The support ticket check.
    tickets: guard::Worker,
    /// The time between looks at the background threads.
    guard: guard::Clock,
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

fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

pub fn run() {
    // The language first: every text from here on is in it.
    system::set_language();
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
    // The Store package starts at every sign-in; honour the setting here.
    if system::packaged() && !cfg.start_with_os && std::env::args().any(|x| x == "--autostart") {
        return;
    }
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
    guard::watch_window(hwnd);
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
        starters: Default::default(),
        settings_of: Default::default(),
        usage,
        usage_saved: now,
        usage_unsaved: false,
        cleaned: false,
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
        net_moved: Default::default(),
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
        tickets: guard::Worker::new("ticket", 90),
        guard: guard::Clock::new(),
        appended: 0,
        primed: false,
        upd: updater::Updater::new(hwnd),
        upd_sched: update::Schedule::new(now),
        upd_offer: None,
        upd_status: tr("Checks GitHub for a new version").to_string(),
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
        let cfg = &a.cfg;
        a.sampler.sample(|id| cfg.monitors_volume(id));
        // SAFETY: our window.
        unsafe {
            SetTimer(a.hwnd, TIMER_ID, 500, None);
            SetTimer(a.hwnd, TIMER_TICKETS, TICKETS_EVERY_MS, None);
            SetTimer(a.hwnd, TIMER_TICKETS_FIRST, 8000, None);
        }
        if !saved {
            a.tray.balloon(tr("Settings can't be saved"), tr("The app's data folder can't be written. Changes last until you quit."));
        } else if updated {
            a.tray.balloon(
                tr("Mecres Resource Monitor was updated"),
                &trf("You now have version {0}.", &[&updater::current_version().display()]),
            );
        } else if first_run {
            // Windows 11 hides new tray icons, so say where the app went.
            a.tray.balloon(
                tr("Mecres Resource Monitor is running"),
                tr("Click its icon next to the clock to open it, or right-click for options. If it's hidden, click the ^ arrow."),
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

const MODES: [DisplayMode; 3] = [DisplayMode::Widget, DisplayMode::Taskbar, DisplayMode::Sidebar];

fn settings_mtime() -> Option<SystemTime> {
    store::data_dir().and_then(|d| std::fs::metadata(d.join("settings.json")).ok()).and_then(|m| m.modified().ok())
}

impl App {
    fn save(&mut self) {
        let ok = store::save_settings(&self.cfg);
        self.settings_mtime = settings_mtime();
        if !ok && !self.told_save_failed {
            self.told_save_failed = true;
            self.balloon_entry = None;
            self.tray.balloon(tr("Settings can't be saved"), tr("The app's data folder can't be written. Changes last until you quit."));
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
                WatchMsg::Stopped(id) => drop_watches(|w_| w_.id == id),
            }
        }
        self.check_workers();
        // A gap far longer than the refresh rate means the PC slept (or the
        // clock moved): restart network rates and delay an overdue update
        // check until Wi-Fi is back.
        let woke = now_secs();
        if self.last.as_ref().is_some_and(|p| woke < p.at || woke - p.at > alerts::MAX_GAP_SECS) {
            self.resumed(woke);
        }
        self.maybe_check_updates();
        self.sensors.poll();
        util::give_back_memory_if_asked();
        let cfg = &self.cfg;
        let mut snap = self.sampler.sample(|id| cfg.monitors_volume(id));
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
        disks.volumes.retain(|v| self.sampler.has_disk(&v.id));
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
            self.note_starters();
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
                        why = Some(trf("{0}: {1}.", &[&logtext::label(what), &logtext::value_of(what, &who)]));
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
                        self.tray.balloon(&logtext::title(&a.title), &note_text(why, more));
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
        let changed = self.refresh_lines();
        // The widget is created before the first reading, so it has to grow
        // when its rows change. Only then, so a drag isn't interrupted.
        if self.panel_mode == DisplayMode::Taskbar
            || (self.panel_mode == DisplayMode::Widget && height() != before)
        {
            self.place_panel();
        }
        if changed && !self.panel.is_null() {
            // SAFETY: our window; repaint later from the message loop.
            unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.panel, std::ptr::null(), 0) };
        }
    }

    /// Picks up changes made by hand in settings.json (Settings > Settings
    /// file). A bad field is only reset; a file that is damaged as a whole
    /// changes nothing.
    fn reload_if_edited(&mut self) {
        let m = settings_mtime();
        if m.is_none() || m == self.settings_mtime {
            return;
        }
        self.settings_mtime = m;
        let Some(new) = store::edited_settings() else { return };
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
                self.upd_status = tr("Checks GitHub for a new version").into();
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
            // now rather than at the next reading (owner, 21 Dec: picking what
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
            trf("On: alert when a folder grows by {0} GB within {1}.", &[&monitor_core::i18n::num(c.spike_gb, if c.spike_gb.fract() == 0.0 { 0 } else { 1 }), &format::window(c.spike_window_secs)])
        } else {
            tr("Off.").to_string()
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
            recent: self.entries.iter().take(3).map(|e| (logtext::title(&e.title), e.at)).collect(),
            show_gpu: self.gpu_shown(),
            show_temp: self.temp_shown(),
            gpu_note: view_note(self.sensors.gpu, tr("This PC doesn't report GPU use the app can read.")),
            temp_note: view_note(self.sensors.temp, tr("This PC doesn't report a temperature the app can read.")),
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

    // ---- Folder sizes on the Disks screen ----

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
            (id, BN_CLICKED) if activitypage::is_tab(id) => {
                let screen = activitypage::tab_screen(id);
                report::track("screen_viewed", &[("screen", monitor_core::telemetry::Value::Text(screen.into()))]);
                self.refill_activity(None);
                return None;
            }
            (id, BN_CLICKED) if activitypage::is_range(id) => {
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
                    Some(activity::Action::OpenNetwork) => {
                        self.go_to(P_NETWORK);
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
            (ID_POLICY, BN_CLICKED) => return Some(Deferred::Url(PRIVACY_POLICY_URL.to_string())),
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
        // A Store install is updated by the Store, never by the app.
        if !system::packaged() && self.upd_offer.is_none() && self.upd_sched.due(now) && !self.upd.busy() {
            let install = update::action(self.cfg.auto_update) == update::Action::Install;
            self.upd.check(false, self.cfg.beta, install);
        }
    }

    /// Saves everything and lets go of what Windows holds for the app. Runs
    /// once, whichever way the app is closed.
    fn cleanup(&mut self) {
        if std::mem::replace(&mut self.cleaned, true) {
            return;
        }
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

// Called from the panel and Activity window procedures.

/// The right-click menu of the widget, strip, taskbar readout and tray icon.
fn menu_items() -> [Option<(u16, &'static str)>; 5] {
    [
        Some((ID_OPEN_MAIN, tr("Open Mecres Resource Monitor"))),
        Some((ID_HELP, tr("Help and support"))),
        Some((ID_ABOUT, tr("About"))),
        None,
        Some((ID_EXIT, tr("Exit"))),
    ]
}

fn show_menu_at(p: POINT) {
    hovertip::hide();
    let Some(hwnd) = with(|a| a.hwnd) else { return };
    let cmd = menu::show(hwnd, p, &menu_items());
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
    let v = updater::current_version().display();
    if beta {
        trf("Version {0} (beta)", &[&v])
    } else {
        trf("Version {0} (stable)", &[&v])
    }
}

fn scan_text() -> String {
    match option_env!("MRM_SEMGREP_DATE") {
        Some(d) if !d.is_empty() => trf("Security scanned with Semgrep. This version was scanned on {0} before release. No high-risk findings.", &[&d]),
        _ => tr("This copy was built on your own computer, so it wasn't security scanned. Release builds are.").to_string(),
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
                    (tr("Click-through is on"), tr("Clicks now go to the window under the widget. Press Ctrl+Shift+M to turn it off."))
                } else {
                    (tr("Click-through is off"), tr("You can drag the widget again."))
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
            // Closed by another program (taskkill, an installer): the app's own
            // Exit has already done this.
            with(|a| a.cleanup());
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
