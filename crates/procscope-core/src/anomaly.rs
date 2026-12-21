//! Deterministic spike, memory leak and FD/thread leak detection.
//!
//! This module is a set of **pure functions** over in-memory time series. It
//! never touches SQLite, the clock, the filesystem or the network: the same
//! [`AnalysisInput`] and [`AnomalyConfig`] always produce the same
//! `Vec<DetectedEvent>`. Persisting the events is the CLI's responsibility.
//!
//! # Heuristics and tradeoffs
//!
//! ## RAM, CPU and GPU spikes
//!
//! A spike at tick `t` is a positive jump of the tree total relative to a
//! moving window of the previous [`AnomalyConfig::spike_window_ms`] (default
//! 10 s). The baseline is the window median; the robust dispersion is the
//! median absolute deviation (MAD). A tick triggers a relative spike when:
//!
//! - the window has at least [`AnomalyConfig::spike_min_samples`] samples,
//! - the increase is at least `spike_mad_k` × MAD (default 6×),
//! - the increase is at least the metric's minimum absolute delta (16 MiB for
//!   RAM, 20 percentage points for CPU and GPU), and
//! - the increase is at least [`AnomalyConfig::spike_min_delta_pct`] % of the
//!   median (default 30 %; a zero median passes any positive delta).
//!
//! A tick also triggers—**or** above an absolute threshold—when the observed
//! value reaches the metric's absolute threshold (1 GiB tree RAM, 80 % CPU,
//! 80 % GPU) while the value is still rising. After an event, the same metric
//! is silenced for [`AnomalyConfig::spike_cooldown_ms`] (default 10 s) so a
//! sustained plateau does not produce a burst of duplicates.
//!
//! *Tradeoffs:* the median/MAD baseline ignores a few noisy samples far better
//! than a mean/standard deviation, and the minimum percentage and absolute
//! deltas reject GC/JIT jitter and tiny measurement noise. Raising the window,
//! MAD multiplier, minimum deltas or cooldown reduces false positives at the
//! cost of missing short spikes and closely spaced events; lowering them
//! increases sensitivity but also the chance of flagging normal startup
//! bursts or allocator churn. The absolute threshold catches idle-to-busy
//! jumps even when the relative baseline is near zero, but can also fire on a
//! legitimate high-load workload; the requirement that the value rise plus
//! the cooldown dampens that. RAM uses PSS when present (non-zero) and falls
//! back to RSS when PSS is unavailable (zero), because PSS avoids double
//! counting shared pages in WebKit/Chromium trees.
//!
//! For every spike, the responsible subprocess is the pid with the largest
//! positive increase in that metric between its previous sample and its
//! sample at the spike tick. Ties go to the smallest pid. A pid with no
//! previous sample is treated as increasing from zero, so a newly spawned
//! child that causes a jump is attributed correctly. The event also snapshots
//! the logs within ±[`AnomalyConfig::log_window_ms`] of the spike (default
//! ±3 s), chronologically ordered and capped at
//! [`AnomalyConfig::max_logs_per_event`] (default 20) entries in
//! `details.logs`. *Tradeoff:* the cap keeps event payloads bounded, but a
//! noisy burst can push later context out of the captured window.
//!
//! ## Suspected memory leak
//!
//! For tree totals and for every process series, samples before the warmup
//! ([`AnomalyConfig::memory_leak_warmup_ms`], default 12 s, clamped to the
//! valid 10–15 s range) are excluded to discard startup allocations. A
//! least-squares line is fitted to the post-warmup PSS (or RSS fallback) in
//! MB (1 048 576 bytes) per minute. A leak is reported only when all hold:
//!
//! - the regression slope is at least
//!   [`AnomalyConfig::memory_leak_min_slope_mb_per_min`] (default 1 MB/min),
//! - the coefficient of determination `R²` is at least
//!   [`AnomalyConfig::memory_leak_min_r2`] (default 0.9),
//! - the post-warmup window spans at least
//!   [`AnomalyConfig::memory_leak_min_duration_ms`] (default 30 s), and
//! - the final value is strictly above the first post-warmup value plus
//!   [`AnomalyConfig::memory_leak_baseline_margin_bytes`] (default 1 MiB),
//!   so a series that returns to its baseline is not reported.
//!
//! *Tradeoffs:* least squares catches noisy-but-sustained growth and reports
//! an interpretable slope, but is sensitive to a single late outlier (the R²
//! and baseline-return checks reject most non-linear/sawtooth patterns).
//! A longer warmup avoids flagging caches filled at launch, while a shorter
//! one catches leaks sooner; the valid range is fixed at 10–15 s to keep the
//! startup exclusion predictable. Running the fit both on tree totals and per
//! process catches a leaking component whose growth is hidden in the tree
//! total by another component releasing memory, at the cost of also reporting
//! the tree-level leak when one child drives it. Runs shorter than the minimum
//! duration produce no leak event.
//!
//! ## FD and thread leaks
//!
//! Per process, the FD and thread series must be non-decreasing (up to
//! [`AnomalyConfig::fd_leak_max_drop`] / `thread_leak_max_drop`, default 0),
//! grow by at least [`AnomalyConfig::fd_leak_min_increase`] (default 10 FDs)
//! or [`AnomalyConfig::thread_leak_min_increase`] (default 8 threads), and
//! span at least the configured minimum duration (default 10 s).
//!
//! *Tradeoffs:* requiring strict monotonic growth rejects false positives
//! from ordinary open/close churn, but can miss a leak in an application that
//! occasionally closes a descriptor. Allowing a small drop tolerance makes
//! detection more forgiving at the cost of accepting temporary cleanups as
//! monotonic.
//!
//! # Event ordering and value conventions
//!
//! Events are sorted by `t_ms`; ties are broken deterministically by kind
//! declaration order, pid (no pid first), process name and message.
//! [`DetectedEvent::value`] holds the observed tree metric for spikes (bytes
//! for RAM, percent for CPU/GPU), the regression slope in MB/min for memory
//! leaks and the final observed count for FD/thread leaks; additional
//! diagnostics live in `details`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::model::{LogLine, ProcessSample, TreeSample};

