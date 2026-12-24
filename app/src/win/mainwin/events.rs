//! Mouse, keyboard and window messages of the main window.

use super::*;

/// Something a key or click on a list asks for.
pub enum ListEvent {
    /// Del or Shift+Del on the Memory or CPU screen.
    Kill(KillAction),
    /// The key was used; there is nothing more to do.
    Nothing,
    /// Turn a drive on or off (its check box was clicked, or Space).
    ToggleDrive(usize),
    /// Open (Some(true)), close (Some(false)) or flip (None) a Memory group.
    Group(usize, Option<bool>),
    /// Open the picked folder (Enter).
    OpenFolder,
    /// Up one folder (Backspace).
    FolderUp,
}

/// Looks at a message before the dialog manager does. Returns what it asks
/// for, and whether to stop the message there.
///
/// # Safety
/// `m` is a message just taken from the queue.
pub unsafe fn pretranslate(m: &MSG) -> Option<(ListEvent, bool)> {
    let main = OPEN.with(|o| o.get());
    if main.is_null() || (m.hwnd != main && IsChild(main, m.hwnd) == 0) {
        return None;
    }
    let [mem, cpu, drives, folders] = LISTS.with(|l| l.get());
    let page = current_page();
    let d = content_dpi(main);
    pointer(m, page, mem, cpu);
    match m.message {
        WM_KEYDOWN => {
            let vk = m.wParam as u16;
            // Up/right/plus and down/left/minus step the number in focus.
            if page == P_SETTINGS {
                let id = GetDlgCtrlID(GetFocus());
                let up = match vk {
                    VK_UP | VK_ADD | VK_OEM_PLUS => Some(true),
                    VK_DOWN | VK_SUBTRACT | VK_OEM_MINUS => Some(false),
                    _ => None,
                };
                if let (Some(i), Some(up)) = (STEPPED.iter().position(|e| *e == id), up) {
                    let button = STEP_BASE + 2 * i as i32 + up as i32;
                    SendMessageW(GetParent(m.hwnd), WM_COMMAND, button as usize, 0);
                    return Some((ListEvent::Nothing, true));
                }
            }
            let down = |k: u16| GetKeyState(k as i32) < 0;
            if vk == VK_DELETE && matches!(page, P_MEMORY | P_CPU | P_NETWORK) {
                // Not while typing in a box.
                let mut cls = [0u16; 16];
                let n = GetClassNameW(GetFocus(), cls.as_mut_ptr(), cls.len() as i32);
                if String::from_utf16_lossy(&cls[..n.max(0) as usize]).eq_ignore_ascii_case("Edit") {
                    return None;
                }
                let a = tasks::shortcut(true, down(VK_SHIFT), down(VK_CONTROL) || down(VK_MENU))?;
                return Some((ListEvent::Kill(a), true));
            }
            let sel = || {
                let i = SendMessageW(m.hwnd, LB_GETCURSEL, 0, 0);
                (i >= 0).then_some(i as usize)
            };
            if m.hwnd == drives && vk == VK_SPACE {
                return sel().map(|i| (ListEvent::ToggleDrive(i), true));
            }
            if m.hwnd == mem && matches!(vk, VK_RETURN | VK_LEFT | VK_RIGHT) {
                let open = match vk {
                    VK_LEFT => Some(false),
                    VK_RIGHT => Some(true),
                    _ => None,
                };
                return sel().map(|i| (ListEvent::Group(i, open), true));
            }
            if m.hwnd == folders && vk == VK_RETURN {
                return Some((ListEvent::OpenFolder, true));
            }
            if m.hwnd == folders && vk == VK_BACK {
                return Some((ListEvent::FolderUp, true));
            }
            None
        }
        WM_LBUTTONDOWN if m.hwnd == drives || m.hwnd == mem => {
            let x = (m.lParam & 0xFFFF) as i16 as i32;
            let r = SendMessageW(m.hwnd, LB_ITEMFROMPOINT, 0, m.lParam);
            if (r >> 16) & 0xFFFF != 0 {
                return None; // Below the last row.
            }
            let i = (r & 0xFFFF) as usize;
            if m.hwnd == drives && x < 40 * d / 96 {
                // The click still picks the row; the box flips too.
                return Some((ListEvent::ToggleDrive(i), false));
            }
            if m.hwnd == mem && x < 32 * d / 96 {
                let data = SendMessageW(m.hwnd, LB_GETITEMDATA, i, 0);
                if data & ROW_GROUP != 0 {
                    return Some((ListEvent::Group(i, None), false));
                }
            }
            None
        }
        _ => None,
    }
}

