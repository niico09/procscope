//! Summary statistics (`p50`, `p95`, `max` and delta %) shared by `diff` and `/api/compare`.
//!
//! All functions are deterministic and pure. Missing (`None`) and non-finite
//! samples are ignored; an empty series produces `None` for every statistic.
//!
//! Percentiles use linear interpolation between the two closest sorted ranks:
//! for `n` sorted finite values and a percentile `p` in `[0, 100]`, the
//! fractional rank is `r = (p / 100) * (n - 1)`, and the result is
//! `v[floor(r)] + (v[ceil(r)] - v[floor(r)]) * (r - floor(r))`. Thus `p = 0`
//! is the minimum, `p = 100` is the maximum, and a single value returns that
//! value for every percentile.

use crate::model::Series;
pub use crate::model::{SeriesStats, StatMetric, StatRow};

/// Computes a deterministic percentile with linear interpolation over the
/// finite values in `values`.
///
/// `percentile` is clamped to `[0, 100]`; a `NaN` percentile or an empty (or
/// all non-finite) input returns `None`.
pub fn percentile(values: &[f64], percentile: f64) -> Option<f64> {
    if percentile.is_nan() {
        return None;
    }
    let mut sorted: Vec<f64> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    let p = percentile.clamp(0.0, 100.0);
    let rank = (p / 100.0) * ((sorted.len() - 1) as f64);
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        Some(sorted[lower])
    } else {
        let fraction = rank - (lower as f64);
        Some(sorted[lower] + (sorted[upper] - sorted[lower]) * fraction)
    }
}

/// Computes `p50`, `p95` and `max` over a series column.
pub fn series_stats(values: &[Option<f64>]) -> SeriesStats {
    let present: Vec<f64> = values
        .iter()
        .filter_map(|value| *value)
        .filter(|value| value.is_finite())
        .collect();
    stats_from_finite(&present)
}

/// Computes `p50`, `p95` and `max` over an optional integer (byte count) column.
pub fn series_stats_u64(values: &[Option<u64>]) -> SeriesStats {
    let present: Vec<f64> = values
        .iter()
        .filter_map(|value| value.map(|value| value as f64))
        .filter(|value| value.is_finite())
        .collect();
    stats_from_finite(&present)
}

/// Computes `p50`, `p95` and `max` over numeric values.
pub fn stats_from_values(values: &[f64]) -> SeriesStats {
    let present: Vec<f64> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    stats_from_finite(&present)
}

fn stats_from_finite(values: &[f64]) -> SeriesStats {
    if values.is_empty() {
        return SeriesStats::default();
    }
    let max = values
        .iter()
        .copied()
        .max_by(f64::total_cmp)
        .filter(|value| value.is_finite());
    SeriesStats {
        p50: percentile(values, 50.0),
        p95: percentile(values, 95.0),
        max,
    }
}

fn delta_pct(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) if a.is_finite() && b.is_finite() && a != 0.0 => {
            Some((b - a) / a * 100.0)
        }
        _ => None,
    }
}

fn delta_stats(a: SeriesStats, b: SeriesStats) -> SeriesStats {
    SeriesStats {
        p50: delta_pct(a.p50, b.p50),
        p95: delta_pct(a.p95, b.p95),
        max: delta_pct(a.max, b.max),
    }
}

/// Computes stats over per-kind peak counts (`&[u64]`).
fn peak_stats(counts: &[u64]) -> SeriesStats {
    let values: Vec<f64> = counts.iter().map(|count| *count as f64).collect();
    stats_from_values(&values)
}

