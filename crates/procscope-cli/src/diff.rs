//! `procscope diff`: terminal comparison of two recorded runs.

use std::path::PathBuf;

use crate::storage;
use anyhow::Result;
use procscope_core::model::{Event, EventKind, SeriesStats, StatMetric, StatRow};
use procscope_core::stats::compare_runs;

/// Options for `procscope diff`.
pub struct DiffOptions {
    /// Baseline run identifier (`A`).
    pub run_a: i64,
    /// Compared run identifier (`B`).
    pub run_b: i64,
    /// Explicit database path.
    pub db: Option<PathBuf>,
}

/// Execute `procscope diff`.
pub fn execute(options: DiffOptions) -> Result<i32> {
    let store = storage::open(options.db.as_deref())?;
    let run_a = store.get_run(options.run_a)?;
    let run_b = store.get_run(options.run_b)?;
    let series_a = store.tree_series(options.run_a)?;
    let series_b = store.tree_series(options.run_b)?;
    let events_a = store.events(options.run_a, &[])?;
    let events_b = store.events(options.run_b, &[])?;
    let peaks_a = peaks_by_kind(&events_a);
    let peaks_b = peaks_by_kind(&events_b);
    let counts_a: Vec<u64> = peaks_a.iter().map(|(_, count)| *count).collect();
    let counts_b: Vec<u64> = peaks_b.iter().map(|(_, count)| *count).collect();
    let rows = compare_runs(&series_a, &series_b, &counts_a, &counts_b);

    println!(
        "Diff run #{} ({}) vs run #{} ({})",
        run_a.id, run_a.app, run_b.id, run_b.app
    );
    println!();
    println!("{}", render_table(&rows));
    println!();
    println!("Detected peaks by kind (A / B):");
    for ((kind, a), (_, b)) in peaks_a.iter().zip(peaks_b.iter()) {
        println!("  {:<12} {} / {}", kind.as_str(), a, b);
    }
    Ok(0)
}

fn alert_kinds() -> impl Iterator<Item = EventKind> {
    EventKind::ALL.into_iter().filter(|kind| kind.is_alert())
}

fn peaks_by_kind(events: &[Event]) -> Vec<(EventKind, u64)> {
    alert_kinds()
        .map(|kind| {
            let count = events.iter().filter(|event| event.kind == kind).count() as u64;
            (kind, count)
        })
        .collect()
}

fn metric_label(metric: StatMetric) -> &'static str {
    match metric {
        StatMetric::RssBytes => "RAM RSS",
        StatMetric::PssBytes => "RAM PSS",
        StatMetric::CpuPct => "CPU %",
        StatMetric::GpuPct => "GPU %",
        StatMetric::VramBytes => "VRAM",
        StatMetric::PeakCount => "Peaks",
    }
}

fn format_stat(metric: StatMetric, value: Option<f64>) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return "n/a".to_string();
    };
    match metric {
        StatMetric::RssBytes | StatMetric::PssBytes | StatMetric::VramBytes => {
            format!("{:.1} MB", value / (1024.0 * 1024.0))
        }
        StatMetric::CpuPct | StatMetric::GpuPct => format!("{value:.1}%"),
        StatMetric::PeakCount => format!("{:.0}", value.round()),
    }
}

fn format_delta(value: Option<f64>) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return "n/a".to_string();
    };
    let rounded = (value * 10.0).round() / 10.0;
    if rounded == 0.0 {
        "0.0%".to_string()
    } else {
        format!("{rounded:+.1}%")
    }
}

fn row_cells(row: &StatRow) -> Vec<String> {
    let stat = |stats: &SeriesStats| {
        [
            format_stat(row.metric, stats.p50),
            format_stat(row.metric, stats.p95),
            format_stat(row.metric, stats.max),
        ]
    };
    let a = stat(&row.a);
    let b = stat(&row.b);
    let d = [
        format_delta(row.delta_pct.p50),
        format_delta(row.delta_pct.p95),
        format_delta(row.delta_pct.max),
    ];
    let mut cells = Vec::with_capacity(10);
    cells.push(metric_label(row.metric).to_string());
    cells.extend(a);
    cells.extend(b);
    cells.extend(d);
    cells
}

fn render_table(rows: &[StatRow]) -> String {
    let headers = [
        "Metric",
        "A p50",
        "A p95",
        "A max",
        "B p50",
        "B p95",
        "B max",
        "delta% p50",
        "delta% p95",
        "delta% max",
    ];
    let mut ordered: Vec<&StatRow> = rows.iter().collect();
    ordered.sort_by_key(|row| {
        StatMetric::ALL
            .iter()
            .position(|metric| *metric == row.metric)
            .unwrap_or(usize::MAX)
    });
    let body: Vec<Vec<String>> = ordered.into_iter().map(row_cells).collect();

    let mut widths: Vec<usize> = headers.iter().map(|header| header.len()).collect();
    for cells in &body {
        for (index, cell) in cells.iter().enumerate() {
            if let Some(width) = widths.get_mut(index) {
                *width = (*width).max(cell.len());
            }
        }
    }

    let mut lines = Vec::new();
    let mut header_line = String::new();
    let mut separator = String::new();
    for (index, header) in headers.iter().enumerate() {
        if index > 0 {
            header_line.push_str(" | ");
            separator.push_str("-+-");
        }
        header_line.push_str(&format!("{header:<width$}", width = widths[index]));
        separator.push_str(&"-".repeat(widths[index]));
    }
    lines.push(header_line);
    lines.push(separator);
    for cells in &body {
        let mut line = String::new();
        for (index, cell) in cells.iter().enumerate() {
            if index > 0 {
                line.push_str(" | ");
            }
            if index == 0 {
                line.push_str(&format!("{cell:<width$}", width = widths[index]));
            } else {
                line.push_str(&format!("{cell:>width$}", width = widths[index]));
            }
        }
        lines.push(line);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(metric: StatMetric) -> StatRow {
        StatRow {
            metric,
            a: SeriesStats {
                p50: Some(1.0),
                p95: Some(2.0),
                max: Some(3.0),
            },
            b: SeriesStats::default(),
            delta_pct: SeriesStats::default(),
        }
    }

    #[test]
    fn render_table_uses_metric_order_not_input_or_label_order() {
        let rendered = render_table(&[
            row(StatMetric::PeakCount),
            row(StatMetric::GpuPct),
            row(StatMetric::RssBytes),
        ]);
        let metrics: Vec<&str> = rendered
            .lines()
            .skip(2)
            .filter_map(|line| line.split(" | ").next())
            .map(str::trim)
            .collect();
        assert_eq!(metrics, vec!["RAM RSS", "GPU %", "Peaks"]);
    }
}
