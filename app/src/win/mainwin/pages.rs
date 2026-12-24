//! What the app paints itself: Overview, the lists' screens, the graphs and
//! the preview on Display.

use super::*;

/// Where the Memory and CPU screens put things.
pub(super) struct ProcGeo {
    pub(super) head: RECT,
    pub(super) graph: Option<RECT>,
    /// The X on the memory graph, or the "Show graph" button when hidden.
    pub(super) toggle: RECT,
    pub(super) list: RECT,
    pub(super) buttons: RECT,
}

/// The Network screen: the speed, its graph, then the list and its buttons.
pub(super) struct NetGeo {
    pub(super) head: RECT,
    pub(super) graph: RECT,
    pub(super) list: RECT,
    pub(super) buttons: RECT,
}

/// The orange warning on the CPU screen's title row.
pub(super) fn admin_rect(wd: i32, d: i32) -> RECT {
    let s = |v: i32| v * d / 96;
    RECT { left: (wd - s(28 + 330)).max(s(110)), top: s(16), right: wd - s(28), bottom: s(48) }
}

pub(super) fn net_geo(wd: i32, ht: i32, d: i32) -> NetGeo {
    let s = |v: i32| v * d / 96;
    let x0 = s(28);
    let cw = (wd - s(56)).max(s(300));
    let top = s(8 + 24 + 52);
    let bottom = (ht - s(16)).max(top + s(480));
    let head = RECT { left: x0, top, right: x0 + cw, bottom: top + s(96) };
    let graph_h = ((bottom - head.bottom) * 40 / 100).max(s(130));
    let graph = RECT { left: x0, top: head.bottom + s(12), right: x0 + cw, bottom: head.bottom + s(12) + graph_h };
    let buttons = RECT { left: x0, top: bottom - s(32), right: x0 + cw, bottom };
    let list = RECT { left: x0, top: graph.bottom + s(28), right: x0 + cw, bottom: buttons.top - s(8) };
    NetGeo { head, graph, list, buttons }
}

pub(super) fn proc_geo(wd: i32, ht: i32, d: i32, graph: bool) -> ProcGeo {
    let s = |v: i32| v * d / 96;
    let x0 = s(28);
    let cw = (wd - s(56)).max(s(300));
    let top = s(8 + 24 + 52);
    // Room at the bottom for the buttons and the CPU screen's check box.
    let bottom = (ht - s(24)).max(top + s(260));
    let btn_h = s(32);
    let below = btn_h + s(8) + s(30);
    if graph {
        let lw = (cw * 40 / 100).max(s(240)).min(cw - s(280));
        let rx = x0 + lw + s(16);
        let head = RECT { left: x0, top, right: x0 + lw, bottom: top + s(120) };
        let g = RECT { left: x0, top: head.bottom + s(16), right: x0 + lw, bottom };
        let toggle = if rtl() {
            RECT { left: g.left + s(8), top: g.top + s(8), right: g.left + s(36), bottom: g.top + s(36) }
        } else {
            RECT { left: g.right - s(36), top: g.top + s(8), right: g.right - s(8), bottom: g.top + s(36) }
        };
        let list = RECT { left: rx, top: top + s(22), right: x0 + cw, bottom: bottom - below };
        let buttons = RECT { left: rx, top: list.bottom + s(8), right: x0 + cw, bottom: list.bottom + s(8) + btn_h };
        ProcGeo { head, graph: Some(g), toggle, list, buttons }
    } else {
        // The graph is closed: the number on top, the list gets the room.
        let head = RECT { left: x0, top, right: x0 + cw, bottom: top + s(120) };
        let toggle = if rtl() {
            RECT { left: head.left + s(16), top: head.top + s(14), right: head.left + s(136), bottom: head.top + s(44) }
        } else {
            RECT { left: head.right - s(136), top: head.top + s(14), right: head.right - s(16), bottom: head.top + s(44) }
        };
        let list = RECT { left: x0, top: head.bottom + s(38), right: x0 + cw, bottom: bottom - below };
        let buttons = RECT { left: x0, top: list.bottom + s(8), right: x0 + cw, bottom: list.bottom + s(8) + btn_h };
        ProcGeo { head, graph: None, toggle, list, buttons }
    }
}