/// Builds the six comparison rows (`rss_bytes`, `pss_bytes`, `cpu_pct`,
/// `gpu_pct`, `vram_bytes`, `peak_count`) in stable order.
///
/// `delta_pct` is `(b - a) / a * 100` for each statistic, or `None` when the
/// baseline `a` is `0`, `None` (unavailable) or the value is not finite.
pub fn compare_runs(a: &Series, b: &Series, peaks_a: &[u64], peaks_b: &[u64]) -> Vec<StatRow> {
    let columns: [(StatMetric, SeriesStats, SeriesStats); 6] = [
        (
            StatMetric::RssBytes,
            series_stats_u64(&a.rss_bytes),
            series_stats_u64(&b.rss_bytes),
        ),
        (
            StatMetric::PssBytes,
            series_stats_u64(&a.pss_bytes),
            series_stats_u64(&b.pss_bytes),
        ),
        (
            StatMetric::CpuPct,
            series_stats(&a.cpu_pct),
            series_stats(&b.cpu_pct),
        ),
        (
            StatMetric::GpuPct,
            series_stats(&a.gpu_pct),
            series_stats(&b.gpu_pct),
        ),
        (
            StatMetric::VramBytes,
            series_stats_u64(&a.vram_bytes),
            series_stats_u64(&b.vram_bytes),
        ),
        (
            StatMetric::PeakCount,
            peak_stats(peaks_a),
            peak_stats(peaks_b),
        ),
    ];

    columns
        .into_iter()
        .map(|(metric, a_stats, b_stats)| StatRow {
            metric,
            a: a_stats,
            b: b_stats,
            delta_pct: delta_stats(a_stats, b_stats),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series_with(
        rss: Vec<Option<u64>>,
        pss: Vec<Option<u64>>,
        cpu: Vec<Option<f64>>,
        gpu: Vec<Option<f64>>,
        vram: Vec<Option<u64>>,
    ) -> Series {
        Series {
            t_ms: (0..rss.len() as u64).map(|i| i * 250).collect(),
            rss_bytes: rss,
            pss_bytes: pss,
            cpu_pct: cpu,
            gpu_pct: gpu,
            vram_bytes: vram,
            threads: vec![None; 0],
            fds: vec![None; 0],
        }
    }

    #[test]
    fn percentile_uses_documented_linear_interpolation() {
        let values = [10.0, 20.0, 30.0, 40.0];
        // rank(50) = 1.5 -> 20 + (30 - 20) * 0.5 = 25
        assert_eq!(percentile(&values, 50.0), Some(25.0));
        // rank(95) = 2.85 -> 30 + (40 - 30) * 0.85 = 38.5
        assert_eq!(percentile(&values, 95.0), Some(38.5));
        assert_eq!(percentile(&values, 0.0), Some(10.0));
        assert_eq!(percentile(&values, 100.0), Some(40.0));
        assert_eq!(percentile(&[7.5], 50.0), Some(7.5));
        assert_eq!(percentile(&[4.0, 1.0, 3.0, 2.0], 50.0), Some(2.5));
        assert_eq!(percentile(&[], 50.0), None);
        assert_eq!(percentile(&[f64::NAN, f64::INFINITY], 50.0), None);
        assert_eq!(percentile(&values, f64::NAN), None);
        // Out-of-range percentiles clamp instead of panicking.
        assert_eq!(percentile(&values, -5.0), Some(10.0));
        assert_eq!(percentile(&values, 150.0), Some(40.0));
    }

    #[test]
    fn stats_preserve_none_and_ignore_missing_values() {
        let stats = series_stats(&[Some(10.0), None, Some(20.0), Some(30.0)]);
        assert_eq!(stats.p50, Some(20.0));
        assert_eq!(stats.p95, Some(29.0));
        assert_eq!(stats.max, Some(30.0));

        let empty = series_stats(&[None, None]);
        assert_eq!(empty.p50, None);
        assert_eq!(empty.p95, None);
        assert_eq!(empty.max, None);
    }

    #[test]
    fn delta_is_none_when_baseline_is_zero_or_missing() {
        assert_eq!(delta_pct(Some(10.0), Some(15.0)), Some(50.0));
        assert_eq!(delta_pct(Some(10.0), Some(5.0)), Some(-50.0));
        assert_eq!(delta_pct(Some(0.0), Some(5.0)), None);
        assert_eq!(delta_pct(None, Some(5.0)), None);
        assert_eq!(delta_pct(Some(5.0), None), None);
        assert_eq!(delta_pct(None, None), None);
    }

    #[test]
    fn compare_runs_builds_all_rows_and_handles_missing_gpu() {
        let a = series_with(
            vec![Some(100), Some(200), Some(300)],
            vec![Some(80), Some(120), Some(160)],
            vec![Some(10.0), Some(20.0), Some(30.0)],
            vec![None, None, None],
            vec![None, None, None],
        );
        let b = series_with(
            vec![Some(200), Some(400), Some(400)],
            vec![Some(160), Some(240), Some(240)],
            vec![Some(20.0), Some(40.0), Some(40.0)],
            vec![None, None, None],
            vec![None, None, None],
        );

        let rows = compare_runs(&a, &b, &[1, 2, 3], &[2, 2, 2]);
        assert_eq!(rows.len(), 6);
        assert_eq!(
            rows.iter().map(|row| row.metric).collect::<Vec<_>>(),
            StatMetric::ALL.to_vec()
        );

        let rss = &rows[0];
        assert_eq!(rss.a.p50, Some(200.0));
        assert_eq!(rss.b.p50, Some(400.0));
        assert_eq!(rss.delta_pct.p50, Some(100.0));
        assert!((rss.delta_pct.max.unwrap() - 100.0 / 3.0).abs() < 1e-9);

        let gpu = &rows[3];
        assert_eq!(gpu.a, SeriesStats::default());
        assert_eq!(gpu.b, SeriesStats::default());
        assert_eq!(gpu.delta_pct, SeriesStats::default());
        assert_eq!(rows[4].a, SeriesStats::default());

        let peaks = &rows[5];
        assert_eq!(peaks.a.p50, Some(2.0));
        assert_eq!(peaks.a.max, Some(3.0));
        assert_eq!(peaks.b.max, Some(2.0));
        assert!((peaks.delta_pct.max.unwrap() + 100.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn compare_runs_accepts_peak_count_slices_and_zero_delta_is_none() {
        let a = series_with(vec![Some(0), Some(0)], vec![], vec![], vec![], vec![]);
        let b = series_with(vec![Some(0), Some(0)], vec![], vec![], vec![], vec![]);
        let rows = compare_runs(&a, &b, &[0], &[3]);
        assert_eq!(rows[0].delta_pct.p50, None);
        assert_eq!(rows[5].a.max, Some(0.0));
        assert_eq!(rows[5].b.max, Some(3.0));
        assert_eq!(rows[5].delta_pct.max, None);
    }

    #[test]
    fn stat_types_roundtrip_contract_json() {
        let row = StatRow {
            metric: StatMetric::PeakCount,
            a: SeriesStats {
                p50: Some(2.0),
                p95: Some(3.0),
                max: Some(3.0),
            },
            b: SeriesStats {
                p50: Some(2.0),
                p95: Some(2.0),
                max: Some(2.0),
            },
            delta_pct: SeriesStats::default(),
        };
        let json = serde_json::to_value(&row).unwrap();
        assert_eq!(json["metric"], "peak_count");
        assert_eq!(json["a"]["p50"], 2.0);
        assert_eq!(json["delta_pct"]["p95"], serde_json::Value::Null);
        assert_eq!(serde_json::from_value::<StatRow>(json).unwrap(), row);
        assert_eq!(StatMetric::parse("rss_bytes"), Some(StatMetric::RssBytes));
        assert_eq!(StatMetric::parse("nope"), None);
    }
}
