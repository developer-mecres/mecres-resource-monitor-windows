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

use std::collections::HashMap;

use monitor_core::writers::IoSample;
use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;

/// STATUS_INFO_LENGTH_MISMATCH: the buffer was too small.
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
/// Never grow past this (a machine with tens of thousands of processes).
const MAX_BUF: usize = 16 * 1024 * 1024;
/// Index of WriteTransferCount in Reserved7 (ReadOperationCount,
/// WriteOperationCount, OtherOperationCount, ReadTransferCount,
/// WriteTransferCount, OtherTransferCount).
const WRITE_TRANSFER: usize = 4;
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

pub struct IoReader {
    // u64 words keep the buffer 8-byte aligned, as the records need.
    buf: Vec<u64>,
}

impl IoReader {
    pub fn new() -> Self {
        IoReader { buf: Vec::new() }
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

    /// One fresh reading of Windows' process records.
    fn records(&mut self) -> &[u8] {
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
        let used = (len as usize).min(self.buf.len() * 8);
        // SAFETY: Windows wrote `used` bytes of records into our buffer.
        unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const u8, used) }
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
            out.push(IoSample { pid, start, name, written });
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

    #[test]
    fn garbage_is_safe() {
        assert!(parse(&[]).is_empty());
        assert!(parse(&[0u8; 7]).is_empty());
    }
}
