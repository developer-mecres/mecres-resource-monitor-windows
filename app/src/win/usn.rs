//! The drive's change journal: Windows' own list of what changed on an NTFS
//! drive, which it keeps whether or not this app is running. Read with
//! FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, which needs no administrator rights
//! and leaves file names out. Only the folder each change happened in is
//! used. See docs/FOLDER-CACHE.md.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BusType1394, BusTypeMmc, BusTypeSd, BusTypeUsb, CreateFileW, FileIdType, GetFileInformationByHandle, GetFinalPathNameByHandleW, GetVolumeInformationW, OpenFileById,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TRAVERSE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, IOCTL_STORAGE_QUERY_PROPERTY,
    READ_USN_JOURNAL_DATA_V0, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, USN_JOURNAL_DATA_V0, USN_REASON_BASIC_INFO_CHANGE,
    USN_REASON_CLOSE, USN_REASON_DATA_EXTEND, USN_REASON_DATA_TRUNCATION, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
    USN_REASON_HARD_LINK_CHANGE, USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME, USN_REASON_REPARSE_POINT_CHANGE, USN_RECORD_V2,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::util::{from_wide, w};

/// Changes that can alter a folder's size.
const SIZES: u32 = USN_REASON_DATA_EXTEND
    | USN_REASON_DATA_TRUNCATION
    | USN_REASON_FILE_CREATE
    | USN_REASON_FILE_DELETE
    | USN_REASON_RENAME_NEW_NAME
    | USN_REASON_RENAME_OLD_NAME
    | USN_REASON_HARD_LINK_CHANGE
    | USN_REASON_REPARSE_POINT_CHANGE;
/// A cloud file coming to this PC or leaving it only changes its attributes.
const CLOUD: u32 = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN;

pub struct Change {
    pub file: u64,
    /// The folder it is in, as the drive's own number for it.
    pub folder: u64,
    /// Seconds since 1970.
    pub at: u64,
    pub grew: bool,
    pub made: bool,
    pub deleted: bool,
    /// The program that made the change is done with the file.
    pub closed: bool,
}

pub struct Journal {
    h: HANDLE,
    pub id: u64,
    pub first: i64,
    pub next: i64,
}

impl Drop for Journal {
    fn drop(&mut self) {
        // SAFETY: our own open handle.
        unsafe { CloseHandle(self.h) };
    }
}

