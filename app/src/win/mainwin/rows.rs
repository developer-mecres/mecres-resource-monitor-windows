//! Filling and drawing the lists: activity, memory, CPU, network, drives and
//! folders.

use super::*;

impl Ui {
    /// The Disks screen's drive list: every drive found, turned-off ones
    /// included, each with its check box (moved here from Settings).
    pub(super) fn fill_drives(&mut self, c: &Settings, volumes: &[Volume]) {
        let ids: Vec<String> = volumes.iter().map(|v| v.id.clone()).collect();
        let relayout = ids.len() != self.drives.len();
        let mut rows: Vec<(String, isize)> = volumes
            .iter()
            .map(|v| {
                let on = c.monitors_volume(&v.id);
                let pct = v.used_percent();
                let level: isize = if pct >= c.disk_limit as f64 { 2 } else if pct >= c.disk_limit as f64 - 10.0 { 1 } else { 0 };
                let text = format!("{}\t{}\t{}", v.label, trf("{0} free of {1}", &[&format::bytes(v.free), &format::bytes(v.total)]), format::percent(pct));
                (text, (on as isize * ROW_ON) | (level << 5) | (((pct.clamp(0.0, 100.0) * 10.0) as isize) << 8))
            })
            .collect();
        if rows.is_empty() {
            rows.push((tr("No drives found").to_string(), ROW_NOTE));
        }
        let sel = list_sel(self.drives_list).filter(|i| *i < ids.len());
        fill_list(self.drives_list, &rows, sel, true);
        self.drives = ids;
        if relayout {
            self.layout();
        }
    }

    /// The folder list: `t` is what's counted so far (None: nothing picked).
    pub fn show_folders(&mut self, t: Option<&Totals>, empty_text: &str) {
        let (path, status, up) = match t {
            Some(t) => (t.path.clone(), folders::status(t), folders::parent(&t.path).is_some()),
            None => (String::new(), empty_text.to_string(), false),
        };
        set_window_text(self.folder_path, &if path.is_empty() { tr("Folders").to_string() } else { trf("Folders in {0}", &[&path]) });
        set_window_text(self.folder_status, &status);
        let mut rows: Vec<(String, isize)> = Vec::new();
        let mut names: Vec<Option<String>> = Vec::new();
        if let Some(t) = t {
            let sorted = folders::sorted(t);
            let top = sorted.first().map(|f| f.bytes).unwrap_or(0).max(t.loose_bytes).max(1);
            let bar = |b: u64| ((((b as f64 / top as f64) * 1000.0) as isize).clamp(0, 1000)) << 8;
            for f in sorted {
                let (note, flag) = if f.denied {
                    (tr("Can't be read without administrator rights").to_string(), ROW_DENIED)
                } else if !f.done {
                    (tr("Counting...").to_string(), ROW_COUNTING)
                } else if f.unreadable > 0 {
                    (trn("{0} folder inside can't be read", "{0} folders inside can't be read", f.unreadable as u64), 0)
                } else {
                    (trn("{0} file", "{0} files", f.files), 0)
                };
                let size = if f.denied { "-".to_string() } else { format::bytes(f.bytes) };
                rows.push((format!("{}\t{}\t{}", f.name, size, note), flag | bar(f.bytes)));
                names.push((!f.denied).then(|| f.name.clone()));
            }
            if t.loose_files > 0 {
                rows.push((format!("{}\t{}\t{}", tr("Files in this folder"), format::bytes(t.loose_bytes), trn("{0} file", "{0} files", t.loose_files)), ROW_LOOSE | bar(t.loose_bytes)));
                names.push(None);
            }
        }
        let keep = list_sel(self.folders_list).and_then(|i| self.folder_rows.get(i).cloned().flatten());
        let sel = keep.and_then(|k| names.iter().position(|n| n.as_deref() == Some(k.as_str())));
        // The same folder refreshing keeps its scroll; a new one starts at the top.
        fill_list(self.folders_list, &rows, sel, path == self.shown_path);
        self.folder_rows = names;
        self.shown_path = path;
        let shown = t.is_some();
        if shown != self.folders_shown || up != self.folder_up_shown {
            self.folders_shown = shown;
            self.folder_up_shown = up;
            self.show_controls();
            self.layout();
        }
    }

