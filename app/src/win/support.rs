//! The Contact support form: a message and an email (remembered after the
//! first time). Send posts to the Mecres support relay on a worker thread,
//! so the window never freezes. On success the ticket is saved on this PC
//! and its number is shown. Nothing typed here is logged or reported.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use monitor_core::i18n::tr;
use monitor_core::support::{self as sup, Outcome};
use monitor_core::supportwait::{self, Waiting};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::feedback::text_of;
use super::style::*;
use super::util::{now_secs, w};
use super::{report, supportlater, tickets};

const CLASS: &str = "MecresResourceMonitorSupport";
const ID_MESSAGE: i32 = 100;
const ID_EMAIL: i32 = 101;
const ID_SEND: i32 = 102;
/// Polls the worker thread's answer.
const TIMER_POLL: usize = 1;
/// Counts the wait down once a second.
const TIMER_WAIT: usize = 2;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const EM_SETREADONLY: u32 = 0x00CF;

/// The worker thread's answer, taken by the timer, with the request it is for
/// when that is worth sending again later.
static RESULT: Mutex<Option<(Outcome, String, Option<Waiting>)>> = Mutex::new(None);
/// When the last request was sent (0 = none), and the end of a wait the relay asked for.
static LAST_SENT: AtomicU64 = AtomicU64::new(0);
static WAIT_UNTIL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Editing,
    Sending,
    Sent,
}

thread_local! {
    static STAGE: Cell<Stage> = const { Cell::new(Stage::Editing) };
    static DONE: Cell<bool> = const { Cell::new(false) };
    static STATUS: RefCell<(String, u32)> = const { RefCell::new((String::new(), 0)) };
    /// The status line is the "You can send another request in N min." text.
    static WAIT_SHOWN: Cell<bool> = const { Cell::new(false) };
    static CTLS: Cell<[HWND; 4]> = const { Cell::new([std::ptr::null_mut(); 4]) }; // message, email, send, cancel
    /// The request id, and the text and time it was first used with.
    static RID: RefCell<(String, Option<(String, u64)>)> = const { RefCell::new((String::new(), None)) };
    /// The message and email of a form closed before they were sent, put back
    /// when it opens again. In memory only, never written or logged.
    static DRAFT: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

/// "Clear my support data" forgets this too.
pub fn forget_draft() {
    DRAFT.with(|d| d.borrow_mut().take());
}

pub fn register_class(inst: HINSTANCE) {
    let name = w(CLASS);
    // SAFETY: valid class description.
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hIcon: super::util::class_icons().0,
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
    }
}

fn new_request_id() -> String {
    monitor_core::wire::uuid_v4(report::random16())
}

fn set_status(text: &str, color: u32) {
    STATUS.with(|s| *s.borrow_mut() = (text.to_string(), color));
    WAIT_SHOWN.with(|w| w.set(false));
}

/// Seconds before another request may be sent from this PC.
fn wait_left() -> u64 {
    let now = now_secs();
    let last = LAST_SENT.load(Ordering::SeqCst);
    let cool = sup::cooldown_left((last != 0).then_some(last), now);
    cool.max(WAIT_UNTIL.load(Ordering::SeqCst).saturating_sub(now))
}

