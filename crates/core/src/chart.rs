//! The Activity screen's graphs: growing layers, one per app.
//!
//! - Disk: starts at zero and stacks up what each app took from the drive.
//! - Memory: starts at zero and stacks up what each app added.
//! - CPU: stacks what each app uses, as a share of the whole processor.
//! - Network: starts at zero and stacks up what each app moved, both ways.
//!
//! This module turns the history (`usage`) into layers, axis marks and
//! texts; the app only draws them.

use std::collections::HashMap;

use crate::activity::Entry;
use crate::alerts::AlertKind;
use crate::format;
use crate::i18n::{n_, num, tr, trf};
use crate::logtext;
use crate::usage::{Bucket, History, NetUse, COARSE_SECS, GAP_SECS, MEM_APPS, PAGE_FILE};

const GB: f64 = 1024.0 * 1024.0 * 1024.0;
/// Layers with a name of their own; the others are "Everything else".
pub const NAMED: usize = 4;
/// The colour of "Everything else"; apps use 0 to NAMED - 1.
pub const REST: usize = NAMED;
/// The colour kept for the page file.
const PAGE_FILE_COLOR: usize = 0;
const REST_NAME: &str = n_("Everything else");
/// The only layer of the network graph when no app could be measured.
const TOGETHER_NAME: &str = n_("All apps together");
const MB: f64 = 1024.0 * 1024.0;
/// A layer thinner than this share of the graph isn't worth a name.
const MIN_SHARE: f64 = 0.02;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Metric {
    #[default]
    Disk,
    Memory,
    Cpu,
    Network,
}

impl Metric {
    pub const ALL: [Metric; 4] = [Metric::Disk, Metric::Memory, Metric::Cpu, Metric::Network];

