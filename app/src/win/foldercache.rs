//! Keeps the folder-size cache (monitor_core::foldercache) up to date, on one
//! background thread. See docs/FOLDER-CACHE.md.
//!
//! Every 15 minutes, in the tray and widget modes too, it loads a drive's
//! file, asks the drive's change journal which folders changed, reads only
//! those again, saves, and lets go of the memory. Between rounds the thread
//! sleeps and holds nothing. While the Disks screen shows a folder, that
//! drive stays loaded and is brought up to date at once.
//!
//! Folder names are only ever in this thread, its files and the window:
//! never in logs, telemetry or crash reports.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use monitor_core::foldercache::{self as fc, Gap, Header, Pass, Step, Tree};
use monitor_core::folders::Totals;
use monitor_core::growth::{self, Growth};
use monitor_core::watchdog::Pulse;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use super::folderscan::{Pace, WinFs, STUCK_SECS};
use super::guard::Worker;
use super::usn::{self, Journal};
use super::util::now_secs;
use super::{store, tasks};

pub const WM_FOLDER_CACHE: u32 = WM_APP + 9;

/// Left alone after the app starts, so signing in stays quick.
const FIRST_WAIT: Duration = Duration::from_secs(20);
/// While a drive is on screen, its journal is looked at this often.
const VIEW_SYNC: Duration = Duration::from_secs(5);
/// Rows are sent to the window this often while they change.
const SEND_EVERY: Duration = Duration::from_millis(300);
/// A long count is saved this often, so quitting loses little of it.
const SAVE_EVERY: Duration = Duration::from_secs(120);
/// A drive waiting for a busy PC is put away after this long.
const HOLD_OPEN: Duration = Duration::from_secs(60);
/// Without a change journal: counted again after this long, or sooner when looked at.
const RECOUNT_SECS: u64 = 24 * 3600;
const RECOUNT_VIEW_SECS: u64 = 15 * 60;
/// More changed folders than this: read everything again instead.
const MAX_CHANGED: usize = 50_000;
/// Files being written that are followed, per drive.
const MAX_WRITING: usize = 2000;
/// Files asked for their exact size, per folder.
const EXACT: u32 = 5000;
/// Files made during an alert's window that are followed.
const MAX_MADE: usize = 20_000;
/// Longest time to look for what grew.
const GROWTH_LIMIT: Duration = Duration::from_secs(10);
const MAX_FILE: u64 = 64 << 20;

/// A storage spike that wants to know which folders grew.
pub struct Ask {
    pub spike: u64,
    /// "C:\"
    pub root: String,
    pub grew: u64,
    /// When the alert's window began.
    pub since: u64,
}

enum Cmd {
    Drives(Vec<String>),
    View(String, usize),
    Unview,
    Growth(Ask),
}

pub enum Reply {
    /// None: this folder isn't in the cache; count it directly.
    View(String, Option<Totals>),
    Growth { spike: u64, found: Option<Growth> },
}

/// The UI thread's side.
pub struct FolderCache {
    tx: Sender<Cmd>,
    rx: Receiver<(usize, Reply)>,
    pace: Arc<Pace>,
    stop: Arc<AtomicBool>,
    battery: Arc<AtomicBool>,
    roots: Vec<String>,
    /// The folder on screen.
    viewing: Option<String>,
    gen: usize,
    worker: Worker,
    notify: isize,
    dir: Option<PathBuf>,
}

static NEXT_GEN: AtomicUsize = AtomicUsize::new(1);

impl FolderCache {
    pub fn new(notify: HWND) -> FolderCache {
        FolderCache::new_in(notify, store::data_dir())
    }

    fn new_in(notify: HWND, dir: Option<PathBuf>) -> FolderCache {
        // The channels are replaced by `start`.
        let mut c = FolderCache {
            tx: channel().0,
            rx: channel().1,
            pace: Arc::default(),
            stop: Arc::default(),
            battery: Arc::default(),
            roots: Vec::new(),
            viewing: None,
            gen: 0,
            worker: Worker::new("folder cache", STUCK_SECS),
            notify: notify as isize,
            dir,
        };
        c.start();
        c
    }