/// Watches the pointer: resting on a process row shows its publisher and
/// path; being over a display choice previews it. Nothing runs unless the
/// pointer moves.
pub(super) unsafe fn pointer(m: &MSG, page: usize, mem: HWND, cpu: HWND) {
    let track = |flags| {
        let mut t = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: flags,
            hwndTrack: m.hwnd,
            dwHoverTime: u32::MAX, // HOVER_DEFAULT
        };
        TrackMouseEvent(&mut t);
    };
    let on_list = m.hwnd == mem || m.hwnd == cpu || m.hwnd == NET.with(|n| n.get());
    if matches!(m.message, WM_MOUSEMOVE | WM_MOUSELEAVE) && GetDlgCtrlID(m.hwnd) == ID_NAV {
        nav_hover(m.hwnd, (m.message == WM_MOUSEMOVE).then_some(m.lParam));
    }
    match m.message {
        WM_MOUSEMOVE if on_list => {
            proctip::moved(m.hwnd);
            track(TME_HOVER | TME_LEAVE);
        }
        WM_MOUSEHOVER if on_list => proctip::show(m.hwnd),
        WM_MOUSELEAVE if on_list => proctip::hide(),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MOUSEWHEEL | WM_KEYDOWN => proctip::hide(),
        WM_MOUSEMOVE if page == P_DISPLAY => {
            hover_choice();
            track(TME_LEAVE);
        }
        WM_MOUSELEAVE if page == P_DISPLAY => hover_choice(),
        _ => {}
    }
}

/// Notes which display choice the pointer is over, and repaints the preview
/// only when that changes.
pub(super) unsafe fn hover_choice() {
    let panel = PANEL_HWND.with(|p| p.get());
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    let under = WindowFromPoint(p);
    let mut over = None;
    if under == panel || IsChild(panel, under) != 0 {
        ScreenToClient(panel, &mut p);
        over = CHOICES.with(|c| c.get()).iter().position(|r| PtInRect(r, p) != 0);
    }
    if HOVERED.with(|h| h.replace(over)) != over {
        InvalidateRect(panel, &PREVIEW.with(|r| r.get()), 0);
    }
}

