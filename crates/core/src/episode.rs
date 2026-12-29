//! One storage alert in the Activity log, from its first spike to its last.
//!
//! A drive that keeps losing space fires again and again. Each firing is a
//! `Part`; parts that follow each other on one drive share one log entry,
//! whose title and details are written again from all of them whenever more
//! is known: a few seconds later, when the late evidence is in, and when the
//! folder cache has measured which folders grew.

use crate::format::en as format;
use crate::logtext::{self, t};
use crate::growth::{names_a_folder, Growth};
use crate::spike::{is_within, last_segment, SpikeInfo};

/// Share of the lost space the page file or a folder needs for the title.
const TITLE_SHARE: f64 = 0.70;
const PAGE_FILE: &str = t::PAGE_FILE;

#[derive(Debug, Clone, PartialEq)]
struct Part {
    info: SpikeInfo,
    growth: Option<Growth>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    /// The Activity entry it is shown as.
    pub entry: u64,
    parts: Vec<Part>,
    /// Space lost when the user was last notified.
    told: u64,
}

impl Episode {
    pub fn new(entry: u64, info: SpikeInfo) -> Episode {
        Episode { entry, told: info.grew, parts: vec![Part { info, growth: None }] }
    }

    pub fn volume(&self) -> &str {
        self.parts.first().map_or("", |p| p.info.volume.as_str())
    }

    pub fn has(&self, id: u64) -> bool {
        self.parts.iter().any(|p| p.info.id == id)
    }

    /// Another spike right after the last. True when it is worth a new
    /// notification: twice as much is gone as the last one said.
    pub fn add(&mut self, info: SpikeInfo) -> bool {
        self.parts.push(Part { info, growth: None });
        let again = self.total() >= self.told.saturating_mul(2);
        if again {
            self.told = self.total();
        }
        again
    }

    /// The final answer for one spike, once the late evidence is in.
    pub fn settle(&mut self, info: SpikeInfo) {
        if let Some(p) = self.parts.iter_mut().find(|p| p.info.id == info.id) {
            p.info = info;
        }
    }

    pub fn set_growth(&mut self, id: u64, g: Growth) {
        if let Some(p) = self.parts.iter_mut().find(|p| p.info.id == id) {
            p.growth = Some(g);
        }
    }

    /// Takes one spike out (it was in a folder the user ignores). True when
    /// nothing is left.
    pub fn remove(&mut self, id: u64) -> bool {
        self.parts.retain(|p| p.info.id != id);
        self.parts.is_empty()
    }

    pub fn total(&self) -> u64 {
        self.parts.iter().fold(0, |a, p| a.saturating_add(p.info.grew))
    }

    fn swap(&self) -> u64 {
        self.parts.iter().filter_map(|p| p.info.swap.as_ref()).fold(0, |a, s| a.saturating_add(s.bytes))
    }

    /// The page file explains most of it.
    fn swap_led(&self) -> bool {
        self.swap() as f64 >= (self.total() as f64 * TITLE_SHARE).max(1.0)
    }

    /// The app whose memory grew most while the page file did.
    fn swap_by(&self) -> Option<&(String, u64)> {
        self.parts.iter().filter_map(|p| p.info.swap.as_ref()?.by.as_ref()).max_by_key(|b| b.1)
    }

    /// What the folder cache measured, all spikes together, without the page
    /// file (it has its own line).
    fn growth(&self) -> Option<Growth> {
        let mut sum: Option<Growth> = None;
        for p in &self.parts {
            let Some(g) = &p.growth else { continue };
            let g = g.without_page_file(p.info.swap.as_ref().map_or(0, |s| s.bytes), p.info.grew);
            sum = Some(match sum {
                Some(s) => s.merge(&g),
                None => g,
            });
        }
        sum
    }

    /// The folders the file watcher named, each once.
    fn folders(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for f in self.parts.iter().filter_map(|p| p.info.folder.as_deref()) {
            if !out.contains(&f) {
                out.push(f);
            }
        }
        out
    }

