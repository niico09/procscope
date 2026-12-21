//! End-of-run anomaly analysis and summary persistence.

use anyhow::{Context, Result};
use procscope_core::anomaly::analyze_with_defaults;
use procscope_core::model::{NewEvent, RunSummary};
use procscope_core::store::Store;

/// Load persisted series and logs, run the deterministic anomaly engine,
/// persist detected events and finish the run with a summary JSON containing
/// maxima and `alert_count`.
pub fn analyze_and_finish(
    store: &Store,
    run_id: i64,
    ended_at_ms: u64,
    exit_code: Option<i32>,
) -> Result<()> {
    let input = store
        .analysis_input(run_id)
        .with_context(|| format!("failed to load series and logs for run {run_id}"))?;
    let detected = analyze_with_defaults(&input);
    let events: Vec<NewEvent> = detected.into_iter().map(NewEvent::from).collect();
    if !events.is_empty() {
        store
            .insert_events(run_id, &events)
            .with_context(|| format!("failed to persist anomaly events for run {run_id}"))?;
    }
    let summary = store
        .get_run(run_id)
        .with_context(|| format!("failed to compute summary for run {run_id}"))?;
    let summary_json = summary_json(&summary);
    store
        .finish_run(run_id, ended_at_ms, exit_code, Some(&summary_json))
        .with_context(|| format!("failed to finalize run {run_id}"))?;
    Ok(())
}

fn summary_json(run: &RunSummary) -> serde_json::Value {
    serde_json::json!({
        "max_rss_bytes": run.max_rss_bytes,
        "max_pss_bytes": run.max_pss_bytes,
        "max_cpu_pct": run.max_cpu_pct,
        "max_gpu_pct": run.max_gpu_pct,
        "max_vram_bytes": run.max_vram_bytes,
        "alert_count": run.alert_count,
    })
}
