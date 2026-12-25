//! Each process's running write total, for naming the app that most likely
//! caused a storage spike.
//!
//! One NtQuerySystemInformation(SystemProcessInformation) call returns every
//! process with its I/O totals, the same call Task Manager uses. It needs no
//! admin rights and opens no process, so it also sees system processes. The
//! buffer is kept between calls, so a tick costs one system call and a walk
//! over a few hundred records (well under a millisecond).
//!
//! The write total is the fifth of the six I/O counters that end each record
//! (WriteTransferCount), which Windows has kept in the same place since
//! Windows XP. It counts all writes the process made, so the result is shown
//! as "likely", never as certain.
//!
//! Each record also has the memory the process has asked for (its private
//! bytes), which tells who made the page file grow; and `page_files` reads
//! how big that file is now. The process that started each one is in its
//! record too (see `starters` in monitor-core).

use std::collections::HashMap;

use monitor_core::starters::Seen;
use monitor_core::usage::Reading;
use monitor_core::writers::IoSample;
use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows_sys::Win32::System::ProcessStatus::{K32EnumPageFilesW, ENUM_PAGE_FILE_INFORMATION};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;

/// STATUS_INFO_LENGTH_MISMATCH: the buffer was too small.
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
/// Never grow past this (a machine with tens of thousands of processes).
const MAX_BUF: usize = 16 * 1024 * 1024;
/// Index of WriteTransferCount in Reserved7 (ReadOperationCount,
/// WriteOperationCount, OtherOperationCount, ReadTransferCount,
/// WriteTransferCount, OtherTransferCount).
const WRITE_TRANSFER: usize = 4;
/// WorkingSetPrivateSize, the first: the memory Task Manager shows.
const PRIVATE_SET: std::ops::Range<usize> = 0..8;
/// CreateTime sits at bytes 24..32 of Reserved1 (after
/// WorkingSetPrivateSize, HardFaultCount, NumberOfThreadsHighWatermark and
/// CycleTime).
const CREATE_TIME: std::ops::Range<usize> = 24..32;
/// UserTime and KernelTime follow it.
const USER_TIME: std::ops::Range<usize> = 32..40;
const KERNEL_TIME: std::ops::Range<usize> = 40..48;

/// A process's numbers, as Windows keeps them.
#[derive(Debug, Clone, Copy)]
pub struct Numbers {
    /// FILETIME; 0 for the idle process.
    pub created: u64,
    pub cpu_secs: f64,
    /// Working set, in bytes.
    pub mem: u64,
}

/// Each drive's page file size now, as ("C:", bytes). The file itself can't
/// be opened, and the size its folder lists can be old; Windows' own figure
/// is current and needs no admin rights.
pub fn page_files() -> Vec<(String, u64)> {
    let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    let mut out: (u64, Vec<(String, u64)>) = (0, Vec::new());
    // SAFETY: valid out-pointers; the callback runs only during the call.
    unsafe {
        GetSystemInfo(&mut info);
        out.0 = info.dwPageSize as u64;
        K32EnumPageFilesW(Some(page_file), &mut out as *mut _ as *mut _);
    }
    out.1
}

unsafe extern "system" fn page_file(ctx: *mut core::ffi::c_void, info: *mut ENUM_PAGE_FILE_INFORMATION, name: *const u16) -> i32 {
    // SAFETY: Windows passes our own context, a filled record and the file's
    // name, ending in a zero.
    let (out, info, name) = unsafe {
        let n = (0..1024).take_while(|i| *name.add(*i) != 0).count();
        (&mut *(ctx as *mut (u64, Vec<(String, u64)>)), &*info, String::from_utf16_lossy(std::slice::from_raw_parts(name, n)))
    };
    if let Some(drive) = drive_in(&name) {
        out.1.push((drive, info.TotalSize as u64 * out.0));
    }
    1 // Go on to the next one.
}