    /// The entry's title and details, in English as the log stores them.
    pub fn text(&self) -> (String, Vec<(String, String)>) {
        let (Some(first), Some(last)) = (self.parts.first(), self.parts.last()) else { return Default::default() };
        let total = self.total();
        let growth = self.growth();
        let folders = self.folders();
        let one = self.parts.iter().all(|p| p.info.folder.is_some()) && folders.len() == 1 && names_a_folder(folders[0]);
        let (name, bytes) = if self.swap_led() {
            (PAGE_FILE.to_string(), self.swap())
        } else if one {
            (last_segment(folders[0]).to_string(), total)
        } else if let Some(p) = growth.as_ref().and_then(|g| g.main(total, TITLE_SHARE)) {
            (last_segment(p).to_string(), total)
        } else {
            (last.info.label.clone(), total)
        };
        let secs = if self.parts.len() == 1 {
            first.info.window_secs
        } else {
            let s = last.info.at.saturating_sub(first.info.from).div_ceil(60).max(1) * 60;
            u32::try_from(s).unwrap_or(u32::MAX)
        };
        let title = logtext::en(t::GREW_TITLE, &[&name, &format::bytes(bytes), &format::window(secs)]);

        let mut rows: Vec<(String, String)> = Vec::new();
        let mut row = |k: &str, v: String| rows.push((k.to_string(), v));
        if self.swap() > 0 {
            row("Cause", logtext::en(t::PAGE_FILE_GREW, &[&PAGE_FILE, &format::bytes(self.swap())]));
            row("Because of", match self.swap_by() {
                Some((n, b)) => logtext::en(t::LIKELY_MEMORY, &[n, &format::bytes(*b)]),
                None => t::NO_FREE_MEMORY.into(),
            });
        }
        let measured = growth.as_ref().is_some_and(|g| !g.top.is_empty());
        // A folder the cache measured is listed with its size below.
        let listed = |f: &str| growth.as_ref().is_some_and(|g| g.top.iter().any(|(p, _)| is_within(p, f)));
        for f in folders.iter().filter(|f| !listed(f) && (names_a_folder(f) || !measured)) {
            row("Folder", f.to_string());
        }
        for (k, v) in growth.iter().flat_map(|g| g.rows(total)) {
            row(k, v);
        }
        let writers = self.writers();
        if !writers.is_empty() {
            for (k, v) in writers {
                row(k, v);
            }
        } else if measured || !folders.is_empty() {
            row("Written by", t::UNKNOWN_APP.into());
        } else if self.swap() == 0 {
            row("Cause", t::NOT_FOUND_YET.into());
        }
        if self.parts.len() > 1 {
            row("Spikes", logtext::en_in_a_row(self.parts.len()));
        }
        row("Drive", logtext::en(t::DRIVE_FREE, &[&last.info.label, &format::bytes(last.info.free_now)]));
        (title, rows)
    }