/// Minimum accepted memory-leak warmup in milliseconds (10 s).
pub const MIN_MEMORY_LEAK_WARMUP_MS: u64 = 10_000;
/// Maximum accepted memory-leak warmup in milliseconds (15 s).
pub const MAX_MEMORY_LEAK_WARMUP_MS: u64 = 15_000;

/// One mebibyte in bytes, the single base for thresholds and the leak unit.
const MIB: u64 = 1024 * 1024;
/// Bytes in one MB used by the leak regression (binary megabyte, 1 MiB).
const BYTES_PER_MB: f64 = MIB as f64;
/// Milliseconds in one minute.
const MS_PER_MINUTE: f64 = 60_000.0;
/// One gibibyte in bytes, used by the default tree RAM absolute threshold.
const GIB: u64 = 1024 * MIB;

/// A [`ProcessSample`] paired with the tick it was collected at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedProcessSample {
    /// Milliseconds relative to the run start.
    pub t_ms: u64,
    /// Metrics of the process on this tick.
    #[serde(flatten)]
    pub sample: ProcessSample,
}

/// All series fed to the anomaly engine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnalysisInput {
    /// Tree totals per tick.
    pub tree: Vec<TreeSample>,
    /// Per-process samples with their tick timestamps.
    pub processes: Vec<TimedProcessSample>,
    /// Captured application logs, used for spike correlation windows.
    pub logs: Vec<LogLine>,
}

