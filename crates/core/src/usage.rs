//! What each app used over the last week, for the Activity screen's graphs.
//!
//! Every ten seconds the app hands over one reading of all processes. They
//! are added up per app and kept as one `Bucket` a minute for the last hour
//! and one per 15 minutes for the last seven days, so the memory and the
//! file stay small however long the app runs.
//!
//! App names stay on this PC: they are never logged or sent.
//!
//! `History` is a plain struct owned by one thread. It has no locks and no
//! shared state, so it can't race or deadlock.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Time between two readings.
pub const SAMPLE_SECS: u64 = 10;
/// A longer gap (sleep, the app was closed) starts the counting again.
pub const GAP_SECS: u64 = 120;
const FINE_SECS: u64 = 60;
const FINE_KEEP: usize = 62;
pub const COARSE_SECS: u64 = 15 * 60;
const COARSE_KEEP: usize = 7 * 24 * 4 + 1;
const WEEK_SECS: u64 = 7 * 24 * 3600 + COARSE_SECS;
const MB: u64 = 1024 * 1024;
/// What's kept per bucket: the biggest few, and nothing too small to see.
pub const MEM_APPS: usize = 20;
const MEM_MIN: u64 = 64 * MB;
const CPU_APPS: usize = 8;
const CPU_MIN: f64 = 1.0;
const TOOK_APPS: usize = 8;
const TOOK_MIN: i64 = MB as i64;
const NET_APPS: usize = 8;
const NET_MIN: u64 = 64 * 1024;
/// A file bigger than this isn't ours.
pub const MAX_FILE: usize = 8 * 1024 * 1024;
const VERSION: u32 = 1;

/// The page file's place in the name table (`History::names`).
pub const PAGE_FILE: u32 = 0;
pub const PAGE_FILE_NAME: &str = crate::logtext::t::PAGE_FILE;

/// One process at one moment, with its totals since it started.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    pub pid: u32,
    /// Start time, which tells a reused pid apart.
    pub start: u64,
    pub name: String,
    pub cpu_secs: f64,
    /// Memory only this process uses, in bytes.
    pub mem: u64,
    pub written: u64,
    /// Bytes it moved over the network since the reading before (not a total
    /// like the others: connections come and go). 0 when not measured.
    pub net: u64,
}

/// A drive at one moment. `page_file`: the size of the page file on it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DriveNow {
    pub id: String,
    pub free: u64,
    pub page_file: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DriveUse {
    pub id: String,
    pub free: u64,
    /// Space each app took since the bucket before. Less than zero when the
    /// page file shrank.
    pub took: Vec<(u32, i64)>,
}

/// What went over the network since the bucket before, in bytes.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NetUse {
    pub down: u64,
    pub up: u64,
    /// Each app's part, both ways together. Never more than `down` + `up`.
    pub apps: Vec<(u32, u64)>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Bucket {
    pub at: u64,
    /// CPU in percent of the whole machine; in a 15-minute bucket, its
    /// busiest minute.
    pub cpu: f64,
    pub cpu_apps: Vec<(u32, f64)>,
    /// Memory in use; in a 15-minute bucket, its fullest minute.
    pub mem: u64,
    pub mem_apps: Vec<(u32, u64)>,
    pub drives: Vec<DriveUse>,
    /// None in buckets from before the network was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<NetUse>,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    names: Vec<String>,
    fine: Vec<Bucket>,
    coarse: Vec<Bucket>,
}

/// What was counted since the last minute was closed.
#[derive(Debug, Default)]
struct Counting {
    from: u64,
    /// CPU readings of the whole machine.
    cpu: (f64, u32),
    cpu_secs: HashMap<u32, f64>,
    secs: u64,
    written: HashMap<u32, u64>,
    /// Network readings of the whole machine: bytes a second down and up.
    net: (f64, f64, u32),
    net_apps: HashMap<u32, u64>,
}

#[derive(Debug, Default)]
pub struct History {
    names: Vec<String>,
    by_name: HashMap<String, u32>,
    fine: Vec<Bucket>,
    /// The last one is still being filled.
    coarse: Vec<Bucket>,
    prev: HashMap<(u32, u64), (f64, u64)>,
    prev_at: Option<u64>,
    now: Counting,
    /// Each app's memory at the last reading.
    mem_now: HashMap<u32, u64>,
    /// The last 15-minute bucket is the moment the counting started: what
    /// comes next goes into one of its own, so growth has a point to start from.
    started: bool,
    /// Drives when the last minute was closed.
    drives: HashMap<String, DriveNow>,
}

