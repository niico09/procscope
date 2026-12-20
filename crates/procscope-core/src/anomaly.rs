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

/// Analyzes `input` with the default [`AnomalyConfig`].
pub fn analyze_with_defaults(input: &AnalysisInput) -> Vec<DetectedEvent> {
    analyze(input, &AnomalyConfig::default())
}

/// Runs spike, memory leak and FD/thread leak detection over `input`.
///
/// The function is pure and deterministic. It sorts its own copies of the
/// input series, so unsorted tree/process samples are normalized before
/// analysis. Output events are sorted by `t_ms` with deterministic tie-breaks.
pub fn analyze(input: &AnalysisInput, config: &AnomalyConfig) -> Vec<DetectedEvent> {
    let mut tree = input.tree.clone();
    tree.sort_by_key(|s| s.t_ms);

    let mut processes = input.processes.clone();
    processes.sort_by(|a, b| {
        a.t_ms
            .cmp(&b.t_ms)
            .then_with(|| a.sample.pid.cmp(&b.sample.pid))
    });
    let process_index = ProcessIndex::new(processes);

    let mut logs = input.logs.clone();
    logs.sort_by_key(|l| l.t_ms);

    let mut events = Vec::new();

    let ram_series: Vec<(u64, f64)> = tree
        .iter()
        .map(|s| (s.t_ms, ram_bytes(s.pss_bytes, s.rss_bytes)))
        .collect();
    detect_spikes(
        &ram_series,
        SpikeMetric::Ram,
        &process_index,
        &logs,
        config,
        &mut events,
    );

    let cpu_series: Vec<(u64, f64)> = tree.iter().map(|s| (s.t_ms, s.cpu_pct)).collect();
    detect_spikes(
        &cpu_series,
        SpikeMetric::Cpu,
        &process_index,
        &logs,
        config,
        &mut events,
    );

    let gpu_series: Vec<(u64, f64)> = tree
        .iter()
        .filter_map(|s| s.gpu_pct.map(|v| (s.t_ms, v)))
        .collect();
    detect_spikes(
        &gpu_series,
        SpikeMetric::Gpu,
        &process_index,
        &logs,
        config,
        &mut events,
    );

    let tree_ram: Vec<(u64, u64)> = tree
        .iter()
        .map(|s| (s.t_ms, ram_bytes_u64(s.pss_bytes, s.rss_bytes)))
        .collect();
    detect_memory_leak(&tree_ram, None, None, config, &mut events);

    for (&pid, series) in &process_index.by_pid {
        let process_ram: Vec<(u64, u64)> = series
            .iter()
            .map(|s| {
                (
                    s.t_ms,
                    ram_bytes_u64(s.sample.pss_bytes, s.sample.rss_bytes),
                )
            })
            .collect();
        let process_name = series.last().map(|s| s.sample.name.clone());
        detect_memory_leak(&process_ram, Some(pid), process_name, config, &mut events);
        detect_count_leak(series, CountMetric::Fds, config, &mut events);
        detect_count_leak(series, CountMetric::Threads, config, &mut events);
    }

    events.sort_by(|a, b| {
        a.t_ms
            .cmp(&b.t_ms)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.pid.cmp(&b.pid))
            .then_with(|| a.process_name.cmp(&b.process_name))
            .then_with(|| a.message.cmp(&b.message))
    });
    events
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

