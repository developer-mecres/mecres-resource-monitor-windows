//! What the Memory, CPU, GPU, Network and Disks screens show, and what their
//! lists and buttons do. UI thread only.

use super::*;

impl App {
    /// GPU and temperature are read only while something shows them: the
    /// main window, the readout, or the tray icon's number.
    pub(super) fn update_sensor_wants(&mut self) {
        let c = &self.cfg;
        // SAFETY: our window.
        let main = self.act.as_ref().is_some_and(|u| unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 });
        let list = match c.display_mode {
            DisplayMode::Widget => &c.widget_metrics,
            DisplayMode::Sidebar => &c.sidebar_metrics,
            DisplayMode::Taskbar => &c.taskbar_metrics,
        };
        let gpu = c.show_gpu && (main || list.contains(&Metric::Gpu));
        let temp = c.show_temp && (main || list.contains(&Metric::Temp) || c.tray_shows == TrayShows::Temp);
        self.sensors.set_wanted(gpu, temp, c.refresh_secs);
    }

    /// GPU shows when switched on, unless this PC doesn't report it.
    pub(super) fn gpu_shown(&self) -> bool {
        self.cfg.show_gpu && self.sensors.gpu != sensors::Sensor::Missing
    }

    pub(super) fn temp_shown(&self) -> bool {
        self.cfg.show_temp && self.sensors.temp != sensors::Sensor::Missing
    }

    /// The grey lines under Settings' GPU and temperature switches, and the
    /// GPU screen in the left list.
    pub(super) fn sync_sensor_notes(&mut self) {
        let gpu_page = self.gpu_shown();
        if let Some(ui) = self.act.as_mut() {
            ui.show_gpu_page(gpu_page);
        }
        let gpu = match (self.cfg.show_gpu, self.sensors.gpu) {
            (false, _) => tr(mainwin::GPU_OFF_NOTE).to_string(),
            (true, sensors::Sensor::Value(v)) => trf("On. GPU use now: {0}.", &[&format::percent(v)]),
            (true, sensors::Sensor::Missing) => tr("This PC doesn't report GPU use the app can read, so GPU isn't shown.").to_string(),
            (true, _) => tr("On. Reading GPU use...").to_string(),
        };
        let temp = match (self.cfg.show_temp, self.sensors.temp) {
            (false, _) => tr(mainwin::TEMP_OFF_NOTE).to_string(),
            (true, sensors::Sensor::Value(v)) => trf("On. The hottest sensor is at {0} now.", &[&format::celsius(v)]),
            (true, sensors::Sensor::Missing) => tr("This PC doesn't report a temperature the app can read.").to_string(),
            (true, _) => tr("On. Reading the temperature...").to_string(),
        };
        if (gpu.as_str(), temp.as_str()) != (self.sensor_notes.0.as_str(), self.sensor_notes.1.as_str()) {
            if let Some(ui) = &self.act {
                ui.set_sensor_notes(&gpu, &temp);
                self.sensor_notes = (gpu, temp);
            }
        }
    }

    /// The main window moved to another screen (or opened): start or stop
    /// what that screen needs.
    pub(super) fn page_changed(&mut self) {
        let page = self.act.as_ref().map(|u| u.page);
        if page == Some(mainwin::P_HELP) && now_secs().saturating_sub(self.tickets_last) >= TICKETS_MIN_GAP_SECS {
            self.refresh_tickets();
        }
        self.refresh_chart();
        if page != Some(mainwin::P_DISKS) {
            // A folder is counted for the user only while the Disks screen shows.
            self.scanner.stop();
        }
        self.show_first_drive();
        self.cache_step();
        self.refresh_procs();
        self.update_sensor_wants();
        self.push_view();
    }

    /// The Disks screen opens with the first drive already picked, so its
    /// folders show without a click.
    pub(super) fn show_first_drive(&mut self) {
        if self.folder_now.is_some() {
            return;
        }
        // SAFETY: our window.
        let Some(ui) = self.act.as_ref().filter(|u| u.page == mainwin::P_DISKS && unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 }) else {
            return;
        };
        let Some(id) = ui.drive_at(0) else { return };
        ui.select_drive(0);
        self.open_drive(&id);
    }

    /// Tells the folder cache about the drives and how busy the PC is, and
    /// keeps the folder on screen up to date.
    pub(super) fn cache_step(&mut self) {
        // SAFETY: our window.
        let visible = self.act.as_ref().is_some_and(|u| unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 });
        let on_disks = visible && self.act.as_ref().is_some_and(|u| u.page == mainwin::P_DISKS);
        let Some(s) = &self.last else { return };
        // Fixed drives only: a count would hold a USB stick open.
        let roots: Vec<String> = s.volumes.iter().filter(|v| sampler::is_fixed(&v.id)).map(|v| format!("{}\\", v.id)).collect();
        self.cache.tick(roots, s.cpu_percent, self.scanner.running());
        if !on_disks {
            self.cache.unview();
        } else if !self.cache.viewing() && !self.scanner.running() && !self.folder_counted {
            // Back on the screen: carry on with the folder it shows.
            if let Some(t) = self.folder_now.take() {
                self.start_folder(t.path.clone(), Some(t));
            }
        }
    }

    /// Every process now, with who started it.
    fn read_procs(&mut self) -> Vec<Proc> {
        let mut now = self.procs.read(true);
        self.io.seen_now();
        self.note_starters();
        self.starters.windows(&tasks::windowed());
        self.starters.fill(&mut now);
        now
    }

    /// Reads processes for the Memory or CPU screen, only while one shows.
    pub(super) fn refresh_procs(&mut self) {
        // SAFETY: our window.
        let visible = self.act.as_ref().is_some_and(|u| unsafe { IsWindowVisible(u.hwnd) != 0 && IsIconic(u.hwnd) == 0 });
        let page = self.act.as_ref().map(|u| u.page).unwrap_or(0);
        if !(visible && matches!(page, mainwin::P_MEMORY | mainwin::P_CPU | mainwin::P_NETWORK)) {
            if !self.procs_now.is_empty() || self.procs_prev.is_some() {
                // Nothing is kept once the screens close.
                self.procs_now = Vec::new();
                self.procs_prev = None;
                self.cpu_all = Vec::new();
                self.procs.clear();
                if let Some(ui) = self.act.as_mut() {
                    ui.clear_processes();
                }
            }
            return;
        }
        let now = self.read_procs();
        proctip::set_starters(&now);
        let at = std::time::Instant::now();
        let unreadable = now.iter().filter(|p| p.pid != 0 && p.mem.is_none() && p.cpu_secs.is_none()).count();
        let count = now.iter().filter(|p| p.pid != 0).count();
        let mut note = monitor_core::i18n::trn("{0} process", "{0} processes", count as u64);
        if unreadable > 0 && !self.elevated {
            note.push_str("  \u{b7}  ");
            note.push_str(&monitor_core::i18n::trn("{0} can't be read without administrator rights", "{0} can't be read without administrator rights", unreadable as u64));
        }
        self.proc_note = note;
        let mut measuring = false;
        if page == mainwin::P_MEMORY {
            let groups = monitor_core::tasks::group_memory(&now, &self.os_paths);
            if let Some(ui) = self.act.as_mut() {
                ui.fill_memory(&groups, &self.open_groups, false);
            }
        } else if page == mainwin::P_NETWORK {
            let open = self.net.read(self.elevated);
            let mut list: Vec<mainwin::NetRow> = now
                .iter()
                .filter(|p| p.pid != 0)
                .filter_map(|p| {
                    let n = open.get(&p.pid)?;
                    Some(mainwin::NetRow {
                        pid: p.pid,
                        created: p.created,
                        name: p.name.clone(),
                        user: p.user.clone(),
                        count: n.count,
                        address: self.net.address(n),
                        down: n.down,
                        up: n.up,
                    })
                })
                .collect();
            let speed = |r: &mainwin::NetRow| r.down.unwrap_or(0) + r.up.unwrap_or(0);
            list.sort_by(|a, b| speed(b).cmp(&speed(a)).then(b.count.cmp(&a.count)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            if let Some(ui) = self.act.as_mut() {
                ui.fill_net(&list);
            }
        } else {
            match &self.procs_prev {
                Some((t, before)) => {
                    let secs = at.duration_since(*t).as_secs_f64();
                    self.cpu_all = monitor_core::tasks::cpu_rows(before, &now, secs, tasks::cores(), true);
                }
                None => {
                    measuring = true;
                    self.cpu_all = Vec::new();
                }
            }
            self.show_cpu_rows_measuring(measuring);
        }
        self.procs_prev = Some((at, now.clone()));
        self.procs_now = now;
        self.sync_kill_buttons();
        if self.procs.checking() || measuring {
            // CPU % needs a second reading: take it soon, not a full refresh later.
            // The same while signatures are being checked, to show whose each process is.
            // SAFETY: our window; a one-shot timer, killed when it fires.
            unsafe { SetTimer(self.hwnd, TIMER_PROCS, 700, None) };
        }
    }

    pub(super) fn show_cpu_rows(&mut self) {
        self.show_cpu_rows_measuring(false);
    }

    pub(super) fn show_cpu_rows_measuring(&mut self, measuring: bool) {
        let show_all = self.cfg.cpu_show_all;
        let rows = monitor_core::tasks::visible_cpu(self.cpu_all.clone(), show_all);
        if let Some(ui) = self.act.as_mut() {
            if ui.page == mainwin::P_CPU {
                ui.fill_cpu(&rows, measuring, show_all);
            }
        }
    }

    /// Opens or closes a Memory group, and redraws the list from the last
    /// reading (no new reading needed).
    pub(super) fn set_group(&mut self, row: usize, open: Option<bool>) {
        let Some(r) = self.act.as_ref().and_then(|u| u.mem_row(row)) else { return };
        let is_open = self.open_groups.contains(&r.key);
        let want = match open {
            Some(o) => o,
            None if r.group => !is_open,
            None => return,
        };
        if want == is_open {
            return;
        }
        if want {
            self.open_groups.insert(r.key.clone());
        } else {
            self.open_groups.remove(&r.key);
        }
        let groups = monitor_core::tasks::group_memory(&self.procs_now, &self.os_paths);
        if let Some(ui) = self.act.as_mut() {
            ui.fill_memory(&groups, &self.open_groups, false);
        }
    }

    /// Whether the picked Memory or CPU row is part of Windows.
    pub(super) fn os_picked(&self) -> bool {
        let Some(ui) = self.act.as_ref() else { return false };
        if ui.os_row_selected() {
            return true;
        }
        if ui.page != mainwin::P_CPU && ui.page != mainwin::P_NETWORK {
            return false;
        }
        let Some(pids) = ui.selected_pids() else { return false };
        monitor_core::tasks::group_memory(&self.procs_now, &self.os_paths).iter().any(|g| g.os && g.members.iter().any(|m| pids.contains(&m.pid)))
    }

    /// Shows or hides the End task and Kill buttons for the picked row.
    pub(super) fn sync_kill_buttons(&self) {
        let os = self.os_picked();
        if let Some(ui) = self.act.as_ref() {
            ui.set_os_picked(os);
        }
    }

    /// End task, Kill process or Kill process tree on the picked row. The
    /// shortcuts do nothing unless the Memory or CPU screen shows and a
    /// process is picked.
    pub(super) fn kill_request(&mut self, action: KillAction) -> Option<Deferred> {
        let ui = self.act.as_ref()?;
        if !matches!(ui.page, mainwin::P_MEMORY | mainwin::P_CPU | mainwin::P_NETWORK) {
            return None;
        }
        let pids = ui.selected_pids()?;
        let owner = ui.hwnd;
        if self.os_picked() {
            return Some(Deferred::Message(
                action.refused().to_string(),
                tr("These are Windows' own processes. Ending them could make Windows stop working or restart, so this app won't end them.").into(),
            ));
        }
        match monitor_core::tasks::plan(action, &pids, &self.procs_now, &self.os_paths, std::process::id()) {
            Err(r) => Some(Deferred::Message(action.refused().to_string(), monitor_core::tasks::refusal_text(&r))),
            Ok(targets) => {
                let set: HashSet<u32> = targets.iter().map(|t| t.pid).collect();
                let wins = tasks::windows_of(&set);
                Some(Deferred::ConfirmKill { action, targets, wins, warn: self.cfg.kill_warning, owner })
            }
        }
    }

    /// Shows `path`: from the folder cache when it has it, else counted now.
    /// `earlier` is shown until the first answer.
    pub(super) fn start_folder(&mut self, path: String, earlier: Option<Totals>) {
        self.scanner.stop();
        self.folder_counted = false;
        if !self.cache.view(&path) {
            self.scanner.start(self.hwnd, &path);
        }
        self.folder_now = Some(earlier.unwrap_or_else(|| Totals { path, ..Default::default() }));
        if let Some(ui) = self.act.as_mut() {
            ui.show_folders(self.folder_now.as_ref(), "");
        }
    }

    /// A drive was clicked: show its folders.
    pub(super) fn open_drive(&mut self, id: &str) {
        let root = format!("{}\\", id.trim_end_matches(['\\', '/']));
        if self.folder_now.as_ref().is_some_and(|t| t.path.eq_ignore_ascii_case(&root)) {
            return;
        }
        self.folder_up.clear();
        self.start_folder(root, None);
    }

    pub(super) fn open_folder(&mut self) {
        let Some(name) = self.act.as_ref().and_then(|u| u.selected_folder()) else { return };
        let Some(cur) = self.folder_now.take() else { return };
        let path = monitor_core::folders::join(&cur.path, &name);
        // A finished folder is kept, to show again at once on the way back.
        let keep = cur.finished.then(|| cur.clone());
        self.folder_up.push((cur.path, keep));
        // At most this many levels kept; deeper ones are counted again.
        if self.folder_up.len() > 32 {
            self.folder_up.remove(0);
        }
        self.start_folder(path, None);
    }

    pub(super) fn folder_up(&mut self) {
        let Some(cur) = &self.folder_now else { return };
        let Some(parent) = monitor_core::folders::parent(&cur.path) else { return };
        match self.folder_up.pop() {
            Some((p, Some(t))) if p.eq_ignore_ascii_case(&parent) => self.start_folder(p, Some(t)),
            _ => self.start_folder(parent, None),
        }
    }

    /// The five apps using most memory, Windows itself left out.
    pub(super) fn memory_card(&mut self) -> String {
        let now = self.read_procs();
        let rows: Vec<_> = monitor_core::tasks::group_memory(&now, &self.os_paths)
            .into_iter()
            .filter(|g| !g.os)
            .take(5)
            .map(|g| {
                let n = g.members.len();
                let name = if n > 1 { format!("{} ({n})", g.label) } else { g.label };
                (name, format::bytes(g.mem), None)
            })
            .collect();
        hoverinfo::list(tr("Top memory, apps"), &rows, tr("Nothing to show yet."))
    }

    /// The three apps moving the most data, or without the rights to measure
    /// that, holding the most connections.
    pub(super) fn network_card(&mut self) -> String {
        let now = self.read_procs();
        let open = self.net.read(self.elevated);
        let mut apps: Vec<(u64, u32, String)> = monitor_core::tasks::group_memory(&now, &self.os_paths)
            .into_iter()
            .map(|g| {
                let used = || g.members.iter().filter_map(|m| open.get(&m.pid));
                let bytes = used().map(|n| n.down.unwrap_or(0) + n.up.unwrap_or(0)).sum();
                (bytes, used().map(|n| n.count).sum(), g.label)
            })
            .filter(|a| a.1 > 0)
            .collect();
        apps.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
        let rows: Vec<_> = apps
            .into_iter()
            .take(3)
            .map(|(bytes, count, name)| {
                let value = if self.elevated { format::mbps(bytes as f64) } else { monitor_core::i18n::trn("{0} connection", "{0} connections", count as u64) };
                (name, value, None)
            })
            .collect();
        hoverinfo::list(tr("Top network"), &rows, tr("No program has an open connection."))
    }

    /// Answers from the folder cache's thread.
    pub(super) fn cache_msgs(&mut self) {
        while let Some(r) = self.cache.poll() {
            match r {
                foldercache::Reply::View(_, Some(t)) => {
                    self.folder_now = Some(t);
                    if let Some(ui) = self.act.as_mut() {
                        ui.show_folders(self.folder_now.as_ref(), "");
                    }
                }
                // A small folder deep down, or a USB drive: count it now.
                foldercache::Reply::View(path, None) => self.scanner.start(self.hwnd, &path),
                foldercache::Reply::Growth { spike, found } => {
                    let Some(i) = self.episodes.iter().position(|e| e.has(spike)) else { continue };
                    if let Some(g) = found {
                        self.episodes[i].set_growth(spike, g);
                        self.save_episode(i);
                    }
                    self.show_spike_note(self.episodes[i].entry);
                }
            }
        }
    }

    /// Newer folder totals from the scan thread.
    pub(super) fn folder_msg(&mut self, gen: usize) {
        if let Some(t) = self.scanner.poll(gen) {
            self.show_counted(t);
        }
    }

    pub(super) fn show_counted(&mut self, t: Totals) {
        self.folder_counted = t.finished;
        self.folder_now = Some(t);
        if let Some(ui) = self.act.as_mut() {
            ui.show_folders(self.folder_now.as_ref(), "");
        }
    }
}

/// What the Overview and GPU screen say when a sensor has no number.
pub(super) fn view_note(s: sensors::Sensor, missing: &str) -> String {
    match s {
        sensors::Sensor::Missing => missing.to_string(),
        sensors::Sensor::Value(_) => String::new(),
        _ => tr("Reading...").to_string(),
    }
}
