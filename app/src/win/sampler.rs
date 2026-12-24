//! Reads CPU, memory, network and disk numbers from Windows.
//! Runs on the UI thread on each timer tick; every call here is cheap
//! (well under a millisecond on a normal machine) and none needs admin.

use std::time::Instant;

use monitor_core::net::{self, NetIf, NetMeter};
use monitor_core::{rates, Snapshot, Volume};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, QueryDosDeviceW,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Ioctl::VOLUME_DISK_EXTENTS;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Diagnostics::Debug::{
    SetThreadErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

use super::util::{from_wide, now_secs, w};

// Not in windows-sys.
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_OPER_STATUS_UP: i32 = 1;

pub struct Sampler {
    cpu_prev: Option<(u64, u64)>,
    /// Per-adapter counters, matched by the adapter's LUID (never by list
    /// position), so an adapter that appears, disappears or resets between
    /// ticks never shows as a spike. See monitor_core::net.
    net: NetMeter,
    started: Instant,
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

impl Sampler {
    pub fn new() -> Self {
        Sampler { cpu_prev: None, net: NetMeter::new(), started: Instant::now() }
    }

    /// After sleep: start network rates fresh, so counting done while the
    /// adapter was resuming can't show as one big spike.
    pub fn reset_network(&mut self) {
        self.net.reset();
    }

    pub fn sample(&mut self) -> Snapshot {
        let (mem_used, mem_total) = memory();
        let n = self.network();
        Snapshot {
            at: now_secs(),
            cpu_percent: self.cpu(),
            mem_used,
            mem_total,
            net_down_bps: n.down_bps,
            net_up_bps: n.up_bps,
            net_connected: n.connected,
            volumes: volumes(),
            gpu_percent: None,
            temp_c: None,
        }
    }

    fn cpu(&mut self) -> f64 {
        let mut idle = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let mut kernel = idle;
        let mut user = idle;
        // SAFETY: three valid out-pointers.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return 0.0;
        }
        // Kernel time already includes idle time.
        let now = (ft(idle), ft(kernel).wrapping_add(ft(user)));
        let pct = match self.cpu_prev {
            Some((ip, tp)) => rates::cpu_percent(ip, tp, now.0, now.1),
            None => 0.0, // First tick: no interval yet.
        };
        self.cpu_prev = Some(now);
        pct
    }

    fn network(&mut self) -> net::NetReading {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        // SAFETY: GetIfTable2 allocates the table; we free it with FreeMibTable.
        if unsafe { GetIfTable2(&mut table) } != 0 || table.is_null() {
            // Can't read adapters this tick: no number, baseline kept.
            return net::NetReading::default();
        }
        let mut all = Vec::new();
        // SAFETY: the table holds NumEntries rows laid out after the header.
        unsafe {
            let n = (*table).NumEntries as usize;
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
            for r in rows {
                // Bit 0 of the flags is HardwareInterface. Counting only
                // hardware adapters avoids double counting the same traffic
                // through filter and virtual layers.
                all.push(NetIf {
                    id: r.InterfaceLuid.Value,
                    hardware: r.InterfaceAndOperStatusFlags._bitfield & 1 == 1,
                    loopback: r.Type == IF_TYPE_SOFTWARE_LOOPBACK,
                    up: r.OperStatus == IF_OPER_STATUS_UP,
                    rx: r.InOctets,
                    tx: r.OutOctets,
                });
            }
            FreeMibTable(table as *const _);
        }
        let now = self.started.elapsed().as_secs_f64();
        self.net.update(&net::counted(&all), now)
    }
}

fn memory() -> (u64, u64) {
    // SAFETY: zeroed struct with dwLength set, as the API requires.
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) == 0 {
            return (0, 0);
        }
        (m.ullTotalPhys.saturating_sub(m.ullAvailPhys), m.ullTotalPhys)
    }
}