pub(super) fn mode_index(m: DisplayMode) -> usize {
    match m {
        DisplayMode::Widget => 0,
        DisplayMode::Taskbar => 1,
        DisplayMode::Sidebar => 2,
    }
}

/// Display modes, at 96 DPI, for `avail` across: the width of the choices,
/// and where the preview goes beside them (from their left, and its width).
/// None: too narrow, so it goes above.
pub(super) fn display_columns(avail: i32) -> (i32, Option<(i32, i32)>) {
    const GAP: i32 = 16;
    if avail < CHOICES_MIN + GAP + SIDE_MIN {
        return (avail.max(300), None);
    }
    let side = (avail - GAP - CHOICES_MIN).min(SIDE_MAX);
    let choices = (avail - GAP - side).min(600);
    (choices, Some((choices + GAP, side)))
}

/// The preview of the display the pointer is over, else the chosen one.
pub(super) unsafe fn display_preview(c: &Canvas) {
    let r = PREVIEW.with(|p| p.get());
    let i = HOVERED.with(|h| h.get()).unwrap_or_else(|| PICKED.with(|p| p.get()));
    let s = |v: i32| c.s(v);
    c.card(r, CARD, BORDER, 1);
    let inner = RECT { left: r.left + s(12), top: r.top + s(12), right: r.right - s(12), bottom: r.bottom - s(12) };
    let w_ = inner.right - inner.left;
    // Room for the name under the picture, even in the short one on top.
    let h = (w_ * 10 / 16).min(inner.bottom - inner.top - s(28));
    let pw = w_.min(h * 16 / 9);
    let left = inner.left + (w_ - pw) / 2;
    welcome::preview(c, RECT { left, top: inner.top, right: left + pw, bottom: inner.top + h }, i, c.d);
    let y = inner.top + h + s(8);
    c.text(c.strong, TEXT, RECT { left: inner.left, top: y, right: inner.right, bottom: y + s(20) }, welcome::title(i), 0);
    if y + s(44) < inner.bottom {
        c.text(c.body, MUTED, RECT { left: inner.left, top: y + s(26), right: inner.right, bottom: inner.bottom }, welcome::explain(i), DT_WORDBREAK | DT_END_ELLIPSIS);
    }
}

/// The Overview's number cards, in order: (label, page they open).
pub(super) fn overview_cards(v: &View) -> Vec<(&'static str, usize)> {
    let mut c = vec![("CPU", P_CPU), ("Free RAM", P_MEMORY), ("Network", P_NETWORK), ("Disk", P_DISKS)];
    if v.show_gpu {
        c.push(("GPU", P_GPU));
    }
    if v.show_temp {
        c.push(("Temperature", P_SETTINGS));
    }
    c
}

pub(super) struct OverviewGeo {
    pub(super) cards: Vec<RECT>,
    pub(super) disks: RECT,
    pub(super) alerts: RECT,
    pub(super) display_button: RECT,
}

pub(super) fn overview_geo(wd: i32, ht: i32, d: i32, n: usize) -> OverviewGeo {
    let s = |v: i32| v * d / 96;
    let x0 = s(28);
    let cw = wd - s(56);
    let gap = s(16);
    let top = s(8 + 24 + 52);
    // Four cards across, as in the mockup; three with GPU or temperature;
    // two on narrow windows.
    let cols = sensors::overview_columns(n, cw >= s(760), cw >= s(560)).max(1) as i32;
    let card_w = (cw - gap * (cols - 1)) / cols;
    let card_h = if n > 4 { s(150) } else { s(176) };
    let mut cards = Vec::with_capacity(n);
    for i in 0..n as i32 {
        let col = i % cols;
        let row = i / cols;
        let l = x0 + col * (card_w + gap);
        let t = top + row * (card_h + gap);
        cards.push(RECT { left: l, top: t, right: l + card_w, bottom: t + card_h });
    }
    let below = cards.iter().map(|r| r.bottom).max().unwrap_or(top) + gap;
    let bottom = (ht - s(24)).max(below + s(140));
    let split = x0 + (cw - gap) * 2 / 3;
    OverviewGeo {
        cards,
        disks: RECT { left: x0, top: below, right: split, bottom },
        alerts: RECT { left: split + gap, top: below, right: x0 + cw, bottom },
        display_button: RECT { left: x0 + cw - s(130), top: s(8 + 26), right: x0 + cw, bottom: s(8 + 26 + 32) },
    }
}

