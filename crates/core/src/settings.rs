//! User settings with the defaults the owner decided on, schema versioning and
//! clamping of every user-editable number.

use serde::{Deserialize, Serialize};

/// 2: network is off by default in the widget and strip (owner, 20 Dec).
/// 3: the welcome window with previews is shown once more.
/// 4: GPU, temperature, the process lists and End task (owner, 21 Dec).
pub const SCHEMA_VERSION: u32 = 4;

/// Refresh choices offered in Settings (seconds).
pub const REFRESH_CHOICES: [u32; 4] = [1, 3, 5, 10];
/// Spike time windows offered on the Disks screen (seconds).
pub const SPIKE_WINDOWS: [u32; 3] = [30, 60, 300];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    Widget,
    Taskbar,
    Sidebar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    Cpu,
    Ram,
    Net,
    Disk,
    /// Shown only while "Show GPU" is on (off by default).
    Gpu,
    /// Shown only while "Show temperature" is on (off by default).
    Temp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayShows {
    Cpu,
    Ram,
    Net,
    /// Only while "Show temperature" is on.
    Temp,
    IconOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Consent {
    /// Not asked yet (only matters in the EU and UK).
    Unknown,
    Granted,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema_version: u32,
    pub refresh_secs: u32,
    pub start_with_os: bool,
    pub tray_shows: TrayShows,

    pub display_mode: DisplayMode,
    /// False until the user has been asked how to show the numbers.
    pub display_chosen: bool,
    pub widget_on_top: bool,
    pub widget_opacity: u32,
    pub widget_click_through: bool,
    /// Top-left corner in screen pixels; None means "pick a corner".
    pub widget_pos: Option<(i32, i32)>,
    pub widget_metrics: Vec<Metric>,
    pub taskbar_metrics: Vec<Metric>,
    pub taskbar_color_on_limit: bool,
    pub sidebar_edge: Edge,
    pub sidebar_width: u32,
    pub sidebar_monitor: u32,
    pub sidebar_metrics: Vec<Metric>,

    pub notifications: bool,
    pub mem_alert: bool,
    pub mem_limit: u32,
    pub cpu_alert: bool,
    pub cpu_limit: u32,
    pub disk_alert: bool,
    pub disk_limit: u32,
    pub storage_spike: bool,
    pub spike_gb: f64,
    pub spike_window_secs: u32,
    pub mem_spike: bool,
    pub cpu_spike: bool,
    pub ignored_folders: Vec<String>,
    /// Drives the user turned off ("C:", or a mount point on Mac). Everything
    /// else is watched, so a new drive starts on.
    pub hidden_volumes: Vec<String>,
    /// Opt-in: run elevated so spikes can name the app (Windows only).
    pub admin_mode: bool,

    pub share_data: bool,
    pub consent: Consent,

    pub auto_update: bool,
    pub beta: bool,

    /// GPU screen, Overview card and readout choice (off by default).
    pub show_gpu: bool,
    /// Temperature graph and readout choice (off by default).
    pub show_temp: bool,
    /// CPU screen: list every process, not only those above 1%.
    pub cpu_show_all: bool,
    /// Warn before End task / Kill process ("Don't show this again" turns it off).
    pub kill_warning: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            schema_version: SCHEMA_VERSION,
            refresh_secs: 3,
            start_with_os: true,
            tray_shows: TrayShows::IconOnly,
            display_mode: DisplayMode::Widget,
            display_chosen: false,
            widget_on_top: true,
            widget_opacity: 85,
            widget_click_through: false,
            widget_pos: None,
            widget_metrics: vec![Metric::Cpu, Metric::Ram, Metric::Disk],
            taskbar_metrics: vec![Metric::Cpu, Metric::Ram],
            taskbar_color_on_limit: true,
            sidebar_edge: Edge::Right,
            sidebar_width: 240,
            sidebar_monitor: 0,
            sidebar_metrics: vec![Metric::Cpu, Metric::Ram, Metric::Disk],
            notifications: true,
            mem_alert: true,
            mem_limit: 80,
            cpu_alert: true,
            cpu_limit: 90,
            disk_alert: true,
            disk_limit: 90,
            storage_spike: true,
            spike_gb: 1.0,
            spike_window_secs: 30,
            mem_spike: false,
            cpu_spike: false,
            ignored_folders: Vec::new(),
            hidden_volumes: Vec::new(),
            admin_mode: false,
            share_data: true,
            consent: Consent::Unknown,
            auto_update: true,
            beta: false,
            show_gpu: false,
            show_temp: false,
            cpu_show_all: false,
            kill_warning: true,
        }
    }
}

