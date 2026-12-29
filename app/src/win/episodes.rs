//! From an alert to its line, its notification and its explanation, and the
//! usage history behind the Activity graph. UI thread only.

use super::*;

impl App {
    /// Adds a spike to the alert it goes on from. False when that alert is
    /// gone from the list.
    pub(super) fn spike_goes_on(&mut self, info: &SpikeInfo, now: u64) -> bool {
        let Some(i) = self.episodes.iter().rposition(|e| e.volume() == info.volume) else { return false };
        let id = self.episodes[i].entry;
        if !self.entries.iter().any(|e| e.id == id) {
            return false;
        }
        let again = self.episodes[i].add(info.clone());
        self.save_episode(i);
        if again && alerts::should_notify(&self.cfg, now, self.paused_until) {
            self.note_spike(id, 0);
        }
        true
    }

    /// Writes what is known now into the alert's entry.
    pub(super) fn save_episode(&mut self, i: usize) {
        let ep = &self.episodes[i];
        let Some(e) = self.entries.iter_mut().find(|e| e.id == ep.entry) else { return };
        let (title, details) = ep.text();
        if e.title == title && e.details == details {
            return;
        }
        (e.title, e.details) = (title, details);
        store::rewrite_activity(&self.entries);
        self.appended = 0;
        self.refill_activity(None);
    }

    /// Storage spikes whose late evidence is in: correct their alerts, then
    /// ask the folder cache which folders grew.
    pub(super) fn settle_spikes(&mut self) {
        for info in self.spikes.take_settled() {
            let Some(i) = self.episodes.iter().position(|e| e.has(info.id)) else { continue };
            let id = self.episodes[i].entry;
            if info.ignored {
                if self.episodes[i].remove(info.id) {
                    self.episodes.remove(i);
                    self.entries.retain(|e| e.id != id);
                    self.spike_note.take_if(|n| n.0 == id);
                    store::rewrite_activity(&self.entries);
                    self.appended = 0;
                    self.refill_activity(None);
                } else {
                    self.save_episode(i);
                }
                continue;
            }
            let ask = foldercache::Ask { spike: info.id, root: format!("{}\\", info.volume), grew: info.grew, since: info.from };
            self.episodes[i].settle(info);
            self.save_episode(i);
            if !self.cache.ask_growth(ask) {
                self.show_spike_note(id);
            }
        }
    }

    /// Notifies about a storage spike once its cause is known, or after
    /// waiting long enough. One already waiting for another alert goes first.
    pub(super) fn note_spike(&mut self, id: u64, more: usize) {
        if let Some(n) = self.spike_note.as_ref().filter(|n| n.0 != id) {
            self.show_spike_note(n.0);
        }
        let wait = std::time::Duration::from_secs(SETTLE_SECS + 12);
        self.spike_note.get_or_insert((id, more, std::time::Instant::now() + wait));
    }

    /// Shows the notification waiting for this alert, if there is one.
    pub(super) fn show_spike_note(&mut self, id: u64) {
        let Some((_, more, _)) = self.spike_note.take_if(|n| n.0 == id) else { return };
        let Some(e) = self.entries.iter().find(|e| e.id == id) else { return };
        let why = self.episodes.iter().find(|e| e.entry == id).and_then(|e| e.line());
        self.balloon_entry = Some(id);
        self.tray.balloon(&e.title, &note_text(why, more));
    }

    /// Fills the list, keeping the selection (by id, not position) when
    /// new alerts arrive while the window is open.
    pub(super) fn refill_activity(&mut self, select: Option<u64>) {
        let vols: Vec<String> = self.all_volumes.iter().map(|v| v.id.clone()).collect();
        let choices = activity::drive_choices(&vols, &self.entries);
        let Some(ui) = self.act.as_mut() else { return };
        ui.set_drive_choices(choices);
        ui.sync_tab();
        let keep = select.or_else(|| ui.selected_index().and_then(|i| self.act_ids.get(i).copied()));
        let drive = ui.drive_key();
        let shown = activity::filter_drive(&self.entries, ui.tab().filter(), drive.as_deref());
        self.act_ids = shown.iter().map(|e| e.id).collect();
        // The newest is picked at first, so there is always something to do.
        let idx = keep.and_then(|id| self.act_ids.iter().position(|x| *x == id)).or((!shown.is_empty()).then_some(0));
        ui.fill(&shown, idx);
        let entry = idx.and_then(|i| shown.get(i).copied());
        let sug = match entry {
            Some(e) => Some(activity::suggestion(e, self.elevated, REPO)),
            None => (ui.tab() == chart::Metric::Network).then(|| activity::network_help(self.elevated)),
        };
        ui.show_details(entry, shown.is_empty(), sug.as_ref());
        self.refresh_chart();
    }

