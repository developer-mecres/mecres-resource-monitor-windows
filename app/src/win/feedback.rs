//! The feedback form: a category, a message, an optional email, Send (support
//! has its own form, `support`). Opened from "Send feedback" or by tapping
//! Happy or Angry. Posts go to PostHog (EU) on a worker thread, so the window
//! never freezes. Without an answer (offline) it is kept and sent later
//! (`sendlater`). Like the display choice it runs its own modal loop with no app
//! state borrowed.

use std::cell::{Cell, RefCell};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::NMHDR;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use monitor_core::feedback::{self, Kind, Rating, Tap, Versions, CATEGORIES, DEFAULT_CATEGORY};
use monitor_core::i18n::{tr, trf};
use monitor_core::outtray::Item;
use monitor_core::wire::Outcome;

use super::style::*;
use super::util::{now_secs, w};
use super::sendlater;

const CLASS: &str = "MecresResourceMonitorFeedback";
const ID_MESSAGE: i32 = 100;
const ID_EMAIL: i32 = 101;
const ID_SEND: i32 = 102;
/// The category buttons: this id and the five after it.
const ID_CATEGORY: i32 = 110;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
/// The client size at 100%.
const WIDTH: i32 = 520;
const HEIGHT: i32 = 500;
const TIMER: usize = 1;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const EM_SETREADONLY: u32 = 0x00CF;

/// The worker thread's answer and what is still to be sent, taken by the
/// timer. Locked only to put it in or take it out.
static ANSWER: Mutex<Option<(Outcome, Item)>> = Mutex::new(None);

fn put_answer(a: Option<(Outcome, Item)>) {
    *ANSWER.lock().unwrap_or_else(|e| e.into_inner()) = a;
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Editing,
    Sending,
    Sent,
}

thread_local! {
    static STAGE: Cell<Stage> = const { Cell::new(Stage::Editing) };
    /// The Happy or Angry tap that opened the form, until it has been sent.
    static TAP: RefCell<Tap> = RefCell::new(Tap::default());
    static CHIPS: Cell<[HWND; 6]> = const { Cell::new([std::ptr::null_mut(); 6]) };
    static PICKED_MOOD: Cell<Option<Rating>> = const { Cell::new(None) };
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
pub fn ask(inst: HINSTANCE, owner: HWND, rating: Option<Rating>) {
    TAP.with(|t| *t.borrow_mut() = Tap::new(rating));
    PICKED_MOOD.with(|m| m.set(rating));
    STAGE.with(|s| s.set(Stage::Editing));
    DONE.with(|d| d.set(false));
    put_answer(None);
    set_status("", MUTED);
    let class = w(CLASS);
    let caption = w(tr("Send feedback"));
    // SAFETY: standard window creation and a local modal loop.
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME, class.as_ptr(), caption.as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, owner, std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            send_rating_alone();
            return;
        }
        let d = super::style::place_form(hwnd, (WIDTH, HEIGHT));

        let font = ui_font(d, 14, 400);
        let msg = controls(hwnd, inst, font, d);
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
    send_rating_alone();
}