    /// Rows naming the apps: the exact ones, then the likely one.
    fn writers(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let mut exact: Vec<&str> = Vec::new();
        // (name, processes, bytes)
        let mut likely: Vec<(&str, usize, u64)> = Vec::new();
        let mut led: Vec<&str> = Vec::new();
        let mut add = |n, c, b: u64| match likely.iter_mut().find(|l| l.0 == n) {
            Some(l) => {
                l.1 = l.1.max(c);
                l.2 = l.2.saturating_add(b);
            }
            None => likely.push((n, c, b)),
        };
        for p in &self.parts {
            if let Some(a) = p.info.app.as_deref() {
                if !exact.contains(&a) {
                    exact.push(a);
                }
            }
            if let Some(l) = &p.info.likely {
                led.push(&l.name);
                add(&l.name, l.count, l.written);
                if let Some((n, b)) = &l.also {
                    add(n, 1, *b);
                }
            }
        }
        if !exact.is_empty() {
            out.push(("Written by", exact.join(", ")));
        }
        likely.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));
        // Only an app that covered most of some spike is named as likely.
        if let Some(i) = likely.iter().position(|l| led.contains(&l.0)) {
            let (n, count, b) = likely.remove(i);
            let who = if count > 1 { logtext::en_processes(n, count) } else { n.to_string() };
            out.push(("Likely written by", logtext::en(t::WROTE, &[&who, &format::bytes(b)])));
            if let Some((n, _, b)) = likely.first() {
                out.push(("Also writing", logtext::en(t::NAME_AMOUNT, &[n, &format::bytes(*b)])));
            }
            out.push(("How we know", t::HOW_WE_KNOW.into()));
        }
        out
    }

    /// A short text for the notification, naming the cause if it's known.
    /// In the language in use: it isn't stored.
    pub fn line(&self) -> Option<String> {
        if self.swap_led() {
            return Some(match self.swap_by() {
                Some((n, _)) => crate::i18n::trf("Likely because {0} needed more memory.", &[n]),
                None => crate::i18n::tr("Windows needed more memory than was free.").into(),
            });
        }
        let folder = self.growth().and_then(|g| g.line());
        let app = self.parts.iter().filter(|p| p.info.app_line().is_some()).max_by_key(|p| p.info.grew).and_then(|p| p.info.app_line());
        match (folder, app) {
            (Some(f), Some(a)) => Some(format!("{f} {a}")),
            (f, a) => f.or(a),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spike::{SwapGrowth, GB};
    use crate::writers::LikelyWriter;

    fn info(id: u64, tenths: u64) -> SpikeInfo {
        SpikeInfo {
            id,
            volume: "C:".into(),
            label: "OS (C:)".into(),
            from: id * 300,
            at: id * 300 + 300,
            grew: tenths * GB / 10,
            window_secs: 300,
            free_now: 2 * GB,
            ..Default::default()
        }
    }

    fn swap(tenths: u64, by: Option<(&str, u64)>) -> Option<SwapGrowth> {
        Some(SwapGrowth { bytes: tenths * GB / 10, by: by.map(|(n, b)| (n.into(), b * GB)) })
    }

    fn get<'a>(rows: &'a [(String, String)], k: &str) -> Option<&'a str> {
        rows.iter().find(|r| r.0 == k).map(|r| r.1.as_str())
    }

    #[test]
    fn the_page_file_is_named_with_the_app_behind_it() {
        // 24 Dec, 11:18: a model was loaded with too little memory free.
        let e = Episode::new(1, SpikeInfo { swap: swap(98, Some(("llama-server.exe", 9))), ..info(1, 103) });
        let (title, rows) = e.text();
        assert_eq!(title, "Windows page file grew by 9.8 GB in 5 minutes");
        assert_eq!(get(&rows, "Cause"), Some("Windows page file, grew by 9.8 GB"));
        assert_eq!(get(&rows, "Because of"), Some("Likely llama-server.exe: its memory use grew by 9.0 GB"));
        assert_eq!(get(&rows, "Written by"), None, "no unknown app next to a known cause");
        assert_eq!(e.line().unwrap(), "Likely because llama-server.exe needed more memory.");
    }

    #[test]
    fn a_page_file_that_explains_part_of_it_stays_out_of_the_title() {
        let e = Episode::new(1, SpikeInfo { swap: swap(49, None), ..info(1, 103) });
        let (title, rows) = e.text();
        assert_eq!(title, "OS (C:) grew by 10.3 GB in 5 minutes");
        assert!(get(&rows, "Cause").unwrap().contains("4.9 GB"));
        assert_eq!(get(&rows, "Because of"), Some("Windows needed more memory than was free"));
    }

    #[test]
    fn the_page_file_isnt_listed_a_second_time_as_a_folder() {
        let mut e = Episode::new(1, SpikeInfo { swap: swap(49, None), ..info(1, 50) });
        e.set_growth(1, Growth { top: vec![("C:\\".into(), 49 * GB / 10)], ..Default::default() });
        assert_eq!(get(&e.text().1, "Grew most"), None);
        // Or as space nothing explains.
        e.set_growth(1, Growth { unexplained: 5 * GB, ..Default::default() });
        assert_eq!(get(&e.text().1, "Not explained"), None);
    }

    #[test]
    fn spikes_in_a_row_share_one_entry_with_a_running_total() {
        let games = |i: SpikeInfo| SpikeInfo { folder: Some("C:\\Games".into()), ..i };
        let mut e = Episode::new(7, games(info(1, 10)));
        assert!(e.add(games(info(2, 10))), "twice as much as the user was told");
        assert!(!e.add(games(info(3, 10))));
        assert!(e.add(games(info(4, 10))));
        let (title, rows) = e.text();
        assert_eq!(title, "Games grew by 4.0 GB in 20 minutes");
        assert_eq!(get(&rows, "Spikes"), Some("4 in a row"));
        assert_eq!(rows.iter().filter(|r| r.0 == "Folder").count(), 1);
        assert_eq!((e.volume(), e.has(4), e.has(5)), ("C:", true, false));
    }

    #[test]
    fn different_causes_in_a_row_are_all_listed() {
        let mut e = Episode::new(1, SpikeInfo { swap: swap(20, None), ..info(1, 20) });
        let w = LikelyWriter { name: "ollama app.exe".into(), count: 1, written: 2 * GB, also: None };
        e.add(SpikeInfo { folder: Some("C:\\up".into()), likely: Some(w), ..info(2, 20) });
        let (title, rows) = e.text();
        assert!(title.starts_with("OS (C:) grew by 4.0 GB"));
        assert!(get(&rows, "Cause").is_some() && get(&rows, "Folder") == Some("C:\\up"));
        assert!(get(&rows, "Likely written by").unwrap().starts_with("ollama app.exe, wrote 2.0 GB"));
    }

    #[test]
    fn nothing_is_said_twice() {
        let mut e = Episode::new(1, SpikeInfo { folder: Some("C:\\Games".into()), ..info(1, 10) });
        e.set_growth(1, Growth { top: vec![("C:\\Games\\one".into(), GB)], ..Default::default() });
        let (title, rows) = e.text();
        assert_eq!(title, "Games grew by 1.0 GB in 5 minutes");
        assert_eq!(rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["Grew most", "Written by", "Drive"]);
        // Nothing known: one line says so.
        let rows = Episode::new(1, info(1, 10)).text().1;
        assert_eq!(rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["Cause", "Drive"]);
    }

    #[test]
    fn a_late_answer_replaces_the_first_and_an_ignored_one_goes() {
        let mut e = Episode::new(1, info(1, 10));
        e.settle(SpikeInfo { app: Some("setup.exe".into()), folder: Some("C:\\up".into()), ..info(1, 13) });
        assert_eq!(e.text().0, "up grew by 1.3 GB in 5 minutes");
        assert_eq!(e.line().unwrap(), "Written by setup.exe.");
        e.settle(info(9, 99)); // Not one of its own.
        assert_eq!(e.total(), 13 * GB / 10);
        assert!(e.remove(1));
        assert_eq!(e.text(), Default::default());
    }
}
