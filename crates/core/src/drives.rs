//! Which drives there are and how full each is, asking Windows as little as
//! possible.
//!
//! Asking is cheap for a real disk and slow for a cloud drive's letter: each
//! question goes to the cloud app and back (25 ms for three letters on the owner's
//! PC, on the window's thread, every 3 seconds). So:
//!
//! - a real disk the user watches: its free space is read every time;
//! - a cloud drive, or one the user turned off: once every `SLOW_SECS`;
//! - names and kinds: once every `FACTS_SECS`, or when the drive changes.
//!
//! Pure logic: the questions are asked through `Source`.

use std::collections::BTreeMap;

use crate::Volume;

pub const SLOW_SECS: u64 = 30;
pub const FACTS_SECS: u64 = 60;

/// What stays the same while a drive is there.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// "Local Disk (C:)"
    pub label: String,
    /// There is a disk behind it (false for a cloud drive's letter).
    pub disk: bool,
}

pub trait Source {
    /// One bit per drive letter, A first.
    fn letters(&mut self) -> u32;
    /// None: not a drive to show (network, SUBST, no disk in it).
    fn facts(&mut self, id: &str) -> Option<Facts>;
    /// (free, total). None: nothing in it, locked or unreadable.
    fn space(&mut self, id: &str) -> Option<(u64, u64)>;
}

#[derive(Debug)]
struct Drive {
    id: String,
    facts: Option<Facts>,
    facts_at: u64,
    space: Option<(u64, u64)>,
    space_at: u64,
}

#[derive(Debug, Default)]
pub struct Drives {
    known: BTreeMap<u8, Drive>,
}

impl Drives {
    /// Every drive now. `now` is any clock in seconds that never goes back;
    /// `watched` says whether the user watches a drive ("C:").
    pub fn read(&mut self, src: &mut impl Source, now: u64, watched: impl Fn(&str) -> bool) -> Vec<Volume> {
        let letters = src.letters();
        // One that goes away is forgotten: the next with its letter is new.
        self.known.retain(|n, _| letters & (1 << n) != 0);
        for n in (0..26u8).filter(|n| letters & (1 << n) != 0) {
            let known = self.known.contains_key(&n);
            let d = self.known.entry(n).or_insert_with(|| Drive {
                id: format!("{}:", char::from(b'A' + n)),
                facts: None,
                facts_at: now,
                space: None,
                space_at: now,
            });
            if !known || now.saturating_sub(d.facts_at) >= FACTS_SECS {
                d.facts = src.facts(&d.id);
                d.facts_at = now;
            }
            let Some(f) = &d.facts else { continue };
            if known && !(f.disk && watched(&d.id)) && now.saturating_sub(d.space_at) < SLOW_SECS {
                continue;
            }
            let was = d.space.map(|s| s.1);
            d.space = src.space(&d.id).filter(|s| s.1 > 0);
            d.space_at = now;
            // Another card in the reader, or a drive that was just unlocked.
            if known && d.space.is_some_and(|s| Some(s.1) != was) {
                d.facts = src.facts(&d.id);
                d.facts_at = now;
            }
        }
        self.known
            .values()
            .filter_map(|d| {
                let (free, total) = d.space?;
                Some(Volume { id: d.id.clone(), label: d.facts.as_ref()?.label.clone(), free, total })
            })
            .collect()
    }

