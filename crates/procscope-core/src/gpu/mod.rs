//! GPU collection abstraction and backend detection.
//!
//! Two native backends feed [`GpuCollector`]:
//!
//! * [`NvmlGpuCollector`] loads NVIDIA's NVML library dynamically through
//!   [`nvml_wrapper`] (`dlopen` at runtime, with no link-time dependency on the
//!   driver library) and reports per-process SM utilization and used VRAM.
//! * [`AmdDrmGpuCollector`] reads `amdgpu` DRM client usage stats from
//!   `/proc/<pid>/fdinfo/*` and device counters from
//!   `/sys/class/drm/card*/device/`.
//!
//! When both backends are available they are wrapped in
//! [`CompositeGpuCollector`], which merges per-PID metrics. If neither is
//! available, [`NoopGpuCollector`] reports every metric as unavailable.
//!
//! Sources:
//! - NVML API: <https://docs.nvidia.com/deploy/nvml-api/index.html>
//! - nvml-wrapper: <https://docs.rs/nvml-wrapper/>
//! - DRM client usage stats (fdinfo): <https://docs.kernel.org/gpu/drm-usage-stats.html>

pub mod amd;
pub mod nvml;

use std::collections::HashMap;
use std::path::Path;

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
    /// Device-wide GPU utilization percentage, when available. Backends and
    /// the composite collector average available device reports, so this
    /// stays in `0..=100` on multi-GPU and hybrid systems.
    pub device_gpu_pct: Option<f64>,
    /// Total device-wide VRAM used in bytes across available GPUs.
    pub device_vram_bytes: Option<u64>,
}