/// Kind of anomaly event produced by the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Tree RAM (PSS or RSS) spike.
    SpikeRam,
    /// Tree CPU spike.
    SpikeCpu,
    /// Tree GPU utilization spike.
    SpikeGpu,
    /// Suspected linear memory leak.
    MemoryLeak,
    /// Suspected monotonic file-descriptor leak.
    FdLeak,
    /// Suspected monotonic thread leak.
    ThreadLeak,
}

/// Deterministic event detected by the anomaly engine.
///
/// The shape mirrors the API `Event` type without the database-assigned `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedEvent {
    /// Kind of anomaly.
    pub kind: EventKind,
    /// Event timestamp in milliseconds relative to the run start.
    pub t_ms: u64,
    /// Responsible process for spikes and leaks, when attributable.
    pub pid: Option<i32>,
    /// Name of the responsible process, when attributable.
    pub process_name: Option<String>,
    /// Human-readable summary of the detection.
    pub message: String,
    /// Observed value or fitted slope; see the module docs for conventions.
    pub value: Option<f64>,
    /// Additional structured evidence (baseline, logs, regression stats, ...).
    pub details: serde_json::Value,
}

/// Configurable thresholds for [`analyze`].
///
/// Every field has a documented default in [`AnomalyConfig::default`] and can
/// be overridden by callers. Each field's rustdoc names its default value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnomalyConfig {
    /// Length of the moving baseline window for spikes in milliseconds.
    ///
    /// Default: 10 000 (10 s).
    pub spike_window_ms: u64,
    /// Suppression period after a spike of the same metric, in milliseconds.
    ///
    /// Default: 10 000 (10 s).
    pub spike_cooldown_ms: u64,
    /// Minimum number of previous samples in the window required for the
    /// relative (median/MAD) spike test.
    ///
    /// Default: 5.
    pub spike_min_samples: usize,
    /// Robust MAD multiplier for relative spikes.
    ///
    /// Default: 6.0.
    pub spike_mad_k: f64,
    /// Minimum relative increase over the window median, in percent.
    ///
    /// Default: 30.0.
    pub spike_min_delta_pct: f64,
    /// Minimum absolute RAM increase over the baseline, in bytes.
    ///
    /// Default: 16 MiB (16 777 216 bytes).
    pub ram_spike_min_delta_bytes: u64,
    /// Absolute tree RAM value that triggers a spike on a rising edge, in bytes.
    ///
    /// Default: 1 GiB (1 073 741 824 bytes).
    pub ram_spike_absolute_bytes: u64,
    /// Minimum absolute CPU increase over the baseline, in percentage points.
    ///
    /// Default: 20.0.
    pub cpu_spike_min_delta_pct_points: f64,
    /// Absolute CPU percentage that triggers a spike on a rising edge.
    ///
    /// Default: 80.0.
    pub cpu_spike_absolute_pct: f64,
    /// Minimum absolute GPU increase over the baseline, in percentage points.
    ///
    /// Default: 20.0.
    pub gpu_spike_min_delta_pct_points: f64,
    /// Absolute GPU percentage that triggers a spike on a rising edge.
    ///
    /// Default: 80.0.
    pub gpu_spike_absolute_pct: f64,
    /// Half-window around a spike used to capture logs, in milliseconds.
    ///
    /// Default: 3 000 (±3 s).
    pub log_window_ms: u64,
    /// Maximum number of log lines stored in `details.logs` of a spike event.
    ///
    /// Default: 20.
    pub max_logs_per_event: usize,
    /// Initial warmup excluded from memory-leak regression, in milliseconds.
    ///
    /// Valid range: 10 000–15 000 ms; values outside are clamped. Default:
    /// 12 000 (12 s).
    pub memory_leak_warmup_ms: u64,
    /// Minimum duration of the post-warmup window for a memory leak, in ms.
    ///
    /// Default: 30 000 (30 s).
    pub memory_leak_min_duration_ms: u64,
    /// Minimum regression slope for a suspected memory leak, in MB/min.
    ///
    /// Default: 1.0 MB/min.
    pub memory_leak_min_slope_mb_per_min: f64,
    /// Minimum coefficient of determination R² for a memory leak.
    ///
    /// Default: 0.9.
    pub memory_leak_min_r2: f64,
    /// Required final-above-initial margin after warmup, in bytes.
    ///
    /// Default: 1 MiB (1 048 576 bytes).
    pub memory_leak_baseline_margin_bytes: u64,
    /// Minimum duration for monotonic FD growth, in milliseconds.
    ///
    /// Default: 10 000 (10 s).
    pub fd_leak_min_duration_ms: u64,
    /// Minimum net FD increase for an FD leak.
    ///
    /// Default: 10.
    pub fd_leak_min_increase: u32,
    /// Allowed downward step in the FD series before it stops being monotonic.
    ///
    /// Default: 0.
    pub fd_leak_max_drop: u32,
    /// Minimum duration for monotonic thread growth, in milliseconds.
    ///
    /// Default: 10 000 (10 s).
    pub thread_leak_min_duration_ms: u64,
    /// Minimum net thread increase for a thread leak.
    ///
    /// Default: 8.
    pub thread_leak_min_increase: u32,
    /// Allowed downward step in the thread series before it stops being monotonic.
    ///
    /// Default: 0.
    pub thread_leak_max_drop: u32,
}