    /// Starts the thread. It shares nothing with one before it but the files,
    /// and one that was replaced no longer writes those.
    fn start(&mut self) {
        let (tx, cmds) = channel();
        let (out, rx) = channel();
        (self.tx, self.rx) = (tx, rx);
        (self.pace, self.stop, self.battery) = Default::default();
        let (p, s, b) = (self.pace.clone(), self.stop.clone(), self.battery.clone());
        let (notify, dir) = (self.notify, self.dir.clone());
        self.worker.spawn(256 * 1024, move |pulse| {
            let send = move |gen: usize, r: Reply| {
                if out.send((gen, r)).is_ok() {
                    // SAFETY: posting to the app's own window; it just fails if gone.
                    unsafe { PostMessageW(notify as HWND, WM_FOLDER_CACHE, 0, 0) };
                }
            };
            Service::new(cmds, Box::new(send), p, s, b, dir, pulse).run();
        });
    }

    /// Replaces the thread when it is stuck, and asks the new one for the
    /// same drives and folder.
    pub fn check(&mut self, passed: Duration) {
        if self.worker.stuck(passed) {
            self.restart();
        }
    }

    fn restart(&mut self) {
        self.start();
        let _ = self.tx.send(Cmd::Drives(self.roots.clone()));
        if let Some(path) = self.viewing.clone() {
            let _ = self.tx.send(Cmd::View(path, self.gen));
        }
    }

    /// Called on every reading. `roots` are the fixed drives ("C:\"); `hold`
    /// is set while another count runs.
    pub fn tick(&mut self, roots: Vec<String>, cpu: f64, hold: bool) {
        let (battery, saver) = power();
        self.battery.store(battery, Ordering::Relaxed);
        self.pace.set_paused(hold || saver || cpu >= fc::BUSY_CPU);
        if roots != self.roots {
            self.roots = roots.clone();
            let _ = self.tx.send(Cmd::Drives(roots));
        }
    }

    /// Asks for a folder's rows and keeps them coming while it is on screen.
    /// False: not on a drive the cache covers.
    pub fn view(&mut self, path: &str) -> bool {
        if !self.roots.iter().any(|r| path.get(..r.len()).is_some_and(|p| p.eq_ignore_ascii_case(r))) {
            self.unview();
            return false;
        }
        self.gen = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
        self.viewing = Some(path.to_string());
        let ok = self.tx.send(Cmd::View(path.to_string(), self.gen)).is_ok();
        self.stop.store(true, Ordering::Relaxed);
        ok
    }

    pub fn viewing(&self) -> bool {
        self.viewing.is_some()
    }