/// Fixed and removable drives with a disk in them. Network drives are left
/// out: they can hang for seconds when the server is away.
pub fn volumes() -> Vec<Volume> {
    let mut out = Vec::new();
    // Stop Windows from showing "There is no disk in the drive" for an empty
    // card reader. SAFETY: thread-local setting, restored below.
    let mut old = 0u32;
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, &mut old) };
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = w(&format!("{letter}:\\"));
        // SAFETY: root is a null-terminated wide string.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }
        if is_subst(letter) {
            continue; // A SUBST drive is a folder on another drive: counting it would double up.
        }
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: valid out-pointers; the third may be null.
        let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
        if ok == 0 || total == 0 {
            continue; // No media, locked by BitLocker, or unreadable.
        }
        let mut name = [0u16; 261];
        // SAFETY: buffer length passed matches the buffer.
        let named = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        } != 0;
        let label = if named { from_wide(&name) } else { String::new() };
        let label = if label.trim().is_empty() {
            if kind == DRIVE_FIXED { format!("Local Disk ({letter}:)") } else { format!("Removable ({letter}:)") }
        } else {
            format!("{} ({letter}:)", label.trim())
        };
        out.push(Volume { id: format!("{letter}:"), label, free, total });
    }
    // SAFETY: restore the previous mode.
    unsafe { SetThreadErrorMode(old, std::ptr::null_mut()) };
    out
}

/// A drive letter made with SUBST maps to a path like \??\C:\folder.
fn is_subst(letter: char) -> bool {
    let name = w(&format!("{letter}:"));
    let mut buf = [0u16; 512];
    // SAFETY: buffer length passed matches.
    let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    n > 0 && from_wide(&buf).starts_with("\\??\\")
}

/// True for drives the folder watcher should watch (fixed only: a watcher
/// on a USB stick would hold it open and block "Safely remove").
pub fn is_fixed(id: &str) -> bool {
    let root = w(&format!("{id}\\"));
    // SAFETY: null-terminated string.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
}

/// False for a drive letter with no disk behind it, such as Google Drive's:
/// it says it is a fixed drive, but its free space is that of C:, so every
/// spike on C: would be reported again for it. Needs no admin and doesn't
/// wake the disk.
///
/// A drive that doesn't answer counts as a real one: a repeated alert is
/// better than a missed one.
pub fn has_disk(id: &str) -> bool {
    if !is_fixed(id) {
        return true; // A USB stick; don't open it.
    }
    let path = w(&format!("\\\\.\\{id}"));
    // SAFETY: null-terminated path. Access 0 only asks the device questions.
    let h = unsafe {
        CreateFileW(path.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
    };
    if h == INVALID_HANDLE_VALUE {
        return true;
    }
    // SAFETY: plain data, for which zeros are valid.
    let mut found: VOLUME_DISK_EXTENTS = unsafe { std::mem::zeroed() };
    let mut len = 0u32;
    // SAFETY: the handle is open and the size passed is the buffer's.
    let ok = unsafe {
        DeviceIoControl(h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, std::ptr::null(), 0, (&raw mut found).cast(),
            std::mem::size_of::<VOLUME_DISK_EXTENTS>() as u32, &mut len, std::ptr::null_mut())
    } != 0;
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(h) };
    // A volume over several disks doesn't fit the buffer: not ok, so real.
    on_disk(ok.then_some((found.NumberOfDiskExtents, found.Extents[0].ExtentLength)))
}

/// What the answer means: how many pieces of disk the volume has and how long
/// the first is. Google Drive answers with none, or with an empty one.
fn on_disk(answer: Option<(u32, i64)>) -> bool {
    answer.is_none_or(|(pieces, length)| pieces > 0 && length > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_volume_with_no_piece_of_disk_is_not_a_disk() {
        assert!(!on_disk(Some((0, 0))));
        assert!(!on_disk(Some((1, 0)))); // Google Drive's answer.
        assert!(on_disk(Some((1, 512))));
        assert!(on_disk(None)); // No answer: keep alerting.
    }

    #[test]
    fn the_system_drive_has_a_disk() {
        let id = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        assert!(is_fixed(&id) && has_disk(&id));
        assert!(has_disk("1:")); // Not a drive: no answer.
    }

    #[test]
    fn asking_about_the_disk_is_cheap() {
        let id = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let t = Instant::now();
        for _ in 0..100 {
            has_disk(&id);
        }
        // It runs on the UI thread at each reading. Generous, for busy PCs.
        assert!(t.elapsed().as_millis() < 500, "{:?} for 100", t.elapsed());
    }
}
