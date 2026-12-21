//! NVIDIA NVML backend.
//!
//! NVML is loaded at runtime through [`nvml_wrapper::Nvml`]: `Nvml::init()`
//! resolves the driver library with `dlopen` (no NVML symbols are linked at
//! build time). Per process, the backend combines `running_graphics_processes`
//! and `running_compute_processes` for used VRAM and
//! `process_utilization_stats` for SM utilization since the previous
//! timestamp. Device totals come from `utilization_rates` and `memory_info`.
//!
//! Every NVML error degrades the affected metric to `None` and logs a warning
//! once per error category, so a permanently failing call does not spam the
//! log on every sampling tick.
//!
//! Sources:
//! - NVML API: <https://docs.nvidia.com/deploy/nvml-api/index.html>
//! - nvml-wrapper: <https://docs.rs/nvml-wrapper/>

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;

use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::error::NvmlError;
use nvml_wrapper::struct_wrappers::device::{ProcessInfo, ProcessUtilizationSample};
use nvml_wrapper::Nvml;

use super::{sum_opt_f64, sum_opt_u64, GpuCollector, GpuSnapshot};

/// NVIDIA backend backed by a runtime-loaded NVML library.
pub struct NvmlGpuCollector {
    nvml: Nvml,
    /// Last process-utilization timestamp (microseconds) queried per device.
    last_timestamps: HashMap<u32, u64>,
    /// Warning categories already emitted, to avoid per-tick log spam.
    warned: HashSet<&'static str>,
}

impl NvmlGpuCollector {
    /// Load NVML dynamically and build a collector.
    ///
    /// Returns the underlying [`NvmlError`] when the driver library is not
    /// available or cannot be initialized, allowing callers to degrade to
    /// another backend.
    pub fn init() -> Result<Self, NvmlError> {
        load_library().map(Self::from_nvml)
    }

    /// Build a collector from an already-initialized [`Nvml`] handle.
    pub fn from_nvml(nvml: Nvml) -> Self {
        Self {
            nvml,
            last_timestamps: HashMap::new(),
            warned: HashSet::new(),
        }
    }
}

impl GpuCollector for NvmlGpuCollector {
    fn name(&self) -> &'static str {
        "nvidia"
    }

    fn sample(&mut self, pids: &[i32]) -> GpuSnapshot {
        let wanted: HashSet<i32> = pids.iter().copied().collect();

        let device_count = match self.nvml.device_count() {
            Ok(count) => count,
            Err(error) => {
                warn_once(
                    &mut self.warned,
                    "device_count",
                    format!("NVML device_count failed: {error}"),
                );
                return GpuSnapshot::default();
            }
        };

        let mut snapshot = GpuSnapshot::default();

        for index in 0..device_count {
            let last_timestamp = self.last_timestamps.get(&index).copied().unwrap_or(0);
            let (utilization, memory, graphics_processes, compute_processes, process_utilization) =
                match self.nvml.device_by_index(index) {
                    Ok(device) => (
                        device.utilization_rates(),
                        device.memory_info(),
                        device.running_graphics_processes(),
                        device.running_compute_processes(),
                        device.process_utilization_stats(Some(last_timestamp)),
                    ),
                    Err(error) => {
                        warn_once(
                            &mut self.warned,
                            "device_by_index",
                            format!("NVML device {index} handle failed: {error}"),
                        );
                        continue;
                    }
                };

            let device_gpu_pct = match utilization {
                Ok(utilization) => Some(f64::from(utilization.gpu)),
                Err(error) => {
                    warn_once(
                        &mut self.warned,
                        "utilization_rates",
                        format!("NVML utilization_rates failed: {error}"),
                    );
                    None
                }
            };

            let device_vram_bytes = match memory {
                Ok(memory) => Some(memory.used),
                Err(error) => {
                    warn_once(
                        &mut self.warned,
                        "memory_info",
                        format!("NVML memory_info failed: {error}"),
                    );
                    None
                }
            };

            let mut process_vram: HashMap<i32, Option<u64>> = HashMap::new();
            match graphics_processes {
                Ok(processes) => {
                    merge_process_memory_into(&mut process_vram, process_memory_entries(processes))
                }
                Err(error) => warn_once(
                    &mut self.warned,
                    "running_graphics_processes",
                    format!("NVML running_graphics_processes failed: {error}"),
                ),
            }
            match compute_processes {
                Ok(processes) => {
                    merge_process_memory_into(&mut process_vram, process_memory_entries(processes))
                }
                Err(error) => warn_once(
                    &mut self.warned,
                    "running_compute_processes",
                    format!("NVML running_compute_processes failed: {error}"),
                ),
            }

            let process_gpu_pct = match process_utilization {
                Ok(samples) => {
                    let newest_timestamp = samples.iter().fold(last_timestamp, |newest, sample| {
                        newest.max(sample.timestamp)
                    });
                    self.last_timestamps.insert(index, newest_timestamp);
                    latest_process_utilization(
                        samples.into_iter().filter_map(sample_utilization_entry),
                        &wanted,
                    )
                }
                Err(error) => {
                    warn_once(
                        &mut self.warned,
                        "process_utilization_stats",
                        format!("NVML process_utilization_stats failed: {error}"),
                    );
                    HashMap::new()
                }
            };

            snapshot.device_gpu_pct = sum_opt_f64(snapshot.device_gpu_pct, device_gpu_pct);
            snapshot.device_vram_bytes = sum_opt_u64(snapshot.device_vram_bytes, device_vram_bytes);

            for (pid, vram_bytes) in process_vram {
                if !wanted.contains(&pid) {
                    continue;
                }
                let entry = snapshot.processes.entry(pid).or_default();
                entry.vram_bytes = sum_opt_u64(entry.vram_bytes, vram_bytes);
            }
            for (pid, gpu_pct) in process_gpu_pct {
                let entry = snapshot.processes.entry(pid).or_default();
                entry.gpu_pct = sum_opt_f64(entry.gpu_pct, Some(gpu_pct));
            }
        }

        snapshot
            .processes
            .retain(|_, metrics| metrics.gpu_pct.is_some() || metrics.vram_bytes.is_some());
        snapshot
    }
}

