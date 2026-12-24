//! The list of screens on the left, and the icons drawn in it.

use super::*;

/// Hover on the left list, in the Mecres purples: a lilac wash and outline.
pub(super) const NAV_HOVER: u32 = 0x00FE_E9ED;

pub(super) const NAV_HOVER_LINE: u32 = 0x00FD_B5C4;

pub(super) const NAV_HOVER_TEXT: u32 = 0x00D9_286D;

/// Icon outline: the Mecres purple (#7c3aed).
pub(super) const ICON_STROKE: u32 = 0x00ED_3A7C;

/// Icon fill: the lilac of the logo's inner ring (#c4b5fd).
pub(super) const ICON_FILL: u32 = 0x00FD_B5C4;

/// A row of the left list, when `count` rows share `avail` pixels.
pub(super) fn nav_item_height(avail: i32, count: i32, d: i32) -> i32 {
    (avail / count.max(1)).clamp(NAV_ITEM_MIN * d / 96, NAV_ITEM * d / 96)
}

/// The pointer moved over the left list (`at`) or left it (`None`).
pub(super) unsafe fn nav_hover(nav: HWND, at: Option<LPARAM>) {
    let hot = at.map_or(-1, |lp| {
        let r = SendMessageW(nav, LB_ITEMFROMPOINT, 0, lp) as u32;
        let i = (r & 0xFFFF) as usize;
        let screen = NAV.with(|n| matches!(n.borrow().get(i), Some(Some(_))));
        if r >> 16 == 0 && screen { i as i32 } else { -1 }
    });
    if NAV_HOT.with(|h| h.replace(hot)) != hot {
        InvalidateRect(nav, std::ptr::null(), 0);
        if at.is_some() {
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: nav, dwHoverTime: 0 };
            TrackMouseEvent(&mut t);
        }
    }
}

pub(super) unsafe fn draw_nav_item(di: &DRAWITEMSTRUCT) {
    if di.itemID == u32::MAX {
        return;
    }
    let item = NAV.with(|n| n.borrow().get(di.itemID as usize).copied());
    let Some(Some(page)) = item else {
        let bg = CreateSolidBrush(WINDOW_BG);
        FillRect(di.hDC, &di.rcItem, bg);
        DeleteObject(bg);
        return;
    };
    let dc = di.hDC;
    let r = di.rcItem;
    let d = GetDpiForWindow(di.hwndItem).max(96) as i32;
    let s = |v: i32| v * d / 96;
    let bg = CreateSolidBrush(WINDOW_BG);
    FillRect(dc, &r, bg);
    DeleteObject(bg);
    let selected = di.itemState & ODS_SELECTED != 0;
    let inner = RECT { left: r.left, top: r.top + s(2), right: r.right, bottom: r.bottom - s(2) };
    let hot = !selected && NAV_HOT.with(|h| h.get()) == di.itemID as i32;
    if hot {
        let b = CreateSolidBrush(NAV_HOVER);
        let p = CreatePen(PS_SOLID, 1, NAV_HOVER_LINE);
        let ob = SelectObject(dc, b);
        let op = SelectObject(dc, p);
        RoundRect(dc, inner.left, inner.top, inner.right, inner.bottom, s(8), s(8));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }
    if selected {
        let b = CreateSolidBrush(NAV_SELECTED);
        let p = CreatePen(PS_SOLID, 1, NAV_SELECTED);
        let ob = SelectObject(dc, b);
        let op = SelectObject(dc, p);
        RoundRect(dc, inner.left, inner.top, inner.right, inner.bottom, s(8), s(8));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
        // The blue marker on the left of the chosen screen.
        let mid = (inner.top + inner.bottom) / 2;
        let bar = CreateSolidBrush(ACCENT);
        let p = CreatePen(PS_SOLID, 1, ACCENT);
        let ob = SelectObject(dc, bar);
        let op = SelectObject(dc, p);
        RoundRect(dc, inner.left, mid - s(12), inner.left + s(4), mid + s(12), s(4), s(4));
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(bar);
        DeleteObject(p);
    }
    let icon = s(NAV_ICON);
    draw_icon(dc, page, inner.left + s(14), (inner.top + inner.bottom - icon) / 2, icon);
    let font = ui_font(d, NAV_FONT, if selected { 600 } else { 400 });
    let of = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, if hot { NAV_HOVER_TEXT } else { TEXT });
    let mut tr = RECT { left: inner.left + s(14) + icon + s(12), top: inner.top, right: inner.right - s(4), bottom: inner.bottom };
    let mut t: Vec<u16> = PAGES.get(page).copied().unwrap_or("").encode_utf16().collect();
    DrawTextW(dc, t.as_mut_ptr(), t.len() as i32, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
    SelectObject(dc, of);
    DeleteObject(font);
    if di.itemState & ODS_FOCUS != 0 && GetFocus() == di.hwndItem {
        DrawFocusRect(dc, &inner);
    }
}

