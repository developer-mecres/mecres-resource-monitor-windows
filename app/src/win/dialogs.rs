//! The app's own message boxes, and the work that has to wait until the app's
//! state is free because it shows one.

use super::*;

/// Shown with `trf`; {0} is the repository's address.
pub(super) const CONSENT_BODY: &str = n_("This helps us fix crashes and see which features people use. It never sends file, folder or app names, anything you type, or any personal or financial information.\n\nThe app is open source, so anyone can check the code:\n{0}\n\nYou can change this later in the app under Settings.");

/// MB_RTLREADING | MB_RIGHT for a right-to-left language, else nothing.
pub(super) fn mb_rtl() -> u32 {
    if monitor_core::i18n::is_rtl() {
        MB_RTLREADING | MB_RIGHT
    } else {
        0
    }
}

/// Shows a task dialog and returns the id of the button picked, or None if
/// task dialogs aren't available. Closing it with Esc or X returns Some(2)
/// (IDCANCEL).
pub(super) fn task_dialog(main: &str, body: &str, buttons: &[(i32, &str)], default: i32, command_links: bool) -> Option<i32> {
    task_dialog_ex(main, body, buttons, default, command_links, None, std::ptr::null_mut()).map(|(p, _)| p)
}

/// The same, with an optional check box under the buttons ("Don't show
/// this again") and an owner window. Returns the button and the check box.
pub(super) fn task_dialog_ex(main: &str, body: &str, buttons: &[(i32, &str)], default: i32, command_links: bool, verify: Option<&str>, owner: HWND) -> Option<(i32, bool)> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::Controls::{
        TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_RTL_LAYOUT, TDF_USE_COMMAND_LINKS,
    };
    type TaskDialogFn = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut i32) -> i32;
    let title = w("Mecres Resource Monitor");
    let main_w = w(main);
    let body_w = w(body);
    let texts: Vec<Vec<u16>> = buttons.iter().map(|(_, t)| w(t)).collect();
    let verify_w = verify.map(w);
    let btns: Vec<TASKDIALOG_BUTTON> = buttons
        .iter()
        .zip(&texts)
        .map(|((id, _), t)| TASKDIALOG_BUTTON { nButtonID: *id, pszButtonText: t.as_ptr() })
        .collect();
    // SAFETY: every pointer refers to a buffer that lives until the call returns.
    unsafe {
        let mut c: TASKDIALOGCONFIG = std::mem::zeroed();
        c.cbSize = std::mem::size_of::<TASKDIALOGCONFIG>() as u32;
        c.hwndParent = owner;
        c.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION
            | if command_links { TDF_USE_COMMAND_LINKS } else { 0 }
            | if monitor_core::i18n::is_rtl() { TDF_RTL_LAYOUT } else { 0 };
        if let Some(v) = &verify_w {
            c.pszVerificationText = v.as_ptr();
        }
        c.pszWindowTitle = title.as_ptr();
        c.pszMainInstruction = main_w.as_ptr();
        c.pszContent = body_w.as_ptr();
        c.cButtons = btns.len() as u32;
        c.pButtons = btns.as_ptr();
        c.nDefaultButton = default;
        if owner.is_null() {
            c.pfCallback = Some(task_dialog_icon);
        }
        // Looked up at run time, not linked: the function only exists in the
        // modern controls library, and linking it would stop the app from
        // starting at all if that library weren't loaded.
        let lib = w("comctl32.dll");
        let module = LoadLibraryW(lib.as_ptr());
        if module.is_null() {
            return None;
        }
        let f = GetProcAddress(module, c"TaskDialogIndirect".as_ptr() as *const u8)?;
        // SAFETY: the documented signature of TaskDialogIndirect.
        let td = std::mem::transmute::<unsafe extern "system" fn() -> isize, TaskDialogFn>(f);
        let mut picked = 0i32;
        let mut checked = 0i32;
        // None only when task dialogs aren't there at all (callers then use
        // a message box). A dialog that failed or was closed by its owner
        // going away counts as Cancel, never as a yes.
        if td(&c, &mut picked, std::ptr::null_mut(), &mut checked) < 0 {
            return Some((2, false));
        }
        Some((picked, checked != 0))
    }
}

/// Puts the Mecres icon on a dialog that has no window behind it; its title
/// bar and taskbar button would otherwise show the generic one.
pub(super) unsafe extern "system" fn task_dialog_icon(hwnd: HWND, msg: i32, _: WPARAM, _: LPARAM, _: isize) -> i32 {
    if msg == windows_sys::Win32::UI::Controls::TDN_CREATED {
        let (big, small) = util::class_icons();
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big as LPARAM);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, small as LPARAM);
    }
    0 // S_OK: carry on as usual.
}