fn biggest<T: Copy + PartialOrd>(all: impl Iterator<Item = (u32, T)>, min: T, n: usize) -> Vec<(u32, T)> {
    let mut v: Vec<(u32, T)> = all.filter(|a| a.1 >= min).collect();
    v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    v.truncate(n);
    v
}

/// Who took `lost` bytes of a drive. The page file's part is exact; the rest
/// goes to the apps that wrote, never more than each wrote. What is given to
/// an app is taken off `written`, so it isn't counted on two drives.
fn split(lost: i64, page_file: i64, written: &mut HashMap<u32, u64>) -> Vec<(u32, i64)> {
    let mut out = Vec::new();
    if page_file != 0 {
        out.push((PAGE_FILE, page_file));
    }
    let rest = lost.saturating_sub(page_file).max(0) as u64;
    let total: u64 = written.values().fold(0, |a, b| a.saturating_add(*b));
    if rest > 0 && total > 0 {
        let share = (rest as f64 / total as f64).min(1.0);
        for (app, bytes) in written.iter_mut() {
            let got = (*bytes as f64 * share) as u64;
            *bytes -= got.min(*bytes);
            out.push((*app, got as i64));
        }
    }
    out
}

/// The network use of `secs` seconds. What was measured per app can come out
/// a little above the adapters' total (the two are read at different
/// moments); the apps are then scaled down, so the total is always right.
fn net_use(rates: (f64, f64, u32), secs: u64, apps: &HashMap<u32, u64>) -> NetUse {
    let bytes = |sum: f64| if rates.2 > 0 { (sum / rates.2 as f64 * secs as f64) as u64 } else { 0 };
    let (down, up) = (bytes(rates.0), bytes(rates.1));
    let named = apps.values().fold(0u64, |a, b| a.saturating_add(*b));
    let share = if named > 0 { (down.saturating_add(up) as f64 / named as f64).min(1.0) } else { 0.0 };
    NetUse { down, up, apps: biggest(apps.iter().map(|(a, b)| (*a, (*b as f64 * share) as u64)), NET_MIN, NET_APPS) }
}

impl History {
    pub fn new() -> History {
        let mut h = History::default();
        h.id(PAGE_FILE_NAME);
        h
    }

    fn id(&mut self, name: &str) -> u32 {
        let key = name.to_lowercase();
        if let Some(i) = self.by_name.get(&key) {
            return *i;
        }
        let i = self.names.len() as u32;
        self.names.push(name.to_string());
        self.by_name.insert(key, i);
        i
    }

    pub fn name(&self, id: u32) -> &str {
        self.names.get(id as usize).map_or("", |s| s.as_str())
    }

    /// One minute per bucket, oldest first.
    pub fn fine(&self) -> &[Bucket] {
        &self.fine
    }

    /// One per 15 minutes, oldest first.
    pub fn coarse(&self) -> &[Bucket] {
        &self.coarse
    }

    /// The CPU use of the whole machine, at every tick.
    pub fn cpu(&mut self, percent: f64) {
        if percent.is_finite() {
            self.now.cpu.0 += percent.clamp(0.0, 100.0);
            self.now.cpu.1 += 1;
        }
    }

    /// The network speed of the whole machine, in bytes a second, at every tick.
    pub fn net(&mut self, down: f64, up: f64) {
        if down.is_finite() && up.is_finite() {
            self.now.net.0 += down.max(0.0);
            self.now.net.1 += up.max(0.0);
            self.now.net.2 += 1;
        }
    }

    /// Whether it is time to call `record`.
    pub fn due(&self, at: u64) -> bool {
        self.prev_at.is_none_or(|p| at < p || at - p >= SAMPLE_SECS)
    }