    /// The Memory list: apps by memory, biggest first; groups open and
    /// close to show their processes.
    pub fn fill_memory(&mut self, groups: &[Group], open: &std::collections::HashSet<String>, measuring: bool) {
        let mut rows: Vec<(String, isize)> = Vec::new();
        let mut map: Vec<Option<MemRow>> = Vec::new();
        let users = tasks::many_users(groups.iter().flat_map(|g| g.members.iter().map(|m| m.user.as_deref())));
        let owner = |u: &Option<String>| u.clone().filter(|_| users).unwrap_or_default();
        for g in groups {
            // A group of several accounts says so.
            let whole = match g.members.first() {
                Some(m) if !tasks::many_users(g.members.iter().map(|m| m.user.as_deref())) => owner(&m.user),
                _ if users => tr_ctx("user accounts\u{4}Several").to_string(),
                _ => String::new(),
            };
            let os = if g.os { ROW_OS } else { 0 };
            let pids: Vec<u32> = g.members.iter().map(|m| m.pid).collect();
            let start = g.start.as_ref().map(|s| s.to_string()).unwrap_or_default();
            if g.members.len() > 1 {
                let is_open = open.contains(&g.key);
                let count = trn("{0} process", "{0} processes", g.members.len() as u64);
                rows.push((format!("{}\t{count}\t{}\t{whole}\t{start}", g.label, format::bytes(g.mem)), ROW_GROUP | os | if is_open { ROW_OPEN } else { 0 }));
                map.push(Some(MemRow { key: g.key.clone(), pid: None, pids: pids.clone(), group: true }));
                if is_open {
                    for m in &g.members {
                        let mem = m.mem.map(format::bytes).unwrap_or_else(|| "-".into());
                        rows.push((format!("{}\t{}\t{}\t{}", tasks::titled(&m.name, m.runs.as_deref()), trf("PID {0}", &[&m.pid]), mem, owner(&m.user)), ROW_CHILD | os));
                        map.push(Some(MemRow { key: g.key.clone(), pid: Some(m.pid), pids: vec![m.pid], group: false }));
                    }
                }
            } else if let Some(m) = g.members.first() {
                let mem = m.mem.map(format::bytes).unwrap_or_else(|| "-".into());
                rows.push((format!("{}\t{}\t{}\t{whole}\t{start}", g.label, trf("PID {0}", &[&m.pid]), mem), os));
                map.push(Some(MemRow { key: g.key.clone(), pid: Some(m.pid), pids, group: false }));
            }
        }
        if rows.is_empty() {
            rows.push((if measuring { tr("Reading processes...") } else { tr("No processes could be read") }.to_string(), ROW_NOTE));
            map.push(None);
        }
        // Keep the picked row picked (by app and pid, not position).
        let keep = list_sel(self.mem_list).and_then(|i| self.mem_rows.get(i).cloned().flatten());
        let sel = keep.and_then(|k| map.iter().position(|r| r.as_ref().is_some_and(|r| r.key == k.key && r.pid == k.pid && r.group == k.group)));
        let who = map
            .iter()
            .enumerate()
            .map(|(i, r)| r.as_ref().map(|r| (rows[i].0.split('\t').next().unwrap_or_default().to_string(), r.pids.clone())))
            .collect();
        PROC_ROWS.with(|p| p.borrow_mut()[0] = who);
        fill_list(self.mem_list, &rows, sel, true);
        self.mem_rows = map;
    }