/// The duotone icons (Mecres purple outline, lilac fill), drawn with
/// GDI. No emoji or symbol characters are used as icons anywhere (Arif,
/// 21 Dec). Help is the headset used by Battery Doctor and Family Den.
pub unsafe fn draw_icon(dc: HDC, page: usize, x: i32, y: i32, size: i32) {
    let u = |v: f64| (v * size as f64 / 16.0).round() as i32;
    let pen = CreatePen(PS_SOLID, (size / 10).max(1), ICON_STROKE);
    let fill = CreateSolidBrush(ICON_FILL);
    let solid = CreateSolidBrush(ICON_STROKE);
    let op = SelectObject(dc, pen);
    let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
    let with = |brush: HGDIOBJ, f: &dyn Fn()| {
        let old = SelectObject(dc, brush);
        f();
        SelectObject(dc, old);
    };
    // A rounded rectangle, filled lilac when `f` is set.
    let rect = |l: f64, t: f64, r: f64, b: f64, f: bool| {
        let brush = if f { fill } else { GetStockObject(NULL_BRUSH) };
        with(brush, &|| {
            RoundRect(dc, x + u(l), y + u(t), x + u(r), y + u(b), u(2.0), u(2.0));
        });
    };
    let line = |pts: &[(f64, f64)]| {
        if let Some((fx, fy)) = pts.first() {
            MoveToEx(dc, x + u(*fx), y + u(*fy), std::ptr::null_mut());
            for (px, py) in &pts[1..] {
                LineTo(dc, x + u(*px), y + u(*py));
            }
        }
    };
    let circle = |cx: f64, cy: f64, r: f64, f: bool| {
        let brush = if f { fill } else { GetStockObject(NULL_BRUSH) };
        with(brush, &|| {
            Ellipse(dc, x + u(cx - r), y + u(cy - r), x + u(cx + r), y + u(cy + r));
        });
    };
    let dot = |cx: f64, cy: f64, r: f64| {
        with(solid, &|| {
            Ellipse(dc, x + u(cx - r), y + u(cy - r), x + u(cx + r), y + u(cy + r));
        });
    };
    match page {
        P_OVERVIEW => {
            rect(1.5, 1.5, 7.0, 7.0, true);
            rect(9.0, 1.5, 14.5, 7.0, false);
            rect(1.5, 9.0, 7.0, 14.5, false);
            rect(9.0, 9.0, 14.5, 14.5, true);
        }
        P_ACTIVITY => {
            // A bell: filled body, rim and clapper.
            let body = [(4.0, 11.0), (4.0, 6.5), (5.2, 3.8), (8.0, 2.5), (10.8, 3.8), (12.0, 6.5), (12.0, 11.0)];
            let pts: Vec<POINT> = body.iter().map(|(px, py)| POINT { x: x + u(*px), y: y + u(*py) }).collect();
            with(fill, &|| {
                Polygon(dc, pts.as_ptr(), pts.len() as i32);
            });
            line(&[(2.5, 11.0), (13.5, 11.0)]);
            line(&[(6.5, 13.5), (9.5, 13.5)]);
            line(&[(8.0, 1.0), (8.0, 2.5)]);
        }
        P_MEMORY => {
            rect(1.0, 4.0, 15.0, 10.5, true);
            for i in 0..4 {
                let xx = 3.5 + i as f64 * 3.0;
                line(&[(xx, 10.5), (xx, 13.0)]);
            }
            line(&[(4.0, 7.2), (6.0, 7.2)]);
            line(&[(10.0, 7.2), (12.0, 7.2)]);
        }
        P_CPU => {
            rect(3.5, 3.5, 12.5, 12.5, true);
            rect(6.2, 6.2, 9.8, 9.8, false);
            for v in [6.0, 10.0] {
                line(&[(v, 1.0), (v, 3.5)]);
                line(&[(v, 12.5), (v, 15.0)]);
                line(&[(1.0, v), (3.5, v)]);
                line(&[(12.5, v), (15.0, v)]);
            }
        }
        P_GPU => {
            // A graphics card: the board, its fan and the bracket.
            rect(1.0, 4.0, 15.0, 11.5, true);
            circle(10.0, 7.8, 2.4, false);
            line(&[(4.0, 6.5), (4.0, 9.0)]);
            line(&[(6.0, 6.5), (6.0, 9.0)]);
            line(&[(3.5, 11.5), (3.5, 14.0)]);
        }
        P_NETWORK => {
            line(&[(5.0, 13.0), (5.0, 3.0)]);
            line(&[(2.5, 5.5), (5.0, 3.0), (7.5, 5.5)]);
            line(&[(11.0, 3.0), (11.0, 13.0)]);
            line(&[(8.5, 10.5), (11.0, 13.0), (13.5, 10.5)]);
        }
        P_DISKS => {
            rect(1.0, 4.5, 15.0, 11.5, true);
            line(&[(3.5, 8.0), (7.5, 8.0)]);
            dot(11.8, 8.0, 0.9);
        }
        P_DISPLAY => {
            rect(1.0, 2.0, 15.0, 11.5, true);
            rect(10.0, 4.0, 13.0, 9.5, false);
            line(&[(5.5, 14.0), (10.5, 14.0)]);
            line(&[(8.0, 11.5), (8.0, 14.0)]);
        }
        P_HELP => {
            // The support-agent headset: band over the head, two filled
            // ear cups and the microphone arm.
            let old = SetArcDirection(dc, AD_CLOCKWISE);
            Arc(dc, x + u(3.0), y + u(2.0), x + u(13.0), y + u(12.0), x + u(3.0), y + u(7.5), x + u(13.0), y + u(7.5));
            SetArcDirection(dc, old);
            rect(1.5, 7.0, 4.5, 11.5, true);
            rect(11.5, 7.0, 14.5, 11.5, true);
            line(&[(13.0, 11.5), (13.0, 13.5), (9.5, 14.5)]);
            dot(8.5, 14.5, 1.0);
        }
        P_ABOUT => {
            circle(8.0, 8.0, 6.5, true);
            line(&[(8.0, 7.2), (8.0, 11.2)]);
            dot(8.0, 4.9, 0.7);
        }
        _ => {
            // Settings: two sliders with lilac knobs.
            line(&[(2.0, 5.0), (14.0, 5.0)]);
            line(&[(2.0, 11.0), (14.0, 11.0)]);
            circle(6.0, 5.0, 2.2, true);
            circle(10.5, 11.0, 2.2, true);
        }
    }
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(pen);
    DeleteObject(fill);
    DeleteObject(solid);
}

pub(super) unsafe fn rounded(dc: HDC, r: RECT, color: u32, radius: i32) {
    let b = CreateSolidBrush(color);
    let p = CreatePen(PS_SOLID, 1, color);
    let ob = SelectObject(dc, b);
    let op = SelectObject(dc, p);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(b);
    DeleteObject(p);
}

pub(super) unsafe fn filled<const N: usize>(dc: HDC, pts: [POINT; N], color: u32) {
    let b = CreateSolidBrush(color);
    let p = CreatePen(PS_SOLID, 1, color);
    let ob = SelectObject(dc, b);
    let op = SelectObject(dc, p);
    Polygon(dc, pts.as_ptr(), N as i32);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(b);
    DeleteObject(p);
}