/// Shows the form and waits until it is closed.
pub fn ask(inst: HINSTANCE, owner: HWND) {
    STAGE.with(|s| s.set(Stage::Editing));
    DONE.with(|d| d.set(false));
    if let Ok(mut r) = RESULT.lock() {
        *r = None;
    }
    // The id is made when the form opens and kept across retries, also when
    // the form was closed in between: the relay then answers with the first
    // ticket instead of making a second one.
    let draft = DRAFT.with(|d| d.borrow_mut().take());
    if draft.is_none() {
        RID.with(|r| *r.borrow_mut() = (new_request_id(), None));
    }
    set_status("", MUTED);
    // Text that waited and didn't get through comes back too.
    let draft = draft.or_else(supportlater::take_held);
    let (typed, remembered) = draft.unwrap_or_else(|| (String::new(), tickets::load().email));
    let class = w(CLASS);
    let caption = w(tr("Contact support"));
    // SAFETY: standard window creation and a local modal loop.
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME, class.as_ptr(), caption.as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, owner, std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        let d = super::style::place_form(hwnd, (520, 500));
        let s = |v: i32| v * d / 96;

        let font = ui_font(d, 14, 400);
        let make = |class: &str, text: &str, style: u32, ex: u32, id: i32, x: i32, y: i32, cx: i32, cy: i32| {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(ex, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, s(x), s(y), s(cx), s(cy), hwnd, id as isize as _, inst, std::ptr::null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let msg = make("EDIT", &typed, WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32, WS_EX_CLIENTEDGE, ID_MESSAGE, 24, 92, 472, 150);
        let mail = make("EDIT", &remembered, WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, ID_EMAIL, 24, 282, 472, 28);
        // Right-aligned, each as wide as its words ("Send" becomes "Close").
        let (send_w, cancel_w) = (button_units(font, d, &[tr("Send"), tr("Close")], 96), button_units(font, d, &[tr("Cancel")], 96));
        let send = make("BUTTON", tr("Send"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, ID_SEND, 496 - cancel_w - 8 - send_w, 448, send_w, 32);
        let cancel = make("BUTTON", tr("Cancel"), WS_TABSTOP | BS_PUSHBUTTON as u32, 0, IDCANCEL, 496 - cancel_w, 448, cancel_w, 32);
        SendMessageW(msg, EM_SETLIMITTEXT, sup::MAX_MESSAGE, 0);
        SendMessageW(mail, EM_SETLIMITTEXT, sup::MAX_EMAIL, 0);
        CTLS.with(|c| c.set([msg, mail, send, cancel]));
        // A wait from an earlier request still counts.
        sync_wait(hwnd);

        if !owner.is_null() {
            EnableWindow(owner, 0);
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(msg);
        let mut m: MSG = std::mem::zeroed();
        while !DONE.with(|d| d.get()) {
            if GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) <= 0 {
                // WM_QUIT while asking: hand it back to the main loop.
                PostQuitMessage(m.wParam as i32);
                break;
            }
            if IsDialogMessageW(hwnd, &m) != 0 {
                continue;
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        if !owner.is_null() {
            EnableWindow(owner, 1);
        }
        if IsWindow(hwnd) != 0 {
            if STAGE.with(|s| s.get()) != Stage::Sent {
                let (text, email) = (text_of(msg), text_of(mail));
                if !text.trim().is_empty() {
                    DRAFT.with(|d| *d.borrow_mut() = Some((text, email)));
                }
            }
            DestroyWindow(hwnd);
        }
        DeleteObject(font);
    }
}

/// Shows the wait (and keeps Send off) while one is running, else frees Send.
unsafe fn sync_wait(hwnd: HWND) {
    if STAGE.with(|s| s.get()) != Stage::Editing {
        return;
    }
    let [_, _, send_btn, _] = CTLS.with(|c| c.get());
    let left = wait_left();
    if left > 0 {
        set_status(&sup::wait_text(left), RED);
        WAIT_SHOWN.with(|w| w.set(true));
        EnableWindow(send_btn, 0);
        SetTimer(hwnd, TIMER_WAIT, 1000, None);
    } else {
        KillTimer(hwnd, TIMER_WAIT);
        EnableWindow(send_btn, 1);
        // Only the wait text is cleared, never an error the person still needs.
        if WAIT_SHOWN.with(|w| w.get()) {
            set_status("", MUTED);
        }
    }
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// Send was pressed: check the text, then post it on a worker thread.
unsafe fn send(hwnd: HWND) {
    let [msg, mail, send_btn, _] = CTLS.with(|c| c.get());
    if wait_left() > 0 {
        sync_wait(hwnd);
        return;
    }
    let (message, email) = match sup::check(&text_of(msg), &text_of(mail)) {
        Ok(v) => v,
        Err(p) => {
            set_status(p.text(), RED);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            return;
        }
    };
    // A retry of the same text keeps its id; changed text is a new request.
    let fingerprint = format!("{message}\u{0}{email}");
    let (id, at) = RID.with(|r| {
        let mut r = r.borrow_mut();
        if r.1.as_ref().is_some_and(|f| f.0 != fingerprint) {
            *r = (new_request_id(), None);
        }
        let at = r.1.get_or_insert_with(|| (fingerprint, now_secs())).1;
        (r.0.clone(), at)
    });
    let request = Waiting { at, id, message, email, app: super::report::VERSION.into(), os: super::system::os_name(), held: false };
    STAGE.with(|s| s.set(Stage::Sending));
    if let Ok(mut r) = RESULT.lock() {
        *r = None;
    }
    set_status(tr("Sending..."), MUTED);
    EnableWindow(send_btn, 0);
    for h in [msg, mail] {
        SendMessageW(h, EM_SETREADONLY, 1, 0);
    }
    // std::thread::spawn would panic (and, with panic = abort, end the app)
    // if Windows can't make a thread; then the send just fails.
    let started = std::thread::Builder::new().name("support".into()).stack_size(256 * 1024).spawn(move || {
        let answer = supportlater::post(&request.body());
        let later = supportwait::worth_waiting(answer.as_ref().map(|a| a.0));
        let outcome = answer.map_or(Outcome::Failed, |(status, text)| sup::classify_create(status, &text));
        if matches!(outcome, Outcome::Failed) {
            super::report::failed("A support message couldn't be sent", 0);
        }
        if let Ok(mut r) = RESULT.lock() {
            *r = Some((outcome, request.message.clone(), later.then_some(request)));
        }
    });
    if started.is_err() {
        if let Ok(mut r) = RESULT.lock() {
            *r = Some((Outcome::Failed, String::new(), None));
        }
    }
    SetTimer(hwnd, TIMER_POLL, 150, None);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// Saves the ticket and the email, so replies show up in My tickets.
pub fn arrived(c: &sup::Created, message: &str, email: &str) {
    let mut store = tickets::load();
    store.email = email.trim().to_string();
    store.add(c, message);
    tickets::save(&store);
    LAST_SENT.store(now_secs().max(1), Ordering::SeqCst);
}

/// The message is dealt with: only Close is left.
unsafe fn close_only(text: &str) {
    let [msg, _, send_btn, cancel] = CTLS.with(|c| c.get());
    STAGE.with(|s| s.set(Stage::Sent));
    // A new message needs a new id.
    RID.with(|r| *r.borrow_mut() = (new_request_id(), None));
    set_status(text, DISK_GREEN);
    SetWindowTextW(msg, w("").as_ptr());
    SetWindowTextW(send_btn, w(tr("Close")).as_ptr());
    ShowWindow(cancel, SW_HIDE);
}

/// The worker thread finished (called from the timer).
unsafe fn finished(hwnd: HWND, outcome: Outcome, message: String, request: Option<Waiting>) {
    KillTimer(hwnd, TIMER_POLL);
    let [msg, mail, send_btn, _] = CTLS.with(|c| c.get());
    match outcome {
        Outcome::Created(c) => {
            arrived(&c, &message, &text_of(mail));
            close_only(&sup::sent_text(c.number));
        }
        // It goes by itself when the service answers again.
        Outcome::Failed if request.is_some_and(supportlater::keep) => close_only(tr(supportwait::SAVED)),
        Outcome::Failed => {
            // The typed text stays, so pressing Send tries again.
            STAGE.with(|s| s.set(Stage::Editing));
            set_status(tr(sup::FAILED), RED);
            for h in [msg, mail] {
                SendMessageW(h, EM_SETREADONLY, 0, 0);
            }
        }
        Outcome::Wait(secs) => {
            STAGE.with(|s| s.set(Stage::Editing));
            WAIT_UNTIL.store(now_secs() + secs, Ordering::SeqCst);
            for h in [msg, mail] {
                SendMessageW(h, EM_SETREADONLY, 0, 0);
            }
            sync_wait(hwnd);
            return;
        }
    }
    EnableWindow(send_btn, 1);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER if wp == TIMER_POLL => {
            let answer = RESULT.lock().ok().and_then(|mut r| r.take());
            if let Some((outcome, message, request)) = answer {
                finished(hwnd, outcome, message, request);
            }
            0
        }
        WM_TIMER if wp == TIMER_WAIT => {
            sync_wait(hwnd);
            0
        }
        WM_COMMAND => {
            match (wp & 0xFFFF) as i32 {
                ID_SEND | IDOK => match STAGE.with(|s| s.get()) {
                    Stage::Editing => send(hwnd),
                    Stage::Sent => DONE.with(|d| d.set(true)),
                    Stage::Sending => {}
                },
                // Closing while a send is in flight would hide the answer.
                IDCANCEL if STAGE.with(|s| s.get()) != Stage::Sending => DONE.with(|d| d.set(true)),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            if STAGE.with(|s| s.get()) != Stage::Sending {
                DONE.with(|d| d.set(true));
            }
            0
        }
        WM_NOTIFY => button_draw(lp, ID_SEND).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp)),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let d = super::style::form_dpi(hwnd);
    let c = Canvas::begin(hdc, rc, d);
    let s = |v: i32| v * d / 96;
    let line = |y: i32, h: i32| RECT { left: s(24), top: s(y), right: rc.right - s(24), bottom: s(y + h) };
    c.fill(rc, PANEL);
    c.text(c.title, TEXT, line(20, 36), tr("Contact support"), 0);
    c.text(c.body, MUTED, line(58, 24), tr("Tell us what's wrong. We reply by email."), 0);
    c.text(c.strong, TEXT, line(252, 24), tr("Your email"), 0);
    c.text(c.small, MUTED, line(316, 36), tr(sup::EMAIL_REASON), DT_WORDBREAK | DT_END_ELLIPSIS);
    c.text(c.small, MUTED, line(356, 38), tr(sup::PRIVACY_LINE), DT_WORDBREAK | DT_END_ELLIPSIS);
    let (text, color) = STATUS.with(|st| st.borrow().clone());
    c.text(c.body, color, line(396, 44), &text, DT_WORDBREAK | DT_END_ELLIPSIS);
    c.end(hdc);
    EndPaint(hwnd, &ps);
}