    /// The CPU list: every process, busiest first, whole-number percent.
    pub fn fill_cpu(&mut self, list: &[CpuRow], measuring: bool, show_all: bool) {
        let users = tasks::many_users(list.iter().map(|r| r.user.as_deref()));
        let mut rows: Vec<(String, isize)> = list
            .iter()
            .map(|r| {
                let user = r.user.as_deref().filter(|_| users).unwrap_or("");
                (format!("{}\t{}\t{}\t{user}", r.name, trf("PID {0}", &[&r.pid]), tasks::cpu_text(r.pct)), 0)
            })
            .collect();
        let mut map: Vec<Option<(u32, Option<u64>)>> = list.iter().map(|r| Some((r.pid, r.created))).collect();
        if rows.is_empty() {
            let t = if measuring {
                tr("Measuring...")
            } else if show_all {
                tr("No processes could be read")
            } else {
                tr("Nothing is using more than 1% right now. Tick \"Show all processes\" to see every one.")
            };
            rows.push((t.to_string(), ROW_NOTE));
            map.push(None);
        }
        let keep = list_sel(self.cpu_list).and_then(|i| self.cpu_rows.get(i).copied().flatten());
        let sel = keep.and_then(|k| map.iter().position(|r| *r == Some(k)));
        let who = map.iter().zip(list).map(|(r, c)| r.map(|(pid, _)| (c.name.clone(), vec![pid]))).collect();
        PROC_ROWS.with(|p| p.borrow_mut()[1] = who);
        fill_list(self.cpu_list, &rows, sel, true);
        self.cpu_rows = map;
    }

    /// The Network list: processes with open connections, most first.
    pub fn fill_net(&mut self, list: &[NetRow]) {
        let users = tasks::many_users(list.iter().map(|r| r.user.as_deref()));
        let speed = |v: Option<u64>| v.map_or_else(|| "\u{2014}".to_string(), |b| format::mbps(b as f64));
        let mut rows: Vec<(String, isize)> = list
            .iter()
            .map(|r| {
                let user = r.user.as_deref().filter(|_| users).unwrap_or("");
                let name = if r.count > 1 { format!("{} ({})", r.name, r.count) } else { r.name.clone() };
                let (down, up) = (trf("\u{2193} {0}", &[&speed(r.down)]), trf("\u{2191} {0}", &[&speed(r.up)]));
                (format!("{name}\t{}\t{down}\t{user}\t{up}", r.address), 0)
            })
            .collect();
        let mut map: Vec<Option<(u32, Option<u64>)>> = list.iter().map(|r| Some((r.pid, r.created))).collect();
        if rows.is_empty() {
            rows.push((tr("No program has an open connection right now.").to_string(), ROW_NOTE));
            map.push(None);
        }
        let keep = list_sel(self.net_list).and_then(|i| self.net_rows.get(i).copied().flatten());
        let sel = keep.and_then(|k| map.iter().position(|r| *r == Some(k)));
        let who = map.iter().zip(list).map(|(r, c)| r.map(|(pid, _)| (c.name.clone(), vec![pid]))).collect();
        PROC_ROWS.with(|p| p.borrow_mut()[2] = who);
        fill_list(self.net_list, &rows, sel, true);
        self.net_rows = map;
    }
}