impl Default for AnomalyConfig {
    fn default() -> Self {
        Self {
            spike_window_ms: 10_000,
            spike_cooldown_ms: 10_000,
            spike_min_samples: 5,
            spike_mad_k: 6.0,
            spike_min_delta_pct: 30.0,
            ram_spike_min_delta_bytes: 16 * MIB,
            ram_spike_absolute_bytes: GIB,
            cpu_spike_min_delta_pct_points: 20.0,
            cpu_spike_absolute_pct: 80.0,
            gpu_spike_min_delta_pct_points: 20.0,
            gpu_spike_absolute_pct: 80.0,
            log_window_ms: 3_000,
            max_logs_per_event: 20,
            memory_leak_warmup_ms: 12_000,
            memory_leak_min_duration_ms: 30_000,
            memory_leak_min_slope_mb_per_min: 1.0,
            memory_leak_min_r2: 0.9,
            memory_leak_baseline_margin_bytes: MIB,
            fd_leak_min_duration_ms: 10_000,
            fd_leak_min_increase: 10,
            fd_leak_max_drop: 0,
            thread_leak_min_duration_ms: 10_000,
            thread_leak_min_increase: 8,
            thread_leak_max_drop: 0,
        }
    }
}

impl AnomalyConfig {
    /// Returns the warmup actually used by the engine, clamped to the valid
    /// 10–15 s range.
    pub fn effective_memory_leak_warmup_ms(&self) -> u64 {
        self.memory_leak_warmup_ms
            .clamp(MIN_MEMORY_LEAK_WARMUP_MS, MAX_MEMORY_LEAK_WARMUP_MS)
    }
}

/// Returns the preferred RAM metric for a sample: PSS when available
/// (non-zero), otherwise RSS.
fn ram_bytes_u64(pss_bytes: u64, rss_bytes: u64) -> u64 {
    if pss_bytes > 0 {
        pss_bytes
    } else {
        rss_bytes
    }
}

/// Floating-point variant of [`ram_bytes_u64`].
fn ram_bytes(pss_bytes: u64, rss_bytes: u64) -> f64 {
    ram_bytes_u64(pss_bytes, rss_bytes) as f64
}

/// Sorted per-pid process series used for responsibility and leak checks.
struct ProcessIndex {
    by_pid: BTreeMap<i32, Vec<TimedProcessSample>>,
}

impl ProcessIndex {
    fn new(processes: Vec<TimedProcessSample>) -> Self {
        let mut by_pid: BTreeMap<i32, Vec<TimedProcessSample>> = BTreeMap::new();
        for sample in processes {
            by_pid.entry(sample.sample.pid).or_default().push(sample);
        }
        Self { by_pid }
    }

