//! The Activity screen: where its parts go, the graph with growing layers,
//! and how its tabs and range buttons look.
//!
//! The numbers and texts come from `monitor_core::chart`; this module only
//! places and draws them. The tabs, list, details and buttons are real
//! Windows controls (made in `mainwin`), so the keyboard and screen readers
//! work. The main button sits under the details and is always visible.
//! Runs only on the UI thread.

use std::cell::RefCell;

use monitor_core::i18n::{tr, trf};
use monitor_core::chart::{Chart, Metric, Range, NAMED};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{CDDS_PREPAINT, CDIS_FOCUS, CDIS_HOT, CDRF_SKIPDEFAULT, NMCUSTOMDRAW, NMHDR, NM_CUSTOMDRAW};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowTextW, SendMessageW, UISF_HIDEFOCUS, WM_GETFONT, WM_QUERYUISTATE};

use super::style::*;
use super::util::{clock_text, day_text, local_time_text};

/// How many tabs (`Metric::ALL`) and range buttons (`Range::ALL`) there are.
pub const TABS: usize = Metric::ALL.len();
pub const RANGES: usize = Range::ALL.len();
/// The first of the tabs and of the range buttons.
pub const ID_TAB: i32 = 230;
pub const ID_RANGE: i32 = 240;

const BM_GETCHECK: u32 = 0x00F0;
/// Layer colours, by `Layer::color`: blue, orange, green, yellow, and grey
/// for everything else. All tell apart with colour-blind eyes; the legend
/// and the names inside the layers say which is which too.
const COLORS: [u32; NAMED + 1] = [0x00E0_7D25, 0x0030_72F4, 0x0094_B800, 0x0000_A6F2, 0x00C0_B8B8];

/// What the graph card shows.
#[derive(Default)]
pub struct Shown {
    pub chart: Option<Chart>,
    /// Memory in this PC, for the title.
    pub mem_total: u64,
    /// The CPU limit line, when that alert is on.
    pub cpu_limit: Option<u32>,
    /// The picked alert: its mark is drawn solid.
    pub picked: Option<u64>,
    /// A tab without alerts: no list under the graph.
    pub no_list: bool,
}

thread_local! {
    static SHOWN: RefCell<Shown> = RefCell::new(Shown::default());
}

pub fn show(s: Shown) {
    SHOWN.with(|x| *x.borrow_mut() = s);
}

/// Marks another alert as the picked one.
pub fn pick(entry: Option<u64>) {
    SHOWN.with(|x| x.borrow_mut().picked = entry);
}

/// Whether a tab lists alerts. Network has none, so its graph and its text
/// get the room.
pub fn has_list(tab: Metric) -> bool {
    tab != Metric::Network
}

/// Where everything goes, for a panel of `wd` by `ht` at DPI `d`.
pub struct Geo {
    pub tabs: [RECT; TABS],
    pub ranges: [RECT; RANGES],
    /// The line under the tabs.
    pub line: RECT,
    pub drive: RECT,
    pub graph: RECT,
    pub list: RECT,
    /// The white card around the details and the buttons.
    pub side: RECT,
    pub details: RECT,
    pub buttons: [RECT; 2],
}

pub fn geo(wd: i32, ht: i32, d: i32, buttons: usize, list: bool) -> Geo {
    let s = |v: i32| v * d / 96;
    let (x0, x1) = (s(28), wd - s(28));
    let (top, bottom) = (s(76), s(108));
    let mut x = x0;
    let tabs = [s(52), s(80), s(52), s(84)].map(|w| {
        let r = RECT { left: x, top, right: x + w, bottom };
        x += w + s(8);
        r
    });
    let rw = [s(80), s(80), s(68)];
    let mut x = x1 - rw.iter().sum::<i32>();
    let ranges = rw.map(|w| {
        let r = RECT { left: x, top, right: x + w, bottom: bottom - s(4) };
        x += w;
        r
    });
    let y = bottom + s(12);
    let end = (ht - s(20)).max(y + s(300));
    // The graph gets a bit less than half; the list and details the rest.
    // Without a list, the text under the graph needs only a strip.
    let gh = if list { ((end - y) * 47 / 100).clamp(s(166), s(320)) } else { (end - y - s(12 + 126)).clamp(s(166), s(480)) };
    let graph = RECT { left: x0, top: y, right: x1, bottom: y + gh };
    let y = graph.bottom + s(12);
    let split = x0 + (x1 - x0) * 56 / 100;
    let side = RECT { left: if list { split + s(12) } else { x0 }, top: y, right: x1, bottom: end };
    let pad = s(12);
    // The buttons stand at the bottom; the details scroll above them.
    let n = buttons.min(2) as i32;
    let buttons_left = if list { side.left + pad } else { (side.right - pad - s(240)).max(split) };
    let mut b = [side; 2];
    for (i, r) in b.iter_mut().enumerate() {
        let bottom = side.bottom - pad - (n - 1 - i as i32).max(0) * s(38);
        *r = RECT { left: buttons_left, top: bottom - s(32), right: side.right - pad, bottom };
    }
    // Without a list there is room for the text beside the buttons.
    let text_end = if n > 0 && list { b[0].top - s(6) } else { side.bottom - s(8) };
    let text_right = if n > 0 && !list { buttons_left - pad } else { side.right - s(6) };
    Geo {
        tabs,
        ranges,
        line: RECT { left: x0, top: bottom - s(1).max(1), right: x1, bottom },
        drive: RECT { left: x1 - s(150), top: s(34), right: x1, bottom: s(34 + 240) },
        graph,
        list: RECT { left: x0, top: y, right: split, bottom: end },
        side,
        details: RECT { left: side.left + pad, top: side.top + s(8), right: text_right, bottom: text_end.max(side.top + s(30)) },
        buttons: b,
    }
}