impl Settings {
    /// Parse stored JSON. Anything unreadable falls back to defaults so a
    /// corrupt file never stops the app from starting.
    ///
    /// Fields are taken one at a time, so one bad value (a typo in a hand
    /// edited file, or a value from a newer version) only resets that field.
    pub fn from_json(text: &str) -> Settings {
        Settings::parse(text).unwrap_or_else(|| {
            let mut s = merge_fields("");
            s.migrate();
            s.sanitize();
            s
        })
    }

    /// The same, but None when the text as a whole is damaged (cut off,
    /// zeroes after a power cut), so the caller can use a good copy.
    pub fn parse(text: &str) -> Option<Settings> {
        // Some editors put a mark at the start of the file.
        let text = text.trim_start_matches('\u{feff}');
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(text).ok()?;
        let mut s = merge_fields(text);
        s.migrate();
        s.sanitize();
        Some(s)
    }

    /// Used when the file was damaged and there is no good copy. What the
    /// user had chosen about sharing is unknown, so nothing is shared.
    pub fn after_damage() -> Settings {
        Settings { share_data: false, ..Settings::default() }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    /// Bring older schemas up to date. Version 0 means a file written before
    /// versioning existed; serde defaults already filled the new fields.
    pub fn migrate(&mut self) {
        if self.schema_version < 2 {
            // Network was on by default, and there was no screen to turn it
            // off, so files from before version 2 lose it. It can be turned
            // back on under Display.
            self.widget_metrics.retain(|m| *m != Metric::Net);
            self.sidebar_metrics.retain(|m| *m != Metric::Net);
            // A list that was only network would show nothing.
            for list in [&mut self.widget_metrics, &mut self.sidebar_metrics] {
                if list.is_empty() {
                    *list = vec![Metric::Cpu, Metric::Ram, Metric::Disk];
                }
            }
            // The tray icon is the Mecres icon from version 2 (owner, 20 Dec).
            // The live number is still one setting away.
            if self.tray_shows == TrayShows::Cpu {
                self.tray_shows = TrayShows::IconOnly;
            }
        }
        if self.schema_version < 3 {
            // The welcome window with previews is new: show it once after
            // the update, also to people who already picked a display.
            self.display_chosen = false;
        }
        if self.schema_version < SCHEMA_VERSION {
            self.schema_version = SCHEMA_VERSION;
        }
    }

    /// Clamp every number a user can type and repair impossible states.
    pub fn sanitize(&mut self) {
        if !REFRESH_CHOICES.contains(&self.refresh_secs) {
            self.refresh_secs = 3;
        }
        if !SPIKE_WINDOWS.contains(&self.spike_window_secs) {
            self.spike_window_secs = 30;
        }
        self.widget_opacity = self.widget_opacity.clamp(20, 100);
        self.sidebar_width = self.sidebar_width.clamp(160, 360);
        self.mem_limit = self.mem_limit.clamp(10, 99);
        self.cpu_limit = self.cpu_limit.clamp(50, 100);
        self.disk_limit = self.disk_limit.clamp(50, 99);
        // Halves of a GB.
        self.spike_gb = if self.spike_gb.is_finite() { ((self.spike_gb * 2.0).round() / 2.0).clamp(0.5, 100.0) } else { 1.0 };
        // GPU and temperature appear only while their switch is on, so a
        // list never holds a number that can't be shown.
        let (gpu, temp) = (self.show_gpu, self.show_temp);
        for list in [&mut self.widget_metrics, &mut self.sidebar_metrics, &mut self.taskbar_metrics] {
            list.retain(|m| (gpu || *m != Metric::Gpu) && (temp || *m != Metric::Temp));
            dedup(list);
        }
        for list in [&mut self.widget_metrics, &mut self.sidebar_metrics] {
            if list.is_empty() {
                *list = vec![Metric::Cpu, Metric::Ram, Metric::Disk];
            }
        }
        if !temp && self.tray_shows == TrayShows::Temp {
            self.tray_shows = TrayShows::IconOnly;
        }
        self.taskbar_metrics.truncate(crate::picks::TASKBAR_MAX);
    }

    /// Turns "Show GPU" or "Show temperature" on or off. On adds the number
    /// to the widget and the strip (that's where people look first); the
    /// taskbar and tray stay as picked. Off takes it out of every list.
    pub fn set_extra(&mut self, m: Metric, on: bool) {
        match m {
            Metric::Gpu => self.show_gpu = on,
            Metric::Temp => self.show_temp = on,
            _ => return,
        }
        if on {
            for list in [&mut self.widget_metrics, &mut self.sidebar_metrics] {
                if !list.contains(&m) {
                    list.push(m);
                }
            }
        }
        self.sanitize();
    }

    /// Whether this drive is monitored (shown, alerted on, watched).
    pub fn monitors_volume(&self, id: &str) -> bool {
        !self.hidden_volumes.iter().any(|h| h.eq_ignore_ascii_case(id))
    }

    /// Turns one drive on or off.
    pub fn set_volume_monitored(&mut self, id: &str, on: bool) {
        self.hidden_volumes.retain(|h| !h.eq_ignore_ascii_case(id));
        if !on {
            self.hidden_volumes.push(id.to_string());
        }
    }

    /// Whether usage data and crash reports may be sent right now.
    pub fn may_send_data(&self, needs_consent: bool) -> bool {
        if !self.share_data {
            return false;
        }
        !needs_consent || self.consent == Consent::Granted
    }
}

fn merge_fields(text: &str) -> Settings {
    use serde_json::Value;
    let Ok(Value::Object(user)) = serde_json::from_str::<Value>(text) else {
        return Settings::default();
    };
    let Ok(Value::Object(mut merged)) = serde_json::to_value(Settings::default()) else {
        return Settings::default();
    };
    // A file with no version number is older than versioning: version 0.
    merged.insert("schema_version".into(), Value::from(0));
    for (k, v) in user {
        if !merged.contains_key(&k) {
            continue; // Unknown field, maybe from a newer version: ignore.
        }
        let old = merged.insert(k.clone(), v);
        if serde_json::from_value::<Settings>(Value::Object(merged.clone())).is_err() {
            if let Some(o) = old {
                merged.insert(k, o);
            }
        }
    }
    serde_json::from_value(Value::Object(merged)).unwrap_or_default()
}

fn dedup(v: &mut Vec<Metric>) {
    let mut seen = Vec::with_capacity(v.len());
    v.retain(|m| {
        if seen.contains(m) {
            false
        } else {
            seen.push(*m);
            true
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_decisions() {
        let s = Settings::default();
        assert_eq!(s.refresh_secs, 3);
        assert!(s.mem_alert && s.mem_limit == 80);
        assert!(s.cpu_alert && s.cpu_limit == 90);
        assert!(s.disk_alert && s.disk_limit == 90);
        assert!(s.storage_spike);
        assert!(!s.mem_spike);
        assert!(!s.cpu_spike);
        assert_eq!(s.spike_gb, 1.0);
        assert_eq!(s.spike_window_secs, 30);
        assert!(s.auto_update);
        assert!(!s.beta);
        assert!(s.share_data);
        assert_eq!(s.taskbar_metrics.len(), 2);
    }

    #[test]
    fn drives_on_by_default_and_can_be_turned_off() {
        let mut s = Settings::default();
        assert!(s.monitors_volume("C:"));
        assert!(s.monitors_volume("Z:")); // A drive seen for the first time is on.
        s.set_volume_monitored("G:", false);
        assert!(!s.monitors_volume("g:"));
        s.set_volume_monitored("G:", false);
        assert_eq!(s.hidden_volumes.len(), 1);
        s.set_volume_monitored("g:", true);
        assert!(s.monitors_volume("G:"));
        assert!(s.hidden_volumes.is_empty());
        let back = Settings::from_json(&{ let mut t = Settings::default(); t.set_volume_monitored("D:", false); t.to_json() });
        assert!(!back.monitors_volume("D:"));
    }

    #[test]
    fn network_off_by_default_and_for_old_files() {
        let d = Settings::default();
        assert!(!d.widget_metrics.contains(&Metric::Net));
        assert!(!d.sidebar_metrics.contains(&Metric::Net));
        let old = Settings::from_json(r#"{"schema_version":1,"widget_metrics":["cpu","ram","net","disk"],"sidebar_metrics":["net"]}"#);
        assert_eq!(old.widget_metrics, vec![Metric::Cpu, Metric::Ram, Metric::Disk]);
        assert_eq!(old.sidebar_metrics, vec![Metric::Cpu, Metric::Ram, Metric::Disk]);
        let unversioned = Settings::from_json(r#"{"widget_metrics":["net","cpu"]}"#);
        assert_eq!(unversioned.widget_metrics, vec![Metric::Cpu]);
        // Turned back on after the change, it stays on.
        let new = Settings::from_json(r#"{"schema_version":2,"widget_metrics":["net"]}"#);
        assert_eq!(new.widget_metrics, vec![Metric::Net]);
        assert_eq!(new.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn tray_icon_is_the_mecres_icon_by_default() {
        assert_eq!(Settings::default().tray_shows, TrayShows::IconOnly);
        assert_eq!(Settings::from_json(r#"{"schema_version":1,"tray_shows":"cpu"}"#).tray_shows, TrayShows::IconOnly);
        assert_eq!(Settings::from_json(r#"{"schema_version":1,"tray_shows":"ram"}"#).tray_shows, TrayShows::Ram);
        assert_eq!(Settings::from_json(r#"{"schema_version":2,"tray_shows":"cpu"}"#).tray_shows, TrayShows::Cpu);
    }

    #[test]
    fn display_choice_asked_once() {
        // A new install and a file from before this setting both get asked.
        assert!(!Settings::default().display_chosen);
        assert!(!Settings::from_json(r#"{"display_mode":"sidebar"}"#).display_chosen);
        let mut s = Settings::default();
        s.display_chosen = true;
        assert!(Settings::from_json(&s.to_json()).display_chosen);
        // Files from before the welcome window ask once more.
        assert!(!Settings::from_json(r#"{"schema_version":2,"display_chosen":true}"#).display_chosen);
    }

    #[test]
    fn one_bad_field_keeps_the_others() {
        let s = Settings::from_json(r#"{"refresh_secs":5,"display_mode":"bogus","beta":true,"future_field":1}"#);
        assert_eq!(s.refresh_secs, 5);
        assert!(s.beta);
        assert_eq!(s.display_mode, DisplayMode::Widget);
    }

    #[test]
    fn non_object_json_gives_defaults() {
        assert_eq!(Settings::from_json("[1,2]"), Settings::default());
        assert_eq!(Settings::from_json("null"), Settings::default());
        assert_eq!(Settings::from_json(""), Settings::default());
    }

    #[test]
    fn corrupt_json_gives_defaults() {
        assert_eq!(Settings::from_json("{not json"), Settings::default());
        assert_eq!(Settings::from_json(""), Settings::default());
    }

    #[test]
    fn damaged_text_is_told_apart_from_a_bad_field() {
        for bad in ["", "{not json", "[1]", "null", "\0\0\0", r#"{"refresh_secs":5"#] {
            assert_eq!(Settings::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Settings::parse("\u{feff}{\"refresh_secs\":5}").unwrap().refresh_secs, 5);
        assert_eq!(Settings::parse(r#"{"refresh_secs":"x"}"#).unwrap().refresh_secs, 3);
        assert!(!Settings::after_damage().may_send_data(false));
    }

    #[test]
    fn missing_fields_take_defaults() {
        let s = Settings::from_json(r#"{"refresh_secs":5}"#);
        assert_eq!(s.refresh_secs, 5);
        assert_eq!(s.mem_limit, 80);
        assert_eq!(s.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn values_are_clamped() {
        let s = Settings::from_json(
            r#"{"refresh_secs":2,"mem_limit":0,"cpu_limit":150,"disk_limit":5,
                "widget_opacity":3,"sidebar_width":9999,"spike_gb":0,"spike_window_secs":7}"#,
        );
        assert_eq!(s.refresh_secs, 3);
        assert_eq!(s.mem_limit, 10);
        assert_eq!(s.cpu_limit, 100);
        assert_eq!(s.disk_limit, 50);
        assert_eq!(s.widget_opacity, 20);
        assert_eq!(s.sidebar_width, 360);
        assert_eq!(s.spike_gb, 0.5);
        assert_eq!(s.spike_window_secs, 30);
    }

    #[test]
    fn taskbar_never_more_than_two() {
        let s = Settings::from_json(r#"{"taskbar_metrics":["cpu","ram","net","disk"]}"#);
        assert_eq!(s.taskbar_metrics, vec![Metric::Cpu, Metric::Ram]);
    }

    #[test]
    fn duplicates_removed() {
        let s = Settings::from_json(r#"{"widget_metrics":["cpu","cpu","ram"]}"#);
        assert_eq!(s.widget_metrics, vec![Metric::Cpu, Metric::Ram]);
    }

    #[test]
    fn round_trip() {
        let mut s = Settings::default();
        s.beta = true;
        s.ignored_folders.push("x".into());
        assert_eq!(Settings::from_json(&s.to_json()), s);
    }

    #[test]
    fn new_switches_default_off_and_old_files_get_them() {
        let d = Settings::default();
        assert!(!d.show_gpu && !d.show_temp && !d.cpu_show_all);
        assert!(d.kill_warning);
        let old = Settings::from_json(r#"{"schema_version":3,"display_chosen":true,"refresh_secs":5,"mem_graph":false}"#); // The memory graph is gone; its switch does no harm.
        assert!(!old.show_gpu && !old.show_temp && old.kill_warning);
        assert_eq!(old.schema_version, SCHEMA_VERSION);
        // Version 3 already saw the welcome window: not asked again.
        assert!(old.display_chosen);
        assert_eq!(old.refresh_secs, 5);
    }

    #[test]
    fn gpu_and_temp_need_their_switch() {
        // A hand-edited file with GPU picked but the switch off drops it.
        let s = Settings::from_json(r#"{"widget_metrics":["cpu","gpu","temp"],"taskbar_metrics":["gpu","cpu"],"tray_shows":"temp"}"#);
        assert_eq!(s.widget_metrics, vec![Metric::Cpu]);
        assert_eq!(s.taskbar_metrics, vec![Metric::Cpu]);
        assert_eq!(s.tray_shows, TrayShows::IconOnly);
        let s = Settings::from_json(r#"{"show_gpu":true,"show_temp":true,"widget_metrics":["gpu","temp"],"taskbar_metrics":["gpu","temp"],"tray_shows":"temp","schema_version":4}"#);
        assert_eq!(s.widget_metrics, vec![Metric::Gpu, Metric::Temp]);
        assert_eq!(s.taskbar_metrics, vec![Metric::Gpu, Metric::Temp]);
        assert_eq!(s.tray_shows, TrayShows::Temp);
        // Serde names are stable.
        assert!(s.to_json().contains("\"gpu\"") && s.to_json().contains("\"temp\""));
        assert_eq!(Settings::from_json(&s.to_json()), s);
    }

    #[test]
    fn a_list_of_only_gpu_falls_back_when_gpu_goes_off() {
        let s = Settings::from_json(r#"{"widget_metrics":["gpu"],"sidebar_metrics":["temp"]}"#);
        assert_eq!(s.widget_metrics, vec![Metric::Cpu, Metric::Ram, Metric::Disk]);
        assert_eq!(s.sidebar_metrics, vec![Metric::Cpu, Metric::Ram, Metric::Disk]);
    }

    #[test]
    fn switching_extras() {
        let mut s = Settings::default();
        s.set_extra(Metric::Gpu, true);
        assert!(s.show_gpu);
        assert!(s.widget_metrics.contains(&Metric::Gpu) && s.sidebar_metrics.contains(&Metric::Gpu));
        assert!(!s.taskbar_metrics.contains(&Metric::Gpu), "the taskbar stays as picked");
        s.taskbar_metrics = vec![Metric::Gpu];
        s.set_extra(Metric::Gpu, true); // Twice: no duplicate.
        assert_eq!(s.widget_metrics.iter().filter(|m| **m == Metric::Gpu).count(), 1);
        s.set_extra(Metric::Temp, true);
        s.tray_shows = TrayShows::Temp;
        s.set_extra(Metric::Gpu, false);
        assert!(!s.widget_metrics.contains(&Metric::Gpu) && s.taskbar_metrics.is_empty());
        s.set_extra(Metric::Temp, false);
        assert_eq!(s.tray_shows, TrayShows::IconOnly);
        assert!(!s.widget_metrics.contains(&Metric::Temp));
        // Not an extra: nothing happens.
        let before = s.clone();
        s.set_extra(Metric::Cpu, false);
        assert_eq!(s, before);
    }

    #[test]
    fn unknown_metric_from_a_newer_version_resets_only_that_list() {
        let s = Settings::from_json(r#"{"widget_metrics":["cpu","fan"],"refresh_secs":10}"#);
        assert_eq!(s.widget_metrics, Settings::default().widget_metrics);
        assert_eq!(s.refresh_secs, 10);
    }

    #[test]
    fn data_sending_rules() {
        let mut s = Settings::default();
        assert!(s.may_send_data(false));
        assert!(!s.may_send_data(true), "EU/UK needs a yes first");
        s.consent = Consent::Granted;
        assert!(s.may_send_data(true));
        s.share_data = false;
        assert!(!s.may_send_data(false));
        assert!(!s.may_send_data(true));
    }
}