fn open_volume(root: &str, access: u32) -> Option<HANDLE> {
    let name = w(&format!("\\\\.\\{}", root.trim_end_matches('\\')));
    // SAFETY: valid string; the handle is closed by the caller.
    let h = unsafe {
        CreateFileW(name.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut())
    };
    (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(h)
}

impl Journal {
    /// None when the drive has no journal, or not one this app can read.
    pub fn open(root: &str) -> Option<Journal> {
        let h = open_volume(root, FILE_TRAVERSE)?;
        let mut j = Journal { h, id: 0, first: 0, next: 0 };
        // SAFETY: plain out-struct, its size passed.
        unsafe {
            let mut d: USN_JOURNAL_DATA_V0 = std::mem::zeroed();
            let mut got = 0u32;
            let size = std::mem::size_of::<USN_JOURNAL_DATA_V0>() as u32;
            if DeviceIoControl(h, FSCTL_QUERY_USN_JOURNAL, std::ptr::null(), 0, &mut d as *mut _ as *mut _, size, &mut got, std::ptr::null_mut()) == 0 || d.UsnJournalID == 0 {
                return None;
            }
            j.id = d.UsnJournalID;
            j.first = d.FirstUsn.max(d.LowestValidUsn);
            j.next = d.NextUsn;
        }
        Some(j)
    }

    /// Reads the changes from `from` on. Returns where to go on next time,
    /// or None when the journal can't be read.
    pub fn read(&self, from: i64, f: &mut dyn FnMut(Change)) -> Option<i64> {
        const WORDS: usize = 8 * 1024; // 64 KB, aligned for the records.
        let mut buf = vec![0u64; WORDS];
        let mut at = from;
        while at < self.next {
            let ask = READ_USN_JOURNAL_DATA_V0 {
                StartUsn: at,
                ReasonMask: SIZES | USN_REASON_BASIC_INFO_CHANGE,
                ReturnOnlyOnClose: 0,
                Timeout: 0,
                BytesToWaitFor: 0,
                UsnJournalID: self.id,
            };
            let mut got = 0u32;
            // SAFETY: both buffers are ours and their sizes are passed.
            let ok = unsafe {
                DeviceIoControl(
                    self.h,
                    FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                    &ask as *const _ as *const _,
                    std::mem::size_of_val(&ask) as u32,
                    buf.as_mut_ptr() as *mut _,
                    (WORDS * 8) as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            let got = (got as usize).min(WORDS * 8);
            if ok == 0 || got < 8 {
                return None;
            }
            let next = buf[0] as i64;
            let mut off = 8usize;
            while off + std::mem::size_of::<USN_RECORD_V2>() <= got {
                // SAFETY: the whole record header lies inside what Windows wrote;
                // read_unaligned needs no alignment.
                let r = unsafe { std::ptr::read_unaligned((buf.as_ptr() as *const u8).add(off) as *const USN_RECORD_V2) };
                if r.RecordLength == 0 {
                    break;
                }
                if r.MajorVersion == 2 && (r.Reason & SIZES != 0 || r.FileAttributes & CLOUD != 0) {
                    f(Change {
                        file: r.FileReferenceNumber,
                        folder: r.ParentFileReferenceNumber,
                        at: (r.TimeStamp / 10_000_000 - 11_644_473_600).max(0) as u64,
                        grew: r.Reason & USN_REASON_DATA_EXTEND != 0,
                        made: r.Reason & USN_REASON_FILE_CREATE != 0,
                        deleted: r.Reason & USN_REASON_FILE_DELETE != 0,
                        closed: r.Reason & (USN_REASON_CLOSE | USN_REASON_FILE_DELETE) != 0,
                    });
                }
                off += r.RecordLength as usize;
            }
            if next <= at {
                break;
            }
            at = next;
        }
        Some(at.max(from))
    }

    fn open_id(&self, id: u64) -> Option<HANDLE> {
        let id = FILE_ID_DESCRIPTOR {
            dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: FileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id as i64 },
        };
        // SAFETY: valid descriptor; the caller closes the handle. Only the
        // attributes are asked for, so nothing is opened for reading.
        let h = unsafe {
            OpenFileById(self.h, &id, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        };
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(h)
    }

    /// The exact size of a file now, also while it is being written. None
    /// when it is gone, a folder, or only in the cloud.
    pub fn size(&self, file: u64) -> Option<u64> {
        let h = self.open_id(file)?;
        // SAFETY: our own handle and out-struct.
        unsafe {
            let mut d: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            let ok = GetFileInformationByHandle(h, &mut d);
            CloseHandle(h);
            (ok != 0 && d.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | CLOUD) == 0).then_some(((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64)
        }
    }

    /// The folder's path. None when it is gone or can't be opened; its
    /// parent then has a change of its own.
    pub fn path(&self, folder: u64) -> Option<String> {
        let h = self.open_id(folder)?;
        // SAFETY: our own handle, closed below; buffer lengths are passed.
        unsafe {
            let mut buf = [0u16; 1024];
            let mut n = GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0) as usize;
            let mut text = None;
            if n > 0 && n < buf.len() {
                text = Some(from_wide(&buf[..n]));
            } else if n >= buf.len() {
                let mut long = vec![0u16; n + 1];
                n = GetFinalPathNameByHandleW(h, long.as_mut_ptr(), long.len() as u32, 0) as usize;
                if n > 0 && n < long.len() {
                    text = Some(from_wide(&long[..n]));
                }
            }
            CloseHandle(h);
            text.map(|t| t.strip_prefix("\\\\?\\").map(str::to_string).unwrap_or(t))
        }
    }
}

/// The drive's serial number, to notice another drive under the same letter.
pub fn serial(root: &str) -> Option<u32> {
    let r = w(root);
    let mut serial = 0u32;
    // SAFETY: valid string and out-pointer; the rest may be null.
    let ok = unsafe {
        GetVolumeInformationW(r.as_ptr(), std::ptr::null_mut(), 0, &mut serial, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0)
    };
    (ok != 0).then_some(serial)
}

/// A USB disk or memory card. Windows calls many of them "fixed", but
/// reading one in the background would keep it from being unplugged safely.
pub fn is_external(root: &str) -> bool {
    let Some(h) = open_volume(root, 0) else { return false };
    let ask = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
    let mut buf = [0u64; 128];
    let mut got = 0u32;
    // SAFETY: both buffers are ours, their sizes are passed; the descriptor
    // is read only when Windows filled at least its fixed part.
    unsafe {
        let ok = DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY, &ask as *const _ as *const _, std::mem::size_of_val(&ask) as u32, buf.as_mut_ptr() as *mut _, 1024, &mut got, std::ptr::null_mut());
        CloseHandle(h);
        if ok == 0 || (got as usize) < std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
            return false;
        }
        let d = std::ptr::read(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR);
        [BusTypeUsb, BusType1394, BusTypeSd, BusTypeMmc].contains(&d.BusType)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Skipped where the drive has no journal this account can read.
    #[test]
    fn a_new_file_shows_up_with_its_folder() {
        let dir = std::env::temp_dir().join(format!("mrm-usn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = format!("{}\\", &dir.to_str().unwrap()[..2]);
        let Some(j) = Journal::open(&root) else { return println!("no journal") };
        std::fs::write(dir.join("a.bin"), [0u8; 5000]).unwrap();
        let j2 = Journal::open(&root).unwrap();
        let mut found = Vec::new();
        let end = j2.read(j.next, &mut |c| found.push((c.file, c.folder, c.grew && c.made && c.closed)));
        let want = std::fs::canonicalize(&dir).unwrap();
        let want = want.to_str().unwrap().trim_start_matches("\\\\?\\").to_lowercase();
        assert!(end.is_some_and(|e| e >= j2.next));
        assert!(found.iter().any(|(file, f, all)| *all && j2.size(*file) == Some(5000) && j2.path(*f).is_some_and(|p| p.to_lowercase() == want)));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