/// Paints everything on the page that isn't a control.
///
/// # Safety
/// Call while painting, with a canvas for the panel.
pub unsafe fn paint(c: &Canvas, rc: RECT) {
    SHOWN.with(|x| {
        if let Ok(shown) = x.try_borrow() {
            let g = geo(rc.right, rc.bottom, c.d, 0, !shown.no_list);
            c.fill(g.line, BORDER);
            c.card(g.side, CARD, BORDER, 1);
            c.card(g.graph, CARD, BORDER, 1);
            graph_card(c, g.graph, &shown);
        }
    });
}

unsafe fn graph_card(c: &Canvas, r: RECT, shown: &Shown) {
    let s = |v: i32| c.s(v);
    let Some(ch) = &shown.chart else {
        c.text(c.body, MUTED, RECT { left: r.left + s(20), right: r.right - s(20), ..r },
            tr("Recording what each app uses. The graph appears here within a few minutes."), DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        return;
    };
    let lw = if r.right - r.left >= s(660) { s(234) } else { s(206) };
    let split = r.right - lw;
    c.line(split, r.top + s(14), split, r.bottom - s(14), BORDER);
    let since = |at: u64| if ch.to - ch.from > 20 * 3600 { local_time_text(at) } else { clock_text(at) };
    let (title, sub) = ch.title(shown.mem_total, since);
    let left = RECT { left: r.left + s(16), top: r.top + s(10), right: split - s(14), bottom: r.top + s(32) };
    c.text(c.h2, TEXT, left, &title, 0);
    c.text(c.small, MUTED, RECT { top: r.top + s(32), bottom: r.top + s(48), ..left }, &sub, 0);
    plot(c, RECT { top: r.top + s(52), bottom: r.bottom - s(10), ..left }, ch, shown);

    // The legend: exactly the layers drawn.
    let lx = split + s(16);
    let rx = r.right - s(16);
    c.text(c.strong, TEXT, RECT { left: lx, top: r.top + s(12), right: rx, bottom: r.top + s(32) }, ch.legend_title(), 0);
    let rows = ch.legend();
    let y0 = r.top + s(38);
    let limit = shown.cpu_limit.filter(|_| ch.metric == Metric::Cpu);
    let count = rows.len() + limit.is_some() as usize;
    let step = ((r.bottom - s(8) - y0) / count.max(1) as i32).min(s(26));
    if rows.is_empty() {
        c.text(c.body, MUTED, RECT { left: lx, top: y0, right: rx, bottom: y0 + s(40) }, tr("No app stood out."), DT_WORDBREAK | DT_END_ELLIPSIS);
    }
    // Smaller text when a name wouldn't fit otherwise.
    let fits = rows.iter().all(|l| c.measure(c.body, &l.name) + c.measure(c.body, &l.value) + s(26) <= rx - lx);
    let font = if fits { c.body } else { c.small };
    let one = DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;
    for (i, row) in rows.iter().enumerate() {
        let y = y0 + i as i32 * step;
        let line = RECT { left: lx, top: y, right: rx, bottom: y + step };
        if let Some(k) = row.color {
            let cy = y + step / 2;
            c.round(RECT { left: lx, top: cy - s(5), right: lx + s(10), bottom: cy + s(5) }, COLORS[k.min(NAMED)], s(2));
        }
        let vw = c.measure(font, &row.value);
        c.text(font, TEXT, line, &row.value, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        c.text(font, TEXT, RECT { left: lx + s(18), right: rx - vw - s(8), ..line }, &row.name, one);
    }
    if let Some(limit) = limit {
        let y = y0 + rows.len() as i32 * step;
        let line = RECT { left: lx, top: y, right: rx, bottom: y + step };
        dashed(c, POINT { x: lx, y: y + step / 2 }, POINT { x: lx + s(12), y: y + step / 2 }, PS_DASH, TEXT);
        let pct = trf("{0}%", &[&limit]);
        let pw = c.measure(font, &pct);
        c.text(font, MUTED, line, &pct, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        c.text(font, MUTED, RECT { left: lx + s(18), right: rx - pw - s(8), ..line }, tr("Your limit"), one);
    }
}

unsafe fn dashed(c: &Canvas, a: POINT, b: POINT, style: i32, color: u32) {
    let p = CreatePen(style, 1, color);
    let op = SelectObject(c.dc, p);
    MoveToEx(c.dc, a.x, a.y, std::ptr::null_mut());
    LineTo(c.dc, b.x, b.y);
    SelectObject(c.dc, op);
    DeleteObject(p);
}

/// The axes, the layers, the names inside them and the alerts.
unsafe fn plot(c: &Canvas, r: RECT, ch: &Chart, shown: &Shown) {
    let s = |v: i32| c.s(v);
    let labels: Vec<String> = ch.ticks.iter().map(|t| ch.tick_label(*t)).collect();
    let aw = labels.iter().map(|l| c.measure(c.small, l)).max().unwrap_or(0) + s(8);
    let area = RECT { left: r.left + aw, top: r.top + s(18), right: r.right, bottom: r.bottom - s(18) };
    if area.right - area.left < s(40) || area.bottom - area.top < s(20) {
        return;
    }
    let (w, h) = ((area.right - area.left) as f64, (area.bottom - area.top) as f64);
    let span = (ch.to.saturating_sub(ch.from)).max(1) as f64;
    let x = |at: u64| area.left + (w * at.saturating_sub(ch.from) as f64 / span) as i32;
    let y = |v: f64| area.bottom - (h * (v / ch.top()).clamp(0.0, 1.0)) as i32;

    for (t, l) in ch.ticks.iter().zip(&labels) {
        c.line(area.left, y(*t), area.right, y(*t), ROW_LINE);
        c.text(c.small, MUTED, RECT { left: r.left, top: y(*t) - s(9), right: area.left - s(8), bottom: y(*t) + s(9) }, l, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    }

    // The layers, bottom first. `base` is the top of the one below.
    let n = ch.times.len();
    let mut base = vec![0.0; n];
    let mut names: Vec<(&str, RECT)> = Vec::new();
    for l in &ch.layers {
        let top: Vec<f64> = base.iter().zip(&l.values).map(|(b, v)| b + v).collect();
        let mut from = 0;
        for to in ch.breaks.iter().copied().chain([n]) {
            if to - from >= 2 {
                let up = (from..to).map(|i| POINT { x: x(ch.times[i]), y: y(top[i]) });
                let down = (from..to).rev().map(|i| POINT { x: x(ch.times[i]), y: y(base[i]) });
                let pts: Vec<POINT> = up.chain(down).collect();
                let b = CreateSolidBrush(COLORS[l.color.min(NAMED)]);
                let ob = SelectObject(c.dc, b);
                let op = SelectObject(c.dc, GetStockObject(NULL_PEN));
                Polygon(c.dc, pts.as_ptr(), pts.len() as i32);
                SelectObject(c.dc, ob);
                SelectObject(c.dc, op);
                DeleteObject(b);
                // A thin white line keeps neighbouring layers apart.
                for i in from + 1..to {
                    if base[i - 1] > 0.0 && base[i] > 0.0 && (l.values[i - 1] > 0.0 || l.values[i] > 0.0) {
                        c.line(x(ch.times[i - 1]), y(base[i - 1]), x(ch.times[i]), y(base[i]), CARD);
                    }
                }
            }
            from = to;
        }
        if l.color < NAMED {
            let need = c.measure(c.strong, &l.name) + s(12);
            if let Some(at) = room(ch, &base, &top, &x, &y, need, s(20)) {
                names.push((&l.name, at));
            }
        }
        base = top;
    }
    for (name, at) in names {
        c.text(c.strong, TEXT, at, name, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }

    if let Some(limit) = shown.cpu_limit.filter(|_| ch.metric == Metric::Cpu) {
        let ly = y(limit as f64);
        dashed(c, POINT { x: area.left, y: ly }, POINT { x: area.right, y: ly }, PS_DASH, TEXT);
    }

    // The alerts: the picked one first, then the newest, as far as there is
    // room for their labels.
    let mut marks: Vec<_> = ch.marks.iter().collect();
    marks.sort_by_key(|m| Some(m.entry) != shown.picked);
    let mut taken: Vec<(i32, i32)> = Vec::new();
    for m in marks {
        let mx = x(m.at);
        let lw = c.measure(c.strong, &m.label) + s(4);
        let left = if mx + s(4) + lw <= area.right { mx + s(4) } else { mx - s(4) - lw };
        let (a, b) = (left.min(mx) - s(4), (left + lw).max(mx) + s(4));
        if taken.iter().any(|t| a < t.1 && b > t.0) {
            continue;
        }
        taken.push((a, b));
        let style = if shown.picked == Some(m.entry) { PS_SOLID } else { PS_DOT };
        dashed(c, POINT { x: mx, y: r.top }, POINT { x: mx, y: area.bottom }, style, TEXT);
        c.text(c.strong, TEXT, RECT { left, top: r.top - s(2), right: left + lw, bottom: r.top + s(16) }, &m.label, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    }

    // The time under the graph: hours for up to a day and a half, else days.
    let days = span > 36.0 * 3600.0;
    let steps = if w >= s(380) as f64 { 4 } else { 2 };
    for i in 0..=steps {
        let at = ch.from + (span * i as f64 / steps as f64) as u64;
        let t = if days { day_text(at) } else { clock_text(at) };
        let (cx, half) = (x(at), s(50));
        let (l, rr, align) = match i {
            0 => (cx, cx + 2 * half, DT_LEFT),
            i if i == steps => (cx - 2 * half, cx, DT_RIGHT),
            _ => (cx - half, cx + half, DT_CENTER),
        };
        c.text(c.small, MUTED, RECT { left: l, top: area.bottom + s(2), right: rr, bottom: area.bottom + s(18) }, &t, align | DT_VCENTER | DT_SINGLELINE);
    }
}

/// The best place for a name `need` wide inside a layer, where the layer is
/// at least `high` for that whole width.
fn room(ch: &Chart, base: &[f64], top: &[f64], x: &dyn Fn(u64) -> i32, y: &dyn Fn(f64) -> i32, need: i32, high: i32) -> Option<RECT> {
    let xs: Vec<i32> = ch.times.iter().map(|t| x(*t)).collect();
    let mut best: Option<(i32, RECT)> = None;
    // Fifty places are plenty to choose from.
    for i in (0..xs.len()).step_by((xs.len() / 50).max(1)) {
        let (l, r) = (xs[i] - need / 2, xs[i] - need / 2 + need);
        // The points just outside count too: the edge slopes towards them.
        let a = xs.partition_point(|v| *v <= l);
        let b = xs.partition_point(|v| *v < r);
        if a == 0 || b >= xs.len() || ch.breaks.iter().any(|k| *k >= a && *k <= b) {
            continue;
        }
        let up = (a - 1..=b).map(|k| y(top[k])).max().unwrap_or(0);
        let low = (a - 1..=b).map(|k| y(base[k])).min().unwrap_or(0);
        if low - up >= high && best.as_ref().is_none_or(|b| low - up > b.0) {
            best = Some((low - up, RECT { left: l, top: (up + low - high) / 2, right: r, bottom: (up + low + high) / 2 }));
        }
    }
    best.map(|b| b.1)
}

/// Draws the tabs and range buttons. They are radio buttons, so the arrow
/// keys move between them. None for any other control.
///
/// # Safety
/// `lp` must be the LPARAM of a WM_NOTIFY message.
pub unsafe fn segment_draw(lp: LPARAM) -> Option<LRESULT> {
    let n = &*(lp as *const NMHDR);
    let id = n.idFrom as i32;
    let tab = is_tab(id);
    if n.code != NM_CUSTOMDRAW || !(tab || is_range(id)) {
        return None;
    }
    let cd = &*(lp as *const NMCUSTOMDRAW);
    if cd.dwDrawStage != CDDS_PREPAINT {
        return None;
    }
    let (h, dc, r) = (n.hwndFrom, cd.hdc, cd.rc);
    let d = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(h).max(96) as i32 * 6 / 5;
    let s = |v: i32| (v * d / 96).max(1);
    let on = SendMessageW(h, BM_GETCHECK, 0, 0) == 1;
    let hot = cd.uItemState & CDIS_HOT != 0;
    let fill = |r: RECT, color: u32| {
        let b = CreateSolidBrush(color);
        FillRect(dc, &r, b);
        DeleteObject(b);
    };
    let ink = if tab {
        fill(r, PANEL);
        fill(RECT { top: r.bottom - 1, ..r }, BORDER);
        if on {
            fill(RECT { top: r.bottom - s(3), ..r }, ACCENT);
        }
        if on || hot { TEXT } else { MUTED }
    } else {
        fill(r, BORDER);
        let last = id == ID_RANGE + RANGES as i32 - 1;
        let inner = RECT { left: r.left + 1, top: r.top + 1, right: r.right - last as i32, bottom: r.bottom - 1 };
        fill(inner, if on { NAV_SELECTED } else if hot { tint(ACCENT, 0.05) } else { CARD });
        if on { ACCENT } else { TEXT }
    };
    let mut text = [0u16; 128];
    let len = GetWindowTextW(h, text.as_mut_ptr(), text.len() as i32);
    let own = if tab { ui_font(d, 16, if on { 600 } else { 400 }) } else { std::ptr::null_mut() };
    let of = SelectObject(dc, if tab { own } else { SendMessageW(h, WM_GETFONT, 0, 0) as HGDIOBJ });
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, ink);
    let mut tr = RECT { left: r.left + (2 * d / 96), right: r.right - (2 * d / 96), ..r };
    if len > 0 {
        DrawTextW(dc, text.as_mut_ptr(), len, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS | super::style::rtl_flag());
    }
    SelectObject(dc, of);
    if tab {
        DeleteObject(own);
    }
    if cd.uItemState & CDIS_FOCUS != 0 && SendMessageW(h, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS == 0 {
        let f = RECT { left: r.left + s(2), top: r.top + s(3), right: r.right - s(2), bottom: r.bottom - s(5) };
        DrawFocusRect(dc, &f);
    }
    Some(CDRF_SKIPDEFAULT as LRESULT)
}

/// Which of these radio buttons is on.
pub fn checked(group: &[HWND]) -> usize {
    // SAFETY: our own buttons; a plain question.
    group.iter().position(|h| unsafe { SendMessageW(*h, BM_GETCHECK, 0, 0) } == 1).unwrap_or(0)
}

pub fn is_tab(id: i32) -> bool {
    (ID_TAB..ID_TAB + TABS as i32).contains(&id)
}

pub fn is_range(id: i32) -> bool {
    (ID_RANGE..ID_RANGE + RANGES as i32).contains(&id)
}

/// The name of a tab in the usage events (docs/TELEMETRY.md).
pub fn tab_screen(id: i32) -> &'static str {
    match Metric::ALL.get((id - ID_TAB) as usize) {
        Some(Metric::Memory) => "activity_memory",
        Some(Metric::Cpu) => "activity_cpu",
        Some(Metric::Network) => "activity_network",
        _ => "activity_disk",
    }
}

pub fn tab_label(i: usize) -> &'static str {
    Metric::ALL[i].label()
}

pub fn range_label(i: usize) -> &'static str {
    Range::ALL[i].label()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tab_has_its_own_number_and_event_name() {
        assert!(ID_TAB + TABS as i32 <= ID_RANGE);
        let names: std::collections::HashSet<_> = (0..TABS as i32).map(|i| tab_screen(ID_TAB + i)).collect();
        assert_eq!(names.len(), TABS);
        assert_eq!(tab_screen(ID_TAB + 3), "activity_network");
        assert!(is_tab(ID_TAB + 3) && !is_tab(ID_TAB + 4) && !is_range(ID_RANGE + 3));
    }

    /// From the smallest window allowed (1000 by 620) to a large one, at
    /// every scale: nothing overlaps and the buttons are inside the window.
    #[test]
    fn everything_fits_at_any_size_and_scale() {
        for real in [96, 120, 144, 192, 240, 288] {
            let d = real * 6 / 5;
            for (ww, wh) in [(1000, 620), (1100, 700), (1220, 800), (1920, 1040)] {
                let (wd, ht) = ((ww - 272) * real / 96, (wh - 48) * real / 96);
                for n in 0..=2 {
                    let g = geo(wd, ht, d, n, true);
                    assert!(g.tabs[TABS - 1].right + 10 * d / 96 < g.ranges[0].left, "{ww}x{wh} at {real}");
                    assert!(g.graph.bottom < g.list.top && g.list.right < g.side.left);
                    assert!(g.side.bottom <= ht && g.list.bottom <= ht);
                    assert!(g.details.bottom - g.details.top >= 60 * d / 96, "{ww}x{wh} at {real}, {n} buttons");
                    if n > 0 {
                        assert!(g.details.bottom < g.buttons[0].top);
                        assert!(g.buttons[n - 1].bottom < g.side.bottom);
                    }
                    if n == 2 {
                        assert!(g.buttons[0].bottom < g.buttons[1].top);
                    }
                    // The Network tab: no list, the buttons beside the text.
                    let g = geo(wd, ht, d, n, false);
                    assert!(g.graph.bottom < g.side.top && g.side.bottom <= ht && g.graph.bottom - g.graph.top >= 166 * d / 96);
                    assert!(g.details.bottom - g.details.top >= 60 * d / 96 && g.details.right - g.details.left >= 240 * d / 96);
                    if n > 0 {
                        assert!(g.details.right < g.buttons[0].left && g.buttons[0].top > g.side.top && g.buttons[n - 1].bottom < g.side.bottom);
                    }
                }
            }
        }
    }
}

/// Pictures of the real window, to look at. Needs MRM_SHOT_DIR:
/// `cargo test -p mecres-resource-monitor activity_pictures -- --ignored`
#[cfg(test)]
mod pictures {
    use super::super::mainwin;
    use super::*;
    use monitor_core::activity::{self, Entry};
    use monitor_core::alerts::AlertKind;
    use monitor_core::chart::{chart, Colors};
    use monitor_core::usage::{DriveNow, History, Reading};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const GB: u64 = 1 << 30;

    #[repr(C)]
    struct ActCtx {
        size: u32,
        flags: u32,
        source: *const u16,
        arch: u16,
        lang: u16,
        dir: *const u16,
        resource: *const u16,
        app: *const u16,
        module: isize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateActCtxW(a: *const ActCtx) -> isize;
        fn ActivateActCtx(h: isize, cookie: *mut usize) -> i32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(h: HWND, dc: HDC, flags: u32) -> i32;
    }

    /// The test program has no manifest, so it asks for Windows' current
    /// controls here, as the app's own manifest does.
    unsafe fn current_controls(dir: &std::path::Path) {
        let f = dir.join("controls.manifest");
        std::fs::write(&f, r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency></assembly>"#).unwrap();
        let name = super::super::util::w(f.to_str().unwrap());
        let a = ActCtx { size: std::mem::size_of::<ActCtx>() as u32, source: name.as_ptr(), ..std::mem::zeroed() };
        let h = CreateActCtxW(&a);
        assert_ne!(h, -1);
        let mut cookie = 0;
        assert_ne!(ActivateActCtx(h, &mut cookie), 0);
    }

    unsafe fn save(path: &std::path::Path, w: i32, h: i32, draw: impl FnOnce(HDC)) {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bmp);
        draw(dc);
        SelectObject(dc, old);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: h, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
        let mut px = vec![0u8; (w * h * 4) as usize];
        assert_ne!(GetDIBits(dc, bmp, 0, h as u32, px.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS), 0);
        let mut out = b"BM".to_vec();
        out.extend((54 + px.len() as u32).to_le_bytes());
        out.extend([0; 4]);
        out.extend(54u32.to_le_bytes());
        out.extend(std::slice::from_raw_parts(&bi.bmiHeader as *const _ as *const u8, 40));
        out.extend(px);
        std::fs::write(path, out).unwrap();
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }

    /// An hour like 24 December's, as the design shows it.
    fn morning(now: u64) -> History {
        let mut h = History::new();
        let app = |i: u32, name: &str, mem: f64| Reading { pid: i + 1, start: 1, name: name.into(), mem: (mem * GB as f64) as u64, ..Default::default() };
        let mut p = vec![app(0, "java.exe", 0.2), app(1, "llama-server.exe", 0.1), app(2, "ollama app.exe", 0.1), app(3, "chrome.exe", 3.0)];
        let (mut free, mut page, mut used) = (13.9, 17.0, 16.0);
        for m in 0..=60u64 {
            let busy = match m {
                4..=8 => [0.79, 0.0],
                9..=32 => [0.15, 0.48],
                54..=57 => [0.6, 0.0],
                _ => [0.03, 0.0],
            };
            p[0].cpu_secs += busy[0] * 60.0 * 8.0;
            p[1].cpu_secs += busy[1] * 60.0 * 8.0;
            if (1..=8).contains(&m) {
                p[0].mem += GB / 2;
                used += 0.5;
            }
            if m == 9 {
                p[1].mem = 9 * GB;
                (used, page, free) = (used + 7.0, page + 10.3, free - 10.3);
            }
            if m == 30 {
                (page, free) = (page + 1.0, free - 1.0);
            }
            if m == 57 {
                p[2].written += 13 * GB / 10;
                free -= 1.3;
            }
            // A download by the browser, then a long upload.
            p[3].net = if (12..=20).contains(&m) { 300 << 20 } else { 4 << 20 };
            p[2].net = if m > 35 { 60 << 20 } else { 0 };
            h.net((p[3].net + (3 << 20)) as f64 / 60.0, p[2].net as f64 / 60.0);
            let at = now - 3600 + m * 60;
            let d = [DriveNow { id: "C:".into(), free: (free * GB as f64) as u64, page_file: (page * GB as f64) as u64 }];
            h.cpu((busy[0] + busy[1] + 0.12) * 100.0);
            h.record(at, (used * GB as f64) as u64, 8, &d, &p);
        }
        h
    }

    #[test]
    #[ignore]
    fn activity_pictures() {
        let dir = std::path::PathBuf::from(std::env::var("MRM_SHOT_DIR").expect("MRM_SHOT_DIR"));
        let now = super::super::util::now_secs();
        let h = morning(now);
        let e = |id, kind, ago: u64, title: &str, rows: &[(&str, &str)]| Entry {
            id,
            kind,
            at: now - ago * 60,
            title: title.into(),
            details: rows.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            drive: (kind == AlertKind::StorageSpike).then(|| "C:".into()),
        };
        let entries = [
            e(6, AlertKind::StorageSpike, 3, "OS (C:) grew by 1.3 GB in 5 minutes", &[("Folder", "C:\\Users\\me\\AppData\\Local\\Ollama\\updates_v2"), ("Written by", "Unknown app"), ("Drive", "OS (C:), 2.1 GB free")]),
            e(5, AlertKind::CpuSpike, 5, "CPU jumped by 50 points and stayed up", &[("Used most", "java.exe, 60%"), ("Now", "72%")]),
            e(4, AlertKind::MemorySpike, 51, "Free RAM fell by 7.0 GB in 1 minute", &[("Grew most", "llama-server.exe, +8.9 GB"), ("Free RAM now", "6.1 GB")]),
            e(3, AlertKind::StorageSpike, 51, "Windows page file grew by 10.3 GB in 5 minutes", &[("Cause", "Windows page file, grew by 10.3 GB"), ("Because of", "Likely llama-server.exe: its memory use grew by 8.9 GB"), ("Drive", "OS (C:), 3.4 GB free")]),
            e(2, AlertKind::Cpu, 54, "CPU above 90% for 1 minute", &[("Used most", "java.exe, 79%"), ("Now", "96%")]),
        ];
        unsafe {
            current_controls(&dir);
            let inst = GetModuleHandleW(std::ptr::null()) as _;
            mainwin::register_class(inst);
            let mut ui = mainwin::create(inst, "", "").unwrap();
            ui.set_page(mainwin::P_ACTIVITY);
            let mut colors = Colors::default();
            for (size, ww, wh) in [("normal", 1220, 800), ("smallest", 1000, 620)] {
                let real = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(ui.hwnd) as i32;
                let (ww, wh) = (ww * real / 96, wh * real / 96);
                SetWindowPos(ui.hwnd, std::ptr::null_mut(), -4000, 50, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
                ShowWindow(ui.hwnd, SW_SHOWNOACTIVATE);
                for tab in Metric::ALL {
                    ui.set_tab(tab);
                    ui.set_drive_choices(vec!["C:".into(), "D:".into()]);
                    ui.sync_tab();
                    let shown = activity::filter(&entries, tab.filter());
                    // The oldest, so a picked mark in the middle is seen too.
                    let i = if size == "normal" { shown.len().saturating_sub(1) } else { 0 };
                    let e = shown.get(i).copied();
                    ui.fill(&shown, e.map(|_| i));
                    let tip = e.map_or_else(|| activity::network_help(false), |e| activity::suggestion(e, false, "https://github.com/example/repo"));
                    ui.show_details(e, shown.is_empty(), Some(&tip));
                    let mut c = chart(&h, &mut colors, tab, Range::ALL[if size == "normal" { 0 } else { 1 }], "C:", now);
                    c.as_mut().unwrap().mark(&shown);
                    show(Shown { chart: c, mem_total: 32 * GB - GB / 2, cpu_limit: Some(90), picked: e.map(|e| e.id), no_list: !has_list(tab) });
                    ui.layout();
                    ui.invalidate();
                    let mut m: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&m);
                    }
                    // Windows puts the finished picture together a moment later.
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    save(&dir.join(format!("{size}-{}.bmp", tab.label())), ww, wh, |dc| {
                        assert_ne!(PrintWindow(ui.hwnd, dc, 2), 0);
                    });
                    // The same at 200%, only what is painted.
                    if size == "smallest" {
                        let rc = RECT { left: 0, top: 0, right: 1456, bottom: 1144 };
                        save(&dir.join(format!("large-{}.bmp", tab.label())), rc.right, rc.bottom, |dc| {
                            let c = Canvas::begin(dc, rc, 230);
                            c.fill(rc, PANEL);
                            paint(&c, rc);
                            c.end(dc);
                        });
                    }
                }
            }
            DestroyWindow(ui.hwnd);
            ui.destroy_fonts();
        }
    }

    /// The pictures on the product page, drawn by the app itself from made-up
    /// numbers, so no one's programs or folders are in them. The apps'
    /// names are invented (searched for, 29 Dec 2026: no such apps), so no
    /// real company's app is shown as the cause of anything:
    /// `cargo test -p mecres-resource-monitor site_pictures -- --ignored`
    fn invented_hour(now: u64) -> History {
        let mut h = History::new();
        let app = |pid: u32, name: &str, mem: f64| Reading { pid, start: 1, name: name.into(), mem: (mem * GB as f64) as u64, ..Default::default() };
        let mut p = vec![app(1, "Clipzorra.exe", 2.2), app(2, "Webbolino.exe", 4.0), app(3, "Fotumbrix.exe", 1.4)];
        let mut free = 127.6;
        for m in 0..=60u64 {
            let (who, wrote) = match m {
                9..=13 => (0, 2.06),
                26..=31 => (1, 0.45),
                44..=47 => (2, 0.65),
                _ => (0, 0.0),
            };
            p[who].written += (wrote * GB as f64) as u64;
            free -= wrote;
            h.cpu(20.0);
            let d = [DriveNow { id: "C:".into(), free: (free * GB as f64) as u64, page_file: 8 * GB }];
            h.record(now - 3600 + m * 60, 18 * GB, 8, &d, &p);
        }
        h
    }

    #[test]
    #[ignore]
    fn site_pictures() {
        use mainwin::{Point, View};
        use monitor_core::folders::{Folder, Totals};
        use monitor_core::settings::{Metric as Shown_, Settings};
        use monitor_core::tasks::{Group, Member};
        use monitor_core::{Snapshot, Volume};
        let dir = std::path::PathBuf::from(std::env::var("MRM_SHOT_DIR").expect("MRM_SHOT_DIR"));
        let now = super::super::util::now_secs();
        let gb = |x: f64| (x * GB as f64) as u64;
        let volumes = vec![
            Volume { id: "C:".into(), label: "OS (C:)".into(), free: gb(112.0), total: gb(476.0) },
            Volume { id: "D:".into(), label: "Photos (D:)".into(), free: gb(655.0), total: gb(931.0) },
        ];
        let snap = Snapshot {
            at: now, cpu_percent: 23.0, mem_used: gb(18.4), mem_total: gb(31.5), net_down_bps: 5.4e6, net_up_bps: 0.6e6,
            net_connected: true, volumes: volumes.clone(), ..Default::default()
        };
        let wave = |i: usize, a: f64, b: f64| a + b * ((i as f64 / 5.0).sin() + (i as f64 / 2.3).sin() * 0.5);
        let hist = (0..60)
            .map(|i| Point {
                cpu: if (24..30).contains(&i) { 64.0 } else { wave(i, 20.0, 7.0) },
                mem: 46.0 + i as f64 * 0.21,
                down: if (12..22).contains(&i) { 9.0e6 } else { wave(i, 2.4e6, 1.2e6) },
                ..Default::default()
            })
            .collect();
        let alert = "OS (C:) grew by 10.3 GB in 5 minutes";
        let mut view = View {
            snap: Some(snap.clone()), hist, refresh_secs: 2, mem_limit: 80, cpu_limit: 90, disk_limit: 90, mem_on: true, cpu_on: true,
            disk_on: true, spike_text: "1 GB in 30 seconds.".into(), recent: vec![(alert.into(), now - 47 * 60)], ..Default::default()
        };
        let folder = |name: &str, size: f64, files: u64| Folder { name: name.into(), bytes: gb(size), files, done: true, ..Default::default() };
        let folders = Totals {
            path: "C:\\Users\\Sam\\AppData\\Local".into(),
            folders: vec![
                folder("Clipzorra", 61.4, 214), folder("Webbolino", 14.2, 48_120), folder("Packages", 11.7, 39_402), folder("Temp", 9.3, 12_871),
                folder("Programs", 6.1, 21_540), folder("Fotumbrix", 5.2, 18_233), folder("Tunevarro", 1.9, 3_310), folder("Chattumbo", 1.1, 942),
            ],
            loose_bytes: 3 << 20, loose_files: 6, finished: true, ..Default::default()
        };
        let e = Entry {
            id: 3, kind: AlertKind::StorageSpike, at: now - 47 * 60, title: alert.into(), drive: Some("C:".into()),
            details: [("Folder", "C:\\Users\\Sam\\AppData\\Local\\Clipzorra\\Exports"), ("Written by", "Clipzorra.exe"), ("Drive", "OS (C:), 117.3 GB free")]
                .iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        };
        // Each app: its processes' memory, in GB. Windows' own go in one row.
        let group = |key: &str, label: &str, exe: &str, first: u32, sizes: &[f64]| Group {
            key: key.into(), label: label.into(), os: key == "os", start: None, mem: gb(sizes.iter().sum()),
            members: sizes.iter().enumerate()
                .map(|(i, m)| Member { pid: first + i as u32 * 164, name: exe.into(), created: None, mem: Some(gb(*m)), user: None, runs: None, joined: false })
                .collect(),
        };
        let groups = [
            group("web", "Webbolino", "Webbolino.exe", 9120, &[1.6, 1.1, 0.8, 0.5, 0.3]),
            group("os", monitor_core::tasks::OS_LABEL, "svchost.exe", 1200, &[0.026; 146]),
            group("clip", "Clipzorra", "Clipzorra.exe", 15_408, &[2.4, 0.5, 0.2]),
            group("foto", "Fotumbrix", "Fotumbrix.exe", 18_236, &[1.5, 0.3]),
            group("chat", "Chattumbo", "Chattumbo.exe", 12_044, &[0.6, 0.3, 0.1, 0.1]),
            group("tune", "Tunevarro", "Tunevarro.exe", 20_716, &[0.4, 0.2]),
            group("rm", "Mecres Resource Monitor", "Mecres.Resource.Monitor.exe", 7_332, &[0.012]),
        ];
        let open = std::collections::HashSet::from(["web".to_string()]);
        let count: usize = groups.iter().map(|g| g.members.len()).sum();
        view.proc_note = format!("{count} processes");
        // SAFETY: windows and drawing surfaces of this test, on this thread.
        unsafe {
            current_controls(&dir);
            let inst = GetModuleHandleW(std::ptr::null()) as _;
            mainwin::register_class(inst);
            let mut ui = mainwin::create(inst, "", "").unwrap();
            let cfg = Settings::default();
            ui.sync(&cfg, 1, &volumes);
            mainwin::set_view(view);
            let real = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(ui.hwnd) as i32;
            // Wide enough for the Store's pictures too (1366 x 768 or more).
            let (ww, wh) = (1400 * real / 96, 830 * real / 96);
            SetWindowPos(ui.hwnd, std::ptr::null_mut(), -4000, 50, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
            ShowWindow(ui.hwnd, SW_SHOWNOACTIVATE);
            for (name, page) in [("overview", mainwin::P_OVERVIEW), ("activity", mainwin::P_ACTIVITY), ("memory", mainwin::P_MEMORY), ("disks", mainwin::P_DISKS)] {
                ui.set_page(page);
                if page == mainwin::P_ACTIVITY {
                    ui.set_tab(Metric::Disk);
                    ui.sync_tab();
                    ui.fill(&[&e], Some(0));
                    ui.show_details(Some(&e), false, Some(&activity::suggestion(&e, false, "")));
                    let mut c = chart(&invented_hour(now), &mut Colors::default(), Metric::Disk, Range::ALL[0], "C:", now);
                    c.as_mut().unwrap().mark(&[&e]);
                    show(Shown { chart: c, mem_total: gb(31.5), cpu_limit: Some(90), picked: Some(e.id), no_list: false });
                }
                if page == mainwin::P_MEMORY {
                    ui.fill_memory(&groups, &open, false);
                }
                if page == mainwin::P_DISKS {
                    ui.select_drive(0);
                    ui.show_folders(Some(&folders), "");
                }
                ui.layout();
                ui.invalidate();
                for _ in 0..3 {
                    let mut m: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
                save(&dir.join(format!("site-{name}.bmp")), ww, wh, |dc| {
                    assert_ne!(PrintWindow(ui.hwnd, dc, 2), 0);
                });
            }
            DestroyWindow(ui.hwnd);
            ui.destroy_fonts();
            let mut lines = Vec::new();
            for m in [Shown_::Cpu, Shown_::Ram, Shown_::Net, Shown_::Disk] {
                if !lines.is_empty() {
                    lines.push(super::super::panel::Line::pair(super::super::panel::Kind::Separator, "", "", 0));
                }
                super::super::readout::metric_lines(m, &snap, &cfg, false, false, &mut lines);
            }
            lines.push(super::super::panel::Line::pair(super::super::panel::Kind::Separator, "", "", 0));
            lines.push(super::super::panel::Line::brand());
            let (wd, d) = (220 * 2, 192);
            let ht = super::super::panel::content_height(&lines, d);
            save(&dir.join("site-widget.bmp"), wd, ht, |dc| super::super::panel::picture(dc, &lines, wd, ht, d));
        }
    }
}