/// "C:\pagefile.sys" or "\??\C:\pagefile.sys" -> "C:"
fn drive_in(name: &str) -> Option<String> {
    let at = name.find(":\\")?;
    let letter = name[..at].chars().next_back().filter(char::is_ascii_alphabetic)?;
    Some(format!("{}:", letter.to_ascii_uppercase()))
}

pub struct IoReader {
    // u64 words keep the buffer 8-byte aligned, as the records need.
    buf: Vec<u64>,
    /// Bytes of it the last reading filled.
    used: usize,
}

impl IoReader {
    pub fn new() -> Self {
        IoReader { buf: Vec::new(), used: 0 }
    }

    /// Every process's write total now. Empty if Windows refuses.
    pub fn read(&mut self) -> Vec<IoSample> {
        parse(self.records())
    }

    /// Every process's start time, CPU time and memory now, by pid. Unlike
    /// opening each process, this also covers services and other users'
    /// processes without admin rights.
    pub fn numbers(&mut self) -> HashMap<u32, Numbers> {
        let mut out = HashMap::new();
        walk(self.records(), |p| {
            let at = |r: std::ops::Range<usize>| u64::from_le_bytes(p.Reserved1[r].try_into().unwrap_or([0; 8]));
            let cpu_secs = (at(USER_TIME) + at(KERNEL_TIME)) as f64 / 1e7;
            out.insert(p.UniqueProcessId as usize as u32, Numbers { created: at(CREATE_TIME), cpu_secs, mem: p.WorkingSetSize as u64 });
        });
        out
    }

    /// Every process's CPU time, own memory and write total, for the
    /// Activity screen's graphs. The idle process isn't one of them.
    pub fn usage(&mut self) -> Vec<Reading> {
        let bytes = self.records();
        let mut out = Vec::with_capacity(400);
        walk(bytes, |p| {
            let pid = p.UniqueProcessId as usize as u32;
            let name = if pid != 0 { image_name(p, bytes) } else { String::new() };
            if name.is_empty() {
                return;
            }
            let at = |r: std::ops::Range<usize>| u64::from_le_bytes(p.Reserved1[r].try_into().unwrap_or([0; 8]));
            out.push(Reading {
                pid,
                start: at(CREATE_TIME),
                name,
                cpu_secs: (at(USER_TIME) + at(KERNEL_TIME)) as f64 / 1e7,
                mem: at(PRIVATE_SET),
                written: p.Reserved7[WRITE_TRANSFER].max(0) as u64,
                net: 0,
            });
        });
        out
    }

    /// Every process and what started it, from a fresh reading.
    pub fn seen_now(&mut self) -> Vec<Seen> {
        self.records();
        self.seen()
    }

    /// The same from the last reading, so it costs no call to Windows.
    pub fn seen(&self) -> Vec<Seen> {
        let bytes = self.filled();
        let mut out = Vec::with_capacity(400);
        walk(bytes, |p| {
            let pid = p.UniqueProcessId as usize as u32;
            if pid != 0 {
                // Reserved2 is InheritedFromUniqueProcessId.
                let created = u64::from_le_bytes(p.Reserved1[CREATE_TIME].try_into().unwrap_or([0; 8]));
                out.push(Seen { pid, ppid: p.Reserved2 as usize as u32, created, name: image_name(p, bytes) });
            }
        });
        out
    }

    /// One fresh reading of Windows' process records.
    fn records(&mut self) -> &[u8] {
        self.used = 0;
        if self.buf.is_empty() {
            self.buf = vec![0u64; 256 * 1024 / 8];
        }
        let mut len = 0u32;
        loop {
            let bytes = (self.buf.len() * 8) as u32;
            // SAFETY: buffer pointer and its byte length match.
            let status = unsafe {
                NtQuerySystemInformation(SystemProcessInformation, self.buf.as_mut_ptr() as *mut _, bytes, &mut len)
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                // Room for the size Windows asked for plus new processes.
                let want = (len as usize + 64 * 1024).max(self.buf.len() * 16).div_ceil(8);
                if want * 8 > MAX_BUF {
                    return &[];
                }
                self.buf = vec![0u64; want];
                continue;
            }
            if status < 0 {
                return &[];
            }
            break;
        }
        self.used = (len as usize).min(self.buf.len() * 8);
        self.filled()
    }

