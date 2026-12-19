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
    fn picked_metric_never_disabled() {
        let l = vec![Metric::Cpu, Metric::Ram];
        assert!(!is_disabled(&l, Metric::Cpu));
    }
}
