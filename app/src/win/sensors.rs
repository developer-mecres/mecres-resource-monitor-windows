//! GPU use and temperature from Windows' performance counters (PDH), read on
//! a background thread only while something on screen shows them. Both are
//! off by default (owner, 21 Dec), and then no thread runs and pdh.dll isn't
//! even loaded.
//!
//! pdh.dll is loaded from System32 at run time, not linked, so the exe's
//! imports don't change and a planted pdh.dll next to the exe is never used.
//! The thread talks to the UI thread only through channels; the UI thread
//! picks up the newest reading on its own timer.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use monitor_core::sensors;
use monitor_core::watchdog::Pulse;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

use super::guard::Worker;
use super::util::w;

/// What a sensor shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sensor {
    /// Not asked for.
    Off,
    /// Asked for, first reading not in yet.
    Waiting,
    /// This PC doesn't report it (no counter, or nothing believable).
    Missing,
    Value(f64),
}

impl Sensor {
    pub fn value(self) -> Option<f64> {
        match self {
            Sensor::Value(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Want {
    gpu: bool,
    temp: bool,
    every_ms: u64,
}

/// The longest one reading can take. The first one loads every counter.
const STUCK_SECS: u64 = 90;

pub struct Sensors {
    tx: Option<Sender<Want>>,
    rx: Option<Receiver<(Sensor, Sensor)>>,
    want: Want,
    worker: Worker,
    pub gpu: Sensor,
    pub temp: Sensor,
}

impl Sensors {
    pub fn new() -> Sensors {
        Sensors { tx: None, rx: None, want: Want { gpu: false, temp: false, every_ms: 3000 }, worker: Worker::new("sensor", STUCK_SECS), gpu: Sensor::Off, temp: Sensor::Off }
    }

    /// Says what is needed now. Starts the thread on first need, stops it
    /// (and frees pdh.dll) when nothing is needed.
    pub fn set_wanted(&mut self, gpu: bool, temp: bool, every_secs: u32) {
        let want = Want { gpu, temp, every_ms: every_secs.max(1) as u64 * 1000 };
        if want == self.want && (self.tx.is_some() || (!gpu && !temp)) {
            return;
        }
        self.want = want;
        // "Missing" is remembered while not read, so a PC without a GPU
        // counter doesn't flash a GPU screen each time the window opens.
        let next = |s: Sensor, on: bool| match (s, on) {
            (Sensor::Missing, _) => Sensor::Missing,
            (_, false) => Sensor::Off,
            (Sensor::Off, true) => Sensor::Waiting,
            (s, true) => s,
        };
        self.gpu = next(self.gpu, gpu);
        self.temp = next(self.temp, temp);
        if !gpu && !temp {
            // Dropping the sender ends the thread at its next wake-up.
            self.tx = None;
            self.rx = None;
            return;
        }
        if let Some(tx) = &self.tx {
            if tx.send(want).is_ok() {
                return;
            }
        }
        let (tx, rx_want) = channel();
        let (tx_read, rx) = channel();
        if tx.send(want).is_err() {
            return;
        }
        if self.worker.spawn(128 * 1024, move |pulse| run(rx_want, tx_read, &pulse)) {
            self.tx = Some(tx);
            self.rx = Some(rx);
        } else {
            self.gpu = if gpu { Sensor::Missing } else { Sensor::Off };
            self.temp = if temp { Sensor::Missing } else { Sensor::Off };
        }
    }

    /// Forgets that a sensor was missing, so turning its switch on looks again.
    pub fn look_again(&mut self, gpu: bool, temp: bool) {
        if gpu && self.gpu == Sensor::Missing {
            self.gpu = Sensor::Off;
        }
        if temp && self.temp == Sensor::Missing {
            self.temp = Sensor::Off;
        }
        // A new query is opened when the thread is next told what to read.
        self.want = Want { gpu: false, temp: false, every_ms: 0 };
        self.tx = None;
        self.rx = None;
    }

    /// Lets go of a thread that is stuck. The next `set_wanted` starts another.
    pub fn check(&mut self, passed: Duration) {
        if self.worker.stuck(passed) {
            self.tx = None;
            self.rx = None;
        }
    }

    /// Takes the newest reading, if one came in.
    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        while let Ok((g, t)) = rx.try_recv() {
            if self.want.gpu && g != Sensor::Off {
                self.gpu = g;
            }
            if self.want.temp && t != Sensor::Off {
                self.temp = t;
            }
        }
    }
}

type OpenQuery = unsafe extern "system" fn(*const u16, usize, *mut isize) -> u32;
type AddCounter = unsafe extern "system" fn(isize, *const u16, usize, *mut isize) -> u32;
type Collect = unsafe extern "system" fn(isize) -> u32;
type GetArray = unsafe extern "system" fn(isize, u32, *mut u32, *mut u32, *mut u8) -> u32;
type CloseQuery = unsafe extern "system" fn(isize) -> u32;

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_CSTATUS_VALID_DATA: u32 = 0;
const PDH_CSTATUS_NEW_DATA: u32 = 1;

/// PDH_FMT_COUNTERVALUE_ITEM_W with a double value. The value union is
/// 8-byte aligned, so there are 4 padding bytes after the status.
#[repr(C)]
struct Item {
    name: *const u16,
    status: u32,
    _pad: u32,
    value: f64,
}

struct Pdh {
    lib: HMODULE,
    open: OpenQuery,
    add: AddCounter,
    collect: Collect,
    array: GetArray,
    close: CloseQuery,
}

impl Pdh {
    fn load() -> Option<Pdh> {
        let lib = super::style::system_dll("pdh.dll");
        if lib.is_null() {
            return None;
        }
        // SAFETY: documented exports of pdh.dll with these signatures; the
        // library stays loaded until Drop.
        unsafe {
            let f = |n: &std::ffi::CStr| GetProcAddress(lib, n.as_ptr().cast());
            let (Some(o), Some(a), Some(c), Some(g), Some(x)) = (
                f(c"PdhOpenQueryW"),
                f(c"PdhAddEnglishCounterW"),
                f(c"PdhCollectQueryData"),
                f(c"PdhGetFormattedCounterArrayW"),
                f(c"PdhCloseQuery"),
            ) else {
                FreeLibrary(lib);
                return None;
            };
            Some(Pdh {
                lib,
                open: std::mem::transmute::<unsafe extern "system" fn() -> isize, OpenQuery>(o),
                add: std::mem::transmute::<unsafe extern "system" fn() -> isize, AddCounter>(a),
                collect: std::mem::transmute::<unsafe extern "system" fn() -> isize, Collect>(c),
                array: std::mem::transmute::<unsafe extern "system" fn() -> isize, GetArray>(g),
                close: std::mem::transmute::<unsafe extern "system" fn() -> isize, CloseQuery>(x),
            })
        }
    }

    /// A query with one wildcard counter, or None if this PC hasn't got it.
    fn query(&self, path: &str) -> Option<Query<'_>> {
        let p = w(path);
        let mut q: isize = 0;
        let mut c: isize = 0;
        // SAFETY: out-handles on the stack; the path lives through the call.
        unsafe {
            if (self.open)(std::ptr::null(), 0, &mut q) != 0 || q == 0 {
                return None;
            }
            if (self.add)(q, p.as_ptr(), 0, &mut c) != 0 || c == 0 {
                (self.close)(q);
                return None;
            }
            (self.collect)(q); // Rates need a first reading to compare with.
        }
        Some(Query { pdh: self, q, c })
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        // SAFETY: loaded in `load`; every query is closed before this.
        unsafe { FreeLibrary(self.lib) };
    }
}

struct Query<'a> {
    pdh: &'a Pdh,
    q: isize,
    c: isize,
}

impl Query<'_> {
    /// Every instance's value now, as (instance name, value). None when
    /// the collection failed.
    fn read(&self) -> Option<Vec<(String, f64)>> {
        // SAFETY: our query; the buffer is sized by PDH, 8-byte aligned (u64),
        // and the names it points into are read before the buffer is freed.
        unsafe {
            if (self.pdh.collect)(self.q) != 0 {
                return None;
            }
            // Instances can come and go between the size call and the read.
            for _ in 0..3 {
                let mut size: u32 = 0;
                let mut count: u32 = 0;
                let r = (self.pdh.array)(self.c, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
                if r != PDH_MORE_DATA {
                    // No instances at all (or an error): an empty list.
                    return Some(Vec::new());
                }
                // At most 4 MB: thousands of GPU engine instances fit easily.
                if size == 0 || size > 4 << 20 {
                    return None;
                }
                let mut buf: Vec<u64> = vec![0; (size as usize).div_ceil(8) + 1];
                let r = (self.pdh.array)(self.c, PDH_FMT_DOUBLE, &mut size, &mut count, buf.as_mut_ptr() as *mut u8);
                if r == PDH_MORE_DATA {
                    continue;
                }
                if r != 0 {
                    return None;
                }
                let max_items = buf.len() * 8 / std::mem::size_of::<Item>();
                let items = std::slice::from_raw_parts(buf.as_ptr() as *const Item, (count as usize).min(max_items));
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    if it.status != PDH_CSTATUS_VALID_DATA && it.status != PDH_CSTATUS_NEW_DATA {
                        continue;
                    }
                    let name = if it.name.is_null() {
                        String::new()
                    } else {
                        let mut n = 0;
                        while n < 512 && *it.name.add(n) != 0 {
                            n += 1;
                        }
                        String::from_utf16_lossy(std::slice::from_raw_parts(it.name, n))
                    };
                    out.push((name, it.value));
                }
                return Some(out);
            }
            None
        }
    }
}