pub(super) enum Hit {
    Page(usize),
    /// The memory graph's X, or "Show graph".
    Graph,
    Elevate,
}

/// What a click on a painted screen does.
pub(super) unsafe fn hit(hwnd: HWND, p: POINT) -> Option<Hit> {
    let page = current_page();
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let d = content_dpi(hwnd);
    if page == P_MEMORY {
        let graph = VIEW.with(|v| v.try_borrow().map(|g| g.mem_graph).unwrap_or(true));
        let g = proc_geo(rc.right, rc.bottom, d, graph);
        return (PtInRect(&g.toggle, p) != 0).then_some(Hit::Graph);
    }
    if matches!(page, P_CPU | P_NETWORK) && VIEW.with(|v| v.try_borrow().map(|g| g.can_elevate).unwrap_or(false)) && PtInRect(&admin_rect(rc.right, d), p) != 0 {
        return Some(Hit::Elevate);
    }
    if page != P_OVERVIEW {
        return None;
    }
    let cards = VIEW.with(|v| v.try_borrow().map(|g| overview_cards(&g)).unwrap_or_default());
    let g = overview_geo(rc.right, rc.bottom, d, cards.len());
    let mut targets: Vec<(RECT, usize)> = cards.iter().zip(&g.cards).map(|((_, pg), r)| (*r, *pg)).collect();
    targets.extend([(g.disks, P_DISKS), (g.alerts, P_ACTIVITY), (g.display_button, P_DISPLAY)]);
    targets.iter().find(|(r, _)| PtInRect(r, p) != 0).map(|(_, pg)| Hit::Page(*pg))
}

pub(super) unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    if rc.right > 0 && rc.bottom > 0 {
        let d = content_dpi(hwnd);
        let c = Canvas::begin(hdc, rc, d);
        let s = |v: i32| c.s(v);
        // The panel: lighter than the window, with a rounded top-left corner.
        c.fill(rc, WINDOW_BG);
        c.card(RECT { left: 0, top: s(8), right: rc.right + s(16), bottom: rc.bottom + s(16) }, PANEL, BORDER, 1);
        let page = current_page();
        let scroll = if painted(page) || page == P_ACTIVITY { 0 } else { SCROLL.with(|x| x.get()) };
        c.text(c.title, TEXT, RECT { left: s(28), top: s(8 + 24) - scroll, right: rc.right - s(28), bottom: s(8 + 24 + 40) - scroll }, PAGES[page], 0);
        CARDS.with(|cards| {
            for r in cards.borrow().iter() {
                c.card(*r, CARD, BORDER, 1);
            }
        });
        let view = VIEW.with(|v| v.try_borrow().map(|g| g.clone()).unwrap_or_default());
        let subtitle_r = RECT { left: s(28), top: s(8 + 24 + 40) - s(10), right: rc.right - s(28), bottom: s(8 + 24 + 52) };
        match page {
            P_OVERVIEW => overview(&c, &view, rc),
            P_MEMORY | P_CPU => proc_page(&c, &view, rc, page),
            P_GPU | P_NETWORK => metric_page(&c, &view, rc, page),
            P_DISKS => {
                let help = RECT { top: s(8 + 24 + 40) - s(4), bottom: s(8 + 24 + 60), ..subtitle_r };
                c.text(c.body, MUTED, help, "Tick a drive to monitor it. Click a drive to see its folders, largest first; double-click a folder to open it.", 0);
                let y = DISK_LINE.with(|l| l.get());
                if y > 0 {
                    c.text(c.small, MUTED, RECT { left: s(28), top: y, right: rc.right - s(28), bottom: y + s(18) },
                        &format!("Sudden growth alerts: {}  A drive fuller than {}% also alerts.", view.spike_text, view.disk_limit), 0);
                }
            }
            P_ACTIVITY => activitypage::paint(&c, rc),
            P_DISPLAY => display_preview(&c),
            P_ABOUT => {
                let (size, top) = (s(60), s(8 + 24 + 52 + 16) - scroll);
                let icon = crate::win::util::app_icon(size, size, false);
                if !icon.is_null() {
                    DrawIconEx(c.dc, s(28 + 18), top, icon, size, size, 0, std::ptr::null_mut(), DI_NORMAL);
                    DestroyIcon(icon);
                }
                let font = ui_font(c.d, 20, 600);
                let name = RECT { left: s(28 + 94), top: top + s(4), right: rc.right - s(36), bottom: top + s(34) };
                c.text(font, TEXT, name, "Mecres Resource Monitor", DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                DeleteObject(font);
            }
            _ => {}
        }
        c.end(hdc);
    }
    EndPaint(hwnd, &ps);
}

