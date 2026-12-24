//! Notices a background module that is stuck, and says what to do about it.
//! See docs/WATCHDOG.md.
//!
//! A module's thread shares a `Pulse` with whoever looks after it. The thread
//! says when it starts and stops working, and beats after each small step. A
//! resting thread is never stuck, however long it rests. A `Minder` compares
//! the pulse with what it saw last time: work with no beat for too long is
//! first interrupted (`Nudge`), and if that doesn't help the module is given
//! up and replaced (`Replace`).
//!
//! Thread safety: the pulse is two atomics and takes no lock, so watching a
//! module can never make it wait, race or deadlock. A `Minder` has one owner.
//!
//! Time comes in as "how long since the last check", and one check never
//! counts for more than `MAX_STEP_MS`. So a PC that slept for a night, or an
//! app that was held in a debugger, doesn't make a healthy module look stuck.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The most one check adds, whatever the clock says.
pub const MAX_STEP_MS: u64 = 30_000;
/// After a replacement, the next one waits this long. Doubles every time.
pub const AGAIN_FIRST_MS: u64 = 5 * 60_000;
/// But never longer than this.
pub const AGAIN_MAX_MS: u64 = 24 * 3_600_000;

/// Shared between a module's thread and its minder.
#[derive(Debug, Default)]
pub struct Pulse {
    /// The lowest bit is set while working; the rest counts beats.
    state: AtomicU64,
    retired: AtomicBool,
}

impl Pulse {
    /// Work starts now.
    pub fn begin(&self) {
        self.state.fetch_or(1, Ordering::Relaxed);
        self.beat();
    }

    /// Still getting somewhere.
    pub fn beat(&self) {
        self.state.fetch_add(2, Ordering::Relaxed);
    }

    /// Waiting for something to do.
    pub fn rest(&self) {
        self.state.fetch_and(!1, Ordering::Relaxed);
    }

    /// Another thread has taken over. This one must change nothing more and end.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub fn retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    /// (working, beats)
    fn now(&self) -> (bool, u64) {
        let s = self.state.load(Ordering::Relaxed);
        (s & 1 == 1, s >> 1)
    }
}

/// What to do about a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    /// Stuck: interrupt what it waits for. Said once per hang.
    Nudge,
    /// Still stuck: retire it and start a new one.
    Replace,
}

/// Looks after one module.
#[derive(Debug)]
pub struct Minder {
    limit_ms: u64,
    beats: u64,
    still_ms: u64,
    nudged: bool,
    replaced: u32,
    since_replaced_ms: u64,
}

impl Minder {
    /// `limit_ms`: the longest a healthy step can take.
    pub fn new(limit_ms: u64) -> Minder {
        Minder { limit_ms: limit_ms.max(1), beats: 0, still_ms: 0, nudged: false, replaced: 0, since_replaced_ms: 0 }
    }

    /// Call regularly, with the time since the last call.
    pub fn check(&mut self, pulse: &Pulse, passed_ms: u64) -> Verdict {
        let passed = passed_ms.min(MAX_STEP_MS);
        self.since_replaced_ms = self.since_replaced_ms.saturating_add(passed);
        let (working, beats) = pulse.now();
        if !working || beats != self.beats {
            self.beats = beats;
            self.still_ms = 0;
            self.nudged = false;
            if self.since_replaced_ms >= AGAIN_MAX_MS {
                self.replaced = 0; // A good day: the past is forgotten.
            }
            return Verdict::Fine;
        }
        self.still_ms = self.still_ms.saturating_add(passed);
        if self.still_ms >= self.limit_ms && !self.nudged {
            self.nudged = true;
            return Verdict::Nudge;
        }
        if self.still_ms >= self.limit_ms.saturating_mul(2) && self.may_replace() {
            self.replaced = self.replaced.saturating_add(1);
            self.since_replaced_ms = 0;
            self.still_ms = 0;
            self.nudged = false;
            return Verdict::Replace;
        }
        Verdict::Fine
    }

    /// Each replacement leaves a stuck thread behind, so something that hangs
    /// every time is tried less and less often.
    fn may_replace(&self) -> bool {
        let Some(n) = self.replaced.checked_sub(1) else { return true };
        self.since_replaced_ms >= AGAIN_FIRST_MS.saturating_mul(1 << n.min(20)).min(AGAIN_MAX_MS)
    }