impl Drop for Query<'_> {
    fn drop(&mut self) {
        // SAFETY: our query; closing it also removes its counter.
        unsafe { (self.pdh.close)(self.q) };
    }
}

const GPU_PATH: &str = "\\GPU Engine(*)\\Utilization Percentage";
const TEMP_PATH: &str = "\\Thermal Zone Information(*)\\Temperature";

fn run(rx: Receiver<Want>, tx: Sender<(Sensor, Sensor)>, pulse: &Pulse) {
    let Ok(mut want) = rx.recv() else { return };
    pulse.begin();
    let Some(pdh) = Pdh::load() else {
        // No PDH at all: report both missing, then wait to be stopped.
        let _ = tx.send((Sensor::Missing, Sensor::Missing));
        pulse.rest();
        while rx.recv().is_ok() {
            let _ = tx.send((Sensor::Missing, Sensor::Missing));
        }
        return;
    };
    let mut gpu: Option<Option<Query>> = None;
    let mut temp: Option<Option<Query>> = None;
    let mut first = true;
    loop {
        // Open or close each query to match what is wanted. Some(None)
        // remembers that the counter isn't on this PC.
        if want.gpu && gpu.is_none() {
            gpu = Some(pdh.query(GPU_PATH));
            first = true;
        } else if !want.gpu {
            gpu = None;
        }
        if want.temp && temp.is_none() {
            temp = Some(pdh.query(TEMP_PATH));
        } else if !want.temp {
            temp = None;
        }
        // A GPU rate needs two readings: the first comes half a second
        // after the query opened, then one per refresh.
        let wait = if first { 500 } else { want.every_ms };
        first = false;
        pulse.rest();
        let asked = rx.recv_timeout(Duration::from_millis(wait));
        pulse.begin();
        match asked {
            Ok(w_) => {
                want = w_;
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let g = match &gpu {
            None => Sensor::Off,
            Some(None) => Sensor::Missing,
            Some(Some(q)) => match q.read() {
                Some(items) => sensors::gpu_busy(&items).map_or(Sensor::Missing, Sensor::Value),
                None => Sensor::Missing,
            },
        };
        pulse.beat();
        let t = match &temp {
            None => Sensor::Off,
            Some(None) => Sensor::Missing,
            Some(Some(q)) => match q.read() {
                Some(items) => {
                    let k: Vec<f64> = items.iter().map(|(_, v)| *v).collect();
                    sensors::hottest_celsius(&k).map_or(Sensor::Missing, Sensor::Value)
                }
                None => Sensor::Missing,
            },
        };
        if tx.send((g, t)).is_err() {
            break;
        }
    }
    // Queries close before the library is freed.
    drop(gpu);
    drop(temp);
    drop(pdh);
    super::util::freed_a_lot();
}
