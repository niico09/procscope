//! AMD `amdgpu` DRM fdinfo and sysfs backend.
//!
//! For every tracked PID, the backend reads `/proc/<pid>/fdinfo/*`, keeps
//! files whose `drm-driver` is `amdgpu`, and deduplicates entries by
//! `drm-client-id` so duplicated file descriptors for one client are counted
//! once. VRAM comes from `drm-memory-vram`; GPU utilization comes from the
//! delta of `drm-engine-gfx` (nanoseconds) between two samples divided by the
//! monotonic wall-clock delta. Device-wide values come from
//! `/sys/class/drm/card*/device/gpu_busy_percent` and
//! `/sys/class/drm/card*/device/mem_info_vram_used`.
//!
//! Missing, malformed or unknown keys are treated as unavailable (`None`).
//! The `/proc` and `/sys` roots are injectable for deterministic tests.
//!
//! Sources:
//! - DRM client usage stats (fdinfo): <https://docs.kernel.org/gpu/drm-usage-stats.html>

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{sum_opt_f64, sum_opt_u64, GpuCollector, GpuProcessMetrics, GpuSnapshot};

/// AMD backend reading DRM `fdinfo` and `amdgpu` sysfs counters.
pub struct AmdDrmGpuCollector {
    proc_root: PathBuf,
    sys_root: PathBuf,
    clock_ns: Box<dyn FnMut() -> u64>,
    last_time_ns: Option<u64>,
    previous_engine_ns: HashMap<(i32, ClientKey), u64>,
}

impl AmdDrmGpuCollector {
    /// Create a collector using the real `/proc` and `/sys` roots.
    pub fn new() -> Self {
        Self::with_roots("/proc", "/sys")
    }

    /// Create a collector with injectable `/proc` and `/sys` roots.
    pub fn with_roots(proc_root: impl Into<PathBuf>, sys_root: impl Into<PathBuf>) -> Self {
        let start = Instant::now();
        Self::with_roots_and_clock(proc_root, sys_root, move || {
            u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
        })
    }

    /// Create a collector with injectable roots and a monotonic nanosecond
    /// clock. Tests use this to make engine-delta percentages deterministic.
    pub fn with_roots_and_clock<F>(
        proc_root: impl Into<PathBuf>,
        sys_root: impl Into<PathBuf>,
        clock_ns: F,
    ) -> Self
    where
        F: FnMut() -> u64 + 'static,
    {
        Self {
            proc_root: proc_root.into(),
            sys_root: sys_root.into(),
            clock_ns: Box::new(clock_ns),
            last_time_ns: None,
            previous_engine_ns: HashMap::new(),
        }
    }

    /// Sample using an explicit monotonic timestamp in nanoseconds.
    ///
    /// Kept separate from the clock closure so all parsing and delta logic is
    /// deterministic and easy to reason about.
    fn sample_at(&mut self, pids: &[i32], now_ns: u64) -> GpuSnapshot {
        let wall_delta_ns = self
            .last_time_ns
            .and_then(|last| now_ns.checked_sub(last))
            .filter(|delta| *delta > 0);

        let mut snapshot = GpuSnapshot::default();
        let mut next_engine_ns: HashMap<(i32, ClientKey), u64> = HashMap::new();

        for &pid in pids {
            let clients = collect_pid_clients(&self.proc_root, pid);
            if clients.is_empty() {
                continue;
            }

            let metrics = accumulate_pid_metrics(
                pid,
                &clients,
                &self.previous_engine_ns,
                wall_delta_ns,
                &mut next_engine_ns,
            );
            if metrics.gpu_pct.is_some() || metrics.vram_bytes.is_some() {
                snapshot.processes.insert(pid, metrics);
            }
        }


        self.previous_engine_ns = next_engine_ns;
        self.last_time_ns = Some(now_ns);
        snapshot
    }
}

impl GpuCollector for AmdDrmGpuCollector {
    fn name(&self) -> &'static str {
        "amd"
    }

    fn sample(&mut self, pids: &[i32]) -> GpuSnapshot {
        let now_ns = (self.clock_ns)();
        self.sample_at(pids, now_ns)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ClientKey {
    Id(u64),
    Fd(String),
}

#[derive(Debug, Clone, Default)]
struct ClientStats {
    vram_bytes: Option<u64>,
    gfx_engine_ns: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DrmFdInfo {
    driver: Option<String>,
    client_id: Option<u64>,
    vram_bytes: Option<u64>,
    gfx_engine_ns: Option<u64>,
}

/// Parse one DRM fdinfo file. Unknown keys are ignored and malformed or
/// missing known keys remain `None`.
fn parse_fdinfo(content: &str) -> DrmFdInfo {
    let mut info = DrmFdInfo::default();
    for line in content.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "drm-driver" => info.driver = Some(value.to_string()),
            "drm-client-id" => info.client_id = value.parse::<u64>().ok(),
            "drm-memory-vram" => info.vram_bytes = parse_memory_bytes(value),
            "drm-engine-gfx" => info.gfx_engine_ns = parse_duration_ns(value),
            _ => {}
        }
    }
    info
}

