//! GPU collection abstraction.
//!
//! The NVIDIA (NVML) and AMD (`amdgpu` DRM fdinfo/sysfs) backends arrive in a
//! later task and live under this module only.

pub mod amd;
pub mod nvml;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

pub use amd::AmdDrmGpuCollector;
pub use nvml::NvmlGpuCollector;

/// Per-process GPU metrics reported by a backend.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuProcessMetrics {
    /// GPU utilization percentage for the process, when available.
    pub gpu_pct: Option<f64>,
    /// VRAM used by the process in bytes, when available.
    pub vram_bytes: Option<u64>,
}

/// GPU metrics captured on one sampling tick.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuSnapshot {
    /// Per-process metrics, keyed by PID. Absent PIDs have no GPU data.
    pub processes: HashMap<i32, GpuProcessMetrics>,
    /// Device-wide GPU utilization percentage, when available.
    pub device_gpu_pct: Option<f64>,
    /// Device-wide VRAM used in bytes, when available.
    pub device_vram_bytes: Option<u64>,
}

/// Add two optional percentages: both present values are summed, one present
/// value is preserved, and two absent values stay absent.
pub(crate) fn sum_opt_f64(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Add two optional byte counts: both present values are summed, one present
/// value is preserved, and two absent values stay absent.
pub(crate) fn sum_opt_u64(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.saturating_add(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Backend that samples GPU utilization and VRAM for a set of processes.
pub trait GpuCollector {
    /// Human-readable backend name, e.g. `noop`, `nvidia` or `amd`.
    fn name(&self) -> &'static str;
    /// Sample GPU metrics for the given process tree pids.
    fn sample(&mut self, pids: &[i32]) -> GpuSnapshot;
}

/// Backend used when no supported GPU is detected; reports all metrics as unavailable.
#[derive(Debug, Default)]
pub struct NoopGpuCollector;

impl GpuCollector for NoopGpuCollector {
    fn name(&self) -> &'static str {
        "noop"
    }

    fn sample(&mut self, _pids: &[i32]) -> GpuSnapshot {
        GpuSnapshot::default()
    }
}

/// Detect an available GPU backend. Real backends arrive in a later task, so
/// this currently always returns [`NoopGpuCollector`].
pub fn detect_gpu_collector() -> Box<dyn GpuCollector> {
    Box::new(NoopGpuCollector)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_gpu_collector_returns_noop_with_unavailable_metrics() {
        let mut collector = detect_gpu_collector();
        assert_eq!(collector.name(), "noop");

        let snapshot = collector.sample(&[1, 2, 3]);
        assert!(snapshot.processes.is_empty());
        assert_eq!(snapshot.device_gpu_pct, None);
        assert_eq!(snapshot.device_vram_bytes, None);
        assert_eq!(snapshot, GpuSnapshot::default());
    }
}