    /// Adds one reading. True when a minute was completed, so the graphs
    /// have something new to show.
    pub fn record(&mut self, at: u64, mem_used: u64, cores: usize, drives: &[DriveNow], procs: &[Reading]) -> bool {
        if self.prev_at.is_some_and(|p| at < p) {
            // The clock went back: what's "later" now would never go away.
            self.fine.retain(|b| b.at < at);
            self.coarse.retain(|b| b.at < at);
        }
        let start_over = self.prev_at.is_none_or(|p| at < p || at - p > GAP_SECS);
        let secs = self.prev_at.map_or(0, |p| at.saturating_sub(p));
        let mut prev = HashMap::with_capacity(procs.len());
        self.mem_now.clear();
        for p in procs {
            let app = self.id(&p.name);
            *self.mem_now.entry(app).or_default() += p.mem;
            prev.insert((p.pid, p.start), (p.cpu_secs, p.written));
            if start_over {
                continue;
            }
            // One that wasn't there before started since: all of it counts.
            let (cpu, written) = self.prev.get(&(p.pid, p.start)).copied().unwrap_or_default();
            let (cpu, written) = ((p.cpu_secs - cpu).max(0.0), p.written.saturating_sub(written));
            if cpu > 0.0 {
                *self.now.cpu_secs.entry(app).or_default() += cpu;
            }
            if written > 0 {
                *self.now.written.entry(app).or_default() += written;
            }
            if p.net > 0 {
                let n = self.now.net_apps.entry(app).or_default();
                *n = n.saturating_add(p.net);
            }
        }
        self.prev = prev;
        self.prev_at = Some(at);
        if start_over {
            // The whole machine's CPU is known from the start; the apps' isn't.
            self.now = Counting { from: at, cpu: self.now.cpu, ..Default::default() };
            // Space lost while nobody was watching has no known cause: a
            // bucket without names keeps it apart from what comes next.
            self.close(at, mem_used, cores, drives, true);
            return true;
        }
        self.now.secs += secs;
        if at - self.now.from < FINE_SECS {
            return false;
        }
        self.close(at, mem_used, cores, drives, false);
        true
    }

    /// The busiest apps since the last minute was closed, in percent.
    fn busy(&self, cores: usize) -> Vec<(u32, f64)> {
        let all = (self.now.secs as f64 * cores as f64).max(1e-9);
        if self.now.secs == 0 {
            return Vec::new();
        }
        biggest(self.now.cpu_secs.iter().map(|(a, c)| (*a, (c / all * 100.0).min(100.0))), CPU_MIN, CPU_APPS)
    }

    fn close(&mut self, at: u64, mem: u64, cores: usize, drives: &[DriveNow], start: bool) {
        let cpu_apps = self.busy(cores);
        let named: f64 = cpu_apps.iter().map(|a| a.1).sum();
        let mean = if self.now.cpu.1 > 0 { self.now.cpu.0 / self.now.cpu.1 as f64 } else { 0.0 };
        let mut written = std::mem::take(&mut self.now.written);
        let mut lost: Vec<(&DriveNow, i64, i64)> = drives
            .iter()
            .map(|d| match self.drives.get(&d.id) {
                Some(p) => (d, p.free as i64 - d.free as i64, d.page_file as i64 - p.page_file as i64),
                None => (d, 0, 0),
            })
            .collect();
        // The drive that lost most first: the big writes belong to it.
        lost.sort_by_key(|l| std::cmp::Reverse(l.1 - l.2));
        let uses = lost
            .into_iter()
            .map(|(d, lost, page_file)| {
                let mut took = split(lost, page_file, &mut written);
                took.retain(|t| t.1.abs() >= TOOK_MIN);
                took.sort_by_key(|t| (std::cmp::Reverse(t.1.abs()), t.0));
                took.truncate(TOOK_APPS);
                DriveUse { id: d.id.clone(), free: d.free, took }
            })
            .collect();
        let b = Bucket {
            at,
            cpu: mean.max(named).min(100.0),
            cpu_apps,
            mem,
            mem_apps: biggest(self.mem_now.iter().map(|(a, m)| (*a, *m)), MEM_MIN, MEM_APPS),
            drives: uses,
            // At a start there is nothing before to count from.
            net: Some(if start { NetUse::default() } else { net_use(self.now.net, self.now.secs, &self.now.net_apps) }),
        };
        self.drives = drives.iter().map(|d| (d.id.clone(), d.clone())).collect();
        self.now = Counting { from: at, ..Default::default() };
        let fresh = std::mem::replace(&mut self.started, start);
        self.add_coarse(&b, start || fresh);
        self.fine.push(b);
        let extra = self.fine.len().saturating_sub(FINE_KEEP);
        self.fine.drain(..extra);
    }