    fn filled(&self) -> &[u8] {
        // SAFETY: Windows wrote `used` bytes of records into our buffer,
        // which is never shorter.
        unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const u8, self.used) }
    }
}

/// Calls `f` with each record in the buffer.
fn walk(bytes: &[u8], mut f: impl FnMut(&SYSTEM_PROCESS_INFORMATION)) {
    let size = std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>();
    let mut off = 0usize;
    while off + size <= bytes.len() && off.is_multiple_of(8) {
        // SAFETY: the record lies inside the buffer and is 8-byte aligned.
        let p = unsafe { &*(bytes.as_ptr().add(off) as *const SYSTEM_PROCESS_INFORMATION) };
        f(p);
        if p.NextEntryOffset == 0 {
            break;
        }
        off += p.NextEntryOffset as usize;
    }
}

fn parse(bytes: &[u8]) -> Vec<IoSample> {
    let mut out = Vec::with_capacity(400);
    walk(bytes, |p| {
        let pid = p.UniqueProcessId as usize as u32;
        let name = if pid != 0 { image_name(p, bytes) } else { String::new() };
        if !name.is_empty() {
            let start = u64::from_le_bytes(p.Reserved1[CREATE_TIME].try_into().unwrap_or([0; 8]));
            let written = p.Reserved7[WRITE_TRANSFER].max(0) as u64;
            out.push(IoSample { pid, start, name, written, memory: p.PrivatePageCount as u64 });
        }
    });
    out
}