    pub fn label(self) -> &'static str {
        match self {
            Metric::Disk => tr("Disk"),
            Metric::Memory => tr("Memory"),
            Metric::Cpu => tr("CPU"),
            Metric::Network => tr("Network"),
        }
    }

    /// Its key in `activity::filter`.
    pub fn filter(self) -> &'static str {
        match self {
            Metric::Disk => "storage",
            Metric::Memory => "memory",
            Metric::Cpu => "cpu",
            Metric::Network => "network",
        }
    }

    /// The tab an alert is listed on.
    pub fn of(kind: AlertKind) -> Metric {
        Metric::ALL.into_iter().find(|m| m.filter() == kind.filter()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Range {
    #[default]
    Hour,
    Day,
    Week,
}

impl Range {
    pub const ALL: [Range; 3] = [Range::Hour, Range::Day, Range::Week];

    pub fn label(self) -> &'static str {
        match self {
            Range::Hour => tr("Last hour"),
            Range::Day => tr("24 hours"),
            Range::Week => tr("7 days"),
        }
    }

    pub fn secs(self) -> u64 {
        match self {
            Range::Hour => 3600,
            Range::Day => 24 * 3600,
            Range::Week => 7 * 24 * 3600,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub name: String,
    /// Which colour: 0 to NAMED - 1, or REST.
    pub color: usize,
    /// One per time in `Chart::times`.
    pub values: Vec<f64>,
}

impl Layer {
    fn end(&self) -> f64 {
        self.values.last().copied().unwrap_or(0.0)
    }

    pub fn peak(&self) -> f64 {
        self.values.iter().copied().fold(0.0, f64::max)
    }
}

/// An alert on the graph.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub entry: u64,
    pub at: u64,
    pub label: String,
}

/// A row beside the graph. `color` is None for a row that isn't drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct LegendRow {
    pub color: Option<usize>,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chart {
    pub metric: Metric,
    /// The time the graph covers: from the first reading in the range.
    pub from: u64,
    pub to: u64,
    pub times: Vec<u64>,
    /// Places in `times` where nothing was measured before (the PC slept or
    /// the app was closed): the graph is broken there.
    pub breaks: Vec<usize>,
    /// Bottom first.
    pub layers: Vec<Layer>,
    /// Axis marks, from zero to the top of the graph.
    pub ticks: Vec<f64>,
    /// Free space, memory in use or CPU, at the first and the last time; on
    /// Network, all that was downloaded and all that was uploaded.
    pub first: f64,
    pub last: f64,
    /// Bytes other apps gave back, which the layers don't show.
    pub freed: f64,
    /// The drive, on Disk.
    pub drive: String,
    pub marks: Vec<Mark>,
}

/// Remembers which app has which colour, so it keeps it when the range or
/// the tab changes.
#[derive(Debug, Default)]
pub struct Colors(HashMap<String, usize>);

impl Colors {
    /// A colour for each name, all different. At most NAMED names.
    fn pick(&mut self, names: &[(&str, bool)]) -> Vec<usize> {
        if self.0.len() > 200 {
            self.0.clear();
        }
        let mut out = vec![REST; names.len()];
        let mut free: Vec<usize> = vec![1, 2, 3, PAGE_FILE_COLOR];
        let take = |want: usize, free: &mut Vec<usize>| free.iter().position(|f| *f == want).map(|i| free.remove(i));
        for (o, _) in out.iter_mut().zip(names).filter(|(_, n)| n.1) {
            *o = take(PAGE_FILE_COLOR, &mut free).unwrap_or(REST);
        }
        for (o, (n, _)) in out.iter_mut().zip(names).filter(|(_, n)| !n.1) {
            if let Some(c) = self.0.get(*n).and_then(|c| take(*c, &mut free)) {
                *o = c;
            }
        }
        for (o, (n, _)) in out.iter_mut().zip(names).filter(|(o, _)| **o == REST) {
            if !free.is_empty() {
                *o = free.remove(0);
                self.0.entry(n.to_string()).or_insert(*o);
            }
        }
        out
    }
}

/// Axis marks from zero to just above `max`: four steps at most.
fn ticks(max: f64) -> Vec<f64> {
    let max = max.max(0.0);
    let mut step = 0.25 * GB;
    for i in 0.. {
        if max <= step * 4.0 || i > 60 {
            break;
        }
        // 0.25, 0.5, 1, 2, 5, 10, 20, 50 ...
        step = match i {
            0 => 0.5 * GB,
            1 => GB,
            _ => [1.0, 2.0, 5.0][(i - 1) % 3] * 10f64.powi((i as i32 - 1) / 3) * GB,
        };
    }
    let n = (max / step).ceil().max(1.0) as usize;
    (0..=n).map(|i| i as f64 * step).collect()
}

/// The same for the network, which often moves far less than a GB: 1, 2, 5,
/// 10 ... 200 MB.
fn net_ticks(max: f64) -> Vec<f64> {
    let steps = [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0].map(|s| s * MB);
    let Some(step) = steps.into_iter().find(|s| max <= s * 4.0) else { return ticks(max) };
    let n = (max / step).ceil().max(1.0) as usize;
    (0..=n).map(|i| i as f64 * step).collect()
}

/// The buckets of a range, oldest first, and how far apart they are.
fn buckets(h: &History, range: Range, now: u64) -> (&[Bucket], u64) {
    let (all, step) = if range == Range::Hour { (h.fine(), GAP_SECS) } else { (h.coarse(), COARSE_SECS) };
    let from = now.saturating_sub(range.secs());
    (&all[all.partition_point(|b| b.at < from)..], step)
}

fn free_of(b: &Bucket, drive: &str) -> Option<f64> {
    b.drives.iter().find(|d| d.id.eq_ignore_ascii_case(drive)).map(|d| d.free as f64)
}

/// The drive that lost the most space, for "All drives". The first one when
/// none lost any.
pub fn busiest_drive(h: &History, range: Range, now: u64) -> Option<String> {
    let (all, _) = buckets(h, range, now);
    let (first, last) = (all.first()?, all.last()?);
    let mut ids: Vec<(&str, f64)> = last
        .drives
        .iter()
        .map(|d| (d.id.as_str(), free_of(first, &d.id).map_or(0.0, |f| (f - d.free as f64).max(0.0))))
        .collect();
    ids.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
    ids.first().map(|i| i.0.to_string())
}

/// Each app's values over time, before the small ones are put together.
type Stack = HashMap<u32, Vec<f64>>;

fn at(stack: &mut Stack, app: u32, i: usize, n: usize) -> &mut f64 {
    &mut stack.entry(app).or_insert_with(|| vec![0.0; n])[i]
}

/// Space taken, adding up. Returns what each took, the rest, and the space
/// that came back beyond what was taken.
fn disk_layers(points: &[(&Bucket, f64)], drive: &str) -> (Stack, Vec<f64>, f64) {
    let n = points.len();
    let (mut stack, mut rest, mut freed) = (Stack::new(), vec![0.0; n], 0.0);
    for i in 1..n {
        rest[i] = rest[i - 1];
        stack.values_mut().for_each(|v| v[i] = v[i - 1]);
        let mut known = 0.0;
        let took = points[i].0.drives.iter().find(|d| d.id.eq_ignore_ascii_case(drive)).map_or(&[][..], |d| &d.took);
        for (app, bytes) in took {
            let v = at(&mut stack, *app, i, n);
            known += *bytes as f64;
            *v += *bytes as f64;
            if *v < 0.0 {
                freed -= *v;
                *v = 0.0;
            }
        }
        let other = points[i - 1].1 - points[i].1 - known;
        if other >= 0.0 {
            rest[i] += other;
            continue;
        }
        // Space came back. Who deleted what isn't known, so it comes off
        // the unnamed part first, then off the apps, each by its share. The
        // page file's size is known: it stays.
        let mut back = -other;
        let cut = back.min(rest[i]);
        rest[i] -= cut;
        back -= cut;
        let apps: f64 = stack.iter().filter(|(a, _)| **a != PAGE_FILE).map(|(_, v)| v[i]).sum();
        if apps > 0.0 {
            let keep = (1.0 - back / apps).max(0.0);
            stack.iter_mut().filter(|(a, _)| **a != PAGE_FILE).for_each(|(_, v)| v[i] *= keep);
            back = (back - apps).max(0.0);
        }
        freed += back;
    }
    (stack, rest, freed)
}

/// Memory added since the first point.
fn memory_layers(points: &[(&Bucket, f64)]) -> (Stack, Vec<f64>, f64) {
    let n = points.len();
    let mut stack = Stack::new();
    let was: HashMap<u32, u64> = points[0].0.mem_apps.iter().copied().collect();
    // An app missing from a full list had no more than the smallest in it.
    let least = points[0].0.mem_apps.get(MEM_APPS - 1).map_or(0, |m| m.1);
    for (i, (b, _)) in points.iter().enumerate() {
        for (app, mem) in &b.mem_apps {
            let grew = mem.saturating_sub(was.get(app).copied().unwrap_or(least));
            if grew > 0 {
                *at(&mut stack, *app, i, n) = grew as f64;
            }
        }
    }
    let named = |i: usize| stack.values().map(|v| v[i]).sum::<f64>();
    let rest: Vec<f64> = (0..n).map(|i| (points[i].1 - points[0].1 - named(i)).max(0.0)).collect();
    let freed = (named(n - 1) - (points[n - 1].1 - points[0].1)).max(0.0);
    (stack, rest, freed)
}

fn cpu_layers(points: &[(&Bucket, f64)]) -> (Stack, Vec<f64>, f64) {
    let n = points.len();
    let mut stack = Stack::new();
    let mut rest = vec![0.0; n];
    for (i, (b, total)) in points.iter().enumerate() {
        let mut named = 0.0;
        for (app, pct) in &b.cpu_apps {
            *at(&mut stack, *app, i, n) = *pct;
            named += pct;
        }
        rest[i] = (total - named).max(0.0);
    }
    (stack, rest, 0.0)
}

/// Data moved since the first point, adding up.
fn network_layers(points: &[(&Bucket, f64)]) -> (Stack, Vec<f64>, f64) {
    let n = points.len();
    let (mut stack, mut rest) = (Stack::new(), vec![0.0; n]);
    for i in 1..n {
        rest[i] = rest[i - 1];
        stack.values_mut().for_each(|v| v[i] = v[i - 1]);
        let Some(net) = &points[i].0.net else { continue };
        let mut named = 0.0;
        for (app, bytes) in &net.apps {
            *at(&mut stack, *app, i, n) += *bytes as f64;
            named += *bytes as f64;
        }
        rest[i] += (net.down as f64 + net.up as f64 - named).max(0.0);
    }
    (stack, rest, 0.0)
}

/// The graph for one tab. None until two moments were measured.
pub fn chart(h: &History, colors: &mut Colors, metric: Metric, range: Range, drive: &str, now: u64) -> Option<Chart> {
    let (all, step) = buckets(h, range, now);
    let value = |b: &Bucket| match metric {
        Metric::Disk => free_of(b, drive),
        Metric::Memory => Some(b.mem as f64),
        Metric::Cpu => Some(b.cpu),
        Metric::Network => b.net.as_ref().map(|_| 0.0),
    };
    let mut points: Vec<(&Bucket, f64)> = all.iter().filter_map(|b| Some((b, value(b)?))).collect();
    // A 15-minute bucket has its fullest minute: end with memory as it is now.
    if metric == Metric::Memory && range != Range::Hour {
        if let Some(b) = h.fine().last().filter(|b| points.last().is_some_and(|p| p.0.at == b.at)) {
            points.push((b, b.mem as f64));
        }
    }
    if points.len() < 2 {
        return None;
    }
    let n = points.len();
    let (mut stack, mut rest, freed) = match metric {
        Metric::Disk => disk_layers(&points, drive),
        Metric::Memory => memory_layers(&points),
        Metric::Cpu => cpu_layers(&points),
        Metric::Network => network_layers(&points),
    };
    let nobody = metric == Metric::Network && stack.is_empty();
    let moved = |f: fn(&NetUse) -> u64| points[1..].iter().filter_map(|p| p.0.net.as_ref()).map(|n| f(n) as f64).sum::<f64>();

    let tallest = (0..n).map(|i| rest[i] + stack.values().map(|v| v[i]).sum::<f64>()).fold(0.0, f64::max);
    let peak = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
    let mut top: Vec<(u32, f64)> = stack.iter().map(|(a, v)| (*a, peak(v))).filter(|a| a.1 > 0.0 && a.1 >= tallest * MIN_SHARE).collect();
    top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| h.name(a.0).cmp(h.name(b.0))));
    top.truncate(NAMED);
    let names: Vec<(&str, bool)> = top.iter().map(|(a, _)| (h.name(*a), *a == PAGE_FILE)).collect();
    let mut layers: Vec<Layer> = top
        .iter()
        .zip(colors.pick(&names))
        .map(|((app, _), color)| Layer { name: logtext::value(h.name(*app)), color, values: stack.remove(app).unwrap_or_default() })
        .collect();
    for v in stack.values() {
        rest.iter_mut().zip(v).for_each(|(r, x)| *r += x);
    }
    if peak(&rest) > tallest * MIN_SHARE {
        layers.push(Layer { name: tr(if nobody { TOGETHER_NAME } else { REST_NAME }).into(), color: REST, values: rest });
    }

    Some(Chart {
        metric,
        from: points[0].0.at,
        to: now.max(points[n - 1].0.at),
        times: points.iter().map(|p| p.0.at).collect(),
        breaks: (1..n).filter(|i| points[*i].0.at - points[i - 1].0.at > step * 2).collect(),
        layers,
        ticks: match metric {
            Metric::Cpu => vec![0.0, 25.0, 50.0, 75.0, 100.0],
            Metric::Network => net_ticks(tallest),
            _ => ticks(tallest),
        },
        first: if metric == Metric::Network { moved(|n| n.down) } else { points[0].1 },
        last: if metric == Metric::Network { moved(|n| n.up) } else { points[n - 1].1 },
        freed,
        drive: if metric == Metric::Disk { drive.to_string() } else { String::new() },
        marks: Vec::new(),
    })
}

