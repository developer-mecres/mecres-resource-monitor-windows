//! Finds the app a program came from by the settings (environment variables)
//! it was started with, when its starter closed too fast to be seen. The
//! rules are in monitor_core::inherited.
//!
//! Windows lets a program read these of the same user's other programs, so
//! no administrator rights are needed. They can hold passwords: they are
//! turned into fingerprints right where they were read, wiped, and never
//! logged, shown, saved or sent. Only done while some program is lost, once
//! per program; Windows' own programs are never opened for it.
//!
//! UI thread only. Every call here answers at once; there is nothing to wait for.

use std::collections::{HashMap, HashSet};

use monitor_core::inherited::{source, Fingerprints, Settings, Tree};
use monitor_core::starters::{Id, Starters};
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

/// Where 64-bit Windows keeps them, unchanged since Windows Vista.
const PEB_PARAMETERS: usize = 0x20;
const PARAMETERS_ENVIRONMENT: usize = 0x80;
const PARAMETERS_ENVIRONMENT_SIZE: usize = 0x3F0;
/// More than any real program has.
const MAX_BYTES: usize = 1 << 20;
/// One that has only just started may not have them yet.
const TRIES: u8 = 3;
/// Programs opened in one reading: the first look at a whole PC is spread
/// over a few, so the window never waits for it.
const PER_READING: usize = 60;

#[derive(Default)]
pub struct SettingsOf {
    /// Made from Explorer's settings, the ones Windows gives everyone.
    prints: Option<Fingerprints>,
    known: HashMap<Id, Read>,
    /// Lost ones to look at again on the next reading.
    again: bool,
}

struct Read {
    tries: u8,
    settings: Option<Settings>,
}

impl SettingsOf {
    /// Joins what is lost to the app it came from. Call after a reading.
    pub fn find(&mut self, starters: &mut Starters) {
        if !starters.take_new() && !self.again {
            return;
        }
        self.again = false;
        let lost = starters.lost();
        if lost.is_empty() {
            self.known = HashMap::new();
            return;
        }
        let trees = starters.trees();
        if self.prints.is_none() {
            let explorer = starters.running("explorer.exe");
            self.prints = explorer.and_then(|e| with_settings(e, Fingerprints::new));
        }
        let Some(prints) = &self.prints else { return };
        // Only the lost ones first: most of them can't be read.
        for id in &lost {
            self.again |= read(&mut self.known, prints, *id);
        }
        if lost.iter().any(|id| self.known[id].settings.is_some()) {
            let mut opened = 0;
            for id in trees.iter().flat_map(|t| &t.1) {
                if self.known.get(id).is_some_and(|r| r.settings.is_some() || r.tries >= TRIES) {
                    continue;
                }
                if opened == PER_READING {
                    self.again = true;
                    break;
                }
                opened += 1;
                read(&mut self.known, prints, *id);
            }
            if self.again && opened == PER_READING {
                return; // Compare once all are known, or a better fit is missed.
            }
        }
        let running: HashSet<Id> = trees.iter().flat_map(|t| t.1.iter().copied()).collect();
        self.known.retain(|id, _| running.contains(id));

        let of = |id: &Id| self.known.get(id).and_then(|r| r.settings.as_ref());
        let mut found = Vec::new();
        for id in &lost {
            let Some(mine) = of(id) else { continue };
            // A root that can't be read could be one that is lost too.
            let (roots, apps): (Vec<Id>, Vec<Tree>) = trees
                .iter()
                .filter(|(root, all)| root.1 <= id.1 && !all.contains(id))
                .filter_map(|(root, all)| Some((*root, Tree { root: of(root)?, all: all.iter().filter_map(of).collect() })))
                .unzip();
            if let Some(i) = source(mine, &apps) {
                found.push((*id, roots[i]));
            }
        }
        for (id, app) in found {
            starters.join(id, app);
        }
    }
}