pub(super) fn hist(v: &View, f: fn(&Point) -> f64) -> Vec<f64> {
    v.hist
        .iter()
        .map(|p| {
            let x = f(p);
            if x.is_finite() { x } else { 0.0 }
        })
        .collect()
}

/// label, big number, small line, graph values, graph top, colour.
pub(super) type OverviewCard = (&'static str, String, String, Vec<f64>, Option<f64>, u32);

pub(super) unsafe fn overview(c: &Canvas, v: &View, rc: RECT) {
    let s = |x: i32| c.s(x);
    let names = overview_cards(v);
    let g = overview_geo(rc.right, rc.bottom, c.d, names.len());
    c.button(g.display_button, "Display modes");
    let upd = format!("Updates every {} s", v.refresh_secs.max(1));
    let uw = c.measure(c.small, &upd);
    c.text(c.small, MUTED, RECT { left: g.display_button.left - uw - s(14), top: g.display_button.top, right: g.display_button.left - s(10), bottom: g.display_button.bottom },
        &upd, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    let Some(snap) = &v.snap else {
        c.text(c.body, MUTED, RECT { left: s(28), top: g.cards[0].top, right: rc.right, bottom: g.cards[0].top + s(24) }, "Reading your PC...", 0);
        return;
    };
    let main_disk = snap.volumes.iter().find(|x| x.id.eq_ignore_ascii_case("C:")).or(snap.volumes.first());
    let mut cards: Vec<OverviewCard> = vec![
        ("CPU", format::percent(snap.cpu_percent), "All processor cores together".into(), hist(v, |h| h.cpu), Some(100.0), CPU_BLUE),
        ("Free RAM", format::bytes(snap.mem_free()), format!("{} of {} in use ({})", format::bytes(snap.mem_used), format::bytes(snap.mem_total), format::percent(snap.mem_percent())), hist(v, |h| h.mem), Some(100.0), RAM_PURPLE),
        ("Network", format!("\u{2193} {}", format::mbps(snap.net_down_bps)), format::net_detail(snap.net_connected, snap.net_up_bps), hist(v, |h| h.down), None, NET_ORANGE),
        (
            "Disk",
            main_disk.map(|x| format::bytes(x.free)).unwrap_or_else(|| "-".into()),
            main_disk.map(|x| format!("free of {} on {}", format::bytes(x.total), x.id)).unwrap_or_else(|| "No drives monitored".into()),
            Vec::new(),
            None,
            DISK_GREEN,
        ),
    ];
    if v.show_gpu {
        let (big, sub) = match snap.gpu_percent {
            Some(p) => (format::percent(p), "The busiest part of the GPU".to_string()),
            None => ("-".to_string(), v.gpu_note.clone()),
        };
        cards.push(("GPU", big, sub, hist(v, |h| h.gpu), Some(100.0), GPU_TEAL));
    }
    if v.show_temp {
        let (big, sub) = match snap.temp_c {
            Some(t) => (format::celsius(t), "The hottest sensor".to_string()),
            None => ("-".to_string(), v.temp_note.clone()),
        };
        cards.push(("Temperature", big, sub, hist(v, |h| h.temp), Some(100.0), TEMP_RED));
    }
    let tall = names.len() <= 4;
    for (i, (label, big, sub, values, max, color)) in cards.iter().enumerate() {
        let Some(&r) = g.cards.get(i) else { break };
        c.card(r, CARD, BORDER, 1);
        let ix = r.left + s(16);
        let iw = r.right - r.left - s(32);
        c.text(c.small, MUTED, RECT { left: ix, top: r.top + s(14), right: ix + iw, bottom: r.top + s(32) }, label, 0);
        c.text(c.big, *color, RECT { left: ix, top: r.top + s(32), right: ix + iw, bottom: r.top + s(74) }, big, 0);
        c.text(c.small, MUTED, RECT { left: ix, top: r.top + s(76), right: ix + iw, bottom: r.top + s(94) }, sub, 0);
        let gr = RECT { left: ix, top: r.top + s(if tall { 104 } else { 100 }), right: ix + iw, bottom: r.bottom - s(12) };
        if i == 3 {
            if let Some(dk) = main_disk {
                let (bar_y, text_y) = if tall { (20, 34) } else { (8, 20) };
                c.bar(ix, gr.top + s(bar_y), iw, dk.used_percent(), v.disk_limit, *color);
                c.text(c.small, MUTED, RECT { left: ix, top: gr.top + s(text_y), right: ix + iw, bottom: gr.top + s(text_y + 18) }, &format!("{} used", format::percent(dk.used_percent())), 0);
            }
        } else {
            c.area(gr, values, *max, *color);
        }
    }
    // Every monitored drive. The free space is drawn first on the right, so
    // a long name (a Google Drive folder, say) is the part that gets cut.
    let r = g.disks;
    c.card(r, CARD, BORDER, 1);
    c.text(c.h2, TEXT, RECT { left: r.left + s(16), top: r.top + s(14), right: r.right - s(16), bottom: r.top + s(38) }, "Drives", 0);
    let mut y = r.top + s(48);
    let iw = r.right - r.left - s(32);
    for vol in &snap.volumes {
        if y + s(36) > r.bottom {
            break;
        }
        let right = format!("{} free of {}", format::bytes(vol.free), format::bytes(vol.total));
        let rw = c.measure(c.body, &right);
        c.text(c.body, MUTED, RECT { left: r.right - s(16) - rw, top: y, right: r.right - s(16), bottom: y + s(20) }, &right, DT_RIGHT | DT_SINGLELINE);
        c.text(c.body, TEXT, RECT { left: r.left + s(16), top: y, right: r.right - s(28) - rw, bottom: y + s(20) }, &vol.label, 0);
        c.bar(r.left + s(16), y + s(24), iw, vol.used_percent(), v.disk_limit, DISK_GREEN);
        y += s(42);
    }
    if snap.volumes.is_empty() {
        c.text(c.body, MUTED, RECT { left: r.left + s(16), top: y, right: r.right, bottom: y + s(20) }, "No drives monitored. Turn them on on the Disks screen.", 0);
    }
    // Alerts: what is over a limit right now, and the newest alert.
    let r = g.alerts;
    c.card(r, CARD, BORDER, 1);
    c.text(c.h2, TEXT, RECT { left: r.left + s(16), top: r.top + s(14), right: r.right - s(16), bottom: r.top + s(38) }, "Alerts", 0);
    // A short title and the limit on the line under it, so neither is cut
    // in the narrow Alerts card.
    let mut over: Vec<(String, String)> = Vec::new();
    if v.mem_on && snap.mem_percent() > v.mem_limit as f64 {
        over.push((format!("Memory {}", format::percent(snap.mem_percent())), format!("Over your {}% limit", v.mem_limit)));
    }
    if v.cpu_on && snap.cpu_percent > v.cpu_limit as f64 {
        over.push((format!("CPU {}", format::percent(snap.cpu_percent)), format!("Over your {}% limit", v.cpu_limit)));
    }
    if v.disk_on {
        for vol in snap.volumes.iter().filter(|x| x.used_percent() > v.disk_limit as f64) {
            over.push((format!("{} {} full", vol.id, format::percent(vol.used_percent())), format!("Over your {}% limit", v.disk_limit)));
        }
    }
    let mut y = r.top + s(48);
    let box_ = |y: i32, bg: u32, dot: u32, t: &str, sub: &str| {
        let b = RECT { left: r.left + s(16), top: y, right: r.right - s(16), bottom: y + s(54) };
        c.round(b, bg, s(6));
        c.circle(b.left + s(18), b.top + s(18), s(7), dot, dot);
        c.text(c.strong, TEXT, RECT { left: b.left + s(34), top: b.top + s(8), right: b.right - s(8), bottom: b.top + s(28) }, t, 0);
        c.text(c.small, MUTED, RECT { left: b.left + s(34), top: b.top + s(28), right: b.right - s(8), bottom: b.bottom - s(4) }, sub, 0);
    };
    if over.is_empty() {
        box_(y, OK_BG, DISK_GREEN, "All within your limits", "Memory, CPU and drives are fine.");
        y += s(62);
    } else {
        for (t, sub) in over.iter().take(2) {
            box_(y, WARN_BG, WARN_FG, t, sub);
            y += s(62);
        }
    }
    if let Some((t, at)) = v.recent.first() {
        if y + s(40) < r.bottom {
            c.text(c.small, MUTED, RECT { left: r.left + s(16), top: y + s(4), right: r.right - s(16), bottom: y + s(22) }, &format!("Last alert, {}", local_time_text(*at)), 0);
            // Up to three lines, so a long alert title is not cut off.
            let bottom = (y + s(22) + s(60)).min(r.bottom - s(8));
            c.text(c.body, TEXT, RECT { left: r.left + s(16), top: y + s(22), right: r.right - s(16), bottom }, t, DT_WORDBREAK | DT_END_ELLIPSIS);
        }
    }
}

/// The big number card: number, a line under it, and a bar.
pub(super) unsafe fn number_card(c: &Canvas, r: RECT, big: &str, sub: &str, color: u32, pct: Option<f64>, limit: u32) {
    let s = |x: i32| c.s(x);
    c.card(r, CARD, BORDER, 1);
    c.text(c.big, color, RECT { left: r.left + s(20), top: r.top + s(18), right: r.right - s(20), bottom: r.top + s(60) }, big, 0);
    c.text(c.body, MUTED, RECT { left: r.left + s(20), top: r.top + s(62), right: r.right - s(20), bottom: r.top + s(82) }, sub, 0);
    if let Some(p) = pct {
        c.bar(r.left + s(20), r.top + s(92), r.right - r.left - s(40), p, limit, color);
    }
}

/// The graph card: a title, "The last N readings", and the graph.
/// `right_pad` keeps the title clear of a button in the corner.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn graph_card(c: &Canvas, r: RECT, label: &str, readings: usize, values: &[f64], max: Option<f64>, color: u32, right_pad: i32) -> RECT {
    let s = |x: i32| c.s(x);
    c.card(r, CARD, BORDER, 1);
    let left = if rtl() { r.left + s(20) + right_pad } else { r.left + s(20) };
    let right = if rtl() { r.right - s(20) } else { r.right - s(20) - right_pad };
    c.text(c.strong, TEXT, RECT { left, top: r.top + s(14), right, bottom: r.top + s(34) }, label, 0);
    c.text(c.small, MUTED, RECT { left, top: r.top + s(34), right, bottom: r.top + s(52) }, &format!("The last {readings} readings"), 0);
    let inner = RECT { left: r.left + s(20), top: r.top + s(60), right: r.right - s(20), bottom: r.bottom - s(20) };
    if !values.is_empty() {
        c.area(inner, values, max, color);
    }
    inner
}

/// The Memory and CPU screens: number and graph on the left, the process
/// list (a real control) on the right.
pub(super) unsafe fn proc_page(c: &Canvas, v: &View, rc: RECT, page: usize) {
    let s = |x: i32| c.s(x);
    let graph = page == P_CPU || v.mem_graph;
    let g = proc_geo(rc.right, rc.bottom, c.d, graph);
    let Some(snap) = &v.snap else { return };
    if page == P_MEMORY {
        number_card(c, g.head, &format::bytes(snap.mem_free()),
            &format!("free  \u{b7}  {} of {} in use", format::bytes(snap.mem_used), format::bytes(snap.mem_total)), RAM_PURPLE, Some(snap.mem_percent()), v.mem_limit);
        if let Some(gr) = g.graph {
            graph_card(c, gr, &format!("Memory use: alert above {}%", v.mem_limit), v.hist.len(), &hist(v, |h| h.mem), Some(100.0), RAM_PURPLE, s(32));
            // The X that closes the graph (top right; top left in
            // right-to-left languages), drawn as two lines, not a character.
            let x = g.toggle;
            c.round(x, ZEBRA, s(6));
            let m = s(9);
            let p = CreatePen(PS_SOLID, s(2).max(1), MUTED);
            let op = SelectObject(c.dc, p);
            MoveToEx(c.dc, x.left + m, x.top + m, std::ptr::null_mut());
            LineTo(c.dc, x.right - m, x.bottom - m);
            MoveToEx(c.dc, x.right - m, x.top + m, std::ptr::null_mut());
            LineTo(c.dc, x.left + m, x.bottom - m);
            SelectObject(c.dc, op);
            DeleteObject(p);
        } else {
            c.button(g.toggle, "Show graph");
        }
    } else {
        number_card(c, g.head, &format::percent(snap.cpu_percent), "all processor cores together", CPU_BLUE, Some(snap.cpu_percent), v.cpu_limit);
        if let Some(gr) = g.graph {
            graph_card(c, gr, &format!("CPU alert: above {}% for 1 minute", v.cpu_limit), v.hist.len(), &hist(v, |h| h.cpu), Some(100.0), CPU_BLUE, 0);
        }
    }
    if page == P_CPU && v.can_elevate {
        admin_bar(c, rc, "Run as admin to see all processes");
    }
    // The count, above the list.
    if !v.proc_note.is_empty() {
        c.text(c.small, MUTED, RECT { left: g.list.left, top: g.list.top - s(22), right: g.list.right, bottom: g.list.top - s(4) }, &v.proc_note, 0);
    }
}

/// The orange bar that restarts the app as administrator.
pub(super) unsafe fn admin_bar(c: &Canvas, rc: RECT, words: &str) {
    let r = admin_rect(rc.right, c.d);
    c.round(r, NET_ORANGE, c.s(8));
    let font = ui_font(c.d, 14, 600);
    c.text(font, CARD, r, words, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    DeleteObject(font);
}

pub(super) unsafe fn metric_page(c: &Canvas, v: &View, rc: RECT, page: usize) {
    let s = |x: i32| c.s(x);
    let Some(snap) = &v.snap else { return };
    let x0 = s(28);
    let cw = rc.right - s(56);
    let top = s(8 + 24 + 52);
    let mut head = RECT { left: x0, top, right: x0 + cw, bottom: top + s(120) };
    let mut graph = RECT { left: x0, top: head.bottom + s(16), right: x0 + cw, bottom: (rc.bottom - s(24)).max(head.bottom + s(120)) };
    if page == P_NETWORK {
        let g = net_geo(rc.right, rc.bottom, c.d);
        (head, graph) = (g.head, g.graph);
        if v.can_elevate {
            admin_bar(c, rc, "Run as admin to see each speed");
        }
        let label = RECT { left: g.list.left, top: g.list.top - s(22), right: g.list.right, bottom: g.list.top - s(4) };
        c.text(c.small, MUTED, label, "Programs with open connections, their speed and who they talk to. Only administrators can measure speed.", 0);
    }
    if page == P_GPU {
        let (big, sub) = match snap.gpu_percent {
            Some(p) => (format::percent(p), "the busiest part of the GPU (3D, video, copy...), as Task Manager shows it".to_string()),
            None => ("-".to_string(), if v.gpu_note.is_empty() { "Reading...".to_string() } else { v.gpu_note.clone() }),
        };
        number_card(c, head, &big, &sub, GPU_TEAL, snap.gpu_percent, 100);
        graph_card(c, graph, "GPU use", v.hist.len(), &hist(v, |h| h.gpu), Some(100.0), GPU_TEAL, 0);
        return;
    }
    number_card(c, head, &format!("\u{2193} {}", format::mbps(snap.net_down_bps)), &format::net_detail(snap.net_connected, snap.net_up_bps), NET_ORANGE, None, 0);
    let inner = graph_card(c, graph, "Download speed. There are no network alerts.", v.hist.len(), &[], None, NET_ORANGE, 0);
    let half = (inner.bottom - inner.top) / 2;
    c.area(RECT { bottom: inner.top + half - s(8), ..inner }, &hist(v, |h| h.down), None, NET_ORANGE);
    c.text(c.small, MUTED, RECT { left: inner.left, top: inner.top + half, right: inner.right, bottom: inner.top + half + s(18) }, "Upload speed", 0);
    c.area(RECT { top: inner.top + half + s(22), ..inner }, &hist(v, |h| h.up), None, CPU_BLUE);
}
