//! Finds who started a program when the programs between them closed too
//! fast to be seen (see `starters`).
//!
//! A program gets a copy of its starter's settings (environment variables)
//! and keeps it for good. Apps like editors, terminals and build tools add
//! settings of their own, so a program that has lost its starter still
//! carries the same ones as the other programs that app started.
//!
//! Settings can hold passwords. Only a fingerprint of each is kept: a 64-bit
//! hash with a key made new at every start, in memory only. Nothing here is
//! ever shown, logged, saved or sent, and no fingerprint leaves this module's
//! types.

use std::collections::hash_map::RandomState;
use std::collections::HashSet;
use std::hash::{BuildHasher, Hasher};

/// Settings every shell makes for itself: they say nothing about the app.
const SHELLS: [&str; 24] = [
    "_", "SHELL", "SHLVL", "PWD", "OLDPWD", "TERM", "COLORTERM", "LANG", "LC_ALL", "LC_CTYPE", "HOME", "HOSTNAME", "LOGNAME", "USER",
    "MSYSTEM", "MSYS", "EXEPATH", "PLINK_PROTOCOL", "ORIGINAL_PATH", "PROMPT", "PSMODULEPATH", "PSEXECUTIONPOLICYPREFERENCE", "DISPLAY", "EDITOR",
];

/// Fewer alike than this could be chance.
const MIN: usize = 3;

/// The fingerprints of one process's own settings, sorted.
#[derive(Clone, Default, PartialEq)]
pub struct Settings(Vec<u64>);

impl Settings {
    fn alike(&self, other: &Settings) -> usize {
        let (mut i, mut j, mut n) = (0, 0, 0);
        while let (Some(a), Some(b)) = (self.0.get(i), other.0.get(j)) {
            match a.cmp(b) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => (i, j, n) = (i + 1, j + 1, n + 1),
            }
        }
        n
    }
}

/// Makes fingerprints, leaving out the settings Windows gives everyone.
pub struct Fingerprints {
    key: RandomState,
    /// Names, hashed too.
    common: HashSet<u64>,
}

impl Fingerprints {
    /// `usual`: the settings of a program Windows itself started (Explorer).
    pub fn new(usual: &[u16]) -> Fingerprints {
        let key = RandomState::new();
        let mut common: HashSet<u64> = entries(usual).map(|(n, _)| name_of(&key, n)).collect();
        common.extend(SHELLS.iter().map(|n| name_of(&key, &n.encode_utf16().collect::<Vec<_>>())));
        Fingerprints { key, common }
    }