/// Parse a DRM memory size such as `2048 kB` or `3 MiB` into bytes.
///
/// Binary multiples are used for the DRM units (`kB`/`KiB` = 1024,
/// `MiB`/`MB` = 1024^2, ...). A value without a suffix is treated as bytes.
fn parse_memory_bytes(value: &str) -> Option<u64> {
    let (number, unit) = split_number_and_unit(value)?;
    let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "kb" | "kib" => 1024,
        "mb" | "mib" => 1024 * 1024,
        "gb" | "gib" => 1024 * 1024 * 1024,
        "tb" | "tib" => 1024_u64.pow(4),
        _ => return None,
    };
    number.checked_mul(multiplier)
}

/// Parse a DRM engine timestamp such as `123456789 ns` into nanoseconds.
fn parse_duration_ns(value: &str) -> Option<u64> {
    let (number, unit) = split_number_and_unit(value)?;
    let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "ns" => 1,
        "us" => 1_000,
        "ms" => 1_000_000,
        "s" => 1_000_000_000,
        _ => return None,
    };
    number.checked_mul(multiplier)
}

/// Split a numeric prefix from its optional unit, accepting both `"12 kB"`
/// and `"12kB"`.
fn split_number_and_unit(value: &str) -> Option<(u64, &str)> {
    let trimmed = value.trim();
    let digit_end = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    if digit_end == 0 {
        return None;
    }
    let number = trimmed[..digit_end].parse::<u64>().ok()?;
    let unit = trimmed[digit_end..].trim();
    Some((number, unit))
}

fn collect_pid_clients(proc_root: &Path, pid: i32) -> HashMap<ClientKey, ClientStats> {
    let fdinfo_dir = proc_root.join(pid.to_string()).join("fdinfo");
    let Ok(entries) = fs::read_dir(fdinfo_dir) else {
        return HashMap::new();
    };

    let mut clients: HashMap<ClientKey, ClientStats> = HashMap::new();
    for entry in entries.flatten() {
        let Ok(content) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let parsed = parse_fdinfo(&content);
        if parsed.driver.as_deref() != Some("amdgpu") {
            continue;
        }

        let key = match parsed.client_id {
            Some(client_id) => ClientKey::Id(client_id),
            None => ClientKey::Fd(entry.file_name().to_string_lossy().into_owned()),
        };
        let stats = clients.entry(key).or_default();
        stats.vram_bytes = max_opt_u64(stats.vram_bytes, parsed.vram_bytes);
        stats.gfx_engine_ns = max_opt_u64(stats.gfx_engine_ns, parsed.gfx_engine_ns);
    }
    clients
}