    pub fn unview(&mut self) {
        if self.viewing.take().is_some() {
            self.gen = 0;
            let _ = self.tx.send(Cmd::Unview);
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    /// False when the drive isn't one the cache covers.
    pub fn ask_growth(&self, ask: Ask) -> bool {
        let ok = self.roots.contains(&ask.root) && self.tx.send(Cmd::Growth(ask)).is_ok();
        self.stop.store(ok, Ordering::Relaxed);
        ok
    }

    /// The next answer, leaving out rows for a folder no longer asked for.
    pub fn poll(&mut self) -> Option<Reply> {
        loop {
            match self.rx.try_recv().ok()? {
                (gen, Reply::View(..)) if gen != self.gen || gen == 0 => continue,
                (_, r) => {
                    if matches!(r, Reply::View(_, None)) {
                        self.viewing = None;
                    }
                    return Some(r);
                }
            }
        }
    }
}

/// (on battery, battery saver is on)
fn power() -> (bool, bool) {
    // SAFETY: plain out-struct.
    unsafe {
        let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut s) == 0 {
            return (false, false);
        }
        (s.ACLineStatus == 0, s.SystemStatusFlag == 1)
    }
}

/// Where these files are, and how big each is now.
fn sizes(root: &str, files: &HashMap<u64, u64>) -> Vec<(String, u64)> {
    let Some(j) = Journal::open(root) else { return Vec::new() };
    let mut paths: HashMap<u64, Option<String>> = HashMap::new();
    files
        .iter()
        .filter_map(|(file, folder)| {
            let size = j.size(*file).filter(|s| *s > 0)?;
            let p = paths.entry(*folder).or_insert_with(|| j.path(*folder)).clone()?;
            Some((p, size))
        })
        .collect()
}

/// The drive loaded now. Never more than one.
struct Open {
    tree: Tree,
    head: Header,
    queue: Vec<u32>,
    /// Records of folders with a file being written right now.
    writing: HashSet<u32>,
    synced: Instant,
    saved: Instant,
    /// Differs from the file.
    changed: bool,
    waiting_since: Option<Instant>,
}

struct View {
    path: String,
    gen: usize,
    /// The user is waiting: full speed.
    asked: bool,
    sent: Option<Totals>,
    sent_at: Instant,
}

struct Service {
    cmds: Receiver<Cmd>,
    send: Box<dyn Fn(usize, Reply)>,
    pace: Arc<Pace>,
    stop: Arc<AtomicBool>,
    battery: Arc<AtomicBool>,
    dir: Option<PathBuf>,
    fs: WinFs,
    pulse: Arc<Pulse>,
    drives: Vec<String>,
    /// Drives to bring up to date in this round.
    todo: Vec<String>,
    next_round: Instant,
    open: Option<Open>,
    view: Option<View>,
    /// Per drive: files being written, and the folder each is in.
    writing: HashMap<String, HashMap<u64, u64>>,
    /// Files made during an alert's window: the file and its folder.
    made: HashMap<u64, u64>,
    elevated: bool,
    background: bool,
}

impl Service {
    fn new(cmds: Receiver<Cmd>, send: Box<dyn Fn(usize, Reply)>, pace: Arc<Pace>, stop: Arc<AtomicBool>, battery: Arc<AtomicBool>, dir: Option<PathBuf>, pulse: Arc<Pulse>) -> Service {
        pace.set_limited(true);
        pace.set_gives_up();
        Service {
            cmds,
            send,
            fs: WinFs::new(pace.clone(), stop.clone(), pulse.clone()),
            pulse,
            pace,
            stop,
            battery,
            dir,
            drives: Vec::new(),
            todo: Vec::new(),
            next_round: Instant::now() + FIRST_WAIT,
            open: None,
            view: None,
            writing: HashMap::new(),
            made: HashMap::new(),
            elevated: tasks::is_elevated(),
            background: false,
        }
    }