fn detect_memory_leak(
    series: &[(u64, u64)],
    pid: Option<i32>,
    process_name: Option<String>,
    config: &AnomalyConfig,
    events: &mut Vec<DetectedEvent>,
) {
    let warmup_ms = config.effective_memory_leak_warmup_ms();
    let post_warmup: Vec<(u64, u64)> = series
        .iter()
        .copied()
        .filter(|(t_ms, _)| *t_ms >= warmup_ms)
        .collect();
    if post_warmup.len() < 2 {
        return;
    }

    let first_t_ms = post_warmup[0].0;
    let last_t_ms = post_warmup[post_warmup.len() - 1].0;
    let duration_ms = last_t_ms.saturating_sub(first_t_ms);
    if duration_ms < config.memory_leak_min_duration_ms {
        return;
    }

    let initial_bytes = post_warmup[0].1;
    let final_bytes = post_warmup[post_warmup.len() - 1].1;
    if final_bytes as f64 <= initial_bytes as f64 + config.memory_leak_baseline_margin_bytes as f64
    {
        return;
    }

    let xs: Vec<f64> = post_warmup
        .iter()
        .map(|(t_ms, _)| (*t_ms - first_t_ms) as f64 / MS_PER_MINUTE)
        .collect();
    let ys: Vec<f64> = post_warmup
        .iter()
        .map(|(_, bytes)| *bytes as f64 / BYTES_PER_MB)
        .collect();
    let (slope, r2) = linear_regression_fit(&xs, &ys);
    if slope < config.memory_leak_min_slope_mb_per_min || r2 < config.memory_leak_min_r2 {
        return;
    }

    let details = json!({
        "scope": if pid.is_some() { "process" } else { "tree" },
        "pid": pid,
        "process_name": &process_name,
        "metric": "pss_or_rss",
        "slope_mb_per_min": slope,
        "r2": r2,
        "duration_ms": duration_ms,
        "warmup_ms": warmup_ms,
        "sample_count": post_warmup.len(),
        "start_ms": first_t_ms,
        "end_ms": last_t_ms,
        "start_bytes": initial_bytes,
        "end_bytes": final_bytes,
        "baseline_margin_bytes": config.memory_leak_baseline_margin_bytes,
    });

    events.push(DetectedEvent {
        kind: EventKind::MemoryLeak,
        t_ms: last_t_ms,
        pid,
        process_name,
        message: format!(
            "Suspected memory leak: {:.2} MB/min (R² {:.2}, {:.1} s)",
            slope,
            r2,
            duration_ms as f64 / 1000.0
        ),
        value: Some(slope),
        details,
    });
}