    fn add_coarse(&mut self, b: &Bucket, fresh: bool) {
        match self.coarse.last_mut().filter(|o| !fresh && o.at / COARSE_SECS == b.at / COARSE_SECS) {
            Some(o) => {
                o.at = b.at;
                if b.cpu > o.cpu {
                    (o.cpu, o.cpu_apps) = (b.cpu, b.cpu_apps.clone());
                }
                if b.mem > o.mem {
                    (o.mem, o.mem_apps) = (b.mem, b.mem_apps.clone());
                }
                if let Some(n) = &b.net {
                    let on = o.net.get_or_insert_with(NetUse::default);
                    on.down = on.down.saturating_add(n.down);
                    on.up = on.up.saturating_add(n.up);
                    for (app, bytes) in &n.apps {
                        match on.apps.iter_mut().find(|t| t.0 == *app) {
                            Some(t) => t.1 = t.1.saturating_add(*bytes),
                            None => on.apps.push((*app, *bytes)),
                        }
                    }
                }
                for d in &b.drives {
                    let Some(od) = o.drives.iter_mut().find(|x| x.id == d.id) else {
                        o.drives.push(d.clone());
                        continue;
                    };
                    od.free = d.free;
                    for (app, bytes) in &d.took {
                        match od.took.iter_mut().find(|t| t.0 == *app) {
                            Some(t) => t.1 = t.1.saturating_add(*bytes),
                            None => od.took.push((*app, *bytes)),
                        }
                    }
                }
            }
            None => {
                self.coarse.push(b.clone());
                let extra = self.coarse.len().saturating_sub(COARSE_KEEP);
                self.coarse.drain(..extra);
            }
        }
    }

    /// The app behind a memory or CPU alert that fired now, as (what it did,
    /// app and amount) for the alert's details, in English as the Activity
    /// log stores them (`logtext` translates them when shown).
    pub fn cause(&self, memory: bool, cores: usize) -> Option<(&'static str, String)> {
        use crate::format::en as format;
        use crate::logtext::{en, t};
        if !memory {
            // The current minute, or the last one while this has just begun.
            let live = if self.now.secs >= FINE_SECS / 2 { self.busy(cores) } else { Vec::new() };
            let (app, pct) = live.first().or_else(|| self.fine.last()?.cpu_apps.first()).copied()?;
            return Some(("Used most", en(t::NAME_AMOUNT, &[&self.name(app), &format::percent(pct)])));
        }
        // Compared with two minutes ago, so a jump just now is seen whole.
        let before = self.fine.iter().rev().nth(1).or(self.fine.last());
        let was = |app: u32| before.and_then(|b| b.mem_apps.iter().find(|m| m.0 == app)).map_or(0, |m| m.1);
        let grew = biggest(self.mem_now.iter().map(|(a, m)| (*a, m.saturating_sub(was(*a)))), 1024 * MB, 1);
        if let (Some((app, bytes)), true) = (grew.first(), before.is_some()) {
            return Some(("Grew most", en(t::NAME_PLUS, &[&self.name(*app), &format::bytes(*bytes)])));
        }
        let (app, bytes) = biggest(self.mem_now.iter().map(|(a, m)| (*a, *m)), MEM_MIN, 1).first().copied()?;
        Some(("Uses most", en(t::NAME_AMOUNT, &[&self.name(app), &format::bytes(bytes)])))
    }

    /// The file's text. Names no bucket uses any more are dropped first.
    pub fn save(&mut self) -> String {
        self.forget_names();
        let f = File { version: VERSION, names: self.names.clone(), fine: self.fine.clone(), coarse: self.coarse.clone() };
        serde_json::to_string(&f).unwrap_or_default()
    }