/// "+10.3 GB", or "96%", for an alert: from its title, which this app wrote,
/// so alerts from before this version have it too. In the language in use.
pub fn amount(e: &Entry) -> Option<String> {
    amount_en(e).map(|v| match v.strip_prefix('+') {
        Some(rest) => trf("+{0}", &[&logtext::value(rest)]),
        None => logtext::value(&v),
    })
}

fn amount_en(e: &Entry) -> Option<String> {
    let between = |a: &str, b: &str| {
        let s = &e.title[e.title.find(a)? + a.len()..];
        Some(s[..s.find(b)?].trim().to_string()).filter(|s| !s.is_empty() && s.len() < 12)
    };
    match e.kind {
        AlertKind::StorageSpike => between(" grew by ", " in ").map(|v| format!("+{v}")),
        AlertKind::MemorySpike => between(" fell by ", " in ").map(|v| format!("+{v}")),
        AlertKind::Memory => between(" is ", ","),
        AlertKind::Storage => {
            let t = e.title.strip_suffix(" full")?;
            t.rsplit(' ').next().filter(|v| v.ends_with('%')).map(String::from)
        }
        AlertKind::Cpu | AlertKind::CpuSpike => e.details.iter().find(|d| d.0 == "Now").map(|d| d.1.clone()),
    }
}