pub(super) unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(r) = caption_msg(hwnd, msg, wp, lp) {
        return r;
    }
    match msg {
        WM_SIZE => {
            proctip::hide();
            invalidate_caption(hwnd);
            crate::win::ui_event(crate::win::UiEvent::Resize);
            0
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            crate::win::ui_event(crate::win::UiEvent::Command(id, code));
            0
        }
        WM_MEASUREITEM => {
            let mi = &mut *(lp as *mut MEASUREITEMSTRUCT);
            let gap = NAV.with(|n| n.borrow().get(mi.itemID as usize).is_some_and(|x| x.is_none()));
            mi.itemHeight = if gap { 1 } else { (NAV_ITEM as u32 * GetDpiForWindow(hwnd).max(96)) / 96 };
            1
        }
        WM_DRAWITEM => {
            let di = &*(lp as *const DRAWITEMSTRUCT);
            if di.CtlID == ID_NAV as u32 {
                draw_nav_item(di);
                return 1;
            }
            0
        }
        WM_CTLCOLORLISTBOX => {
            if lp as HWND == GetDlgItem(hwnd, ID_NAV) {
                return nav_brush() as LRESULT;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            crate::win::ui_event(crate::win::UiEvent::Dpi);
            0
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp as *mut MINMAXINFO);
            let d = GetDpiForWindow(hwnd).max(96) as i32;
            // Never bigger than the screen, or part of the window couldn't be seen.
            let wa = work_area();
            mm.ptMinTrackSize = POINT { x: (1000 * d / 96).min(wa.right - wa.left), y: (620 * d / 96).min(wa.bottom - wa.top) };
            0
        }
        WM_DESTROY => {
            proctip::hide();
            PROC_ROWS.with(|p| *p.borrow_mut() = Default::default());
            HOVERED.with(|h| h.set(None));
            OPEN.with(|o| o.set(std::ptr::null_mut()));
            LISTS.with(|l| l.set([std::ptr::null_mut(); 4]));
            crate::win::ui_event(crate::win::UiEvent::Closed);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub(super) fn nav_brush() -> HBRUSH {
    use std::sync::OnceLock;
    static B: OnceLock<usize> = OnceLock::new();
    // SAFETY: one brush for the whole run.
    *B.get_or_init(|| unsafe { CreateSolidBrush(WINDOW_BG) } as usize) as HBRUSH
}

pub(super) fn brush(color: u32) -> HBRUSH {
    use std::sync::OnceLock;
    static PANEL_B: OnceLock<usize> = OnceLock::new();
    static CARD_B: OnceLock<usize> = OnceLock::new();
    // SAFETY: two brushes for the whole run.
    let cell = if color == CARD { &CARD_B } else { &PANEL_B };
    *cell.get_or_init(|| unsafe { CreateSolidBrush(color) } as usize) as HBRUSH
}

pub(super) unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            crate::win::ui_event(crate::win::UiEvent::Command(id, code));
            0
        }
        WM_MEASUREITEM => {
            let mi = &mut *(lp as *mut MEASUREITEMSTRUCT);
            mi.itemHeight = (row_height(mi.CtlID as i32) * content_dpi(hwnd) / 96) as u32;
            1
        }
        WM_DRAWITEM => {
            draw_row(&*(lp as *const DRAWITEMSTRUCT));
            1
        }
        WM_CONTEXTMENU => {
            // Right-click on the Memory or CPU list: pick the row under the
            // pointer, then show End task / Kill process / Kill process tree.
            let list = wp as HWND;
            let [mem, cpu, _, _] = LISTS.with(|l| l.get());
            if list.is_null() || (list != mem && list != cpu && list != NET.with(|n| n.get())) {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            if lp == -1 {
                // From the keyboard: under the picked row.
                let i = SendMessageW(list, LB_GETCURSEL, 0, 0);
                let mut r: RECT = std::mem::zeroed();
                if i < 0 || SendMessageW(list, LB_GETITEMRECT, i as usize, &mut r as *mut RECT as LPARAM) < 0 {
                    return 0;
                }
                p = POINT { x: r.left + 24, y: r.bottom };
                ClientToScreen(list, &mut p);
            } else {
                let mut c = p;
                ScreenToClient(list, &mut c);
                let hit = SendMessageW(list, LB_ITEMFROMPOINT, 0, (((c.y as u16) as isize) << 16) | (c.x as u16) as isize);
                if (hit >> 16) & 0xFFFF != 0 {
                    return 0;
                }
                SendMessageW(list, LB_SETCURSEL, (hit & 0xFFFF) as usize, 0);
            }
            crate::win::ui_event(crate::win::UiEvent::ProcMenu(p.x, p.y));
            0
        }
        // The two rating buttons get a coloured face; Activity's tabs and
        // buttons are drawn in the app's own style.
        WM_NOTIFY => {
            let sug = matches!((*(lp as *const NMHDR)).idFrom as i32, ID_SUGGEST1 | ID_SUGGEST2);
            rating_draw(lp, ID_LIKE, ID_DISLIKE)
                .or_else(|| activitypage::segment_draw(lp))
                .or_else(|| if sug { button_draw(lp, ID_SUGGEST1) } else { None })
                .unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let dc = wp as HDC;
            let flags = GetWindowLongPtrW(lp as HWND, GWLP_USERDATA);
            let bg = if flags & 1 != 0 { CARD } else { PANEL };
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, if flags & 2 != 0 { MUTED } else { TEXT });
            SetBkColor(dc, bg);
            brush(bg) as LRESULT
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xFFFF) as i16 as i32;
            let d = GetDpiForWindow(hwnd).max(96) as i32;
            crate::win::ui_event(crate::win::UiEvent::Scroll(-delta * 60 * d / 96 / 120));
            0
        }
        WM_VSCROLL => {
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_ALL;
            GetScrollInfo(hwnd, SB_VERT, &mut si);
            let d = GetDpiForWindow(hwnd).max(96) as i32;
            let pos = match (wp & 0xFFFF) as i32 {
                x if x == SB_LINEUP => si.nPos - 40 * d / 96,
                x if x == SB_LINEDOWN => si.nPos + 40 * d / 96,
                x if x == SB_PAGEUP => si.nPos - si.nPage as i32,
                x if x == SB_PAGEDOWN => si.nPos + si.nPage as i32,
                x if x == SB_THUMBTRACK || x == SB_THUMBPOSITION => si.nTrackPos,
                x if x == SB_TOP => 0,
                x if x == SB_BOTTOM => si.nMax,
                _ => si.nPos,
            };
            crate::win::ui_event(crate::win::UiEvent::ScrollTo(pos));
            0
        }
        WM_LBUTTONDOWN => {
            let p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            match hit(hwnd, p) {
                Some(Hit::Page(page)) => crate::win::ui_event(crate::win::UiEvent::Nav(page)),
                Some(Hit::Graph) => crate::win::ui_event(crate::win::UiEvent::ToggleGraph),
                Some(Hit::Elevate) => crate::win::ui_event(crate::win::UiEvent::Elevate),
                None => {}
            }
            0
        }
        WM_SETCURSOR => {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            ScreenToClient(hwnd, &mut p);
            if (lp & 0xFFFF) as u32 == HTCLIENT && hit(hwnd, p).is_some() {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
