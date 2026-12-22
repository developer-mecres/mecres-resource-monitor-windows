//! The folder-size cache: one small record per folder, with everything below
//! it added up. See docs/FOLDER-CACHE.md.
//!
//! Every folder in the first `MIN_DEPTH` levels has its own record. Deeper
//! folders get one only while they hold more than `EXPAND_AT` entries, so
//! almost any record can be measured again by reading about ten thousand
//! entries at most (some 25 ms), and a folder without a record is quick to count when opened.
//!
//! A record is re-read when it is `DIRTY` (something changed directly in it,
//! or below it when it has no records of its own below). Only that folder is
//! listed again; the difference is added to the folders above.
//!
//! Sizes use wrapping arithmetic so adding and taking away always cancel out.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::folders::{join, Folder, Fs, Kind, ListError, Totals};

/// Every folder this many levels below the drive has its own record.
pub const MIN_DEPTH: usize = 5;
/// No records deeper than this.
pub const MAX_DEPTH: usize = 24;
/// A folder below `MIN_DEPTH` with more entries than this under it is split
/// into its own folders.
pub const EXPAND_AT: u64 = 8000;
/// Splitting stops at this many records; the first levels may go on to the hard limit.
pub const SOFT_CAP: usize = 90_000;
pub const HARD_CAP: usize = 150_000;
/// Folder names together, in bytes.
const NAMES_CAP: usize = 8 << 20;

/// Changed folders are read again in rounds this far apart.
pub const CYCLE_SECS: u64 = 15 * 60;
pub const CYCLE_BATTERY_SECS: u64 = 30 * 60;
/// A folder that keeps changing waits twice, then four times as long.
const GAP_SECS: u64 = 10 * 60;
const MAX_HEAT: u8 = 2;
/// While its drive is on screen, a changed folder is read again this often.
pub const VIEW_GAP_SECS: u64 = 15;
/// Background work waits at this CPU use or more.
pub const BUSY_CPU: f64 = 65.0;

const NIL: u32 = u32::MAX;

/// Changed since it was read.
const DIRTY: u8 = 1;
/// Never read.
const UNLISTED: u8 = 2;
/// Couldn't be read.
const DENIED: u8 = 4;
/// Holds links, which aren't followed.
const LINKS: u8 = 8;
/// Has folders inside that have no record of their own.
const DEEP: u8 = 16;
/// Below `MIN_DEPTH`, but split into its own folders.
const EXPANDED: u8 = 32;
/// Appeared since its parent was read: all of its size is growth.
const NEW: u8 = 64;
/// Gone; the slot is dropped by `compact`.
const FREE: u8 = 128;

#[derive(Clone, Copy)]
struct Node {
    parent: u32,
    first: u32,
    next: u32,
    name_at: u32,
    bytes: u64,
    files: u32,
    checked: u32,
    /// Unreadable folders below that have no record.
    inner: u16,
    name_len: u16,
    flags: u8,
    heat: u8,
}

/// What the file needs to know about the drive.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Header {
    pub root: String,
    pub serial: u32,
    /// The change journal and how far it was read. 0: this drive has none.
    pub journal: u64,
    pub usn: i64,
    /// Read with administrator rights.
    pub elevated: bool,
    /// Changes up to this time are known.
    pub synced: u64,
}

pub struct Tree {
    nodes: Vec<Node>,
    names: Vec<u8>,
    root: String,
    live: usize,
}

/// How a folder is read.
#[derive(Clone, Copy)]
pub struct Pass {
    /// May split big folders and join small ones.
    pub reshape: bool,
    /// Counts towards "this folder keeps changing".
    pub background: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Read. `delta` is the change in its own size; `known` is false when
    /// there was no earlier size to compare with.
    Done { delta: i64, known: bool },
    /// Interrupted; nothing was changed.
    Stopped,
    /// No longer in the cache.
    Gone,
}

struct Read {
    bytes: u64,
    files: u64,
    inner: u32,
    flags: u8,
    kids: Option<Vec<String>>,
}

enum Walk {
    Stopped,
    TooBig,
    Done(Read),
}

impl Tree {
    /// `root` is the drive's top folder, "C:\".
    pub fn new(root: &str) -> Tree {
        let top = Node { parent: NIL, first: NIL, next: NIL, name_at: 0, bytes: 0, files: 0, checked: 0, inner: 0, name_len: 0, flags: UNLISTED, heat: 0 };
        Tree { nodes: vec![top], names: Vec::new(), root: root.to_string(), live: 1 }
    }

    /// Folders with a record.
    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    /// Memory held, in bytes.
    pub fn memory(&self) -> usize {
        self.nodes.capacity() * std::mem::size_of::<Node>() + self.names.capacity()
    }

    fn name(&self, id: u32) -> &[u8] {
        let n = &self.nodes[id as usize];
        &self.names[n.name_at as usize..n.name_at as usize + n.name_len as usize]
    }

    fn name_text(&self, id: u32) -> String {
        String::from_utf8_lossy(self.name(id)).into_owned()
    }

