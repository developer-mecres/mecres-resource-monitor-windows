//! The taskbar (Windows) or menu bar (Mac) readout shows at most two numbers.

use crate::settings::Metric;

pub const TASKBAR_MAX: usize = 2;

/// Toggle a metric in the taskbar list. Returns false when the toggle was
/// refused because two are already picked.
pub fn toggle_taskbar_metric(list: &mut Vec<Metric>, m: Metric) -> bool {
    if let Some(i) = list.iter().position(|x| *x == m) {
        list.remove(i);
        return true;
    }
    if list.len() >= TASKBAR_MAX {
        return false;
    }
    list.push(m);
    true
}

/// A number for the taskbar readout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reading<'a> {
    /// 0 to 100 (CPU, memory, GPU).
    Percent(f64),
    /// Download speed in bytes per second.
    Speed(f64),
    /// The fullest drive: its id ("C:") and how full it is.
    Drive(&'a str, f64),
    /// Degrees Celsius.
    Celsius(f64),
}

/// The text of one taskbar row. On a taskbar docked to the left or right
/// (owner, 21 Dec) there is room only for the number: no "CPU" or "RAM".
pub fn taskbar_text(m: Metric, r: Reading, vertical: bool) -> String {
    let pct = |v: f64| crate::format::percent(v);
    match (r, vertical) {
        (Reading::Percent(v), true) => pct(v),
        (Reading::Percent(v), false) => {
            use crate::i18n::trf;
            match m {
                Metric::Cpu => trf("CPU {0}", &[&pct(v)]),
                Metric::Ram => trf("RAM {0}", &[&pct(v)]),
                Metric::Gpu => trf("GPU {0}", &[&pct(v)]),
                _ => pct(v),
            }
        }
        (Reading::Speed(bps), true) => {
            let v = (bps.max(0.0) * 8.0) / 1_000_000.0;
            crate::i18n::num(v, if v >= 100.0 { 0 } else { 1 })
        }
        (Reading::Speed(bps), false) => crate::i18n::trf("\u{2193} {0}", &[&crate::format::mbps(bps)]),
        (Reading::Drive(_, v), true) => pct(v),
        (Reading::Drive(id, v), false) => format!("{id} {}", pct(v)),
        (Reading::Celsius(c), true) => format!("{}\u{b0}", celsius_number(c)),
        (Reading::Celsius(c), false) => crate::format::celsius(c),
    }
}

fn celsius_number(c: f64) -> String {
    format!("{:.0}", c.clamp(-99.0, 999.0))
}

/// Whether a not-yet-picked metric should show as disabled.
pub fn is_disabled(list: &[Metric], m: Metric) -> bool {
    !list.contains(&m) && list.len() >= TASKBAR_MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_pick_refused() {
        let mut l = vec![Metric::Cpu, Metric::Ram];
        assert!(!toggle_taskbar_metric(&mut l, Metric::Net));
        assert_eq!(l.len(), 2);
        assert!(is_disabled(&l, Metric::Net));
    }

    #[test]
    fn clearing_one_allows_another() {
        let mut l = vec![Metric::Cpu, Metric::Ram];
        assert!(toggle_taskbar_metric(&mut l, Metric::Cpu));
        assert!(!is_disabled(&l, Metric::Net));
        assert!(toggle_taskbar_metric(&mut l, Metric::Net));
        assert_eq!(l, vec![Metric::Ram, Metric::Net]);
    }

    #[test]
    fn horizontal_taskbar_has_labels() {
        assert_eq!(taskbar_text(Metric::Cpu, Reading::Percent(23.4), false), "CPU 23%");
        assert_eq!(taskbar_text(Metric::Ram, Reading::Percent(61.0), false), "RAM 61%");
        assert_eq!(taskbar_text(Metric::Gpu, Reading::Percent(7.0), false), "GPU 7%");
        assert_eq!(taskbar_text(Metric::Net, Reading::Speed(762_500.0), false), "\u{2193} 6.1 Mbps");
        assert_eq!(taskbar_text(Metric::Disk, Reading::Drive("C:", 87.2), false), "C: 87%");
        assert_eq!(taskbar_text(Metric::Temp, Reading::Celsius(54.4), false), "54 \u{b0}C");
    }

    #[test]
    fn vertical_taskbar_shows_only_numbers() {
        for m in [Metric::Cpu, Metric::Ram, Metric::Gpu] {
            let t = taskbar_text(m, Reading::Percent(23.4), true);
            assert_eq!(t, "23%");
        }
        assert_eq!(taskbar_text(Metric::Net, Reading::Speed(762_500.0), true), "6.1");
        assert_eq!(taskbar_text(Metric::Net, Reading::Speed(25_000_000.0), true), "200");
        assert_eq!(taskbar_text(Metric::Net, Reading::Speed(-1.0), true), "0.0");
        assert_eq!(taskbar_text(Metric::Disk, Reading::Drive("C:", 87.2), true), "87%");
        assert_eq!(taskbar_text(Metric::Temp, Reading::Celsius(54.6), true), "55\u{b0}");
        for m in [Metric::Cpu, Metric::Ram, Metric::Gpu, Metric::Disk, Metric::Net, Metric::Temp] {
            let t = taskbar_text(m, Reading::Percent(5.0), true);
            assert!(!t.contains("CPU") && !t.contains("RAM") && !t.contains("GPU"));
        }
        // Out-of-range numbers stay short.
        assert_eq!(taskbar_text(Metric::Cpu, Reading::Percent(250.0), true), "100%");
        assert!(taskbar_text(Metric::Temp, Reading::Celsius(1e9), true).len() <= 5);
    }

    #[test]
    fn picked_metric_never_disabled() {
        let l = vec![Metric::Cpu, Metric::Ram];
        assert!(!is_disabled(&l, Metric::Cpu));
    }
}