/// Try the driver SONAME first (it exists even without the unversioned
/// development symlink) and then nvml-wrapper's default
/// `Nvml::init()` lookup. Both paths use `dlopen` inside nvml-wrapper.
pub(crate) fn load_library() -> Result<Nvml, NvmlError> {
    if let Ok(nvml) = Nvml::builder()
        .lib_path(OsStr::new("libnvidia-ml.so.1"))
        .init()
    {
        return Ok(nvml);
    }
    Nvml::init()
}

fn warn_once(warned: &mut HashSet<&'static str>, key: &'static str, message: String) {
    if warned.insert(key) {
        tracing::warn!(target: "procscope::gpu", "{message}");
    }
}

fn process_memory_entries(processes: Vec<ProcessInfo>) -> impl Iterator<Item = (i32, Option<u64>)> {
    processes.into_iter().filter_map(|process| {
        let pid = i32::try_from(process.pid).ok()?;
        let vram_bytes = match process.used_gpu_memory {
            UsedGpuMemory::Used(bytes) => Some(bytes),
            UsedGpuMemory::Unavailable => None,
        };
        Some((pid, vram_bytes))
    })
}

fn sample_utilization_entry(sample: ProcessUtilizationSample) -> Option<(i32, u64, f64)> {
    let pid = i32::try_from(sample.pid).ok()?;
    Some((pid, sample.timestamp, f64::from(sample.sm_util)))
}

/// Deduplicate processes reported by the graphics and compute lists on one
/// device. Keeping the maximum used memory avoids double-counting a process
/// that appears in both lists.
fn merge_process_memory_into(
    target: &mut HashMap<i32, Option<u64>>,
    entries: impl IntoIterator<Item = (i32, Option<u64>)>,
) {
    for (pid, vram_bytes) in entries {
        target
            .entry(pid)
            .and_modify(|existing| *existing = max_opt_u64(*existing, vram_bytes))
            .or_insert(vram_bytes);
    }
}

fn max_opt_u64(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Keep only the latest SM utilization sample per requested PID on a single
/// device. Samples for PIDs outside the tracked tree are discarded.
fn latest_process_utilization(
    entries: impl IntoIterator<Item = (i32, u64, f64)>,
    wanted: &HashSet<i32>,
) -> HashMap<i32, f64> {
    let mut latest: HashMap<i32, (u64, f64)> = HashMap::new();
    for (pid, timestamp, sm_pct) in entries {
        if !wanted.contains(&pid) {
            continue;
        }
        match latest.get(&pid) {
            Some((previous_timestamp, _)) if *previous_timestamp > timestamp => {}
            _ => {
                latest.insert(pid, (timestamp, sm_pct));
            }
        }
    }
    latest
        .into_iter()
        .map(|(pid, (_, sm_pct))| (pid, sm_pct))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_memory_deduplicates_graphics_and_compute_entries() {
        let mut merged = HashMap::new();
        merge_process_memory_into(
            &mut merged,
            [
                (10, Some(1000)),
                (10, Some(2000)),
                (11, None),
                (12, Some(500)),
            ],
        );

        assert_eq!(merged.get(&10), Some(&Some(2000)));
        assert_eq!(merged.get(&11), Some(&None));
        assert_eq!(merged.get(&12), Some(&Some(500)));
    }

    #[test]
    fn utilization_keeps_latest_sample_for_requested_pids_only() {
        let wanted: HashSet<i32> = [10, 12].into_iter().collect();
        let result = latest_process_utilization(
            [
                (10, 100, 5.0),
                (10, 200, 30.0),
                (10, 150, 99.0),
                (11, 200, 50.0),
                (12, 300, 0.0),
            ],
            &wanted,
        );

        assert_eq!(result.get(&10), Some(&30.0));
        assert_eq!(result.get(&12), Some(&0.0));
        assert!(!result.contains_key(&11));
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn warn_once_records_each_category_only_once() {
        let mut warned = HashSet::new();
        warn_once(&mut warned, "device_count", "first".to_string());
        warn_once(&mut warned, "device_count", "second".to_string());
        warn_once(&mut warned, "memory_info", "third".to_string());
        assert_eq!(warned.len(), 2);
        assert!(warned.contains("device_count"));
        assert!(warned.contains("memory_info"));
    }

    #[test]
    fn failing_nvml_loader_degrades_to_none_without_panicking() {
        let mut collector = super::super::detect_gpu_collector_with(
            "/nonexistent-proc",
            "/nonexistent-sys",
            || Err(NvmlError::LibraryNotFound),
        );
        assert_eq!(collector.name(), "noop");
        let snapshot = collector.sample(&[42]);
        assert_eq!(snapshot, GpuSnapshot::default());
    }
}