    fn run(mut self) {
        // SAFETY: a setting for this thread only.
        unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, std::ptr::null_mut()) };
        self.go_quiet(true);
        while !self.pulse.retired() {
            self.pulse.begin();
            // Cleared before reading the commands, so one that arrives in
            // between is never missed.
            self.stop.store(false, Ordering::Relaxed);
            loop {
                match self.cmds.try_recv() {
                    Ok(c) => self.command(c),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => return, // The app is closing.
                }
            }
            if let Some(wait) = self.step() {
                self.pulse.rest();
                let c = self.cmds.recv_timeout(wait);
                self.pulse.begin();
                match c {
                    Ok(c) => self.command(c),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }

    /// Background work runs at background CPU, disk and memory priority. What
    /// the user waits for runs normally, a little below the window itself.
    fn go_quiet(&mut self, on: bool) {
        self.pace.set_limited(on);
        if on != self.background {
            self.background = on;
            // SAFETY: settings for this thread only.
            unsafe {
                if on {
                    SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
                } else {
                    SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
            }
        }
    }

    fn command(&mut self, c: Cmd) {
        match c {
            Cmd::Drives(all) => {
                self.drives = all.into_iter().filter(|r| !usn::is_external(r)).collect();
                self.todo.retain(|r| self.drives.contains(r));
                if self.open.as_ref().is_some_and(|o| !self.drives.contains(&o.head.root)) {
                    self.close();
                    self.view = None;
                }
            }
            Cmd::View(path, gen) => self.show(path, gen),
            Cmd::Unview => {
                self.view = None;
                self.go_quiet(true);
            }
            Cmd::Growth(a) => {
                let found = self.growth(&a);
                (self.send)(0, Reply::Growth { spike: a.spike, found });
            }
        }
    }

    fn show(&mut self, path: String, gen: usize) {
        self.view = None;
        let Some(root) = self.drives.iter().find(|r| path.get(..r.len()).is_some_and(|p| p.eq_ignore_ascii_case(r))).cloned() else {
            (self.send)(gen, Reply::View(path, None));
            return;
        };
        self.go_quiet(false);
        self.load(&root);
        let now = Instant::now();
        self.view = Some(View { path, gen, asked: true, sent: None, sent_at: now });
        // What the cache has, at once. Then what changed.
        self.send_view();
        if self.view.is_none() {
            self.go_quiet(true);
            return;
        }
        self.sync(None);
        let (Some(o), Some(v)) = (self.open.as_mut(), &self.view) else { return };
        let Some((id, _)) = o.tree.find(&v.path) else { return };
        let now = now_secs();
        if o.head.journal == 0 {
            o.tree.mark_older(id, now, RECOUNT_VIEW_SECS);
        }
        o.queue = o.tree.queue(id, now, None);
        self.send_view();
    }

    /// Sends the rows on screen if they changed.
    fn send_view(&mut self) {
        let (Some(o), Some(v)) = (&self.open, self.view.as_mut()) else { return };
        let synced = (o.head.journal != 0).then_some(o.head.synced);
        let Some(t) = o.tree.view(&v.path, now_secs(), synced) else {
            let v = self.view.take();
            if let Some(v) = v {
                (self.send)(v.gen, Reply::View(v.path, None));
            }
            return;
        };
        v.sent_at = Instant::now();
        let shown = |t: &Totals| Totals { age_secs: t.age_secs.map(|a| a / 60), ..t.clone() };
        if v.sent.as_ref().map(shown) != Some(shown(&t)) {
            v.sent = Some(t.clone());
            (self.send)(v.gen, Reply::View(v.path.clone(), Some(t)));
        }
    }

    /// One small piece of work. Returns how long to sleep when there is none.
    fn step(&mut self) -> Option<Duration> {
        let asked = self.view.as_ref().is_some_and(|v| v.asked);
        if self.open.as_ref().is_some_and(|o| !o.queue.is_empty()) {
            if !asked && self.pace.waiting() {
                return self.hold();
            }
            self.read_next();
            return None;
        }
        if let Some(v) = self.view.as_mut() {
            if v.asked {
                // Everything on screen is fresh; the rest of the drive goes
                // on in the background.
                v.asked = false;
                self.go_quiet(true);
                self.send_view();
                self.requeue();
                return None;
            }
            let o = self.open.as_mut()?;
            let due = VIEW_SYNC.saturating_sub(o.synced.elapsed());
            if !due.is_zero() {
                return Some(due);
            }
            self.sync(None);
            self.requeue();
            self.send_view();
            if self.open.as_ref().is_some_and(|o| o.changed && o.saved.elapsed() >= Duration::from_secs(fc::CYCLE_SECS)) {
                self.save();
            }
            return None;
        }
        self.close();
        if Instant::now() >= self.next_round {
            let every = if self.battery.load(Ordering::Relaxed) { fc::CYCLE_BATTERY_SECS } else { fc::CYCLE_SECS };
            self.next_round = Instant::now() + Duration::from_secs(every);
            self.todo = if self.dir.is_some() { self.drives.clone() } else { Vec::new() };
            if self.pace.waiting() {
                // The PC is busy or saving power. Only note what changed, so
                // the journal can't run past it; read the folders later.
                for r in self.todo.clone() {
                    self.load(&r);
                    self.sync(None);
                    self.close();
                }
            }
        }
        if self.todo.is_empty() {
            return Some(self.next_round.saturating_duration_since(Instant::now()));
        }
        if self.pace.waiting() {
            return Some(Duration::from_secs(2));
        }
        let root = self.todo.remove(0);
        self.load(&root);
        self.sync(None);
        self.requeue();
        None
    }

    /// The PC is busy: wait, and put the drive away if it takes long.
    fn hold(&mut self) -> Option<Duration> {
        let viewing = self.view.is_some();
        let o = self.open.as_mut()?;
        let since = *o.waiting_since.get_or_insert_with(Instant::now);
        if viewing {
            if o.synced.elapsed() >= Duration::from_secs(60) {
                self.sync(None);
                self.send_view();
            }
        } else if since.elapsed() >= HOLD_OPEN {
            let root = o.head.root.clone();
            self.close();
            self.todo.insert(0, root);
        }
        Some(Duration::from_secs(1))
    }

    fn requeue(&mut self) {
        let Some(o) = self.open.as_mut() else { return };
        let now = now_secs();
        o.queue = match &self.view {
            // The folder the user waits for, all of it.
            Some(v) if v.asked => o.tree.find(&v.path).map(|(id, _)| o.tree.queue(id, now, None)).unwrap_or_default(),
            Some(_) => o.tree.queue(0, now, Some(Gap::View)),
            None => o.tree.queue(0, now, Some(Gap::Background)),
        };
    }

    fn read_next(&mut self) {
        let viewing = self.view.is_some();
        let Some(o) = self.open.as_mut() else { return };
        o.waiting_since = None;
        let Some(id) = o.queue.pop() else { return };
        self.fs.exact.set(if o.writing.contains(&id) { EXACT } else { 0 });
        let pass = Pass { reshape: true, background: !viewing };
        let done = o.tree.refresh(&self.fs, id, now_secs(), pass, &self.stop, &mut o.queue);
        self.fs.exact.set(0);
        match done {
            Step::Stopped => o.queue.push(id),
            Step::Gone => {}
            Step::Done { .. } => o.changed = true,
        }
        let finished = o.queue.is_empty();
        if finished && o.tree.wasteful() {
            o.tree.compact();
            o.writing.clear(); // Record numbers changed; found again at the next look.
        }
        // A long count: keep what it has, and keep up with the journal.
        if !finished && o.saved.elapsed() >= SAVE_EVERY && !viewing {
            self.save();
        }
        if !finished && self.open.as_ref().is_some_and(|o| o.synced.elapsed() >= Duration::from_secs(fc::CYCLE_SECS)) {
            self.sync(None);
        }
        if self.view.as_ref().is_some_and(|v| v.sent_at.elapsed() >= SEND_EVERY) {
            self.send_view();
        }
    }

    fn file(&self, root: &str) -> Option<PathBuf> {
        let letter = root.chars().next().filter(char::is_ascii_alphabetic)?;
        Some(self.dir.as_ref()?.join(format!("folders-{}.bin", letter.to_ascii_uppercase())))
    }

    /// Makes `root` the loaded drive, from its file or empty.
    fn load(&mut self, root: &str) {
        if self.open.as_ref().is_some_and(|o| o.head.root == root) {
            return;
        }
        if let Some(o) = self.open.as_ref().filter(|o| !o.queue.is_empty()) {
            self.todo.push(o.head.root.clone()); // Finish it after this one.
        }
        self.close();
        self.todo.retain(|r| r != root);
        let serial = usn::serial(root).unwrap_or(0);
        let data = self.file(root).filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() <= MAX_FILE)).and_then(|p| std::fs::read(p).ok());
        let (mut head, mut tree) = data
            .and_then(|d| fc::decode(&d))
            .filter(|(h, _)| h.root == root && h.serial == serial)
            .unwrap_or_else(|| (Header { root: root.to_string(), serial, ..Default::default() }, Tree::new(root)));
        if self.elevated && !head.elevated {
            tree.mark_denied(); // Readable now, most likely.
        }
        head.elevated = self.elevated;
        let now = Instant::now();
        self.open = Some(Open { tree, head, queue: Vec::new(), writing: HashSet::new(), synced: now, saved: now, changed: false, waiting_since: None });
    }

    /// Saves if needed and lets go of the memory.
    fn close(&mut self) {
        if self.open.as_ref().is_some_and(|o| o.changed) && !self.save() && self.dir.is_some() {
            // The disk is full or read-only. Counting everything again each
            // round would be worse than showing old sizes.
            self.next_round = Instant::now() + Duration::from_secs(6 * 3600);
            self.todo.clear();
        }
        if self.open.take().is_some() {
            super::util::freed_a_lot();
        }
    }

    fn save(&mut self) -> bool {
        if self.pulse.retired() {
            return false; // The files belong to another thread now.
        }
        let Some(path) = self.open.as_ref().and_then(|o| self.file(&o.head.root)) else { return false };
        let Some(o) = self.open.as_mut() else { return false };
        o.saved = Instant::now();
        let ok = store::write_atomic(&path, &o.tree.encode(&o.head), "The folder sizes couldn't be saved");
        o.changed = !ok;
        ok
    }

    /// Asks the journal what changed since last time and marks those folders.
    /// Returns the records changed after `since`, each with the time its
    /// size is from, or None when changes were missed.
    fn sync(&mut self, since: Option<u64>) -> Option<Vec<(u32, u64)>> {
        let o = self.open.as_mut()?;
        let before = o.head.synced;
        let now = now_secs();
        o.synced = Instant::now();
        let Some(j) = Journal::open(&o.head.root) else {
            o.head.journal = 0;
            o.tree.mark_older(0, now, RECOUNT_SECS);
            return None;
        };
        let writing = self.writing.entry(o.head.root.clone()).or_default();
        // Folder number -> changed after `since`.
        let mut folders: HashMap<u64, bool> = HashMap::new();
        let mut next = None;
        let made = &mut self.made;
        made.clear();
        if o.head.journal == j.id && (j.first..=j.next).contains(&o.head.usn) {
            next = j.read(o.head.usn, &mut |c| {
                self.pulse.beat();
                let recent = since.is_some_and(|s| c.at >= s);
                if folders.len() <= MAX_CHANGED {
                    *folders.entry(c.folder).or_default() |= recent;
                }
                if c.deleted {
                    made.remove(&c.file);
                } else if recent && ((c.made && made.len() < MAX_MADE) || made.contains_key(&c.file)) {
                    made.insert(c.file, c.folder); // Its folder now, if it was moved.
                }
                if c.closed {
                    writing.remove(&c.file);
                } else if c.grew && writing.len() < MAX_WRITING {
                    writing.insert(c.file, c.folder);
                }
            });
        }
        o.head.journal = j.id;
        o.head.synced = now;
        o.changed = true;
        let Some(next) = next.filter(|_| folders.len() <= MAX_CHANGED) else {
            // A new cache, the journal started over, or too much happened
            // while the app was closed: nothing is known to be unchanged.
            o.head.usn = j.next;
            writing.clear();
            o.tree.mark_all();
            return None;
        };
        o.head.usn = next;
        o.writing.clear();
        for f in writing.values() {
            folders.insert(*f, true);
        }
        let busy: HashSet<u64> = writing.values().copied().collect();
        let mut out = HashMap::new();
        for (f, recent) in folders {
            self.pulse.beat();
            let Some(p) = j.path(f) else { continue };
            let Some((id, _)) = o.tree.find(&p) else { continue };
            let from = o.tree.known_at(id, before);
            o.tree.mark_id(id);
            if busy.contains(&f) {
                o.writing.insert(id);
            }
            if recent {
                out.entry(id).or_insert(from);
            }
            if self.background {
                self.fs.breathe();
            }
        }
        Some(out.into_iter().collect())
    }

    /// Reads the folders that changed since the alert's window began and
    /// compares them with the sizes the cache had. Held to a quarter of one
    /// core, but not put off while the PC is busy: a spike often comes with
    /// a busy PC, and later the answer would be wrong.
    fn growth(&mut self, a: &Ask) -> Option<Growth> {
        let started = Instant::now();
        self.pace.set_urgent(true);
        self.load(&a.root);
        let changed = self.sync(Some(a.since));
        let found = (|| {
            let o = self.open.as_mut()?;
            if o.head.journal == 0 {
                return None;
            }
            let missed = changed.is_none();
            let from: HashMap<u32, u64> = changed.unwrap_or_default().into_iter().collect();
            let mut queue: Vec<u32> = from.keys().copied().collect();
            let mut changes: Vec<(String, i64)> = Vec::new();
            let (mut older_by, mut late) = (0u64, false);
            let mut made: Option<Vec<(String, u64)>> = None;
            while let Some(id) = queue.pop() {
                if started.elapsed() > GROWTH_LIMIT {
                    late = true;
                    break;
                }
                self.fs.exact.set(EXACT);
                let pass = Pass { reshape: false, background: false };
                let path = o.tree.path(id);
                match o.tree.refresh(&self.fs, id, now_secs(), pass, &self.stop, &mut queue) {
                    Step::Done { delta, known: true } if delta != 0 => {
                        if delta as f64 >= a.grew as f64 * 0.1 {
                            older_by = older_by.max(from.get(&id).map_or(0, |t| a.since.saturating_sub(*t)));
                        }
                        if delta as f64 >= a.grew as f64 * 0.1 && o.tree.has_hidden(id) {
                            // The cache has one total here. The files made in
                            // the meantime say which folder inside it was.
                            let made = made.get_or_insert_with(|| sizes(&a.root, &self.made));
                            changes.extend(growth::refine(&path, delta, made));
                        } else {
                            changes.push((path, delta));
                        }
                    }
                    // Another command came in; it waits for this one.
                    Step::Stopped => {
                        self.stop.store(false, Ordering::Relaxed);
                        queue.push(id);
                    }
                    _ => {}
                }
            }
            self.fs.exact.set(0);
            o.changed = true;
            let mut g = growth::attribute(&a.root, &changes, a.grew);
            g.older_by = older_by;
            g.partial = missed || late || !o.tree.complete();
            Some(g)
        })();
        self.pace.set_urgent(false);
        self.made = HashMap::new();
        self.requeue();
        if self.view.is_some() {
            self.send_view();
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::Write;
    use std::rc::Rc;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetThreadTimes;

    fn thread_cpu() -> f64 {
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [a, b, c, d] = &mut t;
        // SAFETY: four valid out-pointers for the current thread.
        unsafe { GetThreadTimes(GetCurrentThread(), a, b, c, d) };
        let ft = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        (ft(&t[2]) + ft(&t[3])) as f64 / 1e7
    }

    type Sent = Rc<RefCell<Vec<Reply>>>;

    fn service(dir: PathBuf, drives: &[String]) -> (Service, Sender<Cmd>, Sent) {
        let (tx, rx) = channel();
        let sent = Sent::default();
        let out = sent.clone();
        let mut s = Service::new(rx, Box::new(move |_, r| out.borrow_mut().push(r)), Arc::default(), Arc::default(), Arc::default(), Some(dir), Arc::default());
        s.drives = drives.to_vec();
        (s, tx, sent)
    }

    /// Works until there is nothing left to do now.
    fn settle(s: &mut Service) {
        while s.step().is_none() {}
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mrm-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_damaged_file_is_replaced_and_letters_only() {
        let dir = temp("bad");
        let (mut s, _tx, _) = service(dir.clone(), &[]);
        let root = "C:\\";
        let f = s.file(root).unwrap();
        assert_eq!(f.file_name().unwrap(), "folders-C.bin");
        assert!(s.file("..\\x").is_none());
        std::fs::write(&f, b"MRMFOLD01 not really").unwrap();
        s.load(root);
        assert_eq!(s.open.as_ref().unwrap().tree.len(), 1);
        s.open.as_mut().unwrap().changed = true;
        s.close();
        assert!(fc::decode(&std::fs::read(&f).unwrap()).is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The thread as the window uses it: rows come at once and keep coming, a
    /// new folder replaces the old one, and closing ends it with a file saved.
    #[test]
    fn the_thread_answers_while_it_counts() {
        let dir = temp("thread");
        let root = format!("{}\\", &dir.to_str().unwrap()[..2]);
        let mut c = FolderCache::new_in(std::ptr::null_mut(), Some(dir.clone()));
        assert!(!c.view(&root), "no drives known yet");
        c.tick(vec![root.clone()], 100.0, false);
        let first = |c: &mut FolderCache| {
            let start = Instant::now();
            loop {
                match c.poll() {
                    Some(Reply::View(p, t)) => return (p, t),
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
                assert!(start.elapsed() < Duration::from_secs(20), "no answer");
            }
        };
        assert!(c.view(&root));
        let (p, t) = first(&mut c);
        if t.is_none() {
            return; // An external drive: counted directly.
        }
        assert_eq!(p, root);
        // Busy PC or not, what's asked for is read.
        let start = Instant::now();
        while !matches!(c.poll(), Some(Reply::View(_, Some(t))) if !t.folders.is_empty()) {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        let gone = format!("{root}no-such-folder-here");
        assert!(c.view(&gone));
        let (p, t) = first(&mut c);
        assert!(p == gone && t.is_none() && !c.viewing());
        c.unview();
        drop(c);
        std::thread::sleep(Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// By hand, about 10 minutes: MRM_CACHE_DIR=D:\keep\here
    /// cargo test --release measure_real_cache -- --ignored --nocapture
    #[test]
    #[ignore]
    fn measure_real_cache() {
        let dir = PathBuf::from(std::env::var("MRM_CACHE_DIR").expect("MRM_CACHE_DIR"));
        let root = "C:\\".to_string();
        let (mut s, _tx, sent) = service(dir.clone(), std::slice::from_ref(&root));
        s.go_quiet(true);
        let lap = |what: &str, s: &mut Service, f: &mut dyn FnMut(&mut Service)| {
            let (t, c) = (Instant::now(), thread_cpu());
            f(s);
            let (wall, cpu) = (t.elapsed().as_secs_f64(), thread_cpu() - c);
            let (n, mem) = s.open.as_ref().map_or((0, 0), |o| (o.tree.len(), o.tree.memory()));
            println!("{what}: wall {wall:.3}s cpu {cpu:.3}s ({:.1}% of a core) records {n} memory {:.1} MB", cpu / wall * 100.0, mem as f64 / 1e6);
        };
        s.next_round = Instant::now();
        lap("first round, limited", &mut s, &mut settle);
        println!("file {:.2} MB", std::fs::metadata(s.file(&root).unwrap()).unwrap().len() as f64 / 1e6);
        s.next_round = Instant::now();
        lap("second round, limited", &mut s, &mut settle);
        lap("open C: on screen, first rows", &mut s, &mut |s| s.load(&root));
        s.open = None;
        sent.borrow_mut().clear();
        lap("open C: on screen, rows and journal", &mut s, &mut |s| s.show(root.clone(), 1));
        println!("rows sent {}", sent.borrow().len());
        lap("then everything changed under it", &mut s, &mut |s| {
            while s.view.as_ref().is_some_and(|v| v.asked) {
                s.step();
            }
        });
        s.view = None;
        s.go_quiet(true);
        s.close();

        // What grew, with one file closed and one still being written.
        let work = temp("grow");
        let since = now_secs();
        std::fs::write(work.join("closed.bin"), vec![1u8; 60 << 20]).unwrap();
        std::fs::create_dir_all(work.join("new")).unwrap();
        let mut open = std::fs::File::create(work.join("new").join("open.bin")).unwrap();
        open.write_all(&vec![2u8; 40 << 20]).unwrap();
        lap("what grew", &mut s, &mut |s| {
            let g = s.growth(&Ask { spike: 1, root: root.clone(), grew: 100 << 20, since }).unwrap();
            let ours = |p: &str| p.contains("mrm-grow");
            println!("named {} (ours {}), other {} unexplained {} older_by {} partial {}", g.top.len(), g.top.iter().filter(|(p, _)| ours(p)).map(|(_, b)| b >> 20).sum::<u64>(), g.other >> 20, g.unexplained >> 20, g.older_by, g.partial);
            assert!(g.top.iter().any(|(p, _)| ours(p)));
        });
        drop(open);
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_replaced_thread_never_writes_its_file() {
        let dir = temp("retired");
        let (mut s, _tx, _) = service(dir.clone(), &[]);
        s.load("C:\\");
        s.open.as_mut().unwrap().changed = true;
        s.pulse.retire();
        s.close();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A new thread takes over and carries on with the folder on screen.
    #[test]
    fn a_new_thread_takes_over_the_folder_on_screen() {
        let (dir, data) = (temp("again"), temp("again-data"));
        std::fs::write(dir.join("a.bin"), [0u8; 5000]).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let mut c = FolderCache::new_in(std::ptr::null_mut(), Some(data.clone()));
        c.tick(vec![path[..3].to_string()], 0.0, false);
        assert!(c.view(&path));
        let answer = |c: &mut FolderCache| {
            let end = Instant::now() + Duration::from_secs(30);
            loop {
                if let Some(Reply::View(p, _)) = c.poll() {
                    return p;
                }
                assert!(Instant::now() < end, "no answer");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(answer(&mut c), path);
        c.viewing = Some(path.clone()); // Also when it wasn't in the cache.
        c.gen = c.gen.max(1);
        c.worker.retire();
        c.restart();
        assert_eq!(answer(&mut c), path);
        drop(c);
        std::fs::remove_dir_all(dir).unwrap();
        let _ = std::fs::remove_dir_all(data);
    }
}
