//! The window's own title bar: its logo, name and three buttons.

use super::*;

/// What is at a point of the title bar, as the hit-test code Windows acts
/// on (so dragging, snapping, the system menu and snap layouts still work).
pub(super) fn caption_hit(x: i32, width: i32, d: i32) -> u32 {
    let s = |v: i32| v * d / 96;
    let btn = s(CAP_BTN_W);
    if x >= width - btn {
        HTCLOSE
    } else if x >= width - 2 * btn {
        HTMAXBUTTON
    } else if x >= width - 3 * btn {
        HTMINBUTTON
    } else if x < s(12 + CAP_ICON + 4) {
        HTSYSMENU
    } else {
        HTCAPTION
    }
}

pub(super) fn is_cap_button(code: u32) -> bool {
    matches!(code, HTMINBUTTON | HTMAXBUTTON | HTCLOSE)
}

pub(super) unsafe fn invalidate_caption(hwnd: HWND) {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut r);
    r.bottom = CAP_H * GetDpiForWindow(hwnd).max(96) as i32 / 96;
    InvalidateRect(hwnd, &r, 0);
}

pub(super) unsafe fn paint_caption(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let d = GetDpiForWindow(hwnd).max(96) as i32;
    let s = |v: i32| v * d / 96;
    let bar = RECT { left: 0, top: 0, right: rc.right, bottom: s(CAP_H) };
    if bar.right > 0 {
        let c = Canvas::begin(hdc, bar, d);
        c.fill(bar, WINDOW_BG);
        let ink = if GetForegroundWindow() == hwnd { TEXT } else { MUTED };
        let size = s(CAP_ICON);
        let icon = crate::win::util::app_icon(size, size, false);
        if !icon.is_null() {
            DrawIconEx(c.dc, s(12), (bar.bottom - size) / 2, icon, size, size, 0, std::ptr::null_mut(), DI_NORMAL);
            DestroyIcon(icon);
        }
        let font = ui_font(d, CAP_FONT, 400);
        let title = RECT { left: s(12) + size + s(12), top: 0, right: bar.right - 3 * s(CAP_BTN_W), bottom: bar.bottom };
        c.text(font, ink, title, "Mecres Resource Monitor", DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        DeleteObject(font);
        let hot = CAP_HOT.with(|h| h.get());
        for (i, code) in [HTMINBUTTON, HTMAXBUTTON, HTCLOSE].into_iter().enumerate() {
            let left = bar.right - (3 - i as i32) * s(CAP_BTN_W);
            let b = RECT { left, top: 0, right: left + s(CAP_BTN_W), bottom: bar.bottom };
            let mut glyph = ink;
            if hot == code {
                let close = code == HTCLOSE;
                c.fill(b, if close { RED } else { BORDER });
                glyph = if close { CARD } else { TEXT };
            }
            // Windows' own 10 px glyphs, half again as large.
            let (cx, cy, k) = ((b.left + b.right) / 2, bar.bottom / 2, s(15) / 2);
            let pen = CreatePen(PS_SOLID, s(1).max(1), glyph);
            let op = SelectObject(c.dc, pen);
            let ob = SelectObject(c.dc, GetStockObject(NULL_BRUSH));
            let line = |a: i32, b_: i32, x: i32, y: i32| {
                MoveToEx(c.dc, a, b_, std::ptr::null_mut());
                LineTo(c.dc, x, y);
            };
            match code {
                HTMINBUTTON => line(cx - k, cy, cx + k + 1, cy),
                HTMAXBUTTON if IsZoomed(hwnd) != 0 => {
                    // Two overlapping squares: restore.
                    let o = s(3);
                    Rectangle(c.dc, cx - k, cy - k + o, cx + k - o, cy + k);
                    line(cx - k + o, cy - k, cx + k, cy - k);
                    line(cx + k - 1, cy - k, cx + k - 1, cy + k - o);
                }
                HTMAXBUTTON => {
                    Rectangle(c.dc, cx - k, cy - k, cx + k, cy + k);
                }
                _ => {
                    line(cx - k, cy - k, cx + k, cy + k);
                    line(cx + k - 1, cy - k, cx - k - 1, cy + k);
                }
            }
            SelectObject(c.dc, op);
            SelectObject(c.dc, ob);
            DeleteObject(pen);
        }
        c.end(hdc);
    }
    EndPaint(hwnd, &ps);
}

/// The title bar's messages; None for any other.
pub(super) unsafe fn caption_msg(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let d = GetDpiForWindow(hwnd).max(96) as i32;
    match msg {
        // Windows' frame on the sides and bottom; no caption of its own.
        WM_NCCALCSIZE if wp != 0 => {
            let p = &mut *(lp as *mut NCCALCSIZE_PARAMS);
            let top = p.rgrc[0].top;
            let r = DefWindowProcW(hwnd, msg, wp, lp);
            // Maximized, a window reaches past the screen by its frame.
            let over = if IsZoomed(hwnd) != 0 {
                GetSystemMetricsForDpi(SM_CYSIZEFRAME, d as u32) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, d as u32)
            } else {
                0
            };
            p.rgrc[0].top = top + over;
            Some(r)
        }
        WM_NCHITTEST => {
            let def = DefWindowProcW(hwnd, msg, wp, lp);
            if def != HTCLIENT as LRESULT {
                return Some(def);
            }
            let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            ScreenToClient(hwnd, &mut p);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let edge = 6 * d / 96;
            let code = if IsZoomed(hwnd) == 0 && p.y < edge {
                if p.x < edge * 2 { HTTOPLEFT } else if p.x >= rc.right - edge * 2 { HTTOPRIGHT } else { HTTOP }
            } else if p.y < CAP_H * d / 96 {
                caption_hit(p.x, rc.right, d)
            } else {
                HTCLIENT
            };
            Some(code as LRESULT)
        }
        WM_NCMOUSEMOVE => {
            let code = if is_cap_button(wp as u32) { wp as u32 } else { 0 };
            if CAP_HOT.with(|h| h.replace(code)) != code {
                invalidate_caption(hwnd);
            }
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
            None
        }
        WM_NCMOUSELEAVE | WM_MOUSEMOVE => {
            CAP_DOWN.with(|c| c.set(0));
            if CAP_HOT.with(|h| h.replace(0)) != 0 {
                invalidate_caption(hwnd);
            }
            None
        }
        // Our buttons: Windows must not draw its old ones over them.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_cap_button(wp as u32) => {
            CAP_DOWN.with(|c| c.set(wp as u32));
            Some(0)
        }
        WM_NCLBUTTONUP if is_cap_button(wp as u32) => {
            if CAP_DOWN.with(|c| c.replace(0)) == wp as u32 {
                let cmd = match wp as u32 {
                    HTMINBUTTON => SC_MINIMIZE,
                    HTCLOSE => SC_CLOSE,
                    _ if IsZoomed(hwnd) != 0 => SC_RESTORE,
                    _ => SC_MAXIMIZE,
                };
                CAP_HOT.with(|h| h.set(0));
                PostMessageW(hwnd, WM_SYSCOMMAND, cmd as WPARAM, 0);
            }
            Some(0)
        }
        WM_ACTIVATE => {
            if wp & 0xFFFF == 0 {
                proctip::hide();
            }
            invalidate_caption(hwnd);
            None
        }
        WM_PAINT => {
            paint_caption(hwnd);
            Some(0)
        }
        _ => None,
    }
}