    pub fn path(&self, id: u32) -> String {
        let mut up = Vec::new();
        let mut at = id;
        while self.nodes[at as usize].parent != NIL {
            up.push(at);
            at = self.nodes[at as usize].parent;
        }
        up.iter().rev().fold(self.root.clone(), |p, i| join(&p, &self.name_text(*i)))
    }

    fn depth(&self, id: u32) -> usize {
        let mut d = 0;
        let mut at = self.nodes[id as usize].parent;
        while at != NIL {
            d += 1;
            at = self.nodes[at as usize].parent;
        }
        d
    }

    fn kids(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let mut at = self.nodes[id as usize].first;
        std::iter::from_fn(move || {
            let now = at;
            if now == NIL {
                return None;
            }
            at = self.nodes[now as usize].next;
            Some(now)
        })
    }

    /// The record after `at`, going down first, staying inside `top`.
    fn after(&self, top: u32, at: u32) -> Option<u32> {
        let n = &self.nodes[at as usize];
        if n.first != NIL {
            return Some(n.first);
        }
        let mut at = at;
        while at != top {
            let n = &self.nodes[at as usize];
            if n.next != NIL {
                return Some(n.next);
            }
            at = n.parent;
        }
        None
    }

    fn walk(&self, top: u32) -> impl Iterator<Item = u32> + '_ {
        let mut at = Some(top);
        std::iter::from_fn(move || {
            let now = at?;
            at = self.after(top, now);
            Some(now)
        })
    }

    /// The deepest record on the way to `path`, and whether it is `path`.
    pub fn find(&self, path: &str) -> Option<(u32, bool)> {
        let head = path.get(..self.root.len());
        let rest = match head {
            Some(h) if h.eq_ignore_ascii_case(&self.root) => &path[self.root.len()..],
            // "C:" for "C:\".
            _ if path.eq_ignore_ascii_case(self.root.trim_end_matches('\\')) => "",
            _ => return None,
        };
        let mut at = 0u32;
        for part in rest.split('\\').filter(|p| !p.is_empty()) {
            // Exact first: it's quick, and right where case matters.
            let hit = self.kids(at).find(|k| self.name(*k) == part.as_bytes()).or_else(|| {
                let low = part.to_lowercase();
                self.kids(at).find(|k| self.name_text(*k).to_lowercase() == low)
            });
            match hit {
                Some(k) => at = k,
                None => return Some((at, false)),
            }
        }
        Some((at, true))
    }

    /// Something changed directly in `path`. Returns the record to read again.
    pub fn mark(&mut self, path: &str) -> Option<u32> {
        let (id, _) = self.find(path)?;
        self.mark_id(id);
        Some(id)
    }

    pub fn mark_id(&mut self, id: u32) {
        if let Some(n) = self.nodes.get_mut(id as usize) {
            n.flags |= DIRTY;
        }
    }

    /// Folders inside this one have no records of their own.
    pub fn has_hidden(&self, id: u32) -> bool {
        self.nodes[id as usize].flags & DEEP != 0
    }

    /// The time a record's size is from. An unchanged folder's size still
    /// held when changes were last looked up (`synced`).
    pub fn known_at(&self, id: u32, synced: u64) -> u64 {
        let n = &self.nodes[id as usize];
        if n.flags & DIRTY != 0 { n.checked as u64 } else { synced.max(n.checked as u64) }
    }

    /// Changes were missed: everything has to be read again. Sizes stay
    /// until then.
    pub fn mark_all(&mut self) {
        self.nodes.iter_mut().for_each(|n| n.flags |= DIRTY);
    }

    /// Folders that couldn't be read are worth another try (the app now runs
    /// as administrator).
    pub fn mark_denied(&mut self) {
        self.nodes.iter_mut().filter(|n| n.flags & DENIED != 0 || n.inner > 0).for_each(|n| n.flags |= DIRTY);
    }

    /// For drives without a change journal: what was read more than
    /// `max_age` ago counts as changed.
    pub fn mark_older(&mut self, under: u32, now: u64, max_age: u64) {
        let ids: Vec<u32> = self.walk(under).filter(|i| now.abs_diff(self.nodes[*i as usize].checked as u64) > max_age).collect();
        ids.into_iter().for_each(|i| self.mark_id(i));
    }

    /// Records to read now, last one first. `gap`: None takes every changed
    /// folder, otherwise only those that have waited long enough.
    pub fn queue(&self, under: u32, now: u64, gap: Option<Gap>) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .walk(under)
            .filter(|i| {
                let n = &self.nodes[*i as usize];
                let wait = match gap {
                    None => 0,
                    Some(Gap::View) => VIEW_GAP_SECS,
                    Some(Gap::Background) => GAP_SECS << n.heat.min(MAX_HEAT),
                };
                n.flags & UNLISTED != 0 || (n.flags & DIRTY != 0 && now.abs_diff(n.checked as u64) >= wait)
            })
            .collect();
        v.reverse();
        v
    }

    /// Every folder has been read at least once.
    pub fn complete(&self) -> bool {
        self.nodes.iter().all(|n| n.flags & FREE != 0 || n.flags & UNLISTED == 0)
    }

    fn full(&self) -> bool {
        self.live >= HARD_CAP || self.names.len() >= NAMES_CAP
    }

    /// Reads one folder again and corrects the folders above it. New folders
    /// found in it are added to `found`, to be read next.
    pub fn refresh<F: Fs + ?Sized>(&mut self, fs: &F, id: u32, now: u64, pass: Pass, stop: &AtomicBool, found: &mut Vec<u32>) -> Step {
        let Some(n) = self.nodes.get(id as usize).copied().filter(|n| n.flags & FREE == 0) else { return Step::Gone };
        let path = self.path(id);
        let depth = self.depth(id);
        let listed = n.flags & UNLISTED == 0;
        let mut expanded = n.flags & EXPANDED != 0;
        if expanded && pass.reshape && listed && (n.files as u64) < EXPAND_AT / 4 && self.kids(id).all(|k| self.nodes[k as usize].flags & UNLISTED == 0) {
            expanded = false; // It shrank: one record is enough again.
        }
        let mut list = depth < MIN_DEPTH || expanded;
        if n.first == NIL && self.full() {
            list = false;
        }
        let mut read = None;
        if !list {
            let may_split = pass.reshape && depth < MAX_DEPTH && self.live < SOFT_CAP && !self.full();
            match count(fs, &path, may_split, stop) {
                Walk::Stopped => return Step::Stopped,
                Walk::TooBig => (list, expanded) = (true, true),
                Walk::Done(r) => read = Some(r),
            }
        }
        if list {
            let room = HARD_CAP.saturating_sub(self.live) + self.kids(id).count();
            match list_one(fs, &path, room, stop) {
                Walk::Stopped => return Step::Stopped,
                Walk::Done(r) => read = Some(r),
                // Too many folders for the memory limit: keep one total.
                Walk::TooBig => match count(fs, &path, false, stop) {
                    Walk::Done(r) => (read, expanded) = (Some(r), false),
                    _ => return Step::Stopped,
                },
            }
        }
        let Some(read) = read else { return Step::Stopped };
        let new_kid = listed || n.flags & NEW != 0;
        let delta = self.apply(id, read, new_kid, found);
        let known = new_kid;
        let me = &mut self.nodes[id as usize];
        me.flags = (me.flags & !(DIRTY | UNLISTED | NEW | EXPANDED)) | if expanded { EXPANDED } else { 0 };
        if pass.background && n.flags & DIRTY != 0 && listed {
            let soon = 2 * (GAP_SECS << n.heat.min(MAX_HEAT)) + CYCLE_SECS;
            me.heat = if now.abs_diff(n.checked as u64) < soon { (n.heat + 1).min(MAX_HEAT) } else { 0 };
        }
        me.checked = now.min(u32::MAX as u64) as u32;
        Step::Done { delta, known }
    }

    fn apply(&mut self, id: u32, read: Read, new_kid: bool, found: &mut Vec<u32>) -> i64 {
        let old = self.nodes[id as usize];
        let before: Vec<u32> = self.kids(id).collect();
        let (mut bytes, mut files) = (read.bytes, read.files as u32);
        let mut keep: Vec<u32> = Vec::with_capacity(before.len());
        let mut fresh: Vec<String> = Vec::new();
        match read.kids {
            Some(names) if before.is_empty() => fresh = names,
            Some(names) => {
                let mut had: HashMap<&[u8], u32> = before.iter().map(|k| (self.name(*k), *k)).collect();
                for n in names {
                    match had.remove(n.as_bytes()) {
                        Some(k) => keep.push(k),
                        None => fresh.push(n),
                    }
                }
            }
            None => {}
        }
        for k in &keep {
            let k = &self.nodes[*k as usize];
            bytes = bytes.wrapping_add(k.bytes);
            files = files.wrapping_add(k.files);
        }
        if keep.len() < before.len() {
            let stay: std::collections::HashSet<u32> = keep.iter().copied().collect();
            for k in before.iter().filter(|k| !stay.contains(k)) {
                let gone: Vec<u32> = self.walk(*k).collect();
                self.live -= gone.len();
                gone.into_iter().for_each(|g| self.nodes[g as usize].flags = FREE);
            }
        }
        // Rebuild the list of children: the ones kept, then the new ones.
        let grow = fresh.len();
        if self.nodes.capacity() - self.nodes.len() < grow {
            // Grow by a quarter, not double: this is most of the app's memory.
            self.nodes.reserve_exact(grow + self.nodes.len() / 4);
        }
        let mut first = NIL;
        for k in keep.into_iter().rev() {
            self.nodes[k as usize].next = first;
            first = k;
        }
        for name in fresh {
            let b = name.as_bytes();
            let len = b.len().min(u16::MAX as usize);
            if self.names.capacity() - self.names.len() < len {
                self.names.reserve_exact(len + self.names.len() / 4 + 1024);
            }
            let name_at = self.names.len() as u32;
            self.names.extend_from_slice(&b[..len]);
            let k = self.nodes.len() as u32;
            self.nodes.push(Node {
                parent: id,
                first: NIL,
                next: first,
                name_at,
                bytes: 0,
                files: 0,
                checked: 0,
                inner: 0,
                name_len: len as u16,
                flags: UNLISTED | if new_kid { NEW } else { 0 },
                heat: 0,
            });
            self.live += 1;
            first = k;
            found.push(k);
        }
        let me = &mut self.nodes[id as usize];
        me.first = first;
        me.bytes = bytes;
        me.files = files;
        me.inner = read.inner.min(u16::MAX as u32) as u16;
        me.flags = (me.flags & !(DENIED | LINKS | DEEP)) | read.flags;
        let (db, df) = (bytes.wrapping_sub(old.bytes), files.wrapping_sub(old.files));
        let mut up = old.parent;
        while up != NIL {
            let p = &mut self.nodes[up as usize];
            p.bytes = p.bytes.wrapping_add(db);
            p.files = p.files.wrapping_add(df);
            up = p.parent;
        }
        db as i64
    }

    /// The rows for one folder. None when its folders have no records of
    /// their own (it is small: count it directly). `synced` is when changes
    /// were last looked up, or None on a drive without a change journal.
    pub fn view(&self, path: &str, now: u64, synced: Option<u64>) -> Option<Totals> {
        let (id, true) = self.find(path)? else { return None };
        let me = &self.nodes[id as usize];
        if me.flags & DEEP != 0 {
            return None;
        }
        let mut t = Totals { path: path.to_string(), root_denied: me.flags & DENIED != 0, ..Default::default() };
        let mut oldest = synced.unwrap_or(now);
        let mut look = |i: u32, f: Option<&mut Folder>| {
            let n = &self.nodes[i as usize];
            let unread = n.flags & UNLISTED != 0;
            if !unread && (n.flags & DIRTY != 0 || synced.is_none()) {
                oldest = oldest.min(n.checked as u64);
            }
            t.updating |= n.flags & DIRTY != 0 && !unread;
            t.links_skipped += (n.flags & LINKS != 0) as u32;
            if let Some(f) = f {
                f.done &= !unread;
                f.unreadable += n.inner as u32 + (n.flags & DENIED != 0) as u32;
            }
            !unread
        };
        let mut done = look(id, None);
        let (mut bytes, mut files) = (me.bytes, me.files);
        let mut rows = Vec::new();
        for k in self.kids(id) {
            let n = &self.nodes[k as usize];
            bytes = bytes.wrapping_sub(n.bytes);
            files = files.wrapping_sub(n.files);
            let mut f = Folder { name: self.name_text(k), bytes: n.bytes, files: n.files as u64, denied: n.flags & DENIED != 0, done: true, unreadable: 0 };
            for i in self.walk(k) {
                look(i, Some(&mut f));
            }
            f.unreadable -= f.denied as u32; // Itself.
            done &= f.done;
            rows.push(f);
        }
        t.folders = rows;
        t.loose_bytes = bytes;
        t.loose_files = files as u64;
        t.finished = done;
        t.age_secs = done.then(|| now.saturating_sub(oldest));
        Some(t)
    }

    /// Many slots belong to folders that are gone.
    pub fn wasteful(&self) -> bool {
        self.nodes.len() > 1000 && self.live < self.nodes.len() / 4 * 3
    }

    /// Drops the slots of folders that are gone. Record numbers change.
    pub fn compact(&mut self) {
        let h = Header { root: self.root.clone(), ..Default::default() };
        if let Some((_, t)) = decode(&self.encode(&h)) {
            *self = t;
        }
    }

    // ---- The file ----

    pub fn encode(&self, h: &Header) -> Vec<u8> {
        let mut o = Vec::with_capacity(self.live * 24 + 64);
        o.extend_from_slice(MAGIC);
        put_text(&mut o, h.root.as_bytes());
        put(&mut o, h.serial as u64);
        put(&mut o, h.journal);
        put(&mut o, h.usn as u64);
        put(&mut o, h.elevated as u64);
        put(&mut o, h.synced);
        let newest = self.nodes.iter().map(|n| n.checked).max().unwrap_or(0);
        put(&mut o, newest as u64);
        put(&mut o, self.live as u64);
        for i in self.walk(0) {
            let n = &self.nodes[i as usize];
            let (mut bytes, mut files, mut kids) = (n.bytes, n.files, 0u64);
            for k in self.kids(i) {
                let k = &self.nodes[k as usize];
                bytes = bytes.wrapping_sub(k.bytes);
                files = files.wrapping_sub(k.files);
                kids += 1;
            }
            put_text(&mut o, self.name(i));
            o.push(n.flags);
            o.push(n.heat);
            put(&mut o, bytes);
            put(&mut o, files as u64);
            put(&mut o, (newest - n.checked) as u64);
            put(&mut o, n.inner as u64);
            put(&mut o, kids);
        }
        let sum = fnv(&o);
        o.extend_from_slice(&sum.to_le_bytes());
        o
    }
}