    /// Adds what each app used to the history, every ten seconds. True when
    /// the graphs have something new to show.
    pub(super) fn record_usage(&mut self, snap: &Snapshot) -> bool {
        self.usage.cpu(snap.cpu_percent);
        self.usage.net(snap.net_down_bps, snap.net_up_bps);
        if !self.usage.due(snap.at) {
            return false;
        }
        let page_files = iowrites::page_files();
        let size = |id: &str| page_files.iter().filter(|p| p.0.eq_ignore_ascii_case(id)).map(|p| p.1).sum();
        let drives: Vec<usage::DriveNow> =
            snap.volumes.iter().map(|v| usage::DriveNow { id: v.id.clone(), free: v.free, page_file: size(&v.id) }).collect();
        let mut procs = self.io.usage();
        self.note_starters();
        self.starters.windows(&tasks::windowed());
        // Windows lets only administrators measure this.
        if self.elevated {
            let moved = self.net_moved.read();
            procs.iter_mut().for_each(|p| p.net = moved.get(&p.pid).copied().unwrap_or(0));
        }
        let new = self.usage.record(snap.at, snap.mem_used, tasks::cores(), &drives, &procs);
        if snap.at.abs_diff(self.usage_saved) >= USAGE_SAVE_SECS {
            self.usage_saved = snap.at;
            self.save_usage();
        }
        new
    }

    /// Remembers who started what, from the process records just read.
    pub(super) fn note_starters(&mut self) {
        self.starters.note(signing::filetime(std::time::SystemTime::now()), &self.io.seen());
        self.settings_of.find(&mut self.starters);
    }

    pub(super) fn save_usage(&mut self) {
        if !store::save_usage(&mut self.usage) && !self.usage_unsaved {
            self.usage_unsaved = true;
            report::log("warn", "The usage history can't be saved");
        }
    }

    /// Works out the Activity graph again. Only while that screen shows.
    pub(super) fn refresh_chart(&mut self) {
        let Some(ui) = self.act.as_ref().filter(|u| u.page == mainwin::P_ACTIVITY) else { return };
        let (tab, range, now) = (ui.tab(), ui.range(), now_secs());
        let drive = ui.drive_key().or_else(|| chart::busiest_drive(&self.usage, range, now)).unwrap_or_default();
        let mut c = chart::chart(&self.usage, &mut self.colors, tab, range, &drive, now);
        if let Some(c) = &mut c {
            c.mark(&activity::filter_drive(&self.entries, tab.filter(), Some(&drive)));
        }
        activitypage::show(activitypage::Shown {
            chart: c,
            mem_total: self.last.as_ref().map_or(0, |s| s.mem_total),
            cpu_limit: self.cfg.cpu_alert.then_some(self.cfg.cpu_limit),
            picked: ui.selected_index().and_then(|i| self.act_ids.get(i).copied()),
            no_list: !activitypage::has_list(tab),
        });
        ui.invalidate();
    }
}

/// The text under a notification's title.
pub(super) fn note_text(why: Option<String>, more: usize) -> String {
    use monitor_core::i18n::{tr, trn};
    // Whole sentences, one after the other.
    let mut s = why.map(|w| format!("{w} ")).unwrap_or_default();
    if more > 0 {
        s.push_str(&trn("And {0} more.", "And {0} more.", more as u64));
        s.push(' ');
    }
    s.push_str(tr("Click to see details."));
    s
}