/// The one-time EU/UK question, with "Share data" as the default button
/// (Enter picks it). Nothing is pre-ticked.
pub(super) fn ask_consent() -> bool {
    let body = monitor_core::i18n::fill(tr(CONSENT_BODY), &[&REPO]);
    match task_dialog(tr("Share usage and diagnostic data?"), &body, &[(100, tr("Share data")), (101, tr("Don't share"))], 100, false) {
        // Closing the dialog (Esc or X) counts as "Don't share".
        Some(picked) => picked == 100,
        None => {
            // Task dialogs need the modern controls manifest; fall back if absent.
            let t = w(&format!("{body}\n\n{}", tr("Yes shares data. No doesn't.")));
            let c = w(tr("Share usage and diagnostic data?"));
            // SAFETY: modal box with no owner.
            unsafe {
                MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON1 | MB_SETFOREGROUND | mb_rtl()) == IDYES
            }
        }
    }
}

pub(super) enum Deferred {
    Url(String),
    /// Ask whether to install this update now.
    AskInstall(update::Plan),
    /// Swap in the staged exe and restart.
    Restart(std::path::PathBuf),
    /// The feedback form, after a Happy or Angry tap or without one.
    Feedback(Option<Rating>),
    Support,
    Tickets,
    Exit,
    /// A short message box: (heading, text).
    Message(String, String),
    /// The right-click menu on the Memory or CPU list, at this screen point.
    ProcMenu(i32, i32),
    /// Warn (unless turned off), then end the processes.
    ConfirmKill { action: KillAction, targets: Vec<Target>, wins: Vec<tasks::Win>, warn: bool, owner: HWND },
    /// Start again as administrator (Windows asks first).
    RestartAdmin,
}

pub(super) fn main_owner() -> HWND {
    with(|a| a.act.as_ref().map(|u| u.hwnd)).flatten().unwrap_or(std::ptr::null_mut())
}

pub(super) fn message(main: &str, body: &str) {
    let owner = main_owner();
    if task_dialog_ex(main, body, &[(100, tr("OK"))], 100, false, None, owner).is_none() {
        let (t, c) = (w(&format!("{main}\n\n{body}")), w("Mecres Resource Monitor"));
        // SAFETY: modal box; strings live through the call.
        unsafe { MessageBoxW(owner, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION | mb_rtl()) };
    }
}

/// Ends the processes after the warning (with no borrow of the state held,
/// as the dialog runs its own message loop).
pub(super) fn confirm_and_kill(action: KillAction, targets: Vec<Target>, wins: Vec<tasks::Win>, warn: bool, owner: HWND) {
    if warn {
        let name = |pid: u32| targets.iter().find(|t| t.pid == pid).map(|t| t.name.clone()).unwrap_or_default();
        let pairs: Vec<(String, String)> = wins.iter().map(|x| (x.title.clone(), name(x.pid))).collect();
        let (main, body) = monitor_core::tasks::warning(action, &targets, &pairs);
        // Cancel is the default button: Enter alone never ends anything.
        let r = task_dialog_ex(&main, &body, &[(100, action.label()), (101, tr("Cancel"))], 101, false, Some(tr("Don't show this again")), owner);
        match r {
            Some((100, dont_show)) => {
                if dont_show {
                    with(|a| {
                        let old = a.cfg.clone();
                        a.cfg.kill_warning = false;
                        a.save();
                        a.apply(&old);
                    });
                }
            }
            Some(_) => return,
            None => {
                let (t, c) = (w(&format!("{main}\n\n{body}")), w("Mecres Resource Monitor"));
                // SAFETY: modal box; strings live through the call.
                let ok = unsafe { MessageBoxW(owner, t.as_ptr(), c.as_ptr(), MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | mb_rtl()) } == IDOK;
                if !ok {
                    return;
                }
            }
        }
    }
    let with_windows: HashSet<u32> = wins.iter().map(|x| x.pid).collect();
    let steps = monitor_core::tasks::steps(action, &targets, &with_windows);
    let out = tasks::execute(&steps, &targets, &wins);
    let elevated = with(|a| {
        a.refresh_procs();
        a.push_view();
        a.elevated
    })
    .unwrap_or(true);
    if !out.denied.is_empty() {
        let mut names: Vec<String> = out.denied.clone();
        names.sort();
        names.dedup();
        let main = tr("Windows needs administrator rights to end this process.");
        let body = trf("Not ended: {0}.", &[&names.join(", ")]);
        if elevated {
            message(main, &body);
        } else {
            let pick = task_dialog_ex(main, &body, &[(100, tr("Restart as administrator")), (101, tr("Close"))], 101, false, None, owner);
            if pick.map(|p| p.0) == Some(100) {
                run_deferred(Deferred::RestartAdmin);
            }
        }
    } else if !out.failed.is_empty() {
        message(tr("Couldn't end every process."), &trf("Not ended: {0}.", &[&out.failed.join(", ")]));
    }
}