/// Reads a program's settings once. True: worth another try.
fn read(known: &mut HashMap<Id, Read>, prints: &Fingerprints, id: Id) -> bool {
    let r = known.entry(id).or_insert(Read { tries: 0, settings: None });
    if r.settings.is_some() || r.tries >= TRIES {
        return false;
    }
    r.tries += 1;
    r.settings = with_settings(id, |b| prints.of(b));
    r.settings.is_none() && r.tries < TRIES
}

/// Hands a program's settings to `use_them`, and wipes them after.
fn with_settings<R>(id: Id, use_them: impl FnOnce(&[u16]) -> R) -> Option<R> {
    // SAFETY: documented calls; the handle is closed. Reading another
    // program's memory can't change it, and a wrong address only fails.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, id.0);
        if h.is_null() {
            return None;
        }
        let block = is_it(h, id.1).then(|| block_of(h)).flatten();
        CloseHandle(h);
        let mut block = block?;
        let out = use_them(&block);
        for c in block.iter_mut() {
            std::ptr::write_volatile(c, 0); // Really done, unlike `fill`.
        }
        Some(out)
    }
}

/// Whether the pid still is that program's.
unsafe fn is_it(h: HANDLE, created: u64) -> bool {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut x, mut k, mut u) = (z, z, z, z);
    GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) != 0 && ((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) == created
}

unsafe fn block_of(h: HANDLE) -> Option<Vec<u16>> {
    let mut info: PROCESS_BASIC_INFORMATION = std::mem::zeroed();
    let size = std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32;
    if NtQueryInformationProcess(h, ProcessBasicInformation, &mut info as *mut _ as *mut _, size, std::ptr::null_mut()) < 0 {
        return None;
    }
    let parameters = word(h, (info.PebBaseAddress as usize).checked_add(PEB_PARAMETERS)?)?;
    let at = word(h, parameters.checked_add(PARAMETERS_ENVIRONMENT)?)?;
    let bytes = word(h, parameters.checked_add(PARAMETERS_ENVIRONMENT_SIZE)?)?;
    if at == 0 || !(2..=MAX_BYTES).contains(&bytes) {
        return None;
    }
    let mut block = vec![0u16; bytes / 2];
    copy(h, at, block.as_mut_ptr() as *mut u8, block.len() * 2).then_some(block)
}

unsafe fn word(h: HANDLE, at: usize) -> Option<usize> {
    let mut v = 0usize;
    copy(h, at, &mut v as *mut usize as *mut u8, std::mem::size_of::<usize>()).then_some(v)
}

unsafe fn copy(h: HANDLE, at: usize, to: *mut u8, bytes: usize) -> bool {
    let mut got = 0;
    ReadProcessMemory(h, at as *const _, to as *mut _, bytes, &mut got) != 0 && got == bytes
}

#[cfg(test)]
mod tests {
    use super::super::iowrites::IoReader;
    use super::*;
    use std::process::{Command, Stdio};

    fn ping(secs: &str, own: &[(&str, &str)]) -> std::process::Child {
        Command::new("ping").args(["-n", secs, "127.0.0.1"]).envs(own.iter().copied()).stdout(Stdio::null()).spawn().unwrap()
    }

    #[test]
    fn a_real_programs_settings_are_read() {
        let own = [("MRM_A", "one"), ("MRM_B", "two"), ("MRM_C", "three")];
        let (mut a, mut b) = (ping("20", &own), ping("20", &own));
        let seen = IoReader::new().seen_now();
        let id = |pid: u32| seen.iter().find(|s| s.pid == pid).map(|s| (s.pid, s.created)).unwrap();
        let (a_id, b_id, me) = (id(a.id()), id(b.id()), id(std::process::id()));
        // What this test itself has is what everyone has here.
        let p = with_settings(me, Fingerprints::new).unwrap();
        let (x, y, z) = (with_settings(a_id, |b| p.of(b)), with_settings(b_id, |b| p.of(b)), with_settings(me, |b| p.of(b)));
        a.kill().unwrap();
        b.kill().unwrap();
        a.wait().unwrap();
        b.wait().unwrap();
        assert!(x.is_some() && x == y && x != z);
        assert!(z == Some(Settings::default()));
        // Another program's pid, one that isn't there, and one we may not read.
        assert!(with_settings((me.0, me.1 + 1), |_| ()).is_none());
        assert!(with_settings((a_id.0, a_id.1), |_| ()).is_none() && with_settings((4, 0), |_| ()).is_none());
    }

