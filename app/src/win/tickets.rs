//! My tickets: the list of support requests kept on this PC, and one ticket's
//! conversation. The list and the email are stored encrypted (see
//! `secret_store`). A ticket's messages are fetched from the support relay on
//! a worker thread when it is opened. There is no reply box: answers go by
//! email. Nothing shown here is logged or reported.

use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::time::Duration;

use monitor_core::i18n::{tr, tr_ctx, trf, trn};
use monitor_core::support::{self as sup, Message, Ticket};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::style::*;
use super::util::{local_time_text, now_secs, w};
use super::{http, secret_store};

const CLASS: &str = "MecresResourceMonitorTickets";
const ID_LIST: i32 = 200;
const ID_VIEW: i32 = 201;
const ID_OPEN: i32 = 202;
const ID_CLEAR: i32 = 204;
const TIMER: usize = 1;
const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LBN_DBLCLK: i32 = 2;
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// The worker thread's answer for the ticket being opened: its id, and the
/// messages (None when they couldn't be loaded).
type Fetched = (String, Option<Vec<Message>>);
static FETCHED: Mutex<Option<Fetched>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    List,
    Ticket,
}

thread_local! {
    static DONE: Cell<bool> = const { Cell::new(false) };
    static MODE: Cell<Mode> = const { Cell::new(Mode::List) };
    static ROWS: RefCell<Vec<Ticket>> = const { RefCell::new(Vec::new()) };
    /// The ticket being shown: (id, number, status text).
    static CURRENT: RefCell<Option<(String, u64, &'static str)>> = const { RefCell::new(None) };
    static STATUS: RefCell<(String, u32)> = const { RefCell::new((String::new(), 0)) };
    // list, view, open/back (one button), clear
    static CTLS: Cell<[HWND; 5]> = const { Cell::new([std::ptr::null_mut(); 5]) };
}

/// What is kept on this PC (empty when there is none or it can't be read).
pub fn load() -> sup::Store {
    match secret_store::read() {
        Some(text) => sup::Store::from_json(&text, sup::OWNER),
        None => sup::Store::new(sup::OWNER),
    }
}

/// Keeps the store. False when it couldn't be written.
pub fn save(s: &sup::Store) -> bool {
    secret_store::write(&s.to_json())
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

fn set_status(text: &str, color: u32) {
    STATUS.with(|s| *s.borrow_mut() = (text.to_string(), color));
}

/// One line of the list: unread dot, number, status, date, start of the message.
fn row_text(t: &Ticket) -> String {
    let dot = if sup::unread(t) { "\u{25cf}  " } else { "      " };
    let date = sup::date_text(&t.created_at);
    format!("{dot}#{}   {}   {}   {}", t.number, t.status.text(), date, t.preview)
}

/// Shows My tickets and waits until it is closed.
pub fn show(inst: HINSTANCE, owner: HWND) {
    DONE.with(|d| d.set(false));
    MODE.with(|m| m.set(Mode::List));
    CURRENT.with(|c| *c.borrow_mut() = None);
    if let Ok(mut f) = FETCHED.lock() {
        *f = None;
    }
    set_status("", MUTED);
    let class = w(CLASS);
    let caption = w(tr("My tickets"));
    // SAFETY: standard window creation and a local modal loop.
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_CONTROLPARENT | WS_EX_DLGMODALFRAME, class.as_ptr(), caption.as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 0, 0, owner, std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        let d = super::style::place_form(hwnd, (600, 540));
        let s = |v: i32| v * d / 96;

        let font = ui_font(d, 14, 400);
        let make = |class: &str, text: &str, style: u32, ex: u32, id: i32, x: i32, y: i32, cx: i32, cy: i32| {
            let c = w(class);
            let t = w(text);
            let h = CreateWindowExW(ex, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, s(x), s(y), s(cx), s(cy), hwnd, id as isize as _, inst, std::ptr::null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let list = make("LISTBOX", "", WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32, WS_EX_CLIENTEDGE, ID_LIST, 24, 92, 552, 340);
        let view = make("EDIT", "", WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32, WS_EX_CLIENTEDGE, ID_VIEW, 24, 92, 552, 300);
        ShowWindow(view, SW_HIDE);
        // Each as wide as its words; Open and Close stay at the right, and
        // Clear gets what is left of the row at most.
        let open_w = button_units(font, d, &[tr_ctx("ticket button\u{4}Open"), tr("Back")], 96);
        let close_w = button_units(font, d, &[tr("Close")], 96);
        let open_x = 576 - close_w - 8 - open_w;
        let clear_w = button_units(font, d, &[tr(sup::CLEAR)], 190).min(open_x - 8 - 24);
        let clear = make("BUTTON", tr(sup::CLEAR), WS_TABSTOP | BS_PUSHBUTTON as u32, 0, ID_CLEAR, 24, 488, clear_w, 32);
        let open = make("BUTTON", tr_ctx("ticket button\u{4}Open"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, 0, ID_OPEN, open_x, 488, open_w, 32);
        let close = make("BUTTON", tr("Close"), WS_TABSTOP | BS_PUSHBUTTON as u32, 0, IDCANCEL, 576 - close_w, 488, close_w, 32);
        CTLS.with(|c| c.set([list, view, open, clear, close]));
        refill(hwnd);

        if !owner.is_null() {
            EnableWindow(owner, 0);
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(list);
        let mut m: MSG = std::mem::zeroed();
        while !DONE.with(|d| d.get()) {
            if GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) <= 0 {
                // WM_QUIT while open: hand it back to the main loop.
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

/// Fills the list from what is stored and goes back to the list view.
unsafe fn refill(hwnd: HWND) {
    let [list, view, open, clear, _] = CTLS.with(|c| c.get());
    let store = load();
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    for t in &store.tickets {
        SendMessageW(list, LB_ADDSTRING, 0, w(&row_text(t)).as_ptr() as LPARAM);
    }
    if !store.tickets.is_empty() {
        SendMessageW(list, LB_SETCURSEL, 0, 0);
    }
    let empty = store.tickets.is_empty();
    ROWS.with(|r| *r.borrow_mut() = store.tickets);
    MODE.with(|m| m.set(Mode::List));
    CURRENT.with(|c| *c.borrow_mut() = None);
    set_status("", MUTED);
    ShowWindow(view, SW_HIDE);
    ShowWindow(list, if empty { SW_HIDE } else { SW_SHOW });
    SetWindowTextW(open, w(tr_ctx("ticket button\u{4}Open")).as_ptr());
    EnableWindow(open, (!empty) as i32);
    EnableWindow(clear, 1);
    InvalidateRect(hwnd, std::ptr::null(), 1);
}

/// Opens the picked ticket: marks its reply as seen and fetches its messages.
unsafe fn open_selected(hwnd: HWND) {
    let [list, view, open, _, _] = CTLS.with(|c| c.get());
    let sel = SendMessageW(list, LB_GETCURSEL, 0, 0);
    let Some(t) = usize::try_from(sel).ok().and_then(|i| ROWS.with(|r| r.borrow().get(i).cloned())) else { return };
    let mut store = load();
    store.mark_seen(&t.id);
    save(&store);
    MODE.with(|m| m.set(Mode::Ticket));
    CURRENT.with(|c| *c.borrow_mut() = Some((t.id.clone(), t.number, t.status.text())));
    set_status(tr("Loading..."), MUTED);
    SetWindowTextW(view, w("").as_ptr());
    ShowWindow(list, SW_HIDE);
    ShowWindow(view, SW_SHOW);
    SetWindowTextW(open, w(tr("Back")).as_ptr());
    SetFocus(view);
    if let Ok(mut f) = FETCHED.lock() {
        *f = None;
    }
    let body = sup::messages_body(&t.id, &t.token);
    let id = t.id;
    let started = std::thread::Builder::new().name("tickets".into()).stack_size(256 * 1024).spawn(move || {
        let messages = http::post_json(sup::RELAY_BASE.trim_start_matches("https://"), "/v1/tickets/messages", &body, FETCH_TIMEOUT)
            .filter(|(status, _)| *status == 200)
            .and_then(|(_, text)| sup::parse_messages(&text))
            .map(|(m, _more)| m);
        if messages.is_none() {
            super::report::failed("A support ticket couldn't be opened", 0);
        }
        if let Ok(mut f) = FETCHED.lock() {
            *f = Some((id, messages));
        }
    });
    if started.is_err() {
        if let Ok(mut f) = FETCHED.lock() {
            *f = Some((String::new(), None));
        }
        // The id never matches; show the failure directly.
        set_status(tr("Couldn't load this ticket. Try again later."), RED);
    }
    SetTimer(hwnd, TIMER, 150, None);
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// The fetch finished (called from the timer).
unsafe fn fetched(hwnd: HWND, id: String, messages: Option<Vec<Message>>) {
    KillTimer(hwnd, TIMER);
    let current = CURRENT.with(|c| c.borrow().as_ref().map(|(i, _, _)| i.clone()));
    // Opened another one (or went back) meanwhile: this answer is stale.
    if current.as_deref() != Some(id.as_str()) {
        return;
    }
    let [_, view, _, _, _] = CTLS.with(|c| c.get());
    match messages {
        Some(m) => {
            set_status("", MUTED);
            let text = sup::render_thread(&m, &|at| local_time_text(at));
            SetWindowTextW(view, w(&text).as_ptr());
        }
        None => set_status(tr("Couldn't load this ticket. Try again later."), RED),
    }
    InvalidateRect(hwnd, std::ptr::null(), 0);
}

/// "Clear my support data" after a confirmation (No is the default).
unsafe fn clear(hwnd: HWND) {
    let text = w(tr(sup::CLEAR_CONFIRM));
    let title = w(tr(sup::CLEAR));
    if MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | super::dialogs::mb_rtl()) != IDYES {
        return;
    }
    secret_store::delete();
    super::support::forget_draft();
    super::supportlater::forget();
    refill(hwnd);
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER if wp == TIMER => {
            let answer = FETCHED.lock().ok().and_then(|mut f| f.take());
            if let Some((id, messages)) = answer {
                fetched(hwnd, id, messages);
            }
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as i32;
            match id {
                ID_LIST if code == LBN_DBLCLK => open_selected(hwnd),
                ID_OPEN | IDOK => match MODE.with(|m| m.get()) {
                    Mode::List => open_selected(hwnd),
                    Mode::Ticket => refill(hwnd),
                },
                ID_CLEAR => clear(hwnd),
                IDCANCEL => DONE.with(|d| d.set(true)),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DONE.with(|d| d.set(true));
            0
        }
        WM_NOTIFY => button_draw(lp, ID_OPEN).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp)),
        // A read-only EDIT asks as a static control, and would turn grey.
        WM_CTLCOLORSTATIC => {
            SetTextColor(wp as HDC, TEXT);
            SetBkColor(wp as HDC, CARD);
            GetStockObject(WHITE_BRUSH) as LRESULT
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
    let s = |v: i32| v * d / 96;
    let line = |y: i32, h: i32| RECT { left: s(24), top: s(y), right: rc.right - s(24), bottom: s(y + h) };
    c.fill(rc, PANEL);
    match (MODE.with(|m| m.get()), CURRENT.with(|cur| cur.borrow().clone())) {
        (Mode::Ticket, Some((_, number, status))) => {
            c.text(c.title, TEXT, line(20, 36), &trf("Ticket #{0}", &[&number]), 0);
            c.text(c.body, MUTED, line(58, 24), status, 0);
            c.text(c.body, TEXT, line(400, 24), tr(sup::REPLY_BY_EMAIL), 0);
            let (text, color) = STATUS.with(|st| st.borrow().clone());
            c.text(c.body, color, line(432, 40), &text, DT_WORDBREAK | DT_END_ELLIPSIS);
        }
        _ => {
            c.text(c.title, TEXT, line(20, 36), tr("My tickets"), 0);
            let empty = ROWS.with(|r| r.borrow().is_empty());
            if empty {
                c.text(c.body, MUTED, line(100, 24), tr(sup::TICKETS_EMPTY), 0);
            } else {
                c.text(c.body, MUTED, line(58, 24), tr("Double-click a ticket to read it."), 0);
                let unread = ROWS.with(|r| r.borrow().iter().filter(|t| sup::unread(t)).count());
                c.text(c.small, MUTED, line(440, 24), &trn("{0} unread", "{0} unread", unread as u64), 0);
            }
        }
    }
    c.end(hdc);
    EndPaint(hwnd, &ps);
}

/// For the badge: how many tickets have a reply that hasn't been opened.
pub fn unread_count() -> usize {
    load().unread_count()
}

/// Whether a status call is worth making now, and the tickets to ask about.
pub fn refresh_request() -> Option<String> {
    let store = load();
    let set = store.refresh_set(now_secs());
    if set.is_empty() {
        None
    } else {
        Some(sup::list_body(&set))
    }
}

/// Applies a status answer to the stored list. Returns the unread count.
pub fn apply_status(items: &[sup::ListItem]) -> usize {
    let mut store = load();
    store.apply(items);
    save(&store);
    store.unread_count()
}

/// Posts the status call (worker thread only). None on any failure.
pub fn fetch_status(body: &str) -> Option<Vec<sup::ListItem>> {
    http::post_json(sup::RELAY_BASE.trim_start_matches("https://"), "/v1/tickets", body, FETCH_TIMEOUT)
        .filter(|(status, _)| *status == 200)
        .and_then(|(_, text)| sup::parse_list(&text))
}