impl GpuSnapshot {
    /// Merge another snapshot into this one. Per-PID utilization and VRAM are
    /// summed across backends; device utilization is the unweighted mean of
    /// available backend reports (see [`mean_opt_f64`]); device VRAM is summed.
    /// Unavailable (`None`) values never erase known ones.
    pub(crate) fn merge(&mut self, other: GpuSnapshot) {
        for (pid, metrics) in other.processes {
            let entry = self.processes.entry(pid).or_default();
            entry.gpu_pct = sum_opt_f64(entry.gpu_pct, metrics.gpu_pct);
            entry.vram_bytes = sum_opt_u64(entry.vram_bytes, metrics.vram_bytes);
        }
        self.device_gpu_pct = mean_opt_f64(
            [self.device_gpu_pct, other.device_gpu_pct]
                .into_iter()
                .flatten(),
        );
        self.device_vram_bytes = sum_opt_u64(self.device_vram_bytes, other.device_vram_bytes);
        self.processes
            .retain(|_, metrics| metrics.gpu_pct.is_some() || metrics.vram_bytes.is_some());
    }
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

/// Shared device GPU utilization policy: unweighted mean of the available
/// finite device/backend percentages. Values remain within `0..=100` on
/// multi-GPU and hybrid systems instead of summing past 100.
pub(crate) fn mean_opt_f64(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    for value in values {
        if value.is_finite() {
            sum += value;
            count += 1;
        }
    }
    (count > 0).then(|| sum / count as f64)
}

/// Maximum of two optional byte counts, preserving a known value when only
/// one side is present.
pub(crate) fn max_opt_u64(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Backend that samples GPU utilization and VRAM for a set of processes.
pub trait GpuCollector {
    /// Human-readable backend name, e.g. `noop`, `nvidia`, `amd` or
    /// `composite`.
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

/// Combines several backends, merging their snapshots by PID and device totals.
#[derive(Default)]
pub struct CompositeGpuCollector {
    backends: Vec<Box<dyn GpuCollector>>,
}

impl CompositeGpuCollector {
    /// Build a composite collector from the supplied backends.
    pub fn new(backends: Vec<Box<dyn GpuCollector>>) -> Self {
        Self { backends }
    }

    /// Names of the wrapped backends, in sampling order.
    pub fn backend_names(&self) -> Vec<&'static str> {
        self.backends.iter().map(|backend| backend.name()).collect()
    }
}

impl GpuCollector for CompositeGpuCollector {
    fn name(&self) -> &'static str {
        "composite"
    }

    fn sample(&mut self, pids: &[i32]) -> GpuSnapshot {
        let mut merged = GpuSnapshot::default();
        for backend in &mut self.backends {
            merged.merge(backend.sample(pids));
        }
        merged
    }
}

/// Choose a backend combination from the available NVIDIA and AMD options and
/// log the selection.
fn select_gpu_collector(
    nvml: Option<Box<dyn GpuCollector>>,
    amd: Option<Box<dyn GpuCollector>>,
) -> Box<dyn GpuCollector> {
    match (nvml, amd) {
        (Some(nvml), Some(amd)) => {
            let names = format!("{}+{}", nvml.name(), amd.name());
            tracing::info!("GPU collector selected: composite ({names})");
            Box::new(CompositeGpuCollector::new(vec![nvml, amd]))
        }
        (Some(nvml), None) => {
            tracing::info!("GPU collector selected: {}", nvml.name());
            nvml
        }
        (None, Some(amd)) => {
            tracing::info!("GPU collector selected: {}", amd.name());
            amd
        }
        (None, None) => {
            tracing::info!("GPU collector selected: noop");
            Box::new(NoopGpuCollector)
        }
    }
}

/// Detect available GPU backends and return a collector.
///
/// NVML is tried first (with a runtime `dlopen`), then the AMD `amdgpu`
/// sysfs presence check. Both are combined when both are available; otherwise
/// the available backend or [`NoopGpuCollector`] is returned. Detection never
/// panics when no GPU or driver library is present.
pub fn detect_gpu_collector() -> Box<dyn GpuCollector> {
    detect_gpu_collector_with(Path::new("/proc"), Path::new("/sys"), nvml::load_library)
}

/// Detection with injectable `/proc` and `/sys` roots and NVML loader.
///
/// This is the deterministic entry point used by tests; production code calls
/// [`detect_gpu_collector`].
pub fn detect_gpu_collector_with<F>(
    proc_root: impl AsRef<Path>,
    sys_root: impl AsRef<Path>,
    nvml_loader: F,
) -> Box<dyn GpuCollector>
where
    F: FnOnce() -> Result<nvml_wrapper::Nvml, nvml_wrapper::error::NvmlError>,
{
    let proc_root = proc_root.as_ref().to_path_buf();
    let sys_root = sys_root.as_ref().to_path_buf();

    let nvml: Option<Box<dyn GpuCollector>> = match nvml_loader() {
        Ok(nvml) => Some(Box::new(NvmlGpuCollector::from_nvml(nvml))),
        Err(error) => {
            tracing::warn!("NVIDIA NVML unavailable, continuing without it: {error}");
            None
        }
    };

    let amd: Option<Box<dyn GpuCollector>> = if AmdDrmGpuCollector::is_available(&sys_root) {
        Some(Box::new(AmdDrmGpuCollector::with_roots(
            proc_root, sys_root,
        )))
    } else {
        None
    };

    select_gpu_collector(nvml, amd)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeCollector {
        name: &'static str,
        snapshot: GpuSnapshot,
    }

    impl GpuCollector for FakeCollector {
        fn name(&self) -> &'static str {
            self.name
        }

        fn sample(&mut self, _pids: &[i32]) -> GpuSnapshot {
            self.snapshot.clone()
        }
    }

    fn fake(name: &'static str, snapshot: GpuSnapshot) -> Box<dyn GpuCollector> {
        Box::new(FakeCollector { name, snapshot })
    }

    #[test]
    fn detect_gpu_collector_returns_noop_with_unavailable_metrics() {
        let mut collector = detect_gpu_collector_with(
            Path::new("/nonexistent-proc"),
            Path::new("/nonexistent-sys"),
            || Err(nvml_wrapper::error::NvmlError::DriverNotLoaded),
        );
        assert_eq!(collector.name(), "noop");

        let snapshot = collector.sample(&[1, 2, 3]);
        assert!(snapshot.processes.is_empty());
        assert_eq!(snapshot.device_gpu_pct, None);
        assert_eq!(snapshot.device_vram_bytes, None);
        assert_eq!(snapshot, GpuSnapshot::default());
    }