impl Chart {
    pub fn top(&self) -> f64 {
        self.ticks.last().copied().unwrap_or(1.0)
    }

    /// Puts the alerts of this tab on the graph (newest first, as listed).
    pub fn mark(&mut self, entries: &[&Entry]) {
        let start = self.times.first().copied().unwrap_or(self.from);
        self.marks = entries
            .iter()
            .filter(|e| e.at >= start && e.at <= self.to)
            .filter_map(|e| Some(Mark { entry: e.id, at: e.at, label: amount(e)? }))
            .collect();
    }

    pub fn tick_label(&self, v: f64) -> String {
        if self.metric == Metric::Cpu {
            return trf("{0}%", &[&format!("{v:.0}")]);
        }
        if self.metric == Metric::Network && self.top() < GB {
            return trf("{0} MB", &[&num(v / MB, 0)]);
        }
        let gb = v / GB;
        let n = if gb.fract() == 0.0 { num(gb, 0) } else { num(gb, 2).trim_end_matches('0').to_string() };
        trf("{0} GB", &[&n])
    }

    /// The line above the graph and the smaller one under it. `total`: the
    /// memory in this PC. `time`: how a time is written.
    pub fn title(&self, total: u64, time: impl Fn(u64) -> String) -> (String, String) {
        let since = time(self.times.first().copied().unwrap_or(self.from));
        let size = |v: f64| format::bytes(v.max(0.0) as u64);
        // (grew, fell, about the same): each a whole sentence to translate.
        let change = |up: f64, texts: (&'static str, &'static str, &'static str)| {
            if up.abs() < 0.05 * GB {
                tr(texts.2).to_string()
            } else {
                crate::i18n::fill(tr(if up > 0.0 { texts.0 } else { texts.1 }), &[&size(up.abs())])
            }
        };
        match self.metric {
            Metric::Disk => (
                change(self.first - self.last, (n_("Free space shrank by {0}"), n_("Free space grew by {0}"), n_("Free space hardly changed"))),
                trf("{0} since {1}. {2} free then, {3} now", &[&self.drive, &since, &size(self.first), &size(self.last)]),
            ),
            Metric::Memory => (
                change(self.last - self.first, (n_("Memory use grew by {0}"), n_("Memory use fell by {0}"), n_("Memory use hardly changed"))),
                trf("Since {0}. {1} in use then, {2} of {3} now", &[&since, &size(self.first), &size(self.last), &format::bytes(total)]),
            ),
            Metric::Network => (
                if self.first + self.last < 1.0 {
                    tr("No network use").into()
                } else {
                    trf("{0} moved over the network", &[&size(self.first + self.last)])
                },
                trf("Since {0}. {1} downloaded, {2} uploaded", &[&since, &size(self.first), &size(self.last)]),
            ),
            Metric::Cpu => {
                let sum = |i: usize| self.layers.iter().map(|l| l.values[i]).sum::<f64>();
                let i = (0..self.times.len()).max_by(|a, b| sum(*a).total_cmp(&sum(*b)).then(b.cmp(a))).unwrap_or(0);
                let most = self.layers.iter().filter(|l| l.color != REST).max_by(|a, b| a.values[i].total_cmp(&b.values[i])).filter(|l| l.values[i] > 0.0);
                let when = time(self.times[i]);
                (
                    trf("CPU peaked at {0}", &[&format::percent(sum(i))]),
                    most.map_or(trf("At {0}", &[&when]), |l| trf("Mostly {0}, at {1}", &[&l.name, &when])),
                )
            }
        }
    }

