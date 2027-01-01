//! Where every control goes at each window size, scale and scroll position.

use super::*;

impl Ui {
    pub(super) fn apply_fonts(&self) {
        let d = self.dpi();
        // SAFETY: our controls and fonts.
        unsafe {
            // A copy, so no borrow is held while the list box works.
            let items = NAV.with(|n| n.borrow().clone());
            for (i, it) in items.iter().enumerate() {
                if it.is_some() {
                    SendMessageW(self.nav, LB_SETITEMHEIGHT, i, (NAV_ITEM * d / 96) as LPARAM);
                }
            }
            for (h, id) in self.row_lists() {
                SendMessageW(h, LB_SETITEMHEIGHT, 0, (row_height(id) * d / 96) as LPARAM);
            }
            let mut all = vec![self.nav, self.drive_filter, self.details, self.show_all, self.folder_up];
            all.extend(self.sug);
            all.extend(&self.ranges);
            all.extend(self.kill_btns);
            all.extend(self.row_lists().iter().map(|(h, _)| *h));
            for h in all {
                SendMessageW(h, WM_SETFONT, self.font as WPARAM, 1);
            }
            SendMessageW(self.folder_path, WM_SETFONT, self.head as WPARAM, 1);
            SendMessageW(self.folder_status, WM_SETFONT, self.small as WPARAM, 1);
            for c in &self.ctls {
                let f = match c.kind {
                    Kind::Head => self.head,
                    Kind::Sub => self.small,
                    _ => self.font,
                };
                SendMessageW(c.hwnd, WM_SETFONT, f as WPARAM, 1);
            }
        }
    }

    pub fn rescale(&mut self) {
        let d = self.dpi();
        let old = [self.font, self.small, self.head];
        self.font = ui_font(d, 14, 400);
        self.small = ui_font(d, 12, 400);
        self.head = ui_font(d, 14, 600);
        self.apply_fonts();
        // SAFETY: the controls now hold the new fonts.
        unsafe {
            for f in old {
                DeleteObject(f);
            }
        }
        self.layout();
    }

    /// The controls of the list pages, with whether each shows now.
    pub(super) fn page_controls(&self) -> Vec<(HWND, bool)> {
        let p = self.page;
        let act = p == P_ACTIVITY;
        let procs = matches!(p, P_MEMORY | P_CPU | P_NETWORK);
        let disks = p == P_DISKS;
        let mut v = vec![
            (self.drive_filter, act && self.drive_picker),
            (self.list, act && self.list_shown),
            (self.details, act),
            (self.sug[0], act && !self.sug_actions.is_empty()),
            (self.sug[1], act && self.sug_actions.len() > 1),
            (self.mem_list, p == P_MEMORY),
            (self.cpu_list, p == P_CPU),
            (self.net_list, p == P_NETWORK),
            (self.show_all, p == P_CPU),
            (self.drives_list, disks),
            (self.folder_path, disks),
            (self.folder_status, disks),
            (self.folders_list, disks && self.folders_shown),
            (self.folder_up, disks && self.folder_up_shown),
        ];
        v.extend(self.tabs.iter().chain(&self.ranges).map(|h| (*h, act)));
        v.extend(self.kill_btns.iter().map(|h| (*h, procs && !self.os_picked.get())));
        v
    }

    /// Scroll the settings-style pages (they can be taller than the window).
    pub fn scroll_by(&mut self, dy: i32) {
        if painted(self.page) || self.page == P_ACTIVITY {
            return;
        }
        let max = self.scroll_max();
        let cur = SCROLL.with(|s| s.get());
        let new = (cur + dy).clamp(0, max);
        if new != cur {
            SCROLL.with(|s| s.set(new));
            self.layout();
            self.invalidate();
        }
    }