    fn forget_names(&mut self) {
        let mut new: HashMap<u32, u32> = HashMap::from([(PAGE_FILE, PAGE_FILE)]);
        let mut names = vec![PAGE_FILE_NAME.to_string()];
        let old = std::mem::take(&mut self.names);
        let mut keep = |app: &mut u32| {
            *app = *new.entry(*app).or_insert_with(|| {
                names.push(old.get(*app as usize).cloned().unwrap_or_default());
                names.len() as u32 - 1
            });
        };
        for b in self.fine.iter_mut().chain(self.coarse.iter_mut()) {
            b.cpu_apps.iter_mut().for_each(|a| keep(&mut a.0));
            b.mem_apps.iter_mut().for_each(|a| keep(&mut a.0));
            b.drives.iter_mut().flat_map(|d| d.took.iter_mut()).for_each(|a| keep(&mut a.0));
            b.net.iter_mut().flat_map(|n| n.apps.iter_mut()).for_each(|a| keep(&mut a.0));
        }
        let now = &mut self.now;
        now.cpu_secs = now.cpu_secs.drain().map(|(mut a, v)| (keep(&mut a), (a, v)).1).collect();
        now.written = now.written.drain().map(|(mut a, v)| (keep(&mut a), (a, v)).1).collect();
        now.net_apps = now.net_apps.drain().map(|(mut a, v)| (keep(&mut a), (a, v)).1).collect();
        self.mem_now = self.mem_now.drain().map(|(mut a, v)| (keep(&mut a), (a, v)).1).collect();
        self.by_name = names.iter().enumerate().map(|(i, n)| (n.to_lowercase(), i as u32)).collect();
        self.names = names;
    }