    /// Finds the pid with the largest positive increase of `metric` at
    /// `tick_ms` compared with that process's previous sample.
    fn responsible(&self, tick_ms: u64, metric: SpikeMetric) -> Option<(i32, String, f64)> {
        let mut best: Option<(i32, String, f64)> = None;
        for (&pid, series) in &self.by_pid {
            let idx = series.partition_point(|s| s.t_ms < tick_ms);
            let Some(current) = series.get(idx) else {
                continue;
            };
            if current.t_ms != tick_ms {
                continue;
            }
            let previous = idx.checked_sub(1).and_then(|i| series.get(i));
            let Some((current_value, previous_value)) = metric.process_values(current, previous)
            else {
                continue;
            };
            let increase = current_value - previous_value;
            if !increase.is_finite() || increase <= 0.0 {
                continue;
            }
            match &best {
                Some((_, _, best_increase)) if increase <= *best_increase => {}
                _ => best = Some((pid, current.sample.name.clone(), increase)),
            }
        }
        best
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpikeMetric {
    Ram,
    Cpu,
    Gpu,
}

impl SpikeMetric {
    fn event_kind(self) -> EventKind {
        match self {
            Self::Ram => EventKind::SpikeRam,
            Self::Cpu => EventKind::SpikeCpu,
            Self::Gpu => EventKind::SpikeGpu,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Ram => "ram_bytes",
            Self::Cpu => "cpu_pct",
            Self::Gpu => "gpu_pct",
        }
    }

    fn min_delta_abs(self, config: &AnomalyConfig) -> f64 {
        match self {
            Self::Ram => config.ram_spike_min_delta_bytes as f64,
            Self::Cpu => config.cpu_spike_min_delta_pct_points,
            Self::Gpu => config.gpu_spike_min_delta_pct_points,
        }
    }

    fn absolute_threshold(self, config: &AnomalyConfig) -> f64 {
        match self {
            Self::Ram => config.ram_spike_absolute_bytes as f64,
            Self::Cpu => config.cpu_spike_absolute_pct,
            Self::Gpu => config.gpu_spike_absolute_pct,
        }
    }

    fn format_message(self, value: f64, baseline: f64, delta: f64) -> String {
        match self {
            Self::Ram => format!(
                "RAM spike: {:.1} MB (baseline {:.1} MB, delta +{:.1} MB)",
                value / BYTES_PER_MB,
                baseline / BYTES_PER_MB,
                delta / BYTES_PER_MB
            ),
            Self::Cpu => format!(
                "CPU spike: {:.1}% (baseline {:.1}%, delta +{:.1} pp)",
                value, baseline, delta
            ),
            Self::Gpu => format!(
                "GPU spike: {:.1}% (baseline {:.1}%, delta +{:.1} pp)",
                value, baseline, delta
            ),
        }
    }

    /// Returns `(current, previous)` for a process on `metric`.
    fn process_values(
        self,
        current: &TimedProcessSample,
        previous: Option<&TimedProcessSample>,
    ) -> Option<(f64, f64)> {
        match self {
            Self::Ram => Some((
                ram_bytes(current.sample.pss_bytes, current.sample.rss_bytes),
                previous
                    .map(|p| ram_bytes(p.sample.pss_bytes, p.sample.rss_bytes))
                    .unwrap_or(0.0),
            )),
            Self::Cpu => Some((
                current.sample.cpu_pct,
                previous.map(|p| p.sample.cpu_pct).unwrap_or(0.0),
            )),
            Self::Gpu => {
                let current_value = current.sample.gpu_pct?;
                let previous_value = previous.and_then(|p| p.sample.gpu_pct).unwrap_or(0.0);
                Some((current_value, previous_value))
            }
        }
    }
}

fn detect_spikes(
    series: &[(u64, f64)],
    metric: SpikeMetric,
    process_index: &ProcessIndex,
    logs: &[LogLine],
    config: &AnomalyConfig,
    events: &mut Vec<DetectedEvent>,
) {
    let min_delta_abs = metric.min_delta_abs(config);
    let absolute_threshold = metric.absolute_threshold(config);
    let kind = metric.event_kind();
    let mut last_emitted: Option<u64> = None;

    for (index, &(t_ms, value)) in series.iter().enumerate() {
        if !value.is_finite() {
            continue;
        }
        let window_start = t_ms.saturating_sub(config.spike_window_ms);
        let baseline: Vec<f64> = series[..index]
            .iter()
            .rev()
            .take_while(|(t, _)| *t >= window_start)
            .map(|(_, v)| *v)
            .filter(|v| v.is_finite())
            .collect();
        if baseline.is_empty() {
            continue;
        }

        let baseline_median = median(&baseline);
        let mad = median_absolute_deviation(&baseline, baseline_median);
        let delta = value - baseline_median;
        if delta <= 0.0 {
            continue;
        }

        let relative = baseline.len() >= config.spike_min_samples
            && delta >= config.spike_mad_k * mad
            && delta >= min_delta_abs
            && relative_pct_passes(baseline_median, delta, config.spike_min_delta_pct);
        let absolute = value >= absolute_threshold;
        if !relative && !absolute {
            continue;
        }

        if let Some(previous_t) = last_emitted {
            if t_ms < previous_t.saturating_add(config.spike_cooldown_ms) {
                continue;
            }
        }

        let responsible = process_index.responsible(t_ms, metric);
        let (pid, process_name, responsible_increase) = match responsible {
            Some((pid, name, increase)) => (Some(pid), Some(name), Some(increase)),
            None => (None, None, None),
        };
        let window_logs =
            logs_in_window(logs, t_ms, config.log_window_ms, config.max_logs_per_event);
        let delta_pct = if baseline_median > 0.0 {
            Some(delta / baseline_median * 100.0)
        } else {
            None
        };
        let trigger = match (relative, absolute) {
            (true, true) => "relative_and_absolute",
            (true, false) => "relative",
            (false, true) => "absolute",
            (false, false) => unreachable!("at least one spike condition holds"),
        };

        let details = json!({
            "metric": metric.name(),
            "baseline": baseline_median,
            "mad": mad,
            "delta": delta,
            "delta_pct": delta_pct,
            "absolute_threshold": absolute_threshold,
            "trigger": trigger,
            "responsible_pid": pid,
            "responsible_increase": responsible_increase,
            "log_window_ms": config.log_window_ms,
            "logs": window_logs,
        });

        events.push(DetectedEvent {
            kind,
            t_ms,
            pid,
            process_name,
            message: metric.format_message(value, baseline_median, delta),
            value: Some(value),
            details,
        });
        last_emitted = Some(t_ms);
    }
}

fn relative_pct_passes(median: f64, delta: f64, min_delta_pct: f64) -> bool {
    if median > 0.0 {
        delta / median * 100.0 >= min_delta_pct
    } else {
        delta > 0.0
    }
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

fn median_absolute_deviation(values: &[f64], median_value: f64) -> f64 {
    let deviations: Vec<f64> = values.iter().map(|v| (v - median_value).abs()).collect();
    median(&deviations)
}

fn logs_in_window(
    logs: &[LogLine],
    center_ms: u64,
    half_window_ms: u64,
    max_lines: usize,
) -> Vec<LogLine> {
    let mut matched: Vec<LogLine> = logs
        .iter()
        .filter(|line| line.t_ms.abs_diff(center_ms) <= half_window_ms)
        .cloned()
        .collect();
    // `logs` is already sorted chronologically, so truncation is deterministic.
    matched.truncate(max_lines);
    matched
}