    pub fn layout(&self) {
        // SAFETY: our windows.
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut rc);
            // The title bar and left list: the real DPI.
            let d = GetDpiForWindow(self.hwnd).max(96) as i32;
            let s = |v: i32| v * d / 96;
            let cap = s(CAP_H);
            let nav_w = s(NAV_W);
            let (count, spacer) = NAV.with(|n| {
                let n = n.borrow();
                (n.iter().filter(|x| x.is_some()).count() as i32, n.iter().position(|x| x.is_none()).unwrap_or(0))
            });
            let nav_h = rc.bottom - cap - s(16);
            MoveWindow(self.nav, s(8), cap + s(4), nav_w - s(16), nav_h, 1);
            InvalidateRect(self.hwnd, &RECT { left: 0, top: cap, right: nav_w, bottom: rc.bottom }, 1);
            let item = nav_item_height(nav_h, count, d);
            for i in 0..=count as usize {
                let h = if i == spacer { (nav_h - item * count).max(1) } else { item };
                SendMessageW(self.nav, LB_SETITEMHEIGHT, i, h as LPARAM);
            }
            InvalidateRect(self.nav, std::ptr::null(), 1);
            MoveWindow(self.panel, nav_w, cap, (rc.right - nav_w).max(s(200)), (rc.bottom - cap).max(1), 1);
            // Everything inside the panel: the larger content DPI.
            let d = self.dpi();
            let s = |v: i32| v * d / 96;
            let mut pr: RECT = std::mem::zeroed();
            GetClientRect(self.panel, &mut pr);
            let scroll = SCROLL.with(|x| x.get());
            let x0 = s(28);
            let y0 = s(8 + 24 + 52) - scroll;
            let mut card_w = (pr.right - s(56)).min(s(900)).max(s(300));
            // Display modes: the preview beside the choices, or above them
            // when the window is too narrow for both.
            let mut y0c = y0;
            if self.page == P_DISPLAY {
                let (choices, side) = display_columns(pr.right * 96 / d - 56);
                card_w = s(choices);
                let top = s(8 + 24 + 52);
                PREVIEW.with(|p| {
                    p.set(match side {
                        Some((x, w)) => RECT { left: x0 + s(x), top, right: x0 + s(x + w), bottom: (pr.bottom - s(16)).max(top + s(260)) },
                        None => RECT { left: x0, top: y0, right: x0 + card_w, bottom: y0 + s(TOP_PREVIEW - 16) },
                    })
                });
                if side.is_none() {
                    y0c += s(TOP_PREVIEW);
                }
                let mut radios = [RECT { left: 0, top: 0, right: 0, bottom: 0 }; 3];
                for c in self.ctls.iter().filter(|c| c.kind == Kind::Radio) {
                    if let Some(r) = radios.get_mut((c.id - ID_MODE_WIDGET) as usize) {
                        let top = y0c + s(c.spec.1 - 10);
                        *r = RECT { left: x0, top, right: x0 + card_w, bottom: top + s(60) };
                    }
                }
                CHOICES.with(|c| c.set(radios));
            }
            let mv = |h: HWND, r: RECT| {
                MoveWindow(h, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), 1);
            };
            let aw = pr.right - s(56);
            if self.page == P_ACTIVITY {
                let g = activitypage::geo(pr.right, pr.bottom, d, self.sug_actions.len(), self.list_shown);
                let all = self.tabs.iter().chain(&self.ranges).chain(&self.sug);
                for (h, r) in all.zip(g.tabs.into_iter().chain(g.ranges).chain(g.buttons)) {
                    mv(*h, r);
                }
                mv(self.drive_filter, g.drive);
                mv(self.list, g.list);
                mv(self.details, g.details);
            }
            // Memory, CPU and Network: the number card on top, the list under
            // it and its buttons at the bottom.
            if matches!(self.page, P_MEMORY | P_CPU | P_NETWORK) {
                let ListGeo { list: area, buttons: b, .. } = list_geo(pr.right, pr.bottom, d, self.page);
                let list = match self.page {
                    P_MEMORY => self.mem_list,
                    P_CPU => self.cpu_list,
                    _ => self.net_list,
                };
                mv(list, area);
                // Narrow lists: the three buttons shrink together.
                let mut widths = [s(96), s(148), s(214)];
                let (want, room) = (widths.iter().sum::<i32>(), b.right - b.left - 2 * s(8));
                if want > room {
                    widths = widths.map(|w| w * room / want);
                }
                let mut right = b.right;
                for (i, h) in self.kill_btns.iter().enumerate().rev() {
                    mv(*h, RECT { left: (right - widths[i]).max(b.left), top: b.top, right, bottom: b.bottom });
                    right -= widths[i] + s(8);
                }
                // "Show all processes" sits at the bottom, under the CPU list.
                mv(self.show_all, RECT { left: area.left, top: b.bottom + s(6), right: area.right, bottom: b.bottom + s(30) });
            }
            // Disks: the drives (each with its check box), then the folders
            // of the one clicked.
            if self.page == P_DISKS {
                let n = self.drives.len().clamp(1, 4) as i32;
                let lh = n * s(row_height(ID_DRIVES)) + s(4);
                // Below the help line, clear of the title above it.
                let top = s(8 + 24 + 62);
                mv(self.drives_list, RECT { left: x0, top, right: x0 + aw, bottom: top + lh });
                let line = top + lh + s(8);
                DISK_LINE.with(|c| c.set(line));
                let ft = line + s(30);
                let up_w = if self.folder_up_shown { s(140) } else { 0 };
                mv(self.folder_path, RECT { left: x0, top: ft, right: x0 + aw - up_w - s(8), bottom: ft + s(22) });
                mv(self.folder_up, RECT { left: x0 + aw - up_w, top: ft - s(4), right: x0 + aw, bottom: ft + s(26) });
                mv(self.folder_status, RECT { left: x0, top: ft + s(26), right: x0 + aw, bottom: ft + s(44) });
                let lt = ft + s(50);
                mv(self.folders_list, RECT { left: x0, top: lt, right: x0 + aw, bottom: (pr.bottom - s(24)).max(lt + s(60)) });
            }
            let mut cards = Vec::new();
            for c in &self.cards {
                if c.page == self.page {
                    cards.push(RECT { left: x0 + s(c.x), top: y0c + s(c.y), right: x0 + card_w, bottom: y0c + s(c.y + c.h) });
                }
            }
            CARDS.with(|x| *x.borrow_mut() = cards);
            for c in &self.ctls {
                let (x, y, w_, h) = c.spec;
                let left = if x >= 0 { x0 + s(x) } else { x0 + card_w + s(x) };
                let mut width = match w_ {
                    0 => (x0 + card_w - s(200) - left).max(s(60)),
                    -1 => (x0 + card_w - s(16) - left).max(s(60)),
                    v => s(v),
                };
                let mut left = left;
                // A right-aligned button grows to the left to fit a longer
                // translation, up to the room its row leaves it; its right
                // edge stays put. "..." cuts what is longer still.
                if c.kind == Kind::Button && x < 0 && w_ > 0 {
                    let need = s(button_units(self.font, d, &[&window_text(c.hwnd)], w_).min(200 - 24));
                    if need > width {
                        left -= need - width;
                        width = need;
                    }
                }
                let top = if c.page == P_DISPLAY { y0c } else { y0 };
                MoveWindow(c.hwnd, left, top + s(y), width, s(h), 1);
            }
            // The scroll bar shows only when the page is taller than the window.
            let max = if painted(self.page) || self.page == P_ACTIVITY { 0 } else { self.scroll_max() };
            let mut si: SCROLLINFO = std::mem::zeroed();
            si.cbSize = std::mem::size_of::<SCROLLINFO>() as u32;
            si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
            si.nMin = 0;
            si.nMax = if max > 0 { max + pr.bottom - 1 } else { 0 };
            si.nPage = if max > 0 { pr.bottom as u32 } else { 0 };
            si.nPos = scroll;
            SetScrollInfo(self.panel, SB_VERT, &si, 1);
        }
    }
}