    /// Stuck right now, and already interrupted once.
    pub fn stuck(&self) -> bool {
        self.nudged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const LIMIT: u64 = 60_000;

    /// Checks every second until something other than Fine, at most `secs`.
    fn until(m: &mut Minder, p: &Pulse, secs: u64) -> Option<(u64, Verdict)> {
        (1..=secs).find_map(|s| match m.check(p, 1000) {
            Verdict::Fine => None,
            v => Some((s, v)),
        })
    }

    #[test]
    fn resting_is_never_stuck() {
        let (p, mut m) = (Pulse::default(), Minder::new(LIMIT));
        assert_eq!(until(&mut m, &p, 100_000), None);
        p.begin();
        m.check(&p, 1000);
        p.rest();
        assert_eq!(until(&mut m, &p, 100_000), None);
    }

    #[test]
    fn slow_work_that_beats_is_fine() {
        let (p, mut m) = (Pulse::default(), Minder::new(LIMIT));
        p.begin();
        for _ in 0..500 {
            assert_eq!(until(&mut m, &p, 59), None);
            p.beat();
        }
    }

    #[test]
    fn a_hang_is_interrupted_once_then_replaced() {
        let (p, mut m) = (Pulse::default(), Minder::new(LIMIT));
        p.begin();
        m.check(&p, 1000);
        assert_eq!(until(&mut m, &p, 1000), Some((60, Verdict::Nudge)));
        assert!(m.stuck());
        assert_eq!(until(&mut m, &p, 1000), Some((60, Verdict::Replace)));
        assert!(!m.stuck());
    }

    #[test]
    fn an_interruption_that_helps_ends_it() {
        let (p, mut m) = (Pulse::default(), Minder::new(LIMIT));
        p.begin();
        m.check(&p, 1000);
        assert_eq!(until(&mut m, &p, 1000), Some((60, Verdict::Nudge)));
        p.beat();
        assert_eq!(m.check(&p, 1000), Verdict::Fine);
        assert!(!m.stuck());
        // The next hang starts from the beginning.
        assert_eq!(until(&mut m, &p, 1000), Some((60, Verdict::Nudge)));
    }

    #[test]
    fn sleep_is_not_a_hang() {
        let (p, mut m) = (Pulse::default(), Minder::new(LIMIT));
        p.begin();
        m.check(&p, 1000);
        assert_eq!(m.check(&p, 9 * 3_600_000), Verdict::Fine);
        p.beat();
        assert_eq!(m.check(&p, u64::MAX), Verdict::Fine);
    }

    #[test]
    fn what_hangs_every_time_is_replaced_less_and_less() {
        let mut m = Minder::new(LIMIT);
        let mut at = Vec::new();
        let mut p = Pulse::default();
        p.begin();
        for s in 1..=7 * 24 * 3600u64 {
            if m.check(&p, 1000) == Verdict::Replace {
                at.push(s);
                p = Pulse::default();
                p.begin();
            }
        }
        let gaps: Vec<u64> = at.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(gaps[..3], [300, 600, 1200]);
        assert!(at.len() < 20, "{} threads left behind in a week", at.len());
    }

    #[test]
    fn a_good_day_is_a_fresh_start() {
        let (p, mut m) = (Pulse::default(), Minder::new(LIMIT));
        p.begin();
        m.check(&p, 1000);
        for want in [Verdict::Nudge, Verdict::Replace] {
            assert_eq!(until(&mut m, &p, 1000).map(|x| x.1), Some(want));
        }
        p.rest();
        until(&mut m, &p, AGAIN_MAX_MS / 1000);
        p.begin();
        m.check(&p, 1000);
        assert_eq!(until(&mut m, &p, 1000), Some((60, Verdict::Nudge)));
        assert_eq!(until(&mut m, &p, 1000), Some((60, Verdict::Replace)));
    }

    #[test]
    fn beats_from_many_threads_all_count_and_retiring_is_seen() {
        let p = Arc::new(Pulse::default());
        p.begin();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let p = p.clone();
                std::thread::spawn(move || (0..10_000).for_each(|_| p.beat()))
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(p.now(), (true, 40_001));
        let q = p.clone();
        let t = std::thread::spawn(move || {
            while !q.retired() {
                std::thread::yield_now();
            }
        });
        p.retire();
        t.join().unwrap();
    }

    #[test]
    fn watching_costs_next_to_nothing() {
        let (p, mut m) = (Pulse::default(), Minder::new(LIMIT));
        let start = std::time::Instant::now();
        for _ in 0..1_000_000 {
            p.beat();
            m.check(&p, 1);
        }
        assert!(start.elapsed().as_millis() < 1000, "{:?} for a million", start.elapsed());
    }
}