    /// Reads the file. None when it is damaged; the caller then starts
    /// with an empty history.
    pub fn load(text: &str, now: u64) -> Option<History> {
        if text.len() > MAX_FILE {
            return None;
        }
        let f: File = serde_json::from_str(text).ok()?;
        if f.version != VERSION || f.names.first().map(String::as_str) != Some(PAGE_FILE_NAME) {
            return None;
        }
        let known = f.names.len() as u32;
        let tidy = |mut v: Vec<Bucket>, keep: usize| {
            v.retain(|b| {
                b.at <= now
                    && b.at + WEEK_SECS >= now
                    && b.cpu.is_finite()
                    && b.cpu_apps.iter().all(|a| a.0 < known && a.1.is_finite())
                    && b.mem_apps.iter().all(|a| a.0 < known)
                    && b.drives.iter().flat_map(|d| &d.took).all(|a| a.0 < known)
                    && b.net.iter().flat_map(|n| &n.apps).all(|a| a.0 < known)
            });
            v.sort_by_key(|b| b.at);
            v.dedup_by_key(|b| b.at);
            let extra = v.len().saturating_sub(keep);
            v.drain(..extra);
            v
        };
        let mut h = History { fine: tidy(f.fine, FINE_KEEP), coarse: tidy(f.coarse, COARSE_KEEP), ..Default::default() };
        h.by_name = f.names.iter().enumerate().map(|(i, n)| (n.to_lowercase(), i as u32)).collect();
        h.names = f.names;
        // The page file's size then isn't known, so its change isn't either.
        Some(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * MB;
    /// A round 15-minute mark.
    const T: u64 = 900 * 2_000_000;

    fn p(pid: u32, name: &str, cpu: f64, mem: u64, written: u64) -> Reading {
        Reading { pid, start: pid as u64, name: name.into(), cpu_secs: cpu, mem, written, net: 0 }
    }

    fn c(free: u64, page_file: u64) -> Vec<DriveNow> {
        vec![DriveNow { id: "C:".into(), free, page_file }]
    }

    /// Six readings, ten seconds apart, going evenly from `a` to `b`.
    fn minute(h: &mut History, at: u64, d: &[DriveNow], a: &[Reading], b: &[Reading]) {
        for i in 1..=6u64 {
            let f = i as f64 / 6.0;
            let mid: Vec<Reading> = b
                .iter()
                .map(|y| match a.iter().find(|x| x.pid == y.pid) {
                    Some(x) => Reading {
                        cpu_secs: x.cpu_secs + (y.cpu_secs - x.cpu_secs) * f,
                        written: x.written + ((y.written - x.written) as f64 * f) as u64,
                        ..y.clone()
                    },
                    None => y.clone(),
                })
                .collect();
            h.cpu(40.0);
            assert_eq!(h.record(at + i * 10, 10 * GB, 4, d, &mid), i == 6);
        }
    }

    fn took(h: &History, b: &Bucket, app: &str) -> i64 {
        b.drives[0].took.iter().find(|t| h.name(t.0) == app).map_or(0, |t| t.1)
    }

    #[test]
    fn a_minute_adds_up_cpu_memory_and_space_by_app() {
        let mut h = History::new();
        let a = [p(1, "java.exe", 0.0, GB, 0), p(2, "Java.exe", 0.0, 2 * GB, 0), p(3, "idle.exe", 0.0, MB, 0)];
        assert!(h.record(T, 9 * GB, 4, &c(50 * GB, GB), &a));
        // Both java processes: 60 s of CPU each in 60 s on 4 cores = 50%.
        let b = [p(1, "java.exe", 60.0, GB, GB), p(2, "Java.exe", 60.0, 2 * GB, 0), p(3, "idle.exe", 0.0, MB, 0)];
        minute(&mut h, T, &c(47 * GB, 3 * GB), &a, &b);
        let m = h.fine().last().unwrap();
        assert_eq!(h.name(m.cpu_apps[0].0), "java.exe");
        assert!((m.cpu_apps[0].1 - 50.0).abs() < 0.01);
        assert!((m.cpu - 50.0).abs() < 0.01, "never less than its apps");
        assert_eq!(m.mem_apps, vec![(m.cpu_apps[0].0, 3 * GB)], "the small one isn't kept");
        assert_eq!(took(&h, m, PAGE_FILE_NAME), 2 * GB as i64);
        assert!((took(&h, m, "java.exe") - GB as i64).abs() < MB as i64);
    }

    #[test]
    fn an_app_never_gets_more_than_it_wrote_or_than_was_lost() {
        let mut w = HashMap::from([(1, 6 * GB), (2, 2 * GB)]);
        let t = split(4 * GB as i64, 0, &mut w);
        assert_eq!(t.iter().map(|x| x.1).sum::<i64>(), 4 * GB as i64);
        assert!(t.contains(&(1, 3 * GB as i64)));
        // The other drive gets only what is left of the writes.
        let t = split(100 * GB as i64, 0, &mut w);
        assert_eq!(t.iter().map(|x| x.1).sum::<i64>(), 4 * GB as i64);
        // Space came back, or the page file shrank: nobody took any.
        assert!(split(-5, 0, &mut HashMap::from([(1, 9)])).is_empty());
        assert_eq!(split(-5, -5, &mut HashMap::from([(1, 9)])), vec![(PAGE_FILE, -5)]);
    }

    #[test]
    fn short_lived_and_reused_pids_count_right() {
        let mut h = History::new();
        h.record(T, GB, 1, &c(9 * GB, 0), &[p(1, "old.exe", 500.0, 0, 90 * GB)]);
        // pid 1 is another program now, and it started since.
        let new = Reading { start: 77, ..p(1, "setup.exe", 6.0, 0, 2 * GB) };
        h.record(T + 10, GB, 1, &c(7 * GB, 0), &[new]);
        // Gone again before the minute ends.
        for i in 2..=6 {
            h.record(T + i * 10, GB, 1, &c(7 * GB, 0), &[]);
        }
        let m = h.fine().last().unwrap();
        assert_eq!(took(&h, m, "setup.exe"), 2 * GB as i64);
        assert_eq!(took(&h, m, "old.exe"), 0);
        assert!((m.cpu_apps[0].1 - 10.0).abs() < 0.01);
    }

    #[test]
    fn a_gap_blames_nobody() {
        let mut h = History::new();
        h.record(T, GB, 1, &c(50 * GB, 0), &[p(1, "a.exe", 0.0, 0, 0)]);
        assert!(h.record(T + 3600, GB, 1, &c(20 * GB, 0), &[p(1, "a.exe", 3000.0, 0, 30 * GB)]));
        let m = h.fine().last().unwrap();
        assert!(m.cpu_apps.is_empty() && m.drives[0].took.is_empty());
        assert_eq!(m.drives[0].free, 20 * GB);
    }

    #[test]
    fn a_clock_set_back_drops_what_would_be_in_the_future() {
        let mut h = History::new();
        for i in 0..10 {
            h.record(T + i * 60, GB, 1, &c(GB, 0), &[]);
        }
        h.record(T + 65, GB, 1, &c(GB, 0), &[]);
        assert_eq!(h.fine().iter().map(|b| b.at).collect::<Vec<_>>(), vec![T, T + 60, T + 65]);
        assert!(h.coarse().windows(2).all(|w| w[0].at < w[1].at));
    }

    #[test]
    fn a_week_stays_small_and_keeps_the_peaks() {
        let mut h = History::new();
        for i in 0..(9 * 24 * 60u64) {
            // A new name now and then, as real PCs have.
            let name = format!("app{}.exe", i / 500);
            let mem = if i % 15 == 7 { 9 * GB } else { GB };
            h.record(T + i * 60, mem, 4, &c(50 * GB, 0), &[p(1, &name, i as f64, mem, 0)]);
        }
        assert_eq!((h.fine().len(), h.coarse().len()), (FINE_KEEP, COARSE_KEEP));
        assert!(h.coarse()[..COARSE_KEEP - 1].iter().all(|b| b.mem == 9 * GB), "a short peak isn't averaged away");
        let text = h.save();
        assert!(text.len() < 400_000, "{}", text.len());
        assert!(h.names.len() <= 24, "old names are forgotten: {}", h.names.len());
        // Still right after the names moved.
        let last = h.fine().last().unwrap();
        assert_eq!(h.name(last.mem_apps[0].0), "app25.exe");
    }

    #[test]
    fn file_round_trip_and_damage() {
        let mut h = History::new();
        let a = [p(1, "a.exe", 0.0, GB, 0)];
        h.record(T, GB, 1, &c(9 * GB, 0), &a);
        minute(&mut h, T, &c(8 * GB, 0), &a, &[p(1, "a.exe", 30.0, GB, GB)]);
        let text = h.save();
        let back = History::load(&text, T + 100).unwrap();
        assert_eq!((back.fine(), back.coarse()), (h.fine(), h.coarse()));
        assert_eq!(back.names, h.names);
        // Too old, or from the future: dropped.
        assert!(History::load(&text, T + 30 * 24 * 3600).unwrap().coarse().is_empty());
        assert!(History::load(&text, T - 5).unwrap().fine().is_empty());
        for bad in ["", "{", "[]", "{\"version\":9,\"names\":[],\"fine\":[],\"coarse\":[]}", &text[..text.len() / 2]] {
            assert!(History::load(bad, T).is_none());
        }
        // A name number that isn't in the table.
        let bad = text.replace("\"mem_apps\":[[1,", "\"mem_apps\":[[99,");
        assert_ne!(bad, text);
        assert!(History::load(&bad, T + 100).unwrap().fine().is_empty());
    }

    #[test]
    fn network_use_adds_up_by_app() {
        let mut h = History::new();
        let app = |net: u64| Reading { net, ..p(1, "chrome.exe", 0.0, 0, 0) };
        h.net(9e9, 9e9); // Before the start: not counted.
        h.record(T, GB, 1, &[], &[app(5 * GB)]);
        assert_eq!(h.fine()[0].net, Some(NetUse::default()));
        for i in 1..=6 {
            h.net(3.0 * MB as f64, MB as f64);
            h.net(f64::NAN, 1.0);
            h.record(T + i * 10, GB, 1, &[], &[app(20 * MB), Reading { net: 100, ..p(2, "tiny.exe", 0.0, 0, 0) }]);
        }
        let n = h.fine().last().unwrap().net.clone().unwrap();
        assert_eq!((n.down, n.up, n.apps.len()), (180 * MB, 60 * MB, 1));
        assert_eq!((h.name(n.apps[0].0), n.apps[0].1), ("chrome.exe", 120 * MB));
        // The next minutes add up in the 15-minute bucket.
        for i in 7..=12 {
            h.net(MB as f64, 0.0);
            h.record(T + i * 10, GB, 1, &[], &[app(5 * MB)]);
        }
        let n = h.coarse().last().unwrap().net.clone().unwrap();
        assert_eq!((n.down, n.up, n.apps[0].1), (240 * MB, 60 * MB, 150 * MB));
        // After a gap nothing is counted, however much the reading says.
        h.net(MB as f64, 0.0);
        h.record(T + 4000, GB, 1, &[], &[app(GB)]);
        assert_eq!(h.fine().last().unwrap().net, Some(NetUse::default()));
        // The names still fit after a save, and the file gives it all back.
        let text = h.save();
        let back = History::load(&text, T + 4000).unwrap();
        assert_eq!((back.fine(), back.coarse()), (h.fine(), h.coarse()));
        let bad = text.replace("\"apps\":[[1,", "\"apps\":[[99,");
        assert_ne!(bad, text);
        assert!(History::load(&bad, T + 4000).unwrap().fine().len() < h.fine().len());
    }

    #[test]
    fn apps_never_get_more_than_went_over_the_network() {
        let apps = HashMap::from([(1, 300 * MB), (2, 100 * MB)]);
        let n = net_use((MB as f64, MB as f64, 1), 100, &apps);
        assert_eq!((n.down + n.up, n.apps), (200 * MB, vec![(1, 150 * MB), (2, 50 * MB)]));
        assert_eq!(net_use((0.0, 0.0, 0), 60, &apps), NetUse::default(), "never measured");
        assert!(net_use((9e9, 0.0, 1), u64::MAX, &HashMap::from([(1, u64::MAX), (2, u64::MAX)])).apps.len() == 2, "no overflow");
    }

    /// A file from before the network was recorded still loads.
    #[test]
    fn an_older_file_has_no_network_use() {
        let old = format!("{{\"version\":1,\"names\":[\"{PAGE_FILE_NAME}\"],\"fine\":[{{\"at\":{T},\"cpu\":1.0,\"cpu_apps\":[],\"mem\":5,\"mem_apps\":[],\"drives\":[]}}],\"coarse\":[]}}");
        let h = History::load(&old, T).unwrap();
        assert_eq!((h.fine().len(), &h.fine()[0].net), (1, &None));
    }

    #[test]
    fn alerts_name_the_app_behind_them() {
        let mut h = History::new();
        assert_eq!(h.cause(true, 4), None);
        assert_eq!(h.cause(false, 4), None);
        let a = [p(1, "chrome.exe", 0.0, 3 * GB, 0), p(2, "llama.exe", 0.0, GB, 0)];
        h.record(T, GB, 4, &c(GB, 0), &a);
        minute(&mut h, T, &c(GB, 0), &a, &a);
        assert_eq!(h.cause(true, 4).unwrap(), ("Uses most", "chrome.exe, 3.0 GB".to_string()));
        let b = [p(1, "chrome.exe", 0.0, 3 * GB, 0), p(2, "llama.exe", 20.0, 10 * GB, 0)];
        h.record(T + 70, GB, 4, &c(GB, 0), &b);
        assert_eq!(h.cause(true, 4).unwrap(), ("Grew most", "llama.exe, +9.0 GB".to_string()));
        assert_eq!(h.cause(false, 4), None, "ten seconds say nothing yet");
        let d = [p(2, "llama.exe", 100.0, 10 * GB, 0)];
        h.record(T + 90, GB, 4, &c(GB, 0), &d);
        assert_eq!(h.cause(false, 4).unwrap(), ("Used most", "llama.exe, 83%".to_string()));
    }

    #[test]
    fn readings_are_taken_every_ten_seconds() {
        let mut h = History::new();
        assert!(h.due(T));
        h.record(T, GB, 1, &[], &[]);
        assert!(!h.due(T + 9) && h.due(T + 10) && h.due(T - 1));
        let mut late = History::new();
        late.cpu(30.0);
        late.record(T, GB, 1, &[], &[]);
        assert_eq!(late.fine()[0].cpu, 30.0, "no dip to zero at the start");
        h.cpu(f64::NAN);
        h.record(T + 60, GB, 0, &[], &[]);
        assert_eq!(h.fine().last().unwrap().cpu, 0.0);
    }

    /// The work of a busy PC's reading must not be felt.
    #[test]
    fn recording_is_quick() {
        let mut h = History::new();
        let procs: Vec<Reading> = (0..500).map(|i| p(i, &format!("app{}.exe", i % 120), 1.0, 200 * MB, 5)).collect();
        let t = std::time::Instant::now();
        for i in 0..600 {
            h.record(T + i * 10, GB, 8, &c(GB, 0), &procs);
        }
        // 100 minutes of readings; generous for slow debug builds.
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    }
}