/// A control's text.
pub(super) fn window_text(h: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: our buffer and its length.
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub(super) fn set_window_text(h: HWND, text: &str) {
    let t = w(text);
    // SAFETY: our control; the string lives through the call.
    unsafe { SetWindowTextW(h, t.as_ptr()) };
}

pub(super) fn list_sel(h: HWND) -> Option<usize> {
    // SAFETY: a list box of ours. LB_ERR is -1.
    let i = unsafe { SendMessageW(h, LB_GETCURSEL, 0, 0) };
    (i >= 0).then_some(i as usize)
}

/// Refills a list box without flicker. `keep_top`: keep the scroll position
/// (a refresh), else start at the top.
pub(super) fn fill_list(h: HWND, rows: &[(String, isize)], select: Option<usize>, keep_top: bool) {
    // SAFETY: our list box; each string lives through its call.
    unsafe {
        let top = SendMessageW(h, LB_GETTOPINDEX, 0, 0);
        SendMessageW(h, WM_SETREDRAW, 0, 0);
        SendMessageW(h, LB_RESETCONTENT, 0, 0);
        for (text, data) in rows {
            let t = w(text);
            let i = SendMessageW(h, LB_ADDSTRING, 0, t.as_ptr() as LPARAM);
            if i >= 0 {
                SendMessageW(h, LB_SETITEMDATA, i as usize, *data);
            }
        }
        if let Some(i) = select {
            SendMessageW(h, LB_SETCURSEL, i, 0);
        }
        if keep_top && top > 0 && (top as usize) < rows.len() {
            SendMessageW(h, LB_SETTOPINDEX, top as usize, 0);
        }
        SendMessageW(h, WM_SETREDRAW, 1, 0);
        InvalidateRect(h, std::ptr::null(), 1);
    }
}

pub(super) unsafe fn draw_text(dc: HDC, f: HFONT, color: u32, r: RECT, t: &str, flags: u32) {
    SelectObject(dc, f);
    SetTextColor(dc, color);
    let mut rr = r;
    put_text(dc, t, &mut rr, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
}

pub(super) unsafe fn text_width(dc: HDC, f: HFONT, t: &str) -> i32 {
    SelectObject(dc, f);
    let mut rr = RECT { left: 0, top: 0, right: 10_000, bottom: 100 };
    put_text(dc, t, &mut rr, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    rr.right
}

/// Draws one row of the Activity, Memory, CPU, drive or folder list: rows
/// in alternating colours so each is easy to tell apart, the picked one
/// highlighted.
pub(super) unsafe fn draw_row(di: &DRAWITEMSTRUCT) {
    if di.itemID == u32::MAX {
        return;
    }
    let dc = di.hDC;
    let r = di.rcItem;
    let d = content_dpi(di.hwndItem);
    let s = |v: i32| v * d / 96;
    let id = di.CtlID as i32;
    let data = di.itemData as isize;
    let flags = data & 0xFF;
    let note = flags & ROW_NOTE != 0;
    let selected = di.itemState & ODS_SELECTED != 0 && !note;
    let bg = if selected { ROW_SELECTED } else if di.itemID % 2 == 1 { ZEBRA } else { CARD };
    let b = CreateSolidBrush(bg);
    FillRect(dc, &r, b);
    DeleteObject(b);
    // The row's text, columns split by tabs.
    let len = SendMessageW(di.hwndItem, LB_GETTEXTLEN, di.itemID as usize, 0).max(0) as usize;
    let mut buf = vec![0u16; len + 1];
    if len > 0 {
        SendMessageW(di.hwndItem, LB_GETTEXT, di.itemID as usize, buf.as_mut_ptr() as LPARAM);
    }
    let text = String::from_utf16_lossy(&buf[..len]);
    let cols: Vec<&str> = text.split('\t').collect();
    let col = |i: usize| cols.get(i).copied().unwrap_or("");
    let font = ui_font(d, 14, 400);
    let bold = ui_font(d, 14, 600);
    let small = ui_font(d, 12, 400);
    let of = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as i32);
    let pad = s(12);
    let inner = RECT { left: r.left + pad, top: r.top, right: r.right - pad, bottom: r.bottom };
    if note {
        draw_text(dc, small, MUTED, inner, col(0), DT_LEFT);
    } else {
        match id {
            ID_LIST => {
                // When and how much on the sides; what and why in between.
                let up = RECT { top: r.top + s(5), bottom: r.top + s(27), ..inner };
                let low = RECT { top: r.top + s(26), bottom: r.bottom - s(4), ..inner };
                let left = inner.left + s(98);
                draw_text(dc, small, MUTED, RECT { right: left - s(6), ..up }, col(0), DT_LEFT);
                let vw = text_width(dc, bold, col(3));
                draw_text(dc, bold, TEXT, RECT { left: inner.right - vw, ..up }, col(3), DT_RIGHT);
                let right = if vw > 0 { inner.right - vw - s(10) } else { inner.right };
                draw_text(dc, bold, TEXT, RECT { left, right, ..up }, col(1), DT_LEFT);
                draw_text(dc, small, MUTED, RECT { left, ..low }, col(2), DT_LEFT);
            }
            ID_NET_LIST if !col(1).is_empty() || !col(2).is_empty() => {
                // From the right: up, down, whose, then who it talks to.
                let mut right = inner.right;
                for (text, font, ink, width) in [(col(4), bold, NET_ORANGE, 92), (col(2), bold, NET_ORANGE, 92), (col(3), small, MUTED, 70)] {
                    if !text.is_empty() {
                        draw_text(dc, font, ink, RECT { left: right - s(width), right, ..inner }, text, DT_RIGHT);
                        right -= s(width + 8);
                    }
                }
                let split = inner.left + (right - inner.left) * 45 / 100;
                draw_text(dc, small, MUTED, RECT { left: split + s(8), right, ..inner }, col(1), DT_LEFT);
                draw_text(dc, font, TEXT, RECT { right: split, ..inner }, col(0), DT_LEFT);
            }
            ID_MEM_LIST | ID_CPU_LIST | ID_NET_LIST => {
                let child = flags & ROW_CHILD != 0;
                let mut left = inner.left + if child { s(26) } else { 0 };
                if flags & ROW_GROUP != 0 {
                    // A small triangle: pointing right when closed, down when open.
                    let cx = left + s(6);
                    let cy = (r.top + r.bottom) / 2;
                    if flags & ROW_OPEN != 0 {
                        filled(dc, [POINT { x: cx - s(5), y: cy - s(3) }, POINT { x: cx + s(5), y: cy - s(3) }, POINT { x: cx, y: cy + s(3) }], MUTED);
                    } else {
                        filled(dc, [POINT { x: cx - s(3), y: cy - s(5) }, POINT { x: cx + s(3), y: cy }, POINT { x: cx - s(3), y: cy + s(5) }], MUTED);
                    }
                }
                if id == ID_MEM_LIST && !child {
                    left += s(20);
                }
                let value = col(2);
                let vw = text_width(dc, bold, value);
                let value_r = RECT { left: inner.right - vw, ..inner };
                let ink = match id {
                    ID_CPU_LIST => CPU_BLUE,
                    ID_NET_LIST => NET_ORANGE,
                    _ => RAM_PURPLE,
                };
                draw_text(dc, bold, ink, value_r, value, DT_RIGHT);
                let mut mid_r = RECT { left: value_r.left - s(12) - s(80), right: value_r.left - s(12), ..inner };
                draw_text(dc, small, MUTED, mid_r, col(1), DT_RIGHT);
                // Whose it is, when the list has more than one account.
                if !col(3).is_empty() {
                    let user_r = RECT { left: mid_r.left - s(100), right: mid_r.left - s(8), ..inner };
                    draw_text(dc, small, MUTED, user_r, col(3), DT_RIGHT);
                    mid_r.left = user_r.left;
                }
                let name_font = if flags & (ROW_GROUP | ROW_OS) != 0 && !child { bold } else { font };
                let name_r = RECT { left, right: mid_r.left - s(8), ..inner };
                draw_text(dc, name_font, TEXT, name_r, col(0), DT_LEFT);
                // Who started it, in what room the name leaves.
                let after = left + text_width(dc, name_font, col(0)) + s(10);
                if !col(4).is_empty() && after + s(60) < name_r.right {
                    draw_text(dc, small, MUTED, RECT { left: after, ..name_r }, col(4), DT_LEFT);
                }
            }
            ID_DRIVES => {
                let on = flags & ROW_ON != 0;
                let level = (flags >> 5) & 3;
                let pct = (data >> 8) as f64 / 10.0;
                let cb = s(18);
                let top = r.top + s(8);
                // A check box drawn like Windows 11's: blue with a white tick
                // when on, an outline when off.
                let box_ = RECT { left: inner.left, top, right: inner.left + cb, bottom: top + cb };
                if on {
                    rounded(dc, box_, ACCENT, s(6));
                    let p = CreatePen(PS_SOLID, s(2).max(1), CARD);
                    let op = SelectObject(dc, p);
                    MoveToEx(dc, box_.left + s(4), box_.top + s(9), std::ptr::null_mut());
                    LineTo(dc, box_.left + s(7), box_.top + s(12));
                    LineTo(dc, box_.left + s(14), box_.top + s(5));
                    SelectObject(dc, op);
                    DeleteObject(p);
                } else {
                    rounded(dc, box_, MUTED, s(6));
                    rounded(dc, RECT { left: box_.left + 1, top: box_.top + 1, right: box_.right - 1, bottom: box_.bottom - 1 }, CARD, s(5));
                }
                let tx = inner.left + cb + s(12);
                let line1 = RECT { left: tx, top: r.top + s(6), right: inner.right, bottom: r.top + s(28) };
                let sizes = if on { format!("{}   {}", col(1), trf("{0} used", &[&col(2)])) } else { tr("Not monitored").to_string() };
                let sw = text_width(dc, small, &sizes);
                draw_text(dc, small, MUTED, RECT { left: line1.right - sw, ..line1 }, &sizes, DT_RIGHT);
                draw_text(dc, bold, if on { TEXT } else { MUTED }, RECT { right: line1.right - sw - s(12), ..line1 }, col(0), DT_LEFT);
                // A bar like the Overview's, coloured by how close it is to the limit.
                let by = r.top + s(36);
                let bw = inner.right - tx;
                rounded(dc, RECT { left: tx, top: by, right: inner.right, bottom: by + s(6) }, ROW_LINE, s(4));
                let c = if !on {
                    BORDER
                } else {
                    match level {
                        2 => RED,
                        1 => WARN_FG,
                        _ => DISK_GREEN,
                    }
                };
                let fw = (bw as f64 * pct / 100.0) as i32;
                if fw > 0 {
                    rounded(dc, RECT { left: tx, top: by, right: tx + fw.max(s(6)), bottom: by + s(6) }, c, s(4));
                }
            }
            ID_FOLDERS => {
                let frac = (data >> 8) as f64 / 1000.0;
                let sw = s(90);
                let note_w = s(250);
                let top = RECT { bottom: r.bottom - s(8), ..inner };
                draw_text(dc, bold, TEXT, RECT { left: top.right - sw, ..top }, col(1), DT_RIGHT);
                let note_color = if flags & ROW_DENIED != 0 { WARN_FG } else { MUTED };
                draw_text(dc, small, note_color, RECT { left: top.right - sw - s(12) - note_w, right: top.right - sw - s(12), ..top }, col(2), DT_RIGHT);
                let name_r = RECT { right: top.right - sw - note_w - s(24), ..top };
                draw_text(dc, if flags & ROW_LOOSE != 0 { small } else { font }, TEXT, name_r, col(0), DT_LEFT);
                // How big it is next to the largest, as a thin bar.
                let by = r.bottom - s(9);
                let bw = ((inner.right - inner.left) as f64 * frac) as i32;
                if bw > 0 && flags & ROW_DENIED == 0 {
                    let c = tint(DISK_GREEN, if flags & ROW_COUNTING != 0 { 0.35 } else { 0.8 });
                    rounded(dc, RECT { left: inner.left, top: by, right: inner.left + bw.max(s(3)), bottom: by + s(4) }, c, s(4));
                }
            }
            _ => draw_text(dc, font, TEXT, inner, col(0), DT_LEFT),
        }
    }
    SelectObject(dc, of);
    for f in [font, bold, small] {
        DeleteObject(f);
    }
    if di.itemState & ODS_FOCUS != 0 && GetFocus() == di.hwndItem {
        DrawFocusRect(dc, &r);
    }
}