#[derive(Clone, Copy)]
pub enum Gap {
    View,
    Background,
}

/// The last two characters are the format's version. A file from another
/// version is thrown away and the drive is counted again.
const MAGIC: &[u8] = b"MRMFOLD01";

/// Reads a cache file. None when it is damaged, cut short or from another
/// version: nothing in it is trusted.
pub fn decode(data: &[u8]) -> Option<(Header, Tree)> {
    let (body, sum) = data.split_at_checked(data.len().checked_sub(8)?)?;
    if !body.starts_with(MAGIC) || fnv(body).to_le_bytes() != sum {
        return None;
    }
    let mut r = Reader(&body[MAGIC.len()..]);
    let root = String::from_utf8(r.text()?.to_vec()).ok()?;
    let h = Header {
        root: root.clone(),
        serial: r.num()? as u32,
        journal: r.num()?,
        usn: r.num()? as i64,
        elevated: r.num()? != 0,
        synced: r.num()?,
    };
    let newest = u32::try_from(r.num()?).ok()?;
    let count = r.num()? as usize;
    // Every record takes at least 8 bytes, so a false count can't ask for much.
    if count == 0 || count > HARD_CAP * 2 || count > r.0.len() / 8 {
        return None;
    }
    let mut t = Tree { nodes: Vec::with_capacity(count), names: Vec::new(), root, live: count };
    // Parents still waiting for children: record, how many, last one read.
    let mut open: Vec<(u32, u64, u32)> = Vec::new();
    for i in 0..count as u32 {
        let name = r.text()?;
        let parent = if i == 0 {
            NIL
        } else {
            if name.is_empty() || name == b"." || name == b".." || name.iter().any(|c| matches!(c, b'\\' | b'/' | 0)) || std::str::from_utf8(name).is_err() {
                return None;
            }
            let (p, left, last) = open.last_mut()?;
            *left -= 1;
            if *last == NIL {
                t.nodes[*p as usize].first = i;
            } else {
                t.nodes[*last as usize].next = i;
            }
            *last = i;
            *p
        };
        let flags = r.byte()?;
        let heat = r.byte()?;
        let bytes = r.num()?;
        let files = r.num()? as u32;
        let checked = u32::try_from(r.num()?).ok().and_then(|d| newest.checked_sub(d))?;
        let inner = u16::try_from(r.num()?).ok()?;
        let kids = r.num()?;
        if flags & FREE != 0 {
            return None;
        }
        let name_at = t.names.len() as u32;
        t.names.extend_from_slice(name);
        t.nodes.push(Node { parent, first: NIL, next: NIL, name_at, bytes, files, checked, inner, name_len: name.len() as u16, flags, heat: heat.min(MAX_HEAT) });
        if kids > 0 {
            open.push((i, kids, NIL));
        }
        while open.last().is_some_and(|(_, left, _)| *left == 0) {
            open.pop();
        }
        if open.len() > MAX_DEPTH + 2 {
            return None;
        }
    }
    if !open.is_empty() || !r.0.is_empty() {
        return None;
    }
    // Children come after their parent, so one pass from the end adds up.
    for i in (1..t.nodes.len()).rev() {
        let n = t.nodes[i];
        let p = &mut t.nodes[n.parent as usize];
        p.bytes = p.bytes.wrapping_add(n.bytes);
        p.files = p.files.wrapping_add(n.files);
    }
    t.names.shrink_to_fit();
    Some((h, t))
}