    /// `block`: "NAME=value" texts, each ended by a zero.
    pub fn of(&self, block: &[u16]) -> Settings {
        let mut out: Vec<u64> = entries(block)
            .filter_map(|(name, value)| {
                let n = name_of(&self.key, name);
                (!self.common.contains(&n)).then(|| {
                    let mut h = self.key.build_hasher();
                    h.write_u64(n);
                    value.iter().for_each(|c| h.write_u16(*c));
                    h.finish()
                })
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        Settings(out)
    }
}

/// Hashed where it is, without a copy. Names are the same in any case.
fn name_of(key: &RandomState, name: &[u16]) -> u64 {
    let mut h = key.build_hasher();
    for c in name {
        h.write_u16(if (b'a' as u16..=b'z' as u16).contains(c) { c - 32 } else { *c });
    }
    h.finish()
}

fn entries(block: &[u16]) -> impl Iterator<Item = (&[u16], &[u16])> {
    // An empty text ends the block. "=C:=C:\x" is cmd's own bookkeeping.
    block.split(|c| *c == 0).take_while(|e| !e.is_empty()).filter_map(|e| {
        let at = e.iter().position(|c| *c == b'=' as u16).filter(|at| *at > 0)?;
        Some((&e[..at], &e[at + 1..]))
    })
}

/// An app: the program Windows started, and all that came from it.
pub struct Tree<'a> {
    pub root: &'a Settings,
    pub all: Vec<&'a Settings>,
}

/// Which of these apps `lost` comes from. None unless exactly one fits well.
pub fn source(lost: &Settings, trees: &[Tree]) -> Option<usize> {
    if lost.0.len() < MIN {
        return None;
    }
    let mut found: Vec<(usize, usize)> = trees
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let best = t
                .all
                .iter()
                .map(|s| (s.alike(lost), s.0.len()))
                // Most of what that program has, and at least half of what
                // the lost one has: a few settings alike aren't enough.
                .filter(|(n, has)| *n >= MIN && n * 3 >= has * 2 && n * 2 >= lost.0.len())
                .map(|(n, _)| n)
                .max()?;
            // The app that adds these settings doesn't have them itself. One
            // that does only got them, like the lost one.
            (t.root.alike(lost) * 2 < best).then_some((best, i))
        })
        .collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    match found[..] {
        [(_, i)] => Some(i),
        [(best, i), (next, _), ..] if next * 2 <= best => Some(i),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(v: &[&str]) -> Vec<u16> {
        v.iter().flat_map(|s| s.encode_utf16().chain([0])).chain([0]).collect()
    }

    fn prints() -> Fingerprints {
        Fingerprints::new(&block(&["Path=C:\\Windows", "TEMP=C:\\t", "=C:=C:\\x"]))
    }

    fn app(name: &str, n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{name}_{i}=value {i}")).collect()
    }

    fn of(p: &Fingerprints, parts: &[&[String]]) -> Settings {
        let all: Vec<&str> = parts.iter().flat_map(|v| v.iter().map(String::as_str)).collect();
        p.of(&block(&all))
    }

    fn tree<'a>(root: &'a Settings, kids: &[&'a Settings]) -> Tree<'a> {
        Tree { root, all: std::iter::once(root).chain(kids.iter().copied()).collect() }
    }

    #[test]
    fn what_everyone_has_doesnt_count() {
        let p = prints();
        assert_eq!(p.of(&block(&["PATH=other", "temp=x", "SHELL=/bin/sh", "Shlvl=2", "=D:=D:\\", "nothing"])).0.len(), 0);
        assert_eq!(p.of(&block(&["A=1", "a=1", "B=", "C=x=y"])).0.len(), 3);
        assert_eq!((p.of(&[]).0.len(), p.of(&[0, 65, 61, 66]).0.len(), p.of(&[65, 61, 66]).0.len()), (0, 0, 1));
        // Another value is another fingerprint, and so is another run of the app.
        assert_eq!(p.of(&block(&["A=1"])).alike(&p.of(&block(&["A=2"]))), 0);
        assert!(p.of(&block(&["A=1"])) != prints().of(&block(&["A=1"])));
    }

    /// Gradle's java, whose starters are gone, beside what Claude runs now.
    #[test]
    fn the_app_it_came_from_is_found() {
        let p = prints();
        let (none, claude, tab) = (Settings::default(), app("CLAUDE", 30), app("TAB", 4));
        let node = of(&p, &[&claude, &app("NODE", 2)]);
        let editor = of(&p, &[&app("EDIT", 8)]);
        let lost = of(&p, &[&claude, &tab, &app("GRADLE", 5)]);
        // A phone tool that also lost its starter has the settings, but only got them.
        let adb = of(&p, &[&claude, &tab]);
        let trees = [tree(&none, &[&editor]), tree(&adb, &[]), tree(&none, &[&node])];
        assert_eq!(source(&lost, &trees), Some(2));
        assert_eq!(source(&lost, &trees[..2]), None);
        assert_eq!(source(&lost, &[]), None);
    }

    #[test]
    fn never_a_guess() {
        let p = prints();
        let none = Settings::default();
        let (shell, claude) = (app("TOOL", 5), app("CLAUDE", 30));
        // From another terminal: what they share is a small part of Claude's.
        let kid = of(&p, &[&claude, &shell]);
        assert_eq!(source(&of(&p, &[&shell]), &[tree(&none, &[&kid])]), None);
        // The lost one has much more of its own.
        assert_eq!(source(&of(&p, &[&shell, &app("X", 9)]), &[tree(&none, &[&of(&p, &[&shell])])]), None);
        // Two apps fit alike.
        let a = of(&p, &[&shell]);
        assert_eq!(source(&a, &[tree(&none, &[&a]), tree(&none, &[&a])]), None);
        // Nothing of its own, or two alike by chance.
        assert_eq!(source(&none, &[tree(&none, &[&none])]), None);
        let two = of(&p, &[&app("T", 2)]);
        assert_eq!(source(&two, &[tree(&none, &[&two])]), None);
    }

    #[test]
    fn quick_enough_to_do_on_a_reading() {
        let p = prints();
        let texts = app("SETTING", 100);
        let b = block(&texts.iter().map(String::as_str).collect::<Vec<_>>());
        let t = std::time::Instant::now();
        let all: Vec<Settings> = (0..300).map(|_| p.of(&b)).collect();
        let none = Settings::default();
        let trees: Vec<Tree> = all.chunks(10).map(|c| tree(&none, &c.iter().collect::<Vec<_>>())).collect();
        for s in all.iter().take(30) {
            source(s, &trees);
        }
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    }
}
