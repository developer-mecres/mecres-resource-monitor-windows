//! The numbers in the widget, sidebar, taskbar and tray, and what happens
//! when the pointer is on them. UI thread only.

use super::*;

impl App {
    pub(super) fn update_tray(&mut self) {
        let Some(s) = &self.last else { return };
        let icon = match self.cfg.tray_shows {
            TrayShows::Cpu => format!("{:.0}", s.cpu_percent.clamp(0.0, 100.0)),
            TrayShows::Ram => format!("{:.0}", s.mem_percent().clamp(0.0, 100.0)),
            TrayShows::Net => {
                let v = (s.net_down_bps.max(0.0) * 8.0 / 1_000_000.0).round().min(999.0);
                format!("{v:.0}")
            }
            // No reading (yet): the Mecres icon.
            TrayShows::Temp => s.temp_c.map(|t| format!("{:.0}", t.clamp(0.0, 999.0))).unwrap_or_default(),
            TrayShows::IconOnly => String::new(),
        };
        let net = if s.net_connected {
            trf("Down {0}  Up {1}", &[&format::mbps(s.net_down_bps), &format::mbps(s.net_up_bps)])
        } else {
            tr("No network connection").to_string()
        };
        let mut tip = format!("Mecres Resource Monitor\n{}\n{net}", trf("CPU {0}  Memory {1}", &[&format::percent(s.cpu_percent), &format::percent(s.mem_percent())]));
        if let Some(g) = s.gpu_percent {
            tip.push('\n');
            tip.push_str(&trf("GPU {0}", &[&format::percent(g)]));
        }
        if let Some(t) = s.temp_c {
            tip.push('\n');
            tip.push_str(&trf("Temperature {0}", &[&format::celsius(t)]));
        }
        if self.paused_until.is_some_and(|p| p > s.at) {
            tip.push('\n');
            tip.push_str(tr("Alerts paused"));
        }
        self.tray.update(&icon, &tip);
    }

    /// Works out what the readout shows. True when that changed.
    pub(super) fn refresh_lines(&self) -> bool {
        let lines = match &self.last {
            None => {
                let mut out = vec![Line::text(tr("Reading..."), 0)];
                if self.cfg.display_mode != DisplayMode::Taskbar {
                    out.push(Line::brand());
                }
                out
            }
            Some(s) => {
                let (metrics, compact) = match self.cfg.display_mode {
                    DisplayMode::Widget => (&self.cfg.widget_metrics, false),
                    DisplayMode::Sidebar => (&self.cfg.sidebar_metrics, false),
                    DisplayMode::Taskbar => (&self.cfg.taskbar_metrics, true),
                };
                // A taskbar at the left or right: numbers only (owner, 21 Dec).
                let vertical = compact && panel::taskbar_vertical();
                let mut out = Vec::new();
                for m in metrics.iter() {
                    // A number this PC doesn't report isn't shown at all.
                    let missing = match m {
                        Metric::Gpu => self.sensors.gpu == sensors::Sensor::Missing,
                        Metric::Temp => self.sensors.temp == sensors::Sensor::Missing,
                        _ => false,
                    };
                    if missing {
                        continue;
                    }
                    if !compact && !out.is_empty() {
                        out.push(Line::pair(panel::Kind::Separator, "", "", 0));
                    }
                    metric_lines(*m, s, &self.cfg, compact, vertical, &mut out);
                }
                if metrics.is_empty() {
                    out.push(Line::text(tr("Nothing picked. Pick under Display."), 0));
                }
                // The widget and strip carry the app's name at the bottom.
                if !compact {
                    out.push(Line::pair(panel::Kind::Separator, "", "", 0));
                    let sidebar = self.cfg.display_mode == DisplayMode::Sidebar;
                    out.push(if sidebar { Line::brand_big() } else { Line::brand() });
                }
                out
            }
        };
        LINES.with(|l| {
            let changed = *l.borrow() != lines;
            *l.borrow_mut() = lines;
            changed
        })
    }
}

pub(super) fn level(value: f64, limit: u32, on: bool) -> u8 {
    if !on {
        return 0;
    }
    let l = limit as f64;
    if value >= l {
        2
    } else if value >= l - 10.0 {
        1
    } else {
        0
    }
}