fn put(o: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        o.push(v as u8 | 0x80);
        v >>= 7;
    }
    o.push(v as u8);
}

fn put_text(o: &mut Vec<u8>, t: &[u8]) {
    put(o, t.len() as u64);
    o.extend_from_slice(t);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*b)
    }
    fn num(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= ((b & 0x7F) as u64) << shift;
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }
    fn text(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.num()?).ok().filter(|n| *n <= u16::MAX as usize)?;
        let (t, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(t)
    }
}

fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// Lists one folder: its own files, and the names of its folders.
fn list_one<F: Fs + ?Sized>(fs: &F, path: &str, room: usize, stop: &AtomicBool) -> Walk {
    let mut r = Read { bytes: 0, files: 0, inner: 0, flags: 0, kids: None };
    let mut kids: Vec<String> = Vec::new();
    let got = fs.visit(path, &mut |name, kind| {
        match kind {
            Kind::File(b) => {
                r.bytes = r.bytes.wrapping_add(b);
                r.files += 1;
            }
            Kind::Dir => kids.push(name.to_string()),
            Kind::Link => r.flags |= LINKS,
        }
        kids.len() <= room && !stop.load(Ordering::Relaxed)
    });
    if stop.load(Ordering::Relaxed) {
        return Walk::Stopped;
    }
    if kids.len() > room {
        return Walk::TooBig;
    }
    if got.is_err() {
        return Walk::Done(Read { bytes: 0, files: 0, inner: 0, flags: DENIED, kids: None });
    }
    r.kids = Some(kids);
    Walk::Done(r)
}