    /// False for a drive letter with no disk behind it, as last read.
    pub fn has_disk(&self, id: &str) -> bool {
        self.known.values().find(|d| d.id == id).and_then(|d| d.facts.as_ref()).is_none_or(|f| f.disk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Pc {
        letters: u32,
        /// (label, has a disk, free, total)
        drives: BTreeMap<String, (&'static str, bool, u64, u64)>,
        asked: BTreeMap<String, (u32, u32)>,
    }

    impl Pc {
        fn put(&mut self, id: &str, d: (&'static str, bool, u64, u64)) {
            self.letters |= 1 << (id.as_bytes()[0] - b'A');
            self.drives.insert(id.into(), d);
        }
        fn take(&mut self, id: &str) {
            self.letters &= !(1 << (id.as_bytes()[0] - b'A'));
        }
        /// How often its (facts, space) were asked for.
        fn asked(&self, id: &str) -> (u32, u32) {
            self.asked.get(id).copied().unwrap_or_default()
        }
    }

    impl Source for Pc {
        fn letters(&mut self) -> u32 {
            self.letters
        }
        fn facts(&mut self, id: &str) -> Option<Facts> {
            self.asked.entry(id.into()).or_default().0 += 1;
            let d = self.drives.get(id)?;
            (!d.0.is_empty()).then(|| Facts { label: d.0.into(), disk: d.1 })
        }
        fn space(&mut self, id: &str) -> Option<(u64, u64)> {
            self.asked.entry(id.into()).or_default().1 += 1;
            self.drives.get(id).map(|d| (d.2, d.3))
        }
    }

    fn pc() -> Pc {
        let mut p = Pc::default();
        p.put("C:", ("Disk", true, 50, 100));
        p.put("D:", ("Off", true, 5, 10));
        p.put("G:", ("Cloud", false, 50, 100));
        p.put("N:", ("", true, 1, 2)); // Not one to show.
        p
    }

    #[test]
    fn slow_drives_are_asked_rarely_and_real_ones_every_time() {
        let (mut p, mut d) = (pc(), Drives::default());
        for t in 0..20 {
            p.drives.get_mut("C:").unwrap().2 = t;
            let v = d.read(&mut p, t * 3, |id| id != "D:");
            assert_eq!(v.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["C:", "D:", "G:"]);
            assert_eq!(v[0].free, t);
        }
        // One minute: 20 readings.
        assert_eq!(p.asked("C:"), (1, 20));
        assert_eq!(p.asked("D:"), (1, 2));
        assert_eq!(p.asked("G:"), (1, 2));
        assert_eq!(p.asked("N:"), (1, 0));
        assert!(d.has_disk("C:") && !d.has_disk("G:"));
        assert!(d.has_disk("Z:"), "not known counts as real");
    }

    #[test]
    fn a_drive_turned_on_again_is_read_at_once() {
        let (mut p, mut d) = (pc(), Drives::default());
        d.read(&mut p, 0, |_| false);
        p.drives.get_mut("D:").unwrap().2 = 1;
        assert_eq!(d.read(&mut p, 3, |_| false)[1].free, 5);
        assert_eq!(d.read(&mut p, 6, |_| true)[1].free, 1);
    }

    #[test]
    fn another_drive_with_the_same_letter_is_a_new_one() {
        let (mut p, mut d) = (pc(), Drives::default());
        d.read(&mut p, 0, |_| true);
        p.take("C:");
        assert_eq!(d.read(&mut p, 3, |_| true)[0].id, "D:");
        p.put("C:", ("Stick", true, 1, 2));
        assert_eq!(d.read(&mut p, 6, |_| true)[0].label, "Stick");
    }

    #[test]
    fn a_changed_card_gets_its_own_name_and_an_empty_reader_is_left_out() {
        let (mut p, mut d) = (Pc::default(), Drives::default());
        p.put("E:", ("Card one", true, 1, 8));
        assert_eq!(d.read(&mut p, 0, |_| true)[0].label, "Card one");
        p.put("E:", ("Card one", true, 0, 0));
        assert!(d.read(&mut p, 3, |_| true).is_empty());
        p.put("E:", ("Card two", true, 1, 16));
        assert_eq!(d.read(&mut p, 6, |_| true)[0].label, "Card two");
    }

    #[test]
    fn a_new_name_shows_within_a_minute_and_an_old_clock_is_no_problem() {
        let (mut p, mut d) = (pc(), Drives::default());
        d.read(&mut p, 100, |_| true);
        p.drives.get_mut("C:").unwrap().0 = "Renamed";
        assert_eq!(d.read(&mut p, 0, |_| true)[0].label, "Disk");
        assert_eq!(d.read(&mut p, 160, |_| true)[0].label, "Renamed");
    }
}