    #[test]
    fn composite_merges_processes_and_device_totals_by_pid() {
        let mut first = GpuSnapshot::default();
        first.processes.insert(
            10,
            GpuProcessMetrics {
                gpu_pct: Some(12.5),
                vram_bytes: Some(100),
            },
        );
        first.processes.insert(
            20,
            GpuProcessMetrics {
                gpu_pct: None,
                vram_bytes: Some(50),
            },
        );
        first.device_gpu_pct = Some(20.0);
        first.device_vram_bytes = Some(1000);

        let mut second = GpuSnapshot::default();
        second.processes.insert(
            10,
            GpuProcessMetrics {
                gpu_pct: Some(30.0),
                vram_bytes: Some(200),
            },
        );
        second.processes.insert(
            30,
            GpuProcessMetrics {
                gpu_pct: Some(5.0),
                vram_bytes: Some(75),
            },
        );
        second.processes.insert(40, GpuProcessMetrics::default());
        second.device_gpu_pct = Some(10.0);
        second.device_vram_bytes = Some(500);

        let mut composite =
            CompositeGpuCollector::new(vec![fake("nvidia", first), fake("amd", second)]);
        assert_eq!(composite.name(), "composite");
        assert_eq!(composite.backend_names(), vec!["nvidia", "amd"]);

        let snapshot = composite.sample(&[10, 20, 30, 40]);
        assert_eq!(
            snapshot.processes.get(&10),
            Some(&GpuProcessMetrics {
                gpu_pct: Some(42.5),
                vram_bytes: Some(300),
            })
        );
        assert_eq!(
            snapshot.processes.get(&20),
            Some(&GpuProcessMetrics {
                gpu_pct: None,
                vram_bytes: Some(50),
            })
        );
        assert_eq!(
            snapshot.processes.get(&30),
            Some(&GpuProcessMetrics {
                gpu_pct: Some(5.0),
                vram_bytes: Some(75),
            })
        );
        assert!(!snapshot.processes.contains_key(&40));
        assert_eq!(snapshot.device_gpu_pct, Some(15.0));
        assert_eq!(snapshot.device_vram_bytes, Some(1500));
    }

    #[test]
    fn mean_policy_averages_available_device_percentages() {
        assert_eq!(mean_opt_f64([40.0, 60.0]), Some(50.0));
        assert_eq!(mean_opt_f64([25.0]), Some(25.0));
        assert_eq!(mean_opt_f64([]), None);
        assert_eq!(mean_opt_f64([f64::NAN, f64::INFINITY]), None);
    }

    #[test]
    fn select_gpu_collector_covers_all_backend_combinations() {
        let empty = || GpuSnapshot::default();

        let selected = select_gpu_collector(Some(fake("nvidia", empty())), None);
        assert_eq!(selected.name(), "nvidia");

        let selected = select_gpu_collector(None, Some(fake("amd", empty())));
        assert_eq!(selected.name(), "amd");

        let selected =
            select_gpu_collector(Some(fake("nvidia", empty())), Some(fake("amd", empty())));
        assert_eq!(selected.name(), "composite");

        let selected = select_gpu_collector(None, None);
        assert_eq!(selected.name(), "noop");
    }

    #[cfg(unix)]
    #[test]
    fn detect_selects_amd_when_sysfs_points_to_amdgpu() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        let sys_root = dir.path().join("sys");
        let card_device = sys_root.join("class/drm/card0/device");
        std::fs::create_dir_all(&card_device).unwrap();
        let driver_target = dir.path().join("drivers/amdgpu");
        std::fs::create_dir_all(&driver_target).unwrap();
        symlink(&driver_target, card_device.join("driver")).unwrap();
        std::fs::write(card_device.join("gpu_busy_percent"), "42\n").unwrap();
        std::fs::write(card_device.join("mem_info_vram_used"), "123456\n").unwrap();

        let mut collector = detect_gpu_collector_with(&proc_root, &sys_root, || {
            Err(nvml_wrapper::error::NvmlError::LibraryNotFound)
        });
        assert_eq!(collector.name(), "amd");

        let snapshot = collector.sample(&[1, 2, 3]);
        assert!(snapshot.processes.is_empty());
        assert_eq!(snapshot.device_gpu_pct, Some(42.0));
        assert_eq!(snapshot.device_vram_bytes, Some(123456));
    }
}
