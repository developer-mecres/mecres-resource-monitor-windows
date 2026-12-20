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
                    return Vec::new();
                }
                self.buf = vec![0u64; want];
                continue;
            }
            if status < 0 {
                return Vec::new();
            }
            break;
        }
        let used = (len as usize).min(self.buf.len() * 8);
        // SAFETY: Windows wrote `used` bytes of records into our buffer.
        let bytes = unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const u8, used) };
        parse(bytes)
    }
}

fn parse(bytes: &[u8]) -> Vec<IoSample> {
    let mut out = Vec::with_capacity(400);
    let size = std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>();
    let mut off = 0usize;
    while off + size <= bytes.len() && off.is_multiple_of(8) {
        // SAFETY: the record lies inside the buffer and is 8-byte aligned.
        let p = unsafe { &*(bytes.as_ptr().add(off) as *const SYSTEM_PROCESS_INFORMATION) };
        let pid = p.UniqueProcessId as usize as u32;
        let name = if pid != 0 { image_name(p, bytes) } else { String::new() };
        if !name.is_empty() {
            let start = u64::from_le_bytes(p.Reserved1[CREATE_TIME].try_into().unwrap_or([0; 8]));
            let written = p.Reserved7[WRITE_TRANSFER].max(0) as u64;
            out.push(IoSample { pid, start, name, written });
        }
        if p.NextEntryOffset == 0 {
            break;
        }
        off += p.NextEntryOffset as usize;
    }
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
    fn garbage_is_safe() {
        assert!(parse(&[]).is_empty());
        assert!(parse(&[0u8; 7]).is_empty());
    }
}
