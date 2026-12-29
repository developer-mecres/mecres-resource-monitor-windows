//! Whose each process is. Works without administrator rights.

use monitor_core::tasks::Proc;
use std::collections::HashMap;
use windows_sys::Win32::Security::{GetLengthSid, LookupAccountSidW, SID_NAME_USE};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSEnumerateProcessesW, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName, WTS_CURRENT_SERVER_HANDLE,
    WTS_PROCESS_INFOW,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

/// Every account that is Windows itself is shown as this one.
/// Shown with `tr`.
const SYSTEM: &str = monitor_core::i18n::n_("user account\u{4}System");

/// Account and session names, each looked up once.
#[derive(Default)]
pub struct Users {
    sids: HashMap<Vec<u8>, String>,
    sessions: HashMap<u32, String>,
}

unsafe fn wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let len = (0..).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

fn tidy(name: String) -> String {
    let windows = matches!(name.to_ascii_uppercase().as_str(), "" | "SYSTEM" | "LOCAL SERVICE" | "NETWORK SERVICE")
        || name.starts_with("DWM-")
        || name.starts_with("UMFD-");
    if windows {
        monitor_core::i18n::tr(SYSTEM).to_string()
    } else {
        name
    }
}

impl Users {
    pub fn fill(&mut self, procs: &mut [Proc]) {
        // SAFETY: the list is Windows' own buffer, read within its count and
        // freed once; every string and SID in it lives until then.
        unsafe {
            let mut list: *mut WTS_PROCESS_INFOW = std::ptr::null_mut();
            let mut n = 0u32;
            if WTSEnumerateProcessesW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut list, &mut n) == 0 {
                return;
            }
            let mut mine = 0u32;
            ProcessIdToSessionId(GetCurrentProcessId(), &mut mine);
            let all = std::slice::from_raw_parts(list, n as usize);
            let by_pid: HashMap<u32, &WTS_PROCESS_INFOW> = all.iter().map(|i| (i.ProcessId, i)).collect();
            for p in procs.iter_mut() {
                let Some(i) = by_pid.get(&p.pid) else { continue };
                p.user = Some(if !i.pUserSid.is_null() {
                    self.account(i.pUserSid)
                } else if i.SessionId == 0 || i.SessionId == mine {
                    // In our own session, what we may not see is Windows'.
                    monitor_core::i18n::tr(SYSTEM).to_string()
                } else {
                    self.session(i.SessionId)
                });
            }
            WTSFreeMemory(list as *mut _);
        }
    }

    unsafe fn account(&mut self, sid: *mut core::ffi::c_void) -> String {
        let key = std::slice::from_raw_parts(sid as *const u8, GetLengthSid(sid) as usize).to_vec();
        self.sids
            .entry(key)
            .or_insert_with(|| {
                let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
                let (mut nl, mut dl) = (256u32, 256u32);
                let mut kind: SID_NAME_USE = 0;
                if LookupAccountSidW(std::ptr::null(), sid, name.as_mut_ptr(), &mut nl, domain.as_mut_ptr(), &mut dl, &mut kind) == 0 {
                    return monitor_core::i18n::tr(SYSTEM).to_string();
                }
                tidy(wide(name.as_ptr()))
            })
            .clone()
    }

    unsafe fn session(&mut self, id: u32) -> String {
        self.sessions
            .entry(id)
            .or_insert_with(|| {
                let mut p: *mut u16 = std::ptr::null_mut();
                let mut bytes = 0u32;
                if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, id, WTSUserName, &mut p, &mut bytes) == 0 {
                    return monitor_core::i18n::tr(SYSTEM).to_string();
                }
                let name = tidy(wide(p));
                WTSFreeMemory(p as *mut _);
                name
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_accounts_are_one_user() {
        for n in ["SYSTEM", "LOCAL SERVICE", "DWM-1", "UMFD-0", ""] {
            assert_eq!(tidy(n.to_string()), "System");
        }
        assert_eq!(tidy("Alex".to_string()), "Alex");
    }

    #[test]
    fn this_process_has_an_owner() {
        let mut p = vec![Proc { pid: std::process::id(), ..Default::default() }];
        Users::default().fill(&mut p);
        assert!(p[0].user.as_deref().is_some_and(|u| !u.is_empty()));
    }
}