    /// A command that was never seen started ping: ping joins the app whose
    /// other program has the same settings.
    #[test]
    fn a_program_whose_starter_was_never_seen_is_found() {
        let own = [("MRM_A", "one"), ("MRM_B", "two"), ("MRM_C", "three"), ("MRM_D", "four")];
        let mut io = IoReader::new();
        let me = io.seen_now().iter().find(|s| s.pid == std::process::id()).map(|s| (s.pid, s.created)).unwrap();
        let mut beside = ping("20", &own);
        let mut cmd = Command::new("cmd").args(["/c", "start /b ping -n 20 127.0.0.3 >nul"]).envs(own).stdout(Stdio::null()).spawn().unwrap();
        cmd.wait().unwrap();
        let seen = io.seen_now();
        let lost = seen.iter().find(|s| s.ppid == cmd.id() && s.name.eq_ignore_ascii_case("ping.exe")).map(|s| (s.pid, s.created)).unwrap();
        let mut st = Starters::default();
        st.note(super::super::signing::filetime(std::time::SystemTime::now()), &seen);
        let was_lost = st.lost().contains(&lost);
        let mut s = SettingsOf { prints: with_settings(me, Fingerprints::new), ..Default::default() };
        for _ in 0..50 {
            s.find(&mut st);
        }
        let together = st.trees().iter().any(|t| t.1.contains(&lost) && t.1.contains(&me));
        beside.kill().unwrap();
        beside.wait().unwrap();
        // SAFETY: the ping started above, by its pid and start time.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | windows_sys::Win32::System::Threading::PROCESS_TERMINATE, 0, lost.0);
            if is_it(h, lost.1) {
                windows_sys::Win32::System::Threading::TerminateProcess(h, 0);
            }
            CloseHandle(h);
        }
        assert!(was_lost && together, "{was_lost} {together}");
    }

    /// Prints what is lost on this PC and where it belongs: names only.
    /// cargo test lost_here -- --ignored --nocapture
    #[test]
    #[ignore = "prints this PC's programs, for checking by eye"]
    fn lost_here() {
        let mut io = IoReader::new();
        let (mut st, mut s) = (Starters::default(), SettingsOf::default());
        let now = super::super::signing::filetime(std::time::SystemTime::now());
        st.note(now, &io.seen_now());
        let before = st.lost();
        let t = std::time::Instant::now();
        s.find(&mut st);
        println!("first look {:?}, {} programs", t.elapsed(), s.known.len());
        while s.again {
            let t = std::time::Instant::now();
            s.find(&mut st);
            println!("next look {:?}, {} programs", t.elapsed(), s.known.len());
        }
        let t = std::time::Instant::now();
        s.find(&mut st);
        println!("again {:?}", t.elapsed());
        let after: HashSet<Id> = st.lost().into_iter().collect();
        let trees = st.trees();
        for id in before {
            let root = trees.iter().find(|t| t.1.contains(&id)).map(|t| t.0);
            let to = root.filter(|_| !after.contains(&id)).and_then(|r| st.name(r)).unwrap_or("?");
            let read = s.known.get(&id).is_some_and(|r| r.settings.is_some());
            println!("{} {} -> {to} (read: {read})", id.0, st.name(id).unwrap_or(""));
        }
    }
}