pub(super) fn metric_lines(m: Metric, s: &Snapshot, c: &Settings, compact: bool, vertical: bool, out: &mut Vec<Line>) {
    use panel::Kind;
    use picks::Reading;
    let color = c.taskbar_color_on_limit || !compact;
    if compact {
        // The taskbar readout: only the numbers, each with its short name,
        // or the bare number on a vertical taskbar.
        let (reading, lvl) = match m {
            Metric::Cpu => (Reading::Percent(s.cpu_percent), level(s.cpu_percent, c.cpu_limit, color)),
            Metric::Ram => (Reading::Percent(s.mem_percent()), level(s.mem_percent(), c.mem_limit, color)),
            Metric::Net => (Reading::Speed(s.net_down_bps), 0),
            Metric::Disk => {
                // The fullest drive is the one worth a glance.
                let Some(v) = s.volumes.iter().max_by(|a, b| a.used_percent().total_cmp(&b.used_percent())) else { return };
                (Reading::Drive(&v.id, v.used_percent()), level(v.used_percent(), c.disk_limit, color))
            }
            Metric::Gpu => match s.gpu_percent {
                Some(g) => (Reading::Percent(g), 0),
                None => return,
            },
            Metric::Temp => match s.temp_c {
                Some(t) => (Reading::Celsius(t), if color { sensor_logic::temp_level(t) } else { 0 }),
                None => return,
            },
        };
        out.push(Line::text(picks::taskbar_text(m, reading, vertical), lvl));
        return;
    }
    // The widget and the strip. Each number has its own row with the value
    // on the right, so nothing is cut off even on the 180 px strip.
    match m {
        Metric::Cpu => out.push(Line::pair(Kind::Label, tr("CPU"), format::percent(s.cpu_percent), level(s.cpu_percent, c.cpu_limit, color)).with_icon(mainwin::P_CPU)),
        Metric::Ram => {
            out.push(Line::pair(Kind::Label, tr("Memory"), format::percent(s.mem_percent()), level(s.mem_percent(), c.mem_limit, color)).with_icon(mainwin::P_MEMORY));
            out.push(Line::pair(Kind::Sub, tr_ctx("memory\u{4}Free"), format::bytes(s.mem_free()), 0));
        }
        Metric::Net => {
            out.push(Line::pair(Kind::Label, tr("Network"), "", 0).with_icon(mainwin::P_NETWORK));
            if s.net_connected {
                out.push(Line::pair(Kind::Text, tr("\u{2193} Down"), format::mbps(s.net_down_bps), 0));
                out.push(Line::pair(Kind::Text, tr("\u{2191} Up"), format::mbps(s.net_up_bps), 0));
            } else {
                out.push(Line::pair(Kind::Sub, tr("No network"), "", 0));
            }
        }
        Metric::Disk => {
            out.push(Line::pair(Kind::Label, tr("Disks"), "", 0).with_icon(mainwin::P_DISKS));
            if s.volumes.is_empty() {
                out.push(Line::pair(Kind::Sub, tr("None monitored"), "", 0));
            }
            for v in &s.volumes {
                out.push(Line::pair(Kind::Text, v.id.clone(), trf("{0} used", &[&format::percent(v.used_percent())]), level(v.used_percent(), c.disk_limit, color)));
                out.push(Line::pair(Kind::Sub, tr_ctx("disk space\u{4}Free"), format::bytes(v.free), 0));
            }
        }
        Metric::Gpu => {
            let v = s.gpu_percent.map(format::percent).unwrap_or_else(|| "...".into());
            out.push(Line::pair(Kind::Label, tr("GPU"), v, 0));
        }
        Metric::Temp => {
            let (v, lvl) = match s.temp_c {
                Some(t) => (format::celsius(t), sensor_logic::temp_level(t)),
                None => ("...".to_string(), 0),
            };
            out.push(Line::pair(Kind::Label, tr("Temperature"), v, lvl));
        }
    }
}

pub(super) fn panel_mode() -> Option<DisplayMode> {
    MODE.with(|m| m.get())
}

pub(super) fn panel_lines() -> Vec<Line> {
    LINES.with(|l| l.try_borrow().map(|v| v.clone()).unwrap_or_default())
}

pub(super) fn widget_moved(x: i32, y: i32) {
    with(|a| {
        if a.cfg.widget_pos != Some((x, y)) {
            a.cfg.widget_pos = Some((x, y));
            a.save();
        }
    });
}

pub(super) fn replace_panel() {
    with(|a| a.place_panel());
}

/// The text of a sidebar card that isn't the plain CPU and memory one. None
/// while the app is busy; the card keeps what it had.
pub(super) fn hover_text(topic: hoverinfo::Topic) -> Option<String> {
    use hoverinfo::Topic;
    match topic {
        Topic::Storage => Some(hoverinfo::storage()),
        Topic::Memory => with(|a| a.memory_card()),
        Topic::Network => with(|a| a.network_card()),
        Topic::All | Topic::Cpu => None,
    }
}

/// The pointer rests on the widget, strip or taskbar readout.
pub(super) fn panel_hover(on: bool) {
    if !on {
        hovertip::hide();
        return;
    }
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: plain out-struct; handle of our own exe.
    unsafe {
        GetCursorPos(&mut p);
        let above = panel_mode() == Some(DisplayMode::Taskbar);
        // On the sidebar the card is about the part under the pointer.
        let topic = if panel_mode() == Some(DisplayMode::Sidebar) { panel::topic_at(&panel_lines(), p) } else { Default::default() };
        hovertip::show(GetModuleHandleW(std::ptr::null()) as HINSTANCE, p, above, topic);
    }
}
