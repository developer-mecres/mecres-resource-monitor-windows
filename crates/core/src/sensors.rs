//! GPU use and temperature, from Windows' performance counters (PDH), and a
//! few screen facts. The Windows layer reads the raw counters; the sums,
//! conversions and limits are here so they can be tested.

use std::collections::HashMap;

/// The engine an instance of "\GPU Engine(*)\Utilization Percentage"
/// belongs to. Instance names look like
/// `pid_1234_luid_0x00000000_0x0000C3A1_phys_0_eng_0_engtype_3D`: one
/// instance per process per engine. The engine is everything after the pid.
fn engine_of(name: &str) -> &str {
    match name.find("_luid_") {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// GPU busy % the way Task Manager shows it: add up the processes on each
/// engine, then take the busiest engine (3D, video decode, copy...). None
/// when there are no readings at all (no GPU, or the counter is missing).
pub fn gpu_busy(items: &[(String, f64)]) -> Option<f64> {
    let mut per: HashMap<&str, f64> = HashMap::new();
    for (name, v) in items {
        if !v.is_finite() {
            continue;
        }
        *per.entry(engine_of(name)).or_insert(0.0) += v.max(0.0);
    }
    if items.is_empty() {
        return None;
    }
    Some(per.values().cloned().fold(0.0, f64::max).clamp(0.0, 100.0))
}

/// The engine type of an instance name ("3D", "VideoDecode"), for display.
pub fn engine_type(name: &str) -> Option<&str> {
    name.rsplit_once("engtype_").map(|(_, t)| t).filter(|t| !t.is_empty())
}

pub fn kelvin_to_celsius(k: f64) -> f64 {
    k - 273.15
}

/// The hottest believable reading from "\Thermal Zone Information(*)\Temperature"
/// (Kelvin). 0 K, readings at or below 0 °C and above 150 °C are a sensor
/// that isn't really there, and are left out.
pub fn hottest_celsius(kelvins: &[f64]) -> Option<f64> {
    kelvins
        .iter()
        .filter(|k| k.is_finite())
        .map(|k| kelvin_to_celsius(*k))
        .filter(|c| *c > 0.0 && *c <= 150.0)
        .fold(None, |m: Option<f64>, c| Some(m.map_or(c, |x| x.max(c))))
}

/// Colour level for a temperature: 1 (amber) from 80 °C, 2 (red) from 90 °C.
pub fn temp_level(c: f64) -> u8 {
    if c >= 90.0 {
        2
    } else if c >= 80.0 {
        1
    } else {
        0
    }
}

/// Whether a Windows language id is written right to left (Arabic, Hebrew,
/// Persian, Urdu and others), from its primary language.
pub fn is_rtl_language(langid: u16) -> bool {
    matches!(langid & 0x3FF, 0x01 | 0x0D | 0x20 | 0x29 | 0x3D | 0x5A | 0x63 | 0x65 | 0x80 | 0x8C | 0x92)
}

/// Columns of number cards on the Overview: four across on a wide window;
/// with GPU or temperature added, three across; two on a narrow window.
pub fn overview_columns(cards: usize, wide: bool, medium: bool) -> usize {
    let cards = cards.max(1);
    let cols = if cards <= 4 {
        if wide { 4 } else { 2 }
    } else if wide || medium {
        3
    } else {
        2
    };
    cols.min(cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(n: &str, v: f64) -> (String, f64) {
        (n.to_string(), v)
    }

    #[test]
    fn gpu_adds_processes_per_engine_and_takes_the_busiest() {
        let v = vec![
            it("pid_100_luid_0x0_0xC3A1_phys_0_eng_0_engtype_3D", 20.0),
            it("pid_200_luid_0x0_0xC3A1_phys_0_eng_0_engtype_3D", 15.0),
            it("pid_100_luid_0x0_0xC3A1_phys_0_eng_3_engtype_VideoDecode", 30.0),
            it("pid_300_luid_0x0_0xC3A1_phys_0_eng_1_engtype_Copy", 5.0),
            it("pid_301_luid_0x0_0xC3A1_phys_0_eng_2_engtype_Copy", 5.0),
        ];
        assert_eq!(gpu_busy(&v), Some(35.0));
        // Two copy engines are two engines, not one at 10%.
        let copies = vec![v[3].clone(), v[4].clone()];
        assert_eq!(gpu_busy(&copies), Some(5.0));
        assert_eq!(engine_type(&v[2].0), Some("VideoDecode"));
        assert_eq!(engine_type("nothing"), None);
    }

    #[test]
    fn gpu_edge_cases() {
        assert_eq!(gpu_busy(&[]), None, "no counter: no GPU shown");
        assert_eq!(gpu_busy(&[it("pid_1_luid_a_phys_0_eng_0_engtype_3D", 0.0)]), Some(0.0));
        let over = vec![it("pid_1_luid_a_phys_0_eng_0_engtype_3D", 80.0), it("pid_2_luid_a_phys_0_eng_0_engtype_3D", 70.0)];
        assert_eq!(gpu_busy(&over), Some(100.0));
        let bad = vec![it("pid_1_luid_a_phys_0_eng_0", f64::NAN), it("pid_2_luid_a_phys_0_eng_0", -5.0), it("pid_3_luid_a_phys_0_eng_0", 7.0)];
        assert_eq!(gpu_busy(&bad), Some(7.0));
        // Two graphics cards: the busier one.
        let two = vec![it("pid_1_luid_a_phys_0_eng_0_engtype_3D", 10.0), it("pid_1_luid_b_phys_0_eng_0_engtype_3D", 60.0)];
        assert_eq!(gpu_busy(&two), Some(60.0));
        // A name without a pid part still counts.
        assert_eq!(gpu_busy(&[it("odd", 12.0)]), Some(12.0));
    }

    #[test]
    fn temperature_from_kelvin() {
        assert!((kelvin_to_celsius(273.15)).abs() < 1e-9);
        let c = hottest_celsius(&[318.0, 330.0, 0.0, 2000.0, f64::NAN, 273.15]).unwrap();
        assert!((c - 56.85).abs() < 1e-6);
        assert_eq!(hottest_celsius(&[]), None);
        assert_eq!(hottest_celsius(&[0.0, 273.0, 500.0]), None, "nothing believable");
        assert!(hottest_celsius(&[423.15]).is_some(), "150 °C exactly is kept");
        assert_eq!(hottest_celsius(&[423.2]), None);
        assert_eq!(temp_level(79.9), 0);
        assert_eq!(temp_level(80.0), 1);
        assert_eq!(temp_level(95.0), 2);
    }

    #[test]
    fn right_to_left_languages() {
        assert!(is_rtl_language(0x0401)); // Arabic (Saudi Arabia)
        assert!(is_rtl_language(0x040D)); // Hebrew
        assert!(is_rtl_language(0x0429)); // Persian
        assert!(is_rtl_language(0x0420)); // Urdu
        assert!(!is_rtl_language(0x0409)); // English (US)
        assert!(!is_rtl_language(0x0439)); // Hindi
        assert!(!is_rtl_language(0));
    }

    #[test]
    fn overview_grid() {
        assert_eq!(overview_columns(4, true, true), 4);
        assert_eq!(overview_columns(4, false, true), 2);
        assert_eq!(overview_columns(5, true, true), 3);
        assert_eq!(overview_columns(6, false, true), 3);
        assert_eq!(overview_columns(6, false, false), 2);
        assert_eq!(overview_columns(1, true, true), 1);
        assert_eq!(overview_columns(0, true, true), 1);
    }
}