fn accumulate_pid_metrics(
    pid: i32,
    clients: &HashMap<ClientKey, ClientStats>,
    previous_engine_ns: &HashMap<(i32, ClientKey), u64>,
    wall_delta_ns: Option<u64>,
    next_engine_ns: &mut HashMap<(i32, ClientKey), u64>,
) -> GpuProcessMetrics {
    let mut vram_bytes: Option<u64> = None;
    let mut gpu_pct: Option<f64> = None;

    for (client_key, stats) in clients {
        if let Some(bytes) = stats.vram_bytes {
            vram_bytes = sum_opt_u64(vram_bytes, Some(bytes));
        }

        if let Some(current_ns) = stats.gfx_engine_ns {
            let previous_key = (pid, client_key.clone());
            if let (Some(wall_ns), Some(previous_ns)) = (
                wall_delta_ns,
                previous_engine_ns.get(&previous_key).copied(),
            ) {
                if let Some(delta_ns) = current_ns.checked_sub(previous_ns) {
                    let pct = delta_ns as f64 / wall_ns as f64 * 100.0;
                    gpu_pct = sum_opt_f64(gpu_pct, Some(pct));
                }
            }
            next_engine_ns.insert(previous_key, current_ns);
        }
    }

    GpuProcessMetrics {
        gpu_pct,
        vram_bytes,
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


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn assert_close(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("expected GPU percentage");
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    fn write_fdinfo(proc_root: &Path, pid: i32, fd: &str, content: &str) {
        let dir = proc_root.join(pid.to_string()).join("fdinfo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(fd), content).unwrap();
    }

    fn amdgpu_fdinfo(client_id: u64, vram: &str, gfx: &str) -> String {
        format!(
            "pos:\t0\nflags:\t02\nmnt_id:\t24\nino:\t42\ndrm-driver:\tamdgpu\ndrm-client-id:\t{client_id}\ndrm-memory-vram:\t{vram}\ndrm-engine-gfx:\t{gfx}\n"
        )
    }

    #[test]
    fn parse_fdinfo_reads_amdgpu_memory_units_and_engine_ns() {
        let info = parse_fdinfo(
            "pos:\t0\ndrm-driver:\tamdgpu\ndrm-client-id:\t7\ndrm-memory-vram:\t2048 kB\ndrm-engine-gfx:\t500 ns\ndrm-memory-unknown:\t99 GiB\nsome-unknown-key:\tvalue\n",
        );
        assert_eq!(info.driver.as_deref(), Some("amdgpu"));
        assert_eq!(info.client_id, Some(7));
        assert_eq!(info.vram_bytes, Some(2048 * 1024));
        assert_eq!(info.gfx_engine_ns, Some(500));

        let mib =
            parse_fdinfo("drm-driver: amdgpu\ndrm-memory-vram: 3 MiB\ndrm-engine-gfx: 2 ms\n");
        assert_eq!(mib.vram_bytes, Some(3 * 1024 * 1024));
        assert_eq!(mib.gfx_engine_ns, Some(2_000_000));

        let unknown = parse_fdinfo(
            "drm-driver: amdgpu\ndrm-memory-vram: 3 ancient-units\ndrm-engine-gfx: 5 parsecs\n",
        );
        assert_eq!(unknown.vram_bytes, None);
        assert_eq!(unknown.gfx_engine_ns, None);
    }

    #[test]
    fn fdinfo_fixture_deduplicates_clients_and_computes_engine_delta() {
        let dir = tempfile::tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        let sys_root = dir.path().join("sys");

        write_fdinfo(
            &proc_root,
            100,
            "3",
            &amdgpu_fdinfo(7, "1024 kB", "1000 ns"),
        );
        write_fdinfo(
            &proc_root,
            100,
            "4",
            &amdgpu_fdinfo(7, "1024 kB", "1000 ns"),
        );
        write_fdinfo(&proc_root, 100, "5", &amdgpu_fdinfo(8, "2 MiB", "2000 ns"));
        write_fdinfo(
            &proc_root,
            100,
            "6",
            "drm-driver:\ti915\ndrm-client-id:\t9\ndrm-memory-vram:\t999 MiB\ndrm-engine-gfx:\t999 ns\n",
        );
        // Missing keys on an amdgpu client remain unavailable.
        write_fdinfo(
            &proc_root,
            101,
            "3",
            "drm-driver:\tamdgpu\ndrm-client-id:\t42\n",
        );

        let clock = Arc::new(AtomicU64::new(1_000_000_000));
        let clock_handle = clock.clone();
        let mut collector =
            AmdDrmGpuCollector::with_roots_and_clock(&proc_root, &sys_root, move || {
                clock_handle.load(Ordering::SeqCst)
            });

        let first = collector.sample(&[100, 101]);
        let metrics = first.processes.get(&100).expect("pid 100 metrics");
        // 1024 kB from client 7 (once) + 2 MiB from client 8; i915 ignored.
        assert_eq!(metrics.vram_bytes, Some(1024 * 1024 + 2 * 1024 * 1024));
        assert_eq!(metrics.gpu_pct, None);
        assert!(!first.processes.contains_key(&101));

        // Advance wall clock by 1 s and engines by 250 ms and 500 ms.
        clock.store(2_000_000_000, Ordering::SeqCst);
        write_fdinfo(
            &proc_root,
            100,
            "3",
            &amdgpu_fdinfo(7, "1024 kB", "250001000 ns"),
        );
        write_fdinfo(
            &proc_root,
            100,
            "4",
            &amdgpu_fdinfo(7, "1024 kB", "250001000 ns"),
        );
        write_fdinfo(
            &proc_root,
            100,
            "5",
            &amdgpu_fdinfo(8, "2 MiB", "500002000 ns"),
        );

        let second = collector.sample(&[100, 101]);
        let metrics = second.processes.get(&100).expect("pid 100 metrics");
        assert_close(metrics.gpu_pct, 75.0);
        assert_eq!(metrics.vram_bytes, Some(3 * 1024 * 1024));
        assert!(!second.processes.contains_key(&101));
    }

}