/// Makes the form's controls; returns the message box, which gets the focus.
unsafe fn controls(hwnd: HWND, inst: HINSTANCE, font: HFONT, d: i32) -> HWND {
    let s = |v: i32| v * d / 96;
    let make = |class: &str, text: &str, style: u32, ex: u32, id: i32, x: i32, y: i32, cx: i32, cy: i32| {
        let c = w(class);
        let t = w(text);
        let h = CreateWindowExW(ex, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, s(x), s(y), s(cx), s(cy), hwnd, id as isize as _, inst, std::ptr::null());
        SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
        h
    };
    let mut chips = [std::ptr::null_mut(); 6];
    for (i, name) in CATEGORIES.iter().enumerate() {
        let (col, row) = (i as i32 % 2, i as i32 / 2);
        let style = (BS_AUTORADIOBUTTON | BS_PUSHLIKE) as u32 | WS_TABSTOP | if i == 0 { WS_GROUP } else { 0 };
        chips[i] = make("BUTTON", tr(name), style, 0, ID_CATEGORY + i as i32, 24 + col * 240, 104 + row * 32, 232, 28);
    }
    SendMessageW(chips[DEFAULT_CATEGORY], BM_SETCHECK, 1, 0);
    CHIPS.with(|c| c.set(chips));
    let msg = make("EDIT", "", WS_GROUP | WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32, WS_EX_CLIENTEDGE, ID_MESSAGE, 24, 228, 472, 96);
    let mail = make("EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, ID_EMAIL, 24, 356, 472, 28);
    // Right-aligned, each as wide as its words ("Send" becomes "Close").
    let (send_w, cancel_w) = (button_units(font, d, &[tr("Send"), tr("Close")], 96), button_units(font, d, &[tr("Cancel")], 96));
    let send = make("BUTTON", tr("Send"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, ID_SEND, 496 - cancel_w - 8 - send_w, 456, send_w, 32);
    let cancel = make("BUTTON", tr("Cancel"), WS_TABSTOP | BS_PUSHBUTTON as u32, 0, IDCANCEL, 496 - cancel_w, 456, cancel_w, 32);
    SendMessageW(msg, EM_SETLIMITTEXT, feedback::MAX_MESSAGE, 0);
    SendMessageW(mail, EM_SETLIMITTEXT, feedback::MAX_EMAIL, 0);
    CTLS.with(|c| c.set([msg, mail, send, cancel]));
    msg
}

fn set_status(text: &str, color: u32) {
    STATUS.with(|s| *s.borrow_mut() = (text.to_string(), color));
}

pub(super) unsafe fn text_of(h: HWND) -> String {
    let n = GetWindowTextLengthW(h).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    let got = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buf[..got])
}

/// Send was pressed: check the text, then post it on a worker thread.
unsafe fn send(hwnd: HWND) {
    let [msg, mail, send_btn, _] = CTLS.with(|c| c.get());
    let chips = CHIPS.with(|c| c.get());
    let category = chips.iter().position(|h| SendMessageW(*h, BM_GETCHECK, 0, 0) == 1).unwrap_or(DEFAULT_CATEGORY);
    let fb = match feedback::check(Kind::Feedback, category, &text_of(msg), &text_of(mail)) {
        Ok(fb) => fb,
        Err(p) => {
            set_status(p.text(), RED);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            return;
        }
    };
    let os = super::system::os_name();
    let versions = Versions { app: super::report::VERSION, os: &os, origin: super::report::origin() };
    let item = TAP.with(|t| t.borrow().submit(fb, (new_id("fb"), new_id("rt")), now_secs(), versions));
    let unsent = item.clone();
    STAGE.with(|s| s.set(Stage::Sending));
    put_answer(None);
    set_status(tr("Sending..."), MUTED);
    EnableWindow(send_btn, 0);
    for h in [msg, mail] {
        SendMessageW(h, EM_SETREADONLY, 1, 0);
    }
    for h in chips {
        EnableWindow(h, 0);
    }
    // std::thread::spawn would panic (and, with panic = abort, end the app)
    // if Windows can't make a thread; then the send just fails.
    let started = std::thread::Builder::new()
        .name("feedback".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            // The rating goes only after the feedback was accepted; until
            // then closing the form still sends it on its own.
            let mut item = item;
            let outcome = item.send(super::report::origin(), &sendlater::post);
            put_answer(Some((outcome, item)));
        });
    if started.is_err() {
        put_answer(Some((Outcome::Retry, unsent)));
    }
    SetTimer(hwnd, TIMER, 150, None);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// The worker thread finished (called from the timer).
unsafe fn finished(hwnd: HWND, answer: Outcome, item: Item) {
    KillTimer(hwnd, TIMER);
    let [msg, mail, send_btn, cancel] = CTLS.with(|c| c.get());
    let done = match answer {
        Outcome::Sent => {
            if !item.done() {
                sendlater::keep(item); // Only its rating is left.
            }
            Some(tr("Sent. Thank you, it helps us a lot."))
        }
        Outcome::Retry if sendlater::keep(item) => Some(tr("Saved. It will be sent by itself when you're online.")),
        _ => None,
    };
    if let Some(text) = done {
        STAGE.with(|s| s.set(Stage::Sent));
        TAP.with(|t| t.borrow_mut().submitted());
        set_status(text, DISK_GREEN);
        let t = w(tr("Close"));
        SetWindowTextW(send_btn, t.as_ptr());
        ShowWindow(cancel, SW_HIDE);
    } else {
        STAGE.with(|s| s.set(Stage::Editing));
        set_status(tr("It couldn't be sent. Check your internet connection and press Send to try again."), RED);
        for h in [msg, mail] {
            SendMessageW(h, EM_SETREADONLY, 0, 0);
        }
        for h in CHIPS.with(|c| c.get()) {
            EnableWindow(h, 1);
        }
    }
    EnableWindow(send_btn, 1);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", monitor_core::wire::uuid_v4(super::report::random16()))
}

/// The form closed after a Happy or Angry tap without sending: the rating goes
/// alone. Tapping is the person's own choice, so like the form it does not
/// depend on the "Share usage data" setting. Without an answer it goes later.
fn send_rating_alone() {
    let os = super::system::os_name();
    let versions = Versions { app: super::report::VERSION, os: &os, origin: super::report::origin() };
    let Some(mut item) = TAP.with(|t| t.borrow_mut().close(new_id("rt"), now_secs(), versions)) else { return };
    let started = std::thread::Builder::new().name("rating".into()).stack_size(128 * 1024).spawn(move || {
        if item.send(super::report::origin(), &sendlater::post) == Outcome::Retry {
            sendlater::keep_from_thread(item);
        }
    });
    if started.is_err() {
        super::report::failed("The rating thread couldn't start", 0);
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
            let answer = ANSWER.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((outcome, item)) = answer {
                finished(hwnd, outcome, item);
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
        WM_NOTIFY => {
            // The picked category is filled like the primary button.
            let n = &*(lp as *const NMHDR);
            let chip = (ID_CATEGORY..ID_CATEGORY + CATEGORIES.len() as i32).contains(&(n.idFrom as i32));
            let filled = match chip {
                false => ID_SEND,
                true if SendMessageW(n.hwndFrom, BM_GETCHECK, 0, 0) == 1 => n.idFrom as i32,
                true => 0,
            };
            button_draw(lp, filled).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
        }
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
    paint_text(&c, rc);
    c.end(hdc);
    EndPaint(hwnd, &ps);
}

/// Everything on the form that isn't a control: the product's logo and name at
/// the top, then the headings.
unsafe fn paint_text(c: &Canvas, rc: RECT) {
    let s = |v: i32| c.s(v);
    let line = |y: i32, h: i32| RECT { left: s(24), top: s(y), right: rc.right - s(24), bottom: s(y + h) };
    c.fill(rc, PANEL);
    let size = s(36);
    let icon = super::util::app_icon(size, size, false);
    let mut left = s(24);
    if !icon.is_null() {
        DrawIconEx(c.dc, left, s(14), icon, size, size, 0, std::ptr::null_mut(), DI_NORMAL);
        DestroyIcon(icon);
        left += size + s(10);
    }
    c.text(c.h2, TEXT, RECT { left, ..line(14, 36) }, "Mecres Resource Monitor", DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    let intro = match PICKED_MOOD.with(|m| m.get()) {
        Some(r) => trf("You picked {0}. Closing without Send shares only that.", &[&r.label()]),
        None => tr("Ideas, bugs, anything you'd change. We read every message.").to_string(),
    };
    c.text(c.body, MUTED, line(56, 20), &intro, 0);
    c.text(c.strong, TEXT, line(82, 20), tr("What is your feedback about?"), 0);
    c.text(c.strong, TEXT, line(206, 20), tr("What would you like to tell us?"), 0);
    c.text(c.strong, TEXT, line(334, 20), tr("Your email (optional, only if you'd like a reply)"), 0);
    c.text(c.small, MUTED, line(392, 34),
        tr("Pressing Send sends this text, its category, the email, the app version and your Windows version over HTTPS to Mecres. Nothing else about you or your computer is sent."), DT_WORDBREAK | DT_END_ELLIPSIS);
    let (text, color) = STATUS.with(|st| st.borrow().clone());
    c.text(c.body, color, line(430, 22), &text, 0);
}