/// Adds up a folder and everything below it as one record. `may_split`:
/// gives up with `TooBig` once more than `EXPAND_AT` entries are below it.
fn count<F: Fs + ?Sized>(fs: &F, path: &str, may_split: bool, stop: &AtomicBool) -> Walk {
    let mut r = Read { bytes: 0, files: 0, inner: 0, flags: 0, kids: None };
    let mut stack = vec![path.to_string()];
    let (mut first, mut below) = (true, 0u64);
    while let Some(dir) = stack.pop() {
        let got: Result<(), ListError> = fs.visit(&dir, &mut |name, kind| {
            match kind {
                Kind::File(b) => {
                    r.bytes = r.bytes.wrapping_add(b);
                    r.files += 1;
                }
                Kind::Dir => {
                    r.flags |= DEEP;
                    stack.push(join(&dir, name));
                }
                Kind::Link => r.flags |= LINKS,
            }
            below += !first as u64;
            !(may_split && below > EXPAND_AT) && !stop.load(Ordering::Relaxed)
        });
        if stop.load(Ordering::Relaxed) {
            return Walk::Stopped;
        }
        if may_split && below > EXPAND_AT {
            return Walk::TooBig;
        }
        if got.is_err() {
            if first {
                r.flags |= DENIED;
            } else {
                r.inner += 1;
            }
        }
        first = false;
    }
    Walk::Done(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    /// A disk that can change. A folder mapped to None can't be read.
    #[derive(Default)]
    struct Disk {
        dirs: RefCell<BTreeMap<String, Option<BTreeMap<String, Kind>>>>,
        visits: Cell<usize>,
    }

    impl Disk {
        fn dir(&self, path: &str) {
            let mut at = "C:\\".to_string();
            self.dirs.borrow_mut().entry(at.clone()).or_insert_with(|| Some(BTreeMap::new()));
            for p in path[3..].split('\\').filter(|p| !p.is_empty()) {
                let next = join(&at, p);
                let mut d = self.dirs.borrow_mut();
                if let Some(Some(l)) = d.get_mut(&at) {
                    l.insert(p.to_string(), Kind::Dir);
                }
                d.entry(next.clone()).or_insert_with(|| Some(BTreeMap::new()));
                at = next;
            }
        }
        fn file(&self, dir: &str, name: &str, bytes: u64) {
            self.dir(dir);
            self.dirs.borrow_mut().get_mut(dir).unwrap().as_mut().unwrap().insert(name.into(), Kind::File(bytes));
        }
        fn remove_dir(&self, parent: &str, name: &str) {
            self.dirs.borrow_mut().get_mut(parent).unwrap().as_mut().unwrap().remove(name);
            let gone = join(parent, name);
            self.dirs.borrow_mut().retain(|p, _| p != &gone && !p.starts_with(&format!("{gone}\\")));
        }
        fn deny(&self, path: &str) {
            self.dir(path);
            self.dirs.borrow_mut().insert(path.into(), None);
        }
        fn total(&self) -> u64 {
            self.dirs.borrow().values().flatten().flat_map(|d| d.values()).map(|k| if let Kind::File(b) = k { *b } else { 0 }).sum()
        }
    }

    impl Fs for Disk {
        fn visit(&self, path: &str, f: &mut dyn FnMut(&str, Kind) -> bool) -> Result<(), ListError> {
            self.visits.set(self.visits.get() + 1);
            match self.dirs.borrow().get(path) {
                None => Err(ListError::Other),
                Some(None) => Err(ListError::Denied),
                Some(Some(l)) => {
                    for (n, k) in l {
                        if !f(n, *k) {
                            break;
                        }
                    }
                    Ok(())
                }
            }
        }
    }

    const BG: Pass = Pass { reshape: true, background: true };

    fn run(t: &mut Tree, d: &Disk, now: u64, gap: Option<Gap>) -> i64 {
        let stop = AtomicBool::new(false);
        let mut q = t.queue(0, now, gap);
        let mut sum = 0;
        while let Some(i) = q.pop() {
            if let Step::Done { delta, .. } = t.refresh(d, i, now, BG, &stop, &mut q) {
                sum += delta;
            }
        }
        sum
    }

    fn sample() -> Disk {
        let d = Disk::default();
        d.file("C:\\", "page.sys", 100);
        d.file("C:\\a\\b\\c\\d\\e", "in5.bin", 7);
        d.file("C:\\a\\b\\c\\d\\e\\f\\g", "in7.bin", 11);
        d.file("C:\\a", "one.txt", 1);
        d.file("C:\\w", "w.dll", 50);
        d.deny("C:\\locked");
        d
    }

    fn row(t: &Totals, name: &str) -> Folder {
        t.folders.iter().find(|f| f.name == name).cloned().unwrap()
    }

    #[test]
    fn five_levels_have_records_and_totals_include_everything_below() {
        let d = sample();
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 1000, None);
        assert!(t.complete());
        let v = t.view("C:\\", 1000, Some(1000)).unwrap();
        assert!(v.finished && !v.updating);
        assert_eq!(v.age_secs, Some(0));
        assert_eq!((v.loose_bytes, v.loose_files), (100, 1));
        assert_eq!((row(&v, "a").bytes, row(&v, "a").files), (19, 3));
        assert!(row(&v, "locked").denied && row(&v, "locked").unreadable == 0);
        // Level 5 has its own size, with the levels below added in.
        assert_eq!(row(&t.view("C:\\a\\b\\c\\d", 1000, Some(1000)).unwrap(), "e").bytes, 18);
        // Small folders below that have no records: count them directly.
        assert!(t.view("C:\\a\\b\\c\\d\\e", 1000, Some(1000)).is_none());
        assert!(t.view("C:\\nope", 1000, Some(1000)).is_none());
        assert!(t.view("D:\\", 1000, Some(1000)).is_none());
        assert_eq!(t.view("c:\\A\\B", 1000, Some(1000)).unwrap().folders[0].name, "c");
    }

    #[test]
    fn a_change_reads_only_that_folder_and_corrects_the_ones_above() {
        let d = sample();
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 1000, None);
        d.file("C:\\a\\b", "new.iso", 1000);
        d.visits.set(0);
        t.mark("C:\\a\\b").unwrap();
        let v = t.view("C:\\", 1300, Some(1300)).unwrap();
        assert!(v.updating, "the old size shows while it waits");
        assert_eq!((row(&v, "a").bytes, v.age_secs), (19, Some(300)));
        assert_eq!(run(&mut t, &d, 1300, None), 1000);
        assert_eq!(d.visits.get(), 1);
        let v = t.view("C:\\", 1300, Some(1300)).unwrap();
        assert_eq!((row(&v, "a").bytes, v.updating, v.age_secs), (1019, false, Some(0)));
        // A change deep down belongs to the nearest record above it.
        d.file("C:\\a\\b\\c\\d\\e\\f\\g", "in7.bin", 5);
        let id = t.mark("C:\\a\\b\\c\\d\\e\\f\\g").unwrap();
        assert_eq!(t.path(id), "C:\\a\\b\\c\\d\\e");
        assert_eq!(run(&mut t, &d, 1400, None), -6);
        assert_eq!(t.nodes[0].bytes, d.total());
    }

    #[test]
    fn folders_that_appear_and_go_away() {
        let d = sample();
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 1000, None);
        let before = t.len();
        d.file("C:\\a\\x\\y", "f", 40);
        d.remove_dir("C:\\", "w");
        t.mark("C:\\a");
        t.mark("C:\\");
        assert_eq!(run(&mut t, &d, 2000, None), 40 - 50);
        assert_eq!(t.len(), before + 2 - 1);
        assert_eq!(t.nodes[0].bytes, d.total());
        assert!(t.view("C:\\w", 2000, Some(2000)).is_none());
        let n = t.nodes.len();
        t.compact();
        assert_eq!(t.nodes.len(), n - 1);
        assert_eq!(t.nodes[0].bytes, d.total());
        // A record that's gone is skipped, not read.
        assert_eq!(t.refresh(&d, 9999, 1, BG, &AtomicBool::new(false), &mut Vec::new()), Step::Gone);
    }

    #[test]
    fn big_deep_folders_are_split_and_joined_again() {
        let d = Disk::default();
        let deep = "C:\\1\\2\\3\\4\\5";
        for i in 0..3 {
            for f in 0..EXPAND_AT / 2 {
                d.file(&format!("{deep}\\k{i}"), &format!("f{f}"), 2);
            }
        }
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 1000, None);
        assert_eq!(t.nodes[0].bytes, 3 * EXPAND_AT);
        let v = t.view(deep, 1000, Some(1000)).unwrap();
        assert_eq!(v.folders.len(), 3, "split into its folders");
        for i in 0..3 {
            d.remove_dir(deep, &format!("k{i}"));
        }
        d.file(&format!("{deep}\\k9"), "left", 3);
        t.mark(deep);
        run(&mut t, &d, 9000, None);
        t.mark(deep);
        run(&mut t, &d, 19000, None);
        assert_eq!(t.len(), 6, "one record again");
        assert_eq!(t.nodes[0].bytes, 3);
    }

    #[test]
    fn a_stopped_read_changes_nothing_and_a_partial_scan_resumes() {
        let d = sample();
        let mut t = Tree::new("C:\\");
        let stop = AtomicBool::new(true);
        assert_eq!(t.refresh(&d, 0, 5, BG, &stop, &mut Vec::new()), Step::Stopped);
        assert_eq!(t.len(), 1);
        stop.store(false, Ordering::Relaxed);
        t.refresh(&d, 0, 5, BG, &stop, &mut Vec::new());
        let v = t.view("C:\\", 5, Some(5)).unwrap();
        assert!(!v.finished && v.age_secs.is_none() && !row(&v, "a").done);
        // Saved half way, loaded, and carried on.
        let (_, mut t) = decode(&t.encode(&Header { root: "C:\\".into(), ..Default::default() })).unwrap();
        assert!(!t.complete());
        run(&mut t, &d, 6, Some(Gap::Background));
        assert!(t.complete());
        assert_eq!(t.nodes[0].bytes, d.total());
    }

    #[test]
    fn folders_that_keep_changing_are_read_less_often() {
        let d = sample();
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 0, None);
        let (mut reads, mut now) = (0, 0);
        for _ in 0..16 {
            now += CYCLE_SECS;
            t.mark("C:\\w");
            d.visits.set(0);
            run(&mut t, &d, now, Some(Gap::Background));
            reads += d.visits.get();
        }
        assert!((5..=7).contains(&reads), "4 hours of constant change: {reads} reads");
        // On screen it is read again after 15 seconds, and at once when asked.
        t.mark("C:\\w");
        let id = t.find("C:\\w").unwrap().0;
        t.nodes[id as usize].checked = now as u32;
        assert!(t.queue(0, now + 14, Some(Gap::View)).is_empty());
        assert_eq!(t.queue(0, now + 15, Some(Gap::View)), vec![id]);
        assert_eq!(t.queue(0, now, None), vec![id]);
        // Left alone for a day, it is normal again.
        run(&mut t, &d, now + 86_400, Some(Gap::Background));
        assert_eq!(t.nodes[id as usize].heat, 0);
    }

    #[test]
    fn missed_changes_and_drives_without_a_journal() {
        let d = sample();
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 1000, None);
        d.file("C:\\w", "w2.dll", 5);
        t.mark_all();
        assert_eq!(t.view("C:\\", 2000, Some(2000)).unwrap().age_secs, Some(1000));
        run(&mut t, &d, 2000, None);
        assert_eq!(t.nodes[0].bytes, d.total());
        assert_eq!(t.view("C:\\", 2600, None).unwrap().age_secs, Some(600));
        t.mark_older(0, 2600, 900);
        assert!(t.queue(0, 2600, None).is_empty());
        t.mark_older(0, 2901, 900);
        assert_eq!(t.queue(0, 2901, None).len(), t.len());
        let mut t2 = Tree::new("C:\\");
        run(&mut t2, &d, 1, None);
        t2.mark_denied();
        assert_eq!(t2.queue(0, 2, None).len(), 1);
    }

    #[test]
    fn the_file_round_trips_and_damage_is_refused() {
        let d = sample();
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 1000, None);
        t.mark("C:\\w");
        let h = Header { root: "C:\\".into(), serial: 7, journal: u64::MAX, usn: 1 << 40, elevated: true, synced: 1234 };
        let file = t.encode(&h);
        let (h2, t2) = decode(&file).unwrap();
        assert_eq!(h, h2);
        assert_eq!(t2.view("C:\\", 2000, Some(2000)), t.view("C:\\", 2000, Some(2000)));
        assert_eq!(t2.encode(&h), file);
        for cut in 0..file.len() {
            assert!(decode(&file[..cut]).is_none());
        }
        for i in 0..file.len() {
            let mut bad = file.clone();
            bad[i] ^= 0x55;
            assert!(decode(&bad).is_none());
            // The same damage with a matching checksum must not crash either.
            let n = bad.len() - 8;
            let sum = fnv(&bad[..n]).to_le_bytes();
            bad[n..].copy_from_slice(&sum);
            if let Some((_, t)) = decode(&bad) {
                let _ = t.view("C:\\", 1, None);
            }
        }
        assert!(decode(b"").is_none());
    }

    #[test]
    fn a_name_that_leaves_the_folder_is_refused() {
        for name in ["..", "a\\b", "x/y"] {
            let mut t = Tree::new("C:\\");
            t.apply(0, Read { bytes: 0, files: 0, inner: 0, flags: 0, kids: Some(vec![name.into()]) }, false, &mut Vec::new());
            assert!(decode(&t.encode(&Header { root: "C:\\".into(), ..Default::default() })).is_none(), "{name}");
        }
    }

    #[test]
    fn a_record_is_small() {
        assert_eq!(std::mem::size_of::<Node>(), 40);
    }

    #[test]
    fn huge_sizes_do_not_overflow() {
        let d = Disk::default();
        d.file("C:\\x", "a", u64::MAX);
        d.file("C:\\x", "b", 5);
        let mut t = Tree::new("C:\\");
        run(&mut t, &d, 1, None);
        d.dirs.borrow_mut().get_mut("C:\\x").unwrap().as_mut().unwrap().remove("a");
        t.mark("C:\\x");
        run(&mut t, &d, 2, None);
        assert_eq!(t.nodes[0].bytes, 5);
    }
}