pub(super) fn run_deferred(d: Deferred) {
    match d {
        Deferred::Url(u) => system::open_url(&u),
        Deferred::AskInstall(plan) => {
            let main = trf("Version {0} is ready to install", &[&plan.version.display()]);
            let body = tr("The app restarts in a second or two. Your settings and Activity list stay as they are.");
            if task_dialog(&main, body, &[(100, tr("Install and restart")), (101, tr("Later"))], 100, false) == Some(100) {
                with(|a| {
                    if a.upd.install(plan, true) {
                        a.upd_status = tr("Downloading the update...").into();
                        a.sync_update_ui();
                    }
                });
            }
        }
        Deferred::Restart(path) => {
            // Quiet (no main window) unless the main window is open now.
            let quiet = with(|a| a.act.is_none()).unwrap_or(true);
            match updater::swap_and_restart(&path, quiet) {
                Ok(()) => {
                    with(|a| a.cleanup());
                    // SAFETY: ends the message loop; the new copy is starting.
                    unsafe { PostQuitMessage(0) };
                }
                Err(text) => {
                    let _ = std::fs::remove_file(&path);
                    with(|a| a.update_failed(true, &text));
                }
            }
        }
        Deferred::Feedback(rating) => {
            let (inst, owner) = with(|a| (a.inst, a.act.as_ref().map(|u| u.hwnd).unwrap_or(std::ptr::null_mut()))).unwrap_or((std::ptr::null_mut(), std::ptr::null_mut()));
            feedback::ask(inst, owner, rating);
        }
        Deferred::Support => {
            let (inst, owner) = with(|a| (a.inst, a.act.as_ref().map(|u| u.hwnd).unwrap_or(std::ptr::null_mut()))).unwrap_or((std::ptr::null_mut(), std::ptr::null_mut()));
            support::ask(inst, owner);
            // A new ticket was saved: refresh the label (no borrow is held here).
            with(|a| a.sync_tickets_badge());
        }
        Deferred::Tickets => {
            let (inst, owner) = with(|a| (a.inst, a.act.as_ref().map(|u| u.hwnd).unwrap_or(std::ptr::null_mut()))).unwrap_or((std::ptr::null_mut(), std::ptr::null_mut()));
            tickets::show(inst, owner);
            // Opening a ticket marks its reply as seen: update the badge.
            with(|a| a.sync_tickets_badge());
        }
        Deferred::Exit => {
            with(|a| a.cleanup());
            // SAFETY: ends the message loop.
            unsafe { PostQuitMessage(0) };
        }
        Deferred::Message(main, body) => message(&main, &body),
        Deferred::ProcMenu(x, y) => {
            // Windows' own processes get no menu.
            if with(|a| {
                a.sync_kill_buttons();
                a.os_picked()
            }) == Some(true)
            {
                return;
            }
            let owner = main_owner();
            // SAFETY: the menu is ours and destroyed here; no borrow is held
            // while it runs its own message loop.
            let cmd = unsafe {
                let m = CreatePopupMenu();
                add(m, 1, KillAction::EndTask.label(), false, false);
                add(m, 2, &format!("{}\tDel", KillAction::Kill.label()), false, false);
                add(m, 3, &format!("{}\tShift+Del", KillAction::KillTree.label()), false, false);
                let rtl = if monitor_core::i18n::is_rtl() { TPM_LAYOUTRTL } else { 0 };
                let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | rtl, x, y, 0, owner, std::ptr::null());
                DestroyMenu(m);
                cmd
            };
            let action = match cmd {
                1 => KillAction::EndTask,
                2 => KillAction::Kill,
                3 => KillAction::KillTree,
                _ => return,
            };
            if let Some(Some(d)) = with(|a| a.kill_request(action)) {
                run_deferred(d);
            }
        }
        Deferred::ConfirmKill { action, targets, wins, warn, owner } => confirm_and_kill(action, targets, wins, warn, owner),
        Deferred::RestartAdmin => match tasks::restart_as_admin(main_owner()) {
            tasks::Elevate::Started => {
                with(|a| a.cleanup());
                // SAFETY: ends the message loop; the new copy waits for this one.
                unsafe { PostQuitMessage(0) };
            }
            // The user said no to Windows' question: stay as we are.
            tasks::Elevate::Cancelled => {}
            tasks::Elevate::Failed => message(tr("Couldn't restart as administrator."), tr("The app keeps running as it is.")),
        },
    }
}