/// Returns the least-squares `(slope, r2)` for `ys` against `xs`.
fn linear_regression_fit(xs: &[f64], ys: &[f64]) -> (f64, f64) {
    let count = xs.len() as f64;
    if count < 2.0 {
        return (0.0, 0.0);
    }
    let mean_x = xs.iter().sum::<f64>() / count;
    let mean_y = ys.iter().sum::<f64>() / count;
    let sxx: f64 = xs.iter().map(|x| (x - mean_x).powi(2)).sum();
    if sxx <= f64::EPSILON {
        return (0.0, 0.0);
    }
    let sxy: f64 = xs
        .iter()
        .zip(ys)
        .map(|(x, y)| (x - mean_x) * (y - mean_y))
        .sum();
    let slope = sxy / sxx;
    let intercept = mean_y - slope * mean_x;
    let mut ss_res = 0.0;
    let mut ss_tot = 0.0;
    for (x, y) in xs.iter().zip(ys) {
        let predicted = intercept + slope * x;
        ss_res += (y - predicted).powi(2);
        ss_tot += (y - mean_y).powi(2);
    }
    let r2 = if ss_tot > f64::EPSILON {
        1.0 - ss_res / ss_tot
    } else {
        0.0
    };
    (slope, r2)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountMetric {
    Fds,
    Threads,
}

impl CountMetric {
    fn event_kind(self) -> EventKind {
        match self {
            Self::Fds => EventKind::FdLeak,
            Self::Threads => EventKind::ThreadLeak,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Fds => "fds",
            Self::Threads => "threads",
        }
    }

    fn value(self, sample: &TimedProcessSample) -> u32 {
        match self {
            Self::Fds => sample.sample.fds,
            Self::Threads => sample.sample.threads,
        }
    }

    fn limits(self, config: &AnomalyConfig) -> (u64, u32, u32) {
        match self {
            Self::Fds => (
                config.fd_leak_min_duration_ms,
                config.fd_leak_min_increase,
                config.fd_leak_max_drop,
            ),
            Self::Threads => (
                config.thread_leak_min_duration_ms,
                config.thread_leak_min_increase,
                config.thread_leak_max_drop,
            ),
        }
    }
}

fn detect_count_leak(
    series: &[TimedProcessSample],
    metric: CountMetric,
    config: &AnomalyConfig,
    events: &mut Vec<DetectedEvent>,
) {
    if series.len() < 2 {
        return;
    }
    let (min_duration_ms, min_increase, max_drop) = metric.limits(config);

    for window in series.windows(2) {
        let previous = metric.value(&window[0]);
        let current = metric.value(&window[1]);
        if current < previous && previous - current > max_drop {
            return;
        }
    }

    let first = &series[0];
    let last = &series[series.len() - 1];
    let start = metric.value(first);
    let end = metric.value(last);
    let increase = end.saturating_sub(start);
    let duration_ms = last.t_ms.saturating_sub(first.t_ms);
    if duration_ms < min_duration_ms || increase < min_increase {
        return;
    }

    let pid = last.sample.pid;
    let process_name = Some(last.sample.name.clone());
    let details = json!({
        "metric": metric.name(),
        "start": start,
        "end": end,
        "increase": increase,
        "duration_ms": duration_ms,
        "sample_count": series.len(),
        "max_drop": max_drop,
    });
    let label = match metric {
        CountMetric::Fds => "FD",
        CountMetric::Threads => "thread",
    };
    events.push(DetectedEvent {
        kind: metric.event_kind(),
        t_ms: last.t_ms,
        pid: Some(pid),
        process_name,
        message: format!(
            "Suspected {} leak: {} -> {} (+{}) over {:.1} s",
            label,
            start,
            end,
            increase,
            duration_ms as f64 / 1000.0
        ),
        value: Some(f64::from(end)),
        details,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LogStream;

    const TICK_MS: u64 = 1_000;

    fn tree_at(t_ms: u64, pss_bytes: u64, cpu_pct: f64) -> TreeSample {
        TreeSample {
            t_ms,
            rss_bytes: pss_bytes,
            pss_bytes,
            cpu_pct,
            gpu_pct: None,
            vram_bytes: None,
            threads: 4,
            fds: 10,
        }
    }

    fn proc_at(t_ms: u64, pid: i32, name: &str, pss_bytes: u64) -> TimedProcessSample {
        TimedProcessSample {
            t_ms,
            sample: ProcessSample {
                pid,
                ppid: 1,
                name: name.to_string(),
                cmdline: name.to_string(),
                cpu_pct: 0.0,
                rss_bytes: pss_bytes,
                pss_bytes,
                threads: 4,
                fds: 10,
                gpu_pct: None,
                vram_bytes: None,
            },
        }
    }

    fn log_at(t_ms: u64, stream: LogStream, line: &str) -> LogLine {
        LogLine {
            t_ms,
            stream,
            pid: None,
            line: line.to_string(),
        }
    }

    fn approx_abs(actual: f64, expected: f64, tolerance: f64) -> bool {
        (actual - expected).abs() <= tolerance
    }

    fn events_of_kind(events: &[DetectedEvent], kind: EventKind) -> Vec<&DetectedEvent> {
        events.iter().filter(|e| e.kind == kind).collect()
    }

    fn log_times(event: &DetectedEvent) -> Vec<u64> {
        event.details["logs"]
            .as_array()
            .expect("details.logs array")
            .iter()
            .map(|v| v["t_ms"].as_u64().expect("log t_ms"))
            .collect()
    }

    #[test]
    fn flat_noisy_series_produces_no_events() {
        let noise = [0.0, 0.5, -0.5, 0.25, -0.25];
        let ram_noise_bytes = [0_i64, 500_000, -500_000, 250_000, -250_000];
        let fd_pattern = [10_u32, 12, 11, 13, 10, 12];
        let thread_pattern = [4_u32, 5, 4, 5, 4];
        let mut input = AnalysisInput::default();

        for second in 0..=100_u64 {
            let t = second * TICK_MS;
            let i = second as usize;
            let n = noise[i % noise.len()];
            let ram = (100 * MIB as i64 + ram_noise_bytes[i % ram_noise_bytes.len()]) as u64;
            let mut tree = tree_at(t, ram, 10.0 + n * 0.8);
            tree.gpu_pct = Some(15.0 + n * 0.4);
            input.tree.push(tree);

            let mut parent = proc_at(
                t,
                100,
                "parent",
                (60 * MIB as i64 + ram_noise_bytes[i % ram_noise_bytes.len()] / 2) as u64,
            );
            parent.sample.cpu_pct = 6.0 + n * 0.5;
            parent.sample.fds = fd_pattern[i % fd_pattern.len()];
            parent.sample.threads = thread_pattern[i % thread_pattern.len()];
            input.processes.push(parent);

            let mut child = proc_at(
                t,
                200,
                "child",
                (40 * MIB as i64 - ram_noise_bytes[i % ram_noise_bytes.len()] / 2) as u64,
            );
            child.sample.cpu_pct = 4.0 - n * 0.5;
            child.sample.fds = fd_pattern[(i + 2) % fd_pattern.len()];
            child.sample.threads = thread_pattern[(i + 1) % thread_pattern.len()];
            input.processes.push(child);
        }
        input
            .logs
            .push(log_at(50 * TICK_MS, LogStream::Stdout, "ready"));

        let events = analyze_with_defaults(&input);
        assert!(events.is_empty(), "unexpected events: {events:#?}");
    }

    #[test]
    fn ram_step_detects_spike_with_responsible_pid_and_log_window() {
        let mut input = AnalysisInput::default();
        for second in 0..=20_u64 {
            let t = second * TICK_MS;
            let stepped = second >= 10;
            let child_ram = if stepped { 80 * MIB } else { 20 * MIB };
            let mut tree = tree_at(t, 80 * MIB + child_ram, 5.0);
            tree.threads = 8;
            tree.fds = 20;
            input.tree.push(tree);

            input.processes.push(proc_at(t, 100, "parent", 80 * MIB));
            input.processes.push(proc_at(t, 200, "child", child_ram));
        }
        input.logs = vec![
            log_at(6_000, LogStream::Stdout, "too early"),
            log_at(7_000, LogStream::Stdout, "window start"),
            log_at(10_000, LogStream::Stderr, "boom"),
            log_at(13_000, LogStream::Stdout, "window end"),
            log_at(13_001, LogStream::Stdout, "too late"),
        ];

        let events = analyze_with_defaults(&input);
        let spikes = events_of_kind(&events, EventKind::SpikeRam);
        assert_eq!(spikes.len(), 1, "events: {events:#?}");
        let spike = spikes[0];
        assert_eq!(spike.t_ms, 10_000);
        assert_eq!(spike.pid, Some(200));
        assert_eq!(spike.process_name.as_deref(), Some("child"));
        assert_eq!(spike.value, Some((160 * MIB) as f64));
        assert_eq!(spike.details["responsible_pid"], 200);
        assert_eq!(log_times(spike), vec![7_000, 10_000, 13_000]);
        assert_eq!(spike.details["logs"][1]["stream"], "stderr");
        assert_eq!(spike.details["logs"][1]["line"], "boom");
        assert!(events
            .iter()
            .all(|event| event.kind != EventKind::SpikeCpu && event.kind != EventKind::SpikeGpu));
    }

    #[test]
    fn ram_spike_falls_back_to_rss_when_pss_is_missing() {
        let mut input = AnalysisInput::default();
        for second in 0..=20_u64 {
            let t = second * TICK_MS;
            let child_ram = if second >= 10 { 80 * MIB } else { 20 * MIB };
            let mut tree = tree_at(t, 0, 5.0);
            tree.rss_bytes = 80 * MIB + child_ram;
            input.tree.push(tree);

            let mut parent = proc_at(t, 100, "parent", 0);
            parent.sample.rss_bytes = 80 * MIB;
            input.processes.push(parent);

            let mut child = proc_at(t, 200, "child", 0);
            child.sample.rss_bytes = child_ram;
            input.processes.push(child);
        }

        let events = analyze_with_defaults(&input);
        let spikes = events_of_kind(&events, EventKind::SpikeRam);
        assert_eq!(spikes.len(), 1, "events: {events:#?}");
        assert_eq!(spikes[0].pid, Some(200));
        assert_eq!(spikes[0].value, Some((160 * MIB) as f64));
    }

    #[test]
    fn cpu_and_gpu_spikes_include_responsible_pid_and_logs() {
        let mut input = AnalysisInput::default();
        for second in 0..=20_u64 {
            let t = second * TICK_MS;
            let cpu_step = second >= 10;
            let gpu_step = second >= 15;
            let mut tree = tree_at(t, 100 * MIB, if cpu_step { 62.0 } else { 12.0 });
            tree.gpu_pct = Some(if gpu_step { 90.0 } else { 5.0 });
            input.tree.push(tree);

            let mut parent = proc_at(t, 500, "parent", 60 * MIB);
            parent.sample.cpu_pct = 10.0;
            input.processes.push(parent);

            let mut worker = proc_at(t, 501, "worker", 30 * MIB);
            worker.sample.cpu_pct = if cpu_step { 52.0 } else { 2.0 };
            input.processes.push(worker);

            let mut gpu_worker = proc_at(t, 502, "gpu-worker", 10 * MIB);
            gpu_worker.sample.gpu_pct = Some(if gpu_step { 88.0 } else { 2.0 });
            input.processes.push(gpu_worker);
        }
        input.logs = vec![
            log_at(6_000, LogStream::Stdout, "too early cpu"),
            log_at(7_000, LogStream::Stdout, "cpu start"),
            log_at(10_000, LogStream::Stderr, "cpu boom"),
            log_at(13_000, LogStream::Stdout, "cpu end"),
            log_at(13_001, LogStream::Stdout, "gpu window only"),
            log_at(14_000, LogStream::Stdout, "gpu boom"),
            log_at(18_000, LogStream::Stdout, "gpu end"),
            log_at(18_001, LogStream::Stdout, "too late gpu"),
        ];

        let events = analyze_with_defaults(&input);
        assert_eq!(events.len(), 2, "events: {events:#?}");

        let cpu = events_of_kind(&events, EventKind::SpikeCpu);
        assert_eq!(cpu.len(), 1);
        assert_eq!(cpu[0].t_ms, 10_000);
        assert_eq!(cpu[0].pid, Some(501));
        assert_eq!(cpu[0].process_name.as_deref(), Some("worker"));
        assert_eq!(cpu[0].value, Some(62.0));
        assert_eq!(log_times(cpu[0]), vec![7_000, 10_000, 13_000]);

        let gpu = events_of_kind(&events, EventKind::SpikeGpu);
        assert_eq!(gpu.len(), 1);
        assert_eq!(gpu[0].t_ms, 15_000);
        assert_eq!(gpu[0].pid, Some(502));
        assert_eq!(gpu[0].process_name.as_deref(), Some("gpu-worker"));
        assert_eq!(gpu[0].value, Some(90.0));
        assert_eq!(log_times(gpu[0]), vec![13_000, 13_001, 14_000, 18_000]);
    }

    #[test]
    fn spike_cooldown_suppresses_duplicate_events() {
        let mut input = AnalysisInput::default();
        for second in 0..=12_u64 {
            let t = second * TICK_MS;
            let cpu = if second >= 5 { 70.0 } else { 5.0 };
            input.tree.push(tree_at(t, 100 * MIB, cpu));
        }

        let events = analyze_with_defaults(&input);
        let spikes = events_of_kind(&events, EventKind::SpikeCpu);
        assert_eq!(spikes.len(), 1, "events: {events:#?}");
        assert_eq!(spikes[0].t_ms, 5_000);
    }

    #[test]
    fn memory_leak_detects_ramp_after_warmup_and_ignores_warmup_peak() {
        let mut ramp_input = AnalysisInput::default();
        for second in 0..=72_u64 {
            let t = second * TICK_MS;
            let pss = if second <= 2 {
                500 * MIB
            } else if t < 12_000 {
                100 * MIB
            } else {
                100 * MIB + (t - 12_000) * 20 * MIB / 60_000
            };
            ramp_input.tree.push(tree_at(t, pss, 5.0));
        }

        let events = analyze_with_defaults(&ramp_input);
        let leaks = events_of_kind(&events, EventKind::MemoryLeak);
        assert_eq!(leaks.len(), 1, "events: {events:#?}");
        let leak = leaks[0];
        assert_eq!(leak.pid, None);
        assert_eq!(leak.t_ms, 72_000);
        let slope = leak.value.expect("slope value");
        assert!(
            approx_abs(slope, 20.0, 0.5),
            "slope was {slope}, events: {events:#?}"
        );
        assert!(leak.details["r2"].as_f64().unwrap() > 0.99);
        assert_eq!(leak.details["warmup_ms"], 12_000);
        assert_eq!(leak.details["scope"], "tree");
        assert_eq!(leak.details["sample_count"], 61);

        let mut peak_only_input = AnalysisInput::default();
        for second in 0..=72_u64 {
            let t = second * TICK_MS;
            let pss = if second <= 2 { 500 * MIB } else { 100 * MIB };
            peak_only_input.tree.push(tree_at(t, pss, 5.0));
        }
        let peak_only_events = analyze_with_defaults(&peak_only_input);
        assert!(
            events_of_kind(&peak_only_events, EventKind::MemoryLeak).is_empty(),
            "warmup peak alone must not trigger a leak: {peak_only_events:#?}"
        );
    }

    #[test]
    fn memory_leak_is_detected_per_process_and_for_tree_totals() {
        let mut input = AnalysisInput::default();
        for second in 0..=72_u64 {
            let t = second * TICK_MS;
            let child_pss = if t < 12_000 {
                20 * MIB
            } else {
                20 * MIB + (t - 12_000) * 20 * MIB / 60_000
            };
            let parent_pss = 80 * MIB;
            input.tree.push(tree_at(t, parent_pss + child_pss, 5.0));
            input.processes.push(proc_at(t, 100, "parent", parent_pss));
            input.processes.push(proc_at(t, 200, "child", child_pss));
        }

        let events = analyze_with_defaults(&input);
        let leaks = events_of_kind(&events, EventKind::MemoryLeak);
        assert_eq!(leaks.len(), 2, "events: {events:#?}");

        let tree_leak = leaks.iter().find(|e| e.pid.is_none()).expect("tree leak");
        assert!(approx_abs(tree_leak.value.unwrap(), 20.0, 0.5));
        let child_leak = leaks
            .iter()
            .find(|e| e.pid == Some(200))
            .expect("child leak");
        assert_eq!(child_leak.process_name.as_deref(), Some("child"));
        assert_eq!(child_leak.details["scope"], "process");
        assert!(approx_abs(child_leak.value.unwrap(), 20.0, 0.5));
        assert!(leaks.iter().all(|e| e.pid != Some(100)));
    }

    #[test]
    fn memory_leak_ignores_sawtooth_returning_to_baseline() {
        let mut input = AnalysisInput::default();
        for second in 0..=110_u64 {
            let t = second * TICK_MS;
            let pss = if t < 12_000 {
                100 * MIB
            } else {
                let elapsed = (t - 12_000) % 20_000;
                if elapsed < 10_000 {
                    100 * MIB + elapsed * 10 * MIB / 10_000
                } else {
                    100 * MIB
                }
            };
            input.tree.push(tree_at(t, pss, 5.0));
        }

        let events = analyze_with_defaults(&input);
        assert!(
            events_of_kind(&events, EventKind::MemoryLeak).is_empty(),
            "sawtooth must not report a leak: {events:#?}"
        );
        assert!(events.is_empty(), "unexpected events: {events:#?}");
    }

    #[test]
    fn monotonic_fds_detected_and_fluctuating_fds_ignored() {
        let mut monotonic = AnalysisInput::default();
        for second in 0..=30_u64 {
            let t = second * TICK_MS;
            monotonic.tree.push(tree_at(t, 50 * MIB, 5.0));
            let mut process = proc_at(t, 300, "server", 50 * MIB);
            process.sample.fds = 10 + second as u32;
            process.sample.threads = 4;
            monotonic.processes.push(process);
        }

        let events = analyze_with_defaults(&monotonic);
        assert_eq!(events.len(), 1, "events: {events:#?}");
        assert_eq!(events[0].kind, EventKind::FdLeak);
        assert_eq!(events[0].pid, Some(300));
        assert_eq!(events[0].t_ms, 30_000);
        assert_eq!(events[0].value, Some(40.0));
        assert_eq!(events[0].details["increase"], 30);
        assert_eq!(events[0].details["start"], 10);
        assert_eq!(events[0].details["end"], 40);

        let mut fluctuating = AnalysisInput::default();
        let pattern = [10_u32, 12, 14, 11, 13, 12, 15, 10, 14, 12];
        for second in 0..=30_u64 {
            let t = second * TICK_MS;
            fluctuating.tree.push(tree_at(t, 50 * MIB, 5.0));
            let mut process = proc_at(t, 301, "server", 50 * MIB);
            process.sample.fds = pattern[second as usize % pattern.len()];
            process.sample.threads = 4;
            fluctuating.processes.push(process);
        }

        let events = analyze_with_defaults(&fluctuating);
        assert!(
            events_of_kind(&events, EventKind::FdLeak).is_empty(),
            "fluctuating FDs must not report a leak: {events:#?}"
        );
        assert!(events.is_empty(), "unexpected events: {events:#?}");
    }

    #[test]
    fn monotonic_threads_detected_and_fluctuating_threads_ignored() {
        let mut monotonic = AnalysisInput::default();
        for second in 0..=30_u64 {
            let t = second * TICK_MS;
            monotonic.tree.push(tree_at(t, 50 * MIB, 5.0));
            let mut process = proc_at(t, 400, "worker", 50 * MIB);
            process.sample.fds = 10;
            process.sample.threads = 4 + (second / 2) as u32;
            monotonic.processes.push(process);
        }

        let events = analyze_with_defaults(&monotonic);
        assert_eq!(events.len(), 1, "events: {events:#?}");
        assert_eq!(events[0].kind, EventKind::ThreadLeak);
        assert_eq!(events[0].pid, Some(400));
        assert_eq!(events[0].t_ms, 30_000);
        assert_eq!(events[0].value, Some(19.0));
        assert_eq!(events[0].details["increase"], 15);
        assert_eq!(events[0].details["start"], 4);
        assert_eq!(events[0].details["end"], 19);

        let mut fluctuating = AnalysisInput::default();
        let pattern = [4_u32, 8, 12, 9, 11, 7, 13, 8, 12, 6];
        for second in 0..=30_u64 {
            let t = second * TICK_MS;
            fluctuating.tree.push(tree_at(t, 50 * MIB, 5.0));
            let mut process = proc_at(t, 401, "worker", 50 * MIB);
            process.sample.fds = 10;
            process.sample.threads = pattern[second as usize % pattern.len()];
            fluctuating.processes.push(process);
        }

        let events = analyze_with_defaults(&fluctuating);
        assert!(
            events_of_kind(&events, EventKind::ThreadLeak).is_empty(),
            "fluctuating threads must not report a leak: {events:#?}"
        );
        assert!(events.is_empty(), "unexpected events: {events:#?}");
    }

    #[test]
    fn config_overrides_thresholds_and_warmup_range() {
        let default = AnomalyConfig::default();
        assert_eq!(default.memory_leak_warmup_ms, 12_000);
        assert_eq!(default.effective_memory_leak_warmup_ms(), 12_000);
        assert_eq!(
            AnomalyConfig {
                memory_leak_warmup_ms: 5_000,
                ..default.clone()
            }
            .effective_memory_leak_warmup_ms(),
            MIN_MEMORY_LEAK_WARMUP_MS
        );
        assert_eq!(
            AnomalyConfig {
                memory_leak_warmup_ms: 20_000,
                ..default.clone()
            }
            .effective_memory_leak_warmup_ms(),
            MAX_MEMORY_LEAK_WARMUP_MS
        );
        assert_eq!(
            AnomalyConfig {
                memory_leak_warmup_ms: 14_500,
                ..default.clone()
            }
            .effective_memory_leak_warmup_ms(),
            14_500
        );

        let mut input = AnalysisInput::default();
        for second in 0..=20_u64 {
            let t = second * TICK_MS;
            let child_ram = if second >= 10 { 80 * MIB } else { 20 * MIB };
            input.tree.push(tree_at(t, 80 * MIB + child_ram, 5.0));
            input.processes.push(proc_at(t, 100, "parent", 80 * MIB));
            input.processes.push(proc_at(t, 200, "child", child_ram));
        }
        input.logs = vec![
            log_at(7_000, LogStream::Stdout, "a"),
            log_at(10_000, LogStream::Stdout, "b"),
            log_at(13_000, LogStream::Stdout, "c"),
        ];

        let strict = AnomalyConfig {
            spike_min_delta_pct: 500.0,
            ram_spike_absolute_bytes: u64::MAX,
            ..default.clone()
        };
        assert!(events_of_kind(&analyze(&input, &strict), EventKind::SpikeRam).is_empty());

        let capped = AnomalyConfig {
            max_logs_per_event: 1,
            ..default
        };
        let events = analyze(&input, &capped);
        let spikes = events_of_kind(&events, EventKind::SpikeRam);
        assert_eq!(spikes.len(), 1);
        assert_eq!(log_times(spikes[0]), vec![7_000]);
    }

    #[test]
    fn spike_tie_breaks_to_smallest_pid() {
        let mut input = AnalysisInput::default();
        for second in 0..=20_u64 {
            let t = second * TICK_MS;
            let stepped = second >= 10;
            let child_ram = if stepped { 50 * MIB } else { 20 * MIB };
            input.tree.push(tree_at(t, 60 * MIB + 2 * child_ram, 5.0));
            input.processes.push(proc_at(t, 100, "parent", 60 * MIB));
            input.processes.push(proc_at(t, 201, "worker-a", child_ram));
            input.processes.push(proc_at(t, 202, "worker-b", child_ram));
        }

        let events = analyze_with_defaults(&input);
        let spikes = events_of_kind(&events, EventKind::SpikeRam);
        assert_eq!(spikes.len(), 1, "events: {events:#?}");
        assert_eq!(spikes[0].pid, Some(201));
        assert_eq!(spikes[0].process_name.as_deref(), Some("worker-a"));
    }

    #[test]
    fn analyze_normalizes_unsorted_input() {
        let mut sorted = AnalysisInput::default();
        for second in 0..=20_u64 {
            let t = second * TICK_MS;
            let child_ram = if second >= 10 { 80 * MIB } else { 20 * MIB };
            sorted.tree.push(tree_at(t, 80 * MIB + child_ram, 5.0));
            sorted.processes.push(proc_at(t, 100, "parent", 80 * MIB));
            sorted.processes.push(proc_at(t, 200, "child", child_ram));
        }
        sorted.logs = vec![
            log_at(6_000, LogStream::Stdout, "early"),
            log_at(10_000, LogStream::Stderr, "boom"),
            log_at(13_000, LogStream::Stdout, "late"),
        ];

        let mut reversed = sorted.clone();
        reversed.tree.reverse();
        reversed.processes.reverse();
        reversed.logs.reverse();

        let from_sorted = analyze_with_defaults(&sorted);
        let from_reversed = analyze_with_defaults(&reversed);
        assert!(!from_sorted.is_empty());
        assert_eq!(from_sorted, from_reversed);
    }

    #[test]
    fn count_leak_respects_max_drop_tolerance() {
        let mut input = AnalysisInput::default();
        for second in 0..=30_u64 {
            let t = second * TICK_MS;
            input.tree.push(tree_at(t, 50 * MIB, 5.0));

            let mut fd_service = proc_at(t, 700, "fd-service", 25 * MIB);
            fd_service.sample.fds = if second == 15 { 22 } else { 10 + second as u32 };
            fd_service.sample.threads = 4;
            input.processes.push(fd_service);

            let mut thread_service = proc_at(t, 701, "thread-service", 25 * MIB);
            thread_service.sample.fds = 10;
            thread_service.sample.threads = if second == 15 { 16 } else { 4 + second as u32 };
            input.processes.push(thread_service);
        }

        let tolerant = AnomalyConfig {
            fd_leak_max_drop: 2,
            thread_leak_max_drop: 2,
            ..AnomalyConfig::default()
        };
        let events = analyze(&input, &tolerant);
        let fd_leaks = events_of_kind(&events, EventKind::FdLeak);
        let thread_leaks = events_of_kind(&events, EventKind::ThreadLeak);
        assert_eq!(fd_leaks.len(), 1, "events: {events:#?}");
        assert_eq!(fd_leaks[0].pid, Some(700));
        assert_eq!(thread_leaks.len(), 1, "events: {events:#?}");
        assert_eq!(thread_leaks[0].pid, Some(701));

        let strict = AnomalyConfig {
            fd_leak_max_drop: 1,
            thread_leak_max_drop: 1,
            ..AnomalyConfig::default()
        };
        let strict_events = analyze(&input, &strict);
        assert!(
            strict_events.is_empty(),
            "drops above tolerance must reject monotonic leaks: {strict_events:#?}"
        );
    }

    #[test]
    fn analysis_is_deterministic_and_sorted() {
        let mut input = AnalysisInput::default();
        for second in 0..=45_u64 {
            let t = second * TICK_MS;
            let cpu = if (10..35).contains(&second) {
                65.0
            } else {
                5.0
            };
            input
                .tree
                .push(tree_at(t, 100 * MIB + second * 200_000, cpu));
            let mut process = proc_at(t, 600, "server", 100 * MIB);
            process.sample.fds = 10 + second as u32;
            process.sample.cpu_pct = if (10..35).contains(&second) {
                60.0
            } else {
                5.0
            };
            input.processes.push(process);
        }
        input.logs = vec![
            log_at(10_000, LogStream::Stdout, "boom"),
            log_at(9_000, LogStream::Stderr, "before"),
            log_at(11_000, LogStream::Stdout, "after"),
        ];

        let first = analyze_with_defaults(&input);
        let second = analyze_with_defaults(&input);
        assert!(!first.is_empty());
        assert_eq!(first, second);
        assert!(first.windows(2).all(|w| w[0].t_ms <= w[1].t_ms));
        assert!(first.iter().all(|event| event.kind == EventKind::SpikeCpu
            || event.kind == EventKind::FdLeak
            || event.kind == EventKind::MemoryLeak));
    }
}
