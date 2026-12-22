//! The feedback form: a message, an optional email, Send. Sending is one
//! HTTPS post to PostHog (EU) on a worker thread, so the window never
//! freezes. Like the display choice it runs its own modal loop with no app
//! state borrowed.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU8, Ordering};

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::feedback::{self, Kind};

use super::style::*;
use super::util::w;

const CLASS: &str = "MecresResourceMonitorFeedback";
const ID_MESSAGE: i32 = 100;
const ID_EMAIL: i32 = 101;
const ID_SEND: i32 = 102;
const TIMER: usize = 1;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const EM_SETREADONLY: u32 = 0x00CF;

// The worker thread's answer.
const PENDING: u8 = 0;
const SENT: u8 = 1;
const FAILED: u8 = 2;
static ANSWER: AtomicU8 = AtomicU8::new(PENDING);

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Editing,
    Sending,
    Sent,
}

thread_local! {
    static STAGE: Cell<Stage> = const { Cell::new(Stage::Editing) };
    static KIND: Cell<Kind> = const { Cell::new(Kind::Feedback) };
    static DONE: Cell<bool> = const { Cell::new(false) };
    static STATUS: RefCell<(String, u32)> = const { RefCell::new((String::new(), 0)) };
    static CTLS: Cell<[HWND; 4]> = const { Cell::new([std::ptr::null_mut(); 4]) }; // message, email, send, cancel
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

/// Shows the form and waits until it is closed.
pub fn ask(inst: HINSTANCE, owner: HWND, kind: Kind) {
    KIND.with(|k| k.set(kind));
    STAGE.with(|s| s.set(Stage::Editing));
    DONE.with(|d| d.set(false));
    ANSWER.store(PENDING, Ordering::SeqCst);
    set_status("", MUTED);
    let class = w(CLASS);
    let caption = w(if kind == Kind::Support { "Contact support" } else { "Send feedback" });
    // SAFETY: standard window creation and a local modal loop.
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME, class.as_ptr(), caption.as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, owner, std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        let d = GetDpiForWindow(hwnd).max(96) as i32;
        let s = |v: i32| v * d / 96;
        // The client area is 520 x 460 at 100%.
        let mut frame = RECT { left: 0, top: 0, right: s(520), bottom: s(460) };
        AdjustWindowRectEx(&mut frame, WS_CAPTION | WS_SYSMENU, 0, WS_EX_DLGMODALFRAME);
        let (ww, wh) = (frame.right - frame.left, frame.bottom - frame.top);
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        SetWindowPos(hwnd, std::ptr::null_mut(), wa.left + (wa.right - wa.left - ww) / 2, wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh, SWP_NOZORDER);

        let font = ui_font(d, 14, 400);
        let make = |class: &str, text: &str, style: u32, ex: u32, id: i32, x: i32, y: i32, cx: i32, cy: i32| {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(ex, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, s(x), s(y), s(cx), s(cy), hwnd, id as isize as _, inst, std::ptr::null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let msg = make("EDIT", "", WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32, WS_EX_CLIENTEDGE, ID_MESSAGE, 24, 92, 472, 160);
        let mail = make("EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, ID_EMAIL, 24, 290, 472, 28);
        let send = make("BUTTON", "Send", WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, ID_SEND, 296, 408, 96, 32);
        let cancel = make("BUTTON", "Cancel", WS_TABSTOP | BS_PUSHBUTTON as u32, 0, IDCANCEL, 400, 408, 96, 32);
        SendMessageW(msg, EM_SETLIMITTEXT, feedback::MAX_MESSAGE, 0);
        SendMessageW(mail, EM_SETLIMITTEXT, feedback::MAX_EMAIL, 0);
        CTLS.with(|c| c.set([msg, mail, send, cancel]));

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
            DestroyWindow(hwnd);
        }
        DeleteObject(font);
    }
}

fn set_status(text: &str, color: u32) {
    STATUS.with(|s| *s.borrow_mut() = (text.to_string(), color));
}

unsafe fn text_of(h: HWND) -> String {
    let n = GetWindowTextLengthW(h).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    let got = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buf[..got])
}

/// Send was pressed: check the text, then post it on a worker thread.
unsafe fn send(hwnd: HWND) {
    let [msg, mail, send_btn, _] = CTLS.with(|c| c.get());
    let kind = KIND.with(|k| k.get());
    let fb = match feedback::check(kind, &text_of(msg), &text_of(mail)) {
        Ok(fb) => fb,
        Err(p) => {
            set_status(p.text(), RED);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            return;
        }
    };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let body = feedback::body(kind, &fb, &format!("fb-{:x}-{:x}", nanos, std::process::id()), env!("CARGO_PKG_VERSION"));
    STAGE.with(|s| s.set(Stage::Sending));
    ANSWER.store(PENDING, Ordering::SeqCst);
    set_status("Sending...", MUTED);
    EnableWindow(send_btn, 0);
    for h in [msg, mail] {
        SendMessageW(h, EM_SETREADONLY, 1, 0);
    }
    // std::thread::spawn would panic (and, with panic = abort, end the app)
    // if Windows can't make a thread; then the send just fails.
    let started = std::thread::Builder::new()
        .name("feedback".into())
        .stack_size(128 * 1024)
        .spawn(move || ANSWER.store(if post(&body) { SENT } else { FAILED }, Ordering::SeqCst));
    if started.is_err() {
        ANSWER.store(FAILED, Ordering::SeqCst);
    }
    SetTimer(hwnd, TIMER, 150, None);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// The worker thread finished (called from the timer).
unsafe fn finished(hwnd: HWND, answer: u8) {
    KillTimer(hwnd, TIMER);
    let [msg, mail, send_btn, cancel] = CTLS.with(|c| c.get());
    if answer == SENT {
        STAGE.with(|s| s.set(Stage::Sent));
        let thanks = if KIND.with(|k| k.get()) == Kind::Support { "Sent. We'll reply to your email." } else { "Sent. Thank you, it helps us a lot." };
        set_status(thanks, DISK_GREEN);
        let t = w("Close");
        SetWindowTextW(send_btn, t.as_ptr());
        ShowWindow(cancel, SW_HIDE);
    } else {
        STAGE.with(|s| s.set(Stage::Editing));
        set_status("It couldn't be sent. Check your internet connection and press Send to try again.", RED);
        for h in [msg, mail] {
            SendMessageW(h, EM_SETREADONLY, 0, 0);
        }
    }
    EnableWindow(send_btn, 1);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// A smiley click: sends the rating to the rating survey on a worker thread.
/// Pressing a smiley is the person's own choice, so like the forms it does not
/// depend on the "Share usage data" setting. Nothing is retried.
pub fn send_rating(liked: bool) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let rating = if liked { feedback::Rating::Up } else { feedback::Rating::Down };
    let body = feedback::rating_body(rating, &format!("rt-{:x}-{:x}", nanos, std::process::id()), env!("CARGO_PKG_VERSION"));
    std::thread::spawn(move || {
        post(&body);
    });
}

/// One HTTPS POST of the JSON body. True when PostHog answers 200.
fn post(body: &str) -> bool {
    // SAFETY: plain WinHTTP calls; every handle is closed before returning.
    unsafe {
        let agent = w("MecresResourceMonitor");
        let session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() {
            return false;
        }
        WinHttpSetTimeouts(session, 8000, 8000, 8000, 12000);
        let host = w(feedback::HOST);
        let conn = WinHttpConnect(session, host.as_ptr(), 443, 0);
        let mut ok = false;
        if !conn.is_null() {
            let verb = w("POST");
            let path = w(feedback::PATH);
            let req = WinHttpOpenRequest(conn, verb.as_ptr(), path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
            if !req.is_null() {
                let headers: Vec<u16> = "Content-Type: application/json".encode_utf16().collect();
                let len = body.len() as u32;
                if WinHttpSendRequest(req, headers.as_ptr(), headers.len() as u32, body.as_ptr() as *const _, len, len, 0) != 0
                    && WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0
                {
                    let mut status: u32 = 0;
                    let mut size = std::mem::size_of::<u32>() as u32;
                    ok = WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(),
                        &mut status as *mut u32 as *mut _, &mut size, std::ptr::null_mut()) != 0
                        && status == 200;
                }
                WinHttpCloseHandle(req);
            }
            WinHttpCloseHandle(conn);
        }
        WinHttpCloseHandle(session);
        ok
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER if wp == TIMER => {
            let a = ANSWER.load(Ordering::SeqCst);
            if a != PENDING {
                finished(hwnd, a);
            }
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
        WM_CTLCOLORBTN => GetStockObject(WHITE_BRUSH) as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let d = GetDpiForWindow(hwnd).max(96) as i32;
    let c = Canvas::begin(hdc, rc, d);
    let s = |v: i32| v * d / 96;
    let line = |y: i32, h: i32| RECT { left: s(24), top: s(y), right: rc.right - s(24), bottom: s(y + h) };
    c.fill(rc, PANEL);
    let support = KIND.with(|k| k.get()) == Kind::Support;
    c.text(c.title, TEXT, line(20, 36), if support { "Contact support" } else { "Send feedback" }, 0);
    c.text(c.body, MUTED, line(58, 24),
        if support { "Tell us what's wrong. We reply by email." } else { "Ideas, bugs, anything you'd change. We read every message." }, 0);
    c.text(c.strong, TEXT, line(262, 24),
        if support { "Your email (required, we reply here)" } else { "Your email (optional, only if you'd like a reply)" }, 0);
    c.text(c.small, MUTED, line(332, 40),
        "Pressing Send sends this text, the email, and the app version, over HTTPS to Mecres. \
         Nothing else about you or your computer is sent.", DT_WORDBREAK);
    let (text, color) = STATUS.with(|st| st.borrow().clone());
    c.text(c.body, color, line(376, 24), &text, 0);
    c.end(hdc);
    EndPaint(hwnd, &ps);
}