/// The process's file name. The name's text sits inside the same buffer;
/// we only read it when it does.
fn image_name(p: &SYSTEM_PROCESS_INFORMATION, bytes: &[u8]) -> String {
    let n = p.ImageName.Length as usize / 2;
    let ptr = p.ImageName.Buffer as usize;
    let lo = bytes.as_ptr() as usize;
    let hi = lo + bytes.len();
    if n == 0 || ptr < lo || !ptr.is_multiple_of(2) || ptr + n * 2 > hi {
        return if p.UniqueProcessId as usize == 4 { "System".into() } else { String::new() };
    }
    // SAFETY: checked above that the text lies inside our buffer.
    let s = unsafe { std::slice::from_raw_parts(ptr as *const u16, n) };
    String::from_utf16_lossy(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn me(r: &mut IoReader) -> IoSample {
        let pid = std::process::id();
        r.read().into_iter().find(|s| s.pid == pid).expect("own process listed")
    }

    /// Checks the record layout on a real Windows: our own process is found
    /// by pid with its exe name, and writing a file moves its write total.
    #[test]
    fn own_writes_show_up() {
        let mut r = IoReader::new();
        let before = me(&mut r);
        let exe = std::env::current_exe().unwrap();
        let exe_name = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        assert_eq!(before.name.to_lowercase(), exe_name);
        assert_ne!(before.start, 0);

        let path = std::env::temp_dir().join(format!("mecres-io-test-{}.bin", std::process::id()));
        {
            let mut f = std::fs::File::create(&path).unwrap();
            let chunk = vec![7u8; 1024 * 1024];
            for _ in 0..8 {
                f.write_all(&chunk).unwrap();
            }
            f.sync_all().unwrap();
        }
        let after = me(&mut r);
        let _ = std::fs::remove_file(&path);
        assert_eq!(after.start, before.start);
        assert!(after.written >= before.written + 8 * 1024 * 1024, "{} -> {}", before.written, after.written);
    }

    #[test]
    fn lists_many_processes_with_names() {
        let list = IoReader::new().read();
        assert!(list.len() > 10, "{}", list.len());
        assert!(list.iter().all(|s| !s.name.is_empty() && s.pid != 0));
    }

    /// A program we start is listed with us as its starter.
    #[test]
    fn a_child_names_its_starter() {
        let mut r = IoReader::new();
        assert!(r.seen().is_empty(), "nothing read yet");
        let mut child = std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let list = r.seen_now();
        let _ = child.kill();
        let _ = child.wait();
        let c = list.iter().find(|s| s.pid == child.id()).expect("the child");
        assert_eq!((c.ppid, c.name.to_lowercase().as_str()), (std::process::id(), "ping.exe"));
        let us = list.iter().find(|s| s.pid == std::process::id()).expect("this program");
        assert!(us.created > 0 && us.created <= c.created);
        assert_eq!(r.seen(), list);
    }

    #[test]
    fn numbers_match_our_own_process() {
        let pid = std::process::id();
        let mut r = IoReader::new();
        let t = std::time::Instant::now();
        while t.elapsed().as_millis() < 60 {
            std::hint::black_box(0);
        }
        let start = me(&mut r).start;
        let all = r.numbers();
        let n = all[&pid];
        assert_eq!(n.created, start);
        assert!(n.cpu_secs > 0.0 && n.cpu_secs < 3600.0, "{}", n.cpu_secs);
        assert!(n.mem > 500_000 && n.mem < 8 << 30, "{}", n.mem);
        // System's too, which can't be opened without admin rights.
        assert!(all[&4].cpu_secs > 0.0);
    }

    /// Memory a process asks for shows up in its record, touched or not.
    #[test]
    fn own_memory_shows_up() {
        let mut r = IoReader::new();
        // Tests beside this one give memory back in the meantime, so one good
        // try is enough.
        let grew = (0..10).any(|_| {
            let before = me(&mut r).memory;
            let held = std::hint::black_box(vec![1u8; 200 << 20]);
            let after = me(&mut r).memory;
            drop(held);
            after >= before + (150 << 20)
        });
        assert!(grew);
    }

    #[test]
    fn usage_has_our_own_memory_and_cpu() {
        let pid = std::process::id();
        let mut r = IoReader::new();
        let mut me = || r.usage().into_iter().find(|p| p.pid == pid).unwrap();
        let before = me();
        let held = std::hint::black_box(vec![1u8; 100 << 20]);
        let after = me();
        assert_eq!((after.start, &after.name), (before.start, &before.name));
        assert!(after.mem >= before.mem + (90 << 20), "{} -> {}", before.mem, after.mem);
        assert!(after.cpu_secs >= before.cpu_secs && after.cpu_secs < 3600.0);
        drop(held);
    }

    #[test]
    fn page_files_have_a_drive_and_a_size() {
        // A PC can be set up without one.
        for (drive, bytes) in page_files() {
            assert!(drive.len() == 2 && drive.ends_with(':'), "{drive}");
            assert!(bytes >= 1 << 20, "{bytes}");
        }
        assert_eq!(drive_in("\\??\\c:\\pagefile.sys").as_deref(), Some("C:"));
        assert_eq!(drive_in("D:\\pagefile.sys").as_deref(), Some("D:"));
        assert_eq!(drive_in("\\Device\\HarddiskVolume3\\pagefile.sys"), None);
    }

    #[test]
    fn garbage_is_safe() {
        assert!(parse(&[]).is_empty());
        assert!(parse(&[0u8; 7]).is_empty());
    }

    /// What one refresh costs, part by part. Prints, so it only runs when
    /// asked for: `cargo test --release tick_costs -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn tick_costs() {
        fn time<T>(what: &str, mut f: impl FnMut() -> T) {
            f(); // The first one loads things.
            let t = std::time::Instant::now();
            for _ in 0..20 {
                f();
            }
            println!("{what}: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
        }
        use super::super::sampler;
        let (mut io, mut s, mut st) = (IoReader::new(), sampler::Sampler::new(), monitor_core::starters::Starters::default());
        time("sample", || s.sample(|_| true));
        time("processes", || io.read());
        time("starters", || st.note(1, &io.seen()));
        time("usage", || io.usage());
        time("page files", page_files);
    }
}