    pub fn legend_title(&self) -> &'static str {
        match self.metric {
            Metric::Disk => tr("What took the space"),
            Metric::Memory => tr("What added to it"),
            Metric::Cpu => tr("Highest use"),
            Metric::Network => tr("Who used it"),
        }
    }

    /// Exactly the layers drawn, the largest first, then what the graph
    /// can't show.
    pub fn legend(&self) -> Vec<LegendRow> {
        let size = |v: f64| format::bytes(v.max(0.0) as u64);
        let mut rows: Vec<(&Layer, f64, String)> = self
            .layers
            .iter()
            .map(|l| match self.metric {
                Metric::Cpu => (l, l.peak(), format::percent(l.peak())),
                Metric::Network => (l, l.end(), size(l.end())),
                // It took a lot and gave most of it back: the peak is what
                // the graph shows.
                _ if l.end() < l.peak() * 0.5 => (l, l.end(), trf("peak {0}", &[&size(l.peak())])),
                _ => (l, l.end(), trf("+{0}", &[&size(l.end())])),
            })
            .collect();
        rows.sort_by(|a, b| (a.0.color == REST).cmp(&(b.0.color == REST)).then(b.1.total_cmp(&a.1)));
        let mut out: Vec<LegendRow> =
            rows.into_iter().map(|(l, _, value)| LegendRow { color: Some(l.color), name: l.name.clone(), value }).collect();
        if self.metric != Metric::Cpu && self.freed >= 0.05 * GB {
            let name = if self.metric == Metric::Disk { tr("Space freed") } else { tr("Other apps freed") };
            out.push(LegendRow { color: None, name: name.into(), value: trf("\u{2212}{0}", &[&size(self.freed)]) });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{DriveNow, Reading};

    const G: u64 = 1 << 30;
    const T: u64 = 900 * 2_000_000;

    struct Pc {
        h: History,
        at: u64,
        free: u64,
        page_file: u64,
        procs: Vec<Reading>,
        used: u64,
    }

    impl Pc {
        fn new() -> Pc {
            let mut pc = Pc { h: History::new(), at: T, free: 50 * G, page_file: G, procs: Vec::new(), used: 10 * G };
            for (i, n) in ["java.exe", "llama.exe", "chrome.exe", "code.exe", "setup.exe", "tiny.exe"].iter().enumerate() {
                pc.procs.push(Reading { pid: i as u32 + 1, start: 1, name: n.to_string(), mem: G, ..Default::default() });
            }
            pc.step();
            pc
        }
        /// One minute goes by.
        fn step(&mut self) {
            let d = [DriveNow { id: "C:".into(), free: self.free, page_file: self.page_file }];
            self.h.record(self.at, self.used, 1, &d, &self.procs);
            self.at += 60;
        }
        fn write(&mut self, i: usize, gb: u64) {
            self.procs[i].written += gb * G;
            self.free -= gb * G;
        }
        fn chart(&self, m: Metric, r: Range) -> Chart {
            chart(&self.h, &mut Colors::default(), m, r, "C:", self.at - 60).unwrap()
        }
    }

    fn end(c: &Chart, name: &str) -> f64 {
        c.layers.iter().find(|l| l.name == name).map_or(0.0, |l| (l.end() / GB * 10.0).round() / 10.0)
    }

    /// The layers less what was freed is always the change of the total.
    fn adds_up(c: &Chart) {
        let sum: f64 = c.layers.iter().map(|l| l.end()).sum::<f64>() - c.freed;
        let net = if c.metric == Metric::Disk { c.first - c.last } else { c.last - c.first };
        assert!((sum - net).abs() < 0.06 * GB, "{} vs {}", sum / GB, net / GB);
        assert!(c.layers.iter().all(|l| l.values.len() == c.times.len() && l.values.iter().all(|v| *v >= 0.0)));
    }

    #[test]
    fn disk_starts_at_zero_and_stacks_up_who_took_the_space() {
        let mut pc = Pc::new();
        pc.step();
        pc.page_file += 10 * G;
        pc.free -= 10 * G;
        pc.write(4, 2);
        pc.step();
        pc.free -= G; // Nobody wrote it.
        pc.step();
        for r in Range::ALL {
            let c = pc.chart(Metric::Disk, r);
            assert!(c.layers.iter().all(|l| l.values[0] == 0.0));
            assert_eq!((end(&c, "Windows page file"), end(&c, "setup.exe"), end(&c, REST_NAME)), (10.0, 2.0, 1.0));
            assert_eq!(c.layers[0].color, PAGE_FILE_COLOR);
            adds_up(&c);
            let (title, sub) = c.title(0, |_| "11:00 AM".into());
            assert_eq!(title, "Free space shrank by 13.0 GB");
            assert_eq!(sub, "C: since 11:00 AM. 50.0 GB free then, 37.0 GB now");
            let rows = c.legend();
            assert_eq!((rows[0].name.as_str(), rows[0].value.as_str()), ("Windows page file", "+10.0 GB"));
            assert_eq!(rows.last().unwrap().name, REST_NAME);
        }
    }

    #[test]
    fn freed_space_comes_off_and_the_rest_is_listed() {
        let mut pc = Pc::new();
        pc.write(4, 4);
        pc.step();
        pc.free += G;
        pc.step();
        let c = pc.chart(Metric::Disk, Range::Hour);
        assert_eq!(end(&c, "setup.exe"), 3.0);
        assert_eq!(c.freed, 0.0);
        adds_up(&c);
        pc.free += 20 * G;
        pc.step();
        pc.write(0, 1);
        pc.step();
        let c = pc.chart(Metric::Disk, Range::Hour);
        adds_up(&c);
        assert_eq!(c.title(0, |_| String::new()).0, "Free space grew by 16.0 GB");
        let rows = c.legend();
        assert!(rows.contains(&LegendRow { color: None, name: "Space freed".into(), value: "\u{2212}17.0 GB".into() }));
        assert!(rows.iter().any(|r| r.name == "setup.exe" && r.value == "peak 4.0 GB"));
    }

    #[test]
    fn a_shrinking_page_file_comes_off_its_own_layer() {
        let mut pc = Pc::new();
        for grow in [8i64, -3, -6] {
            pc.page_file = (pc.page_file as i64 + grow * G as i64) as u64;
            pc.free = (pc.free as i64 - grow * G as i64) as u64;
            pc.step();
            if grow == -6 {
                break;
            }
            adds_up(&pc.chart(Metric::Disk, Range::Hour));
        }
        let c = pc.chart(Metric::Disk, Range::Hour);
        assert_eq!(end(&c, "Windows page file"), 0.0);
        assert_eq!((c.freed / GB).round(), 1.0, "one more than it grew here");
        adds_up(&c);
    }

    #[test]
    fn memory_shows_what_each_app_added() {
        let mut pc = Pc::new();
        pc.procs[1].mem = 10 * G;
        pc.procs[2].mem = 0;
        pc.used += 7 * G; // One more GB was given back than chrome's.
        pc.step();
        let c = pc.chart(Metric::Memory, Range::Hour);
        assert_eq!(end(&c, "llama.exe"), 9.0);
        assert_eq!((c.freed / GB).round(), 2.0);
        adds_up(&c);
        let (title, sub) = c.title(32 * G, |_| "9:00 AM".into());
        assert_eq!(title, "Memory use grew by 7.0 GB");
        assert_eq!(sub, "Since 9:00 AM. 10.0 GB in use then, 17.0 GB of 32.0 GB now");
        assert_eq!(c.legend().last().unwrap().name, "Other apps freed");
    }

    #[test]
    fn a_day_of_memory_ends_at_what_is_used_now() {
        let mut pc = Pc::new();
        for i in 0..40 {
            pc.procs[1].mem = if i == 20 { 9 * G } else { G };
            pc.used = if i == 20 { 18 * G } else { 10 * G };
            pc.step();
        }
        let c = pc.chart(Metric::Memory, Range::Day);
        assert_eq!(c.last, 10.0 * GB);
        assert_eq!((c.layers[0].peak() / GB, c.layers[0].end()), (8.0, 0.0), "the short spike still shows");
        assert_eq!(c.legend()[0].value, "peak 8.0 GB");
        adds_up(&c);
    }

    #[test]
    fn cpu_stacks_full_use_and_names_the_peak() {
        let mut pc = Pc::new();
        for secs in [6.0, 48.0, 12.0] {
            pc.procs[0].cpu_secs += secs;
            pc.h.cpu(secs / 60.0 * 100.0 + 10.0);
            pc.step();
        }
        let c = pc.chart(Metric::Cpu, Range::Hour);
        assert_eq!((c.top(), c.tick_label(50.0)), (100.0, "50%".to_string()));
        assert_eq!(c.title(0, |t| t.to_string()), ("CPU peaked at 90%".into(), format!("Mostly java.exe, at {}", T + 120)));
        let rows = c.legend();
        assert_eq!((rows[0].name.as_str(), rows[0].value.as_str()), ("java.exe", "80%"));
        assert_eq!(rows[1].name, REST_NAME);
    }

    #[test]
    fn network_stacks_up_who_moved_the_data() {
        let mut pc = Pc::new();
        pc.step();
        for (chrome, down) in [(2 * G, 3 * G), (0, 0), (G, G)] {
            pc.procs[2].net = chrome;
            pc.h.net(down as f64 / 60.0, G as f64 / 60.0);
            pc.step();
        }
        for r in Range::ALL {
            let c = pc.chart(Metric::Network, r);
            assert!(c.layers.iter().all(|l| l.values[0] == 0.0 && l.values.windows(2).all(|w| w[0] <= w[1])), "it only grows");
            assert_eq!((end(&c, "chrome.exe"), end(&c, REST_NAME)), (3.0, 4.0));
            let (title, sub) = c.title(0, |_| "9:00 AM".into());
            assert_eq!(title, "7.0 GB moved over the network");
            assert_eq!(sub, "Since 9:00 AM. 4.0 GB downloaded, 3.0 GB uploaded");
            let rows = c.legend();
            assert_eq!((rows.len(), rows[0].name.as_str(), rows[0].value.as_str()), (2, "chrome.exe", "3.0 GB"));
        }
    }

    #[test]
    fn network_without_the_apps_or_without_any_use() {
        let mut pc = Pc::new();
        pc.step();
        let c = pc.chart(Metric::Network, Range::Hour);
        assert!(c.layers.is_empty() && c.legend().is_empty());
        assert_eq!(c.title(0, |_| String::new()).0, "No network use");
        assert_eq!((c.tick_label(0.0), c.tick_label(c.top())), ("0 MB".into(), "1 MB".into()));
        pc.h.net(3.0 * MB / 60.0, 0.0);
        pc.step();
        let c = pc.chart(Metric::Network, Range::Hour);
        assert_eq!(c.legend(), [LegendRow { color: Some(REST), name: TOGETHER_NAME.into(), value: "3 MB".into() }]);
        let top = |m: f64| net_ticks(m * MB).last().unwrap() / MB;
        assert_eq!([0.0, 3.0, 9.0, 70.0, 700.0, 900.0].map(top), [1.0, 3.0, 10.0, 80.0, 800.0, 1024.0]);
    }

    /// Buckets from before the network was recorded aren't zero use.
    #[test]
    fn older_buckets_are_left_out_of_the_network_graph() {
        let mut pc = Pc::new();
        pc.step();
        let text = pc.h.save();
        let text = text.replace(",\"net\":{\"down\":0,\"up\":0,\"apps\":[]}", "");
        pc.h = History::load(&text, pc.at).unwrap();
        assert!(chart(&pc.h, &mut Colors::default(), Metric::Network, Range::Hour, "", pc.at).is_none());
        let from = pc.at;
        pc.step();
        pc.step();
        assert_eq!(pc.chart(Metric::Network, Range::Hour).from, from);
        assert!(pc.chart(Metric::Cpu, Range::Hour).from < from);
    }

    #[test]
    fn only_the_biggest_get_a_name_and_colours_stay() {
        let mut pc = Pc::new();
        for (i, gb) in [(0, 5), (1, 4), (2, 3), (3, 2), (4, 1)] {
            pc.write(i, gb);
        }
        pc.step();
        let mut colors = Colors::default();
        let at = pc.at - 60;
        let c = chart(&pc.h, &mut colors, Metric::Disk, Range::Hour, "C:", at).unwrap();
        assert_eq!(c.layers.len(), NAMED + 1);
        assert_eq!(end(&c, REST_NAME), 1.0);
        let mut used: Vec<usize> = c.layers.iter().map(|l| l.color).collect();
        used.sort();
        assert_eq!(used, [0, 1, 2, 3, REST]);
        // The same app keeps its colour on another tab, whatever its rank.
        pc.procs[2].mem = 9 * G;
        pc.used += 8 * G;
        pc.step();
        let m = chart(&pc.h, &mut colors, Metric::Memory, Range::Hour, "C:", at + 60).unwrap();
        let of = |c: &Chart| c.layers.iter().find(|l| l.name == "chrome.exe").unwrap().color;
        assert_eq!(of(&m), of(&c));
        // And makes way for the page file.
        assert_eq!(colors.pick(&[("code.exe", false), ("Windows page file", true)])[1], PAGE_FILE_COLOR);
    }

    #[test]
    fn nothing_yet_a_missing_drive_and_gaps() {
        let mut pc = Pc::new();
        let mut c = Colors::default();
        assert!(chart(&pc.h, &mut c, Metric::Disk, Range::Hour, "C:", T).is_none());
        pc.step();
        assert!(chart(&pc.h, &mut c, Metric::Disk, Range::Hour, "Z:", T + 60).is_none());
        assert!(chart(&pc.h, &mut c, Metric::Cpu, Range::Hour, "C:", T + 9000).is_none(), "too old");
        pc.at += 1200;
        pc.step();
        pc.step();
        let c = pc.chart(Metric::Cpu, Range::Hour);
        assert_eq!(c.breaks, [2]);
        assert_eq!(c.title(0, |_| "x".into()).1, "At x", "no app to name");
        assert_eq!(busiest_drive(&pc.h, Range::Hour, pc.at).as_deref(), Some("C:"));
        assert_eq!(busiest_drive(&History::new(), Range::Hour, T), None);
    }

    #[test]
    fn axis_marks_are_round_and_few() {
        let gb = |m: f64| ticks(m * GB).iter().map(|t| t / GB).collect::<Vec<_>>();
        assert_eq!(gb(0.0), [0.0, 0.25]);
        assert_eq!(gb(1.0), [0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(gb(1.4), [0.0, 0.5, 1.0, 1.5]);
        assert_eq!(gb(11.8), [0.0, 5.0, 10.0, 15.0]);
        assert_eq!(gb(35.0), [0.0, 10.0, 20.0, 30.0, 40.0]);
        for m in [0.1, 3.0, 7.0, 21.0, 99.0, 450.0, 9999.0] {
            let t = gb(m);
            assert!(t.len() <= 5 && *t.last().unwrap() >= m, "{m}: {t:?}");
        }
        let c = Chart::default();
        assert_eq!((c.tick_label(0.0), c.tick_label(0.25 * GB), c.tick_label(0.5 * GB)), ("0 GB".into(), "0.25 GB".into(), "0.5 GB".into()));
    }

    #[test]
    fn alerts_become_marks_with_their_amount() {
        let e = |id, kind, title: &str, at| Entry { id, kind, at, title: title.into(), details: vec![("Now".into(), "96%".into())], drive: None };
        let all = [
            e(1, AlertKind::StorageSpike, "Windows page file grew by 9.8 GB in 5 minutes", T + 30),
            e(2, AlertKind::MemorySpike, "Free RAM fell by 3.4 GB in 1 minute", T + 30),
            e(3, AlertKind::Memory, "Memory use is 84%, over your 80% limit", T + 30),
            e(4, AlertKind::Storage, "OS (C:) is 91% full", T + 30),
            e(5, AlertKind::Cpu, "CPU above 90% for 1 minute", T + 30),
            e(6, AlertKind::StorageSpike, "changed by hand", T + 30),
            e(7, AlertKind::CpuSpike, "CPU jumped", T - 9999),
        ];
        let got: Vec<_> = all.iter().map(|e| amount(e).unwrap_or_default()).collect();
        assert_eq!(got, ["+9.8 GB", "+3.4 GB", "84%", "91%", "96%", "", "96%"]);
        let mut pc = Pc::new();
        pc.step();
        let mut c = pc.chart(Metric::Disk, Range::Hour);
        c.mark(&all.iter().collect::<Vec<_>>());
        assert_eq!(c.marks.iter().map(|m| m.entry).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert_eq!(Metric::of(AlertKind::MemorySpike), Metric::Memory);
        assert_eq!(Metric::of(AlertKind::Storage), Metric::Disk);
    }
}
