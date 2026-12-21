//! Read-only `/proc` readers with an injectable root path for tests.
//!
//! Nothing in this module writes to `/proc` or spawns external processes.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::model::ProcessSample;

/// Error raised when a `/proc` entry cannot be read or parsed.
#[derive(Debug, Error)]
pub enum ProcError {
    /// The underlying file could not be read (for example EACCES or ENOENT).
    #[error("failed to read {path}: {source}")]
    Io {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The file was readable but did not match the expected `/proc` format.
    #[error("failed to parse {path}: {message}")]
    Parse {
        /// Path that failed to parse.
        path: PathBuf,
        /// Description of the malformed field or missing line.
        message: String,
    },
}

/// Parsed fields of `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcStat {
    /// Process identifier.
    pub pid: i32,
    /// Process name between the first `(` and the last `)`.
    pub comm: String,
    /// Single-character process state.
    pub state: char,
    /// Parent process identifier.
    pub ppid: i32,
    /// Process group identifier.
    pub pgrp: i32,
    /// User-mode CPU ticks.
    pub utime: u64,
    /// Kernel-mode CPU ticks.
    pub stime: u64,
}

impl ProcStat {
    /// Total CPU ticks (user + system) consumed by the process.
    pub fn cpu_ticks(&self) -> u64 {
        self.utime.saturating_add(self.stime)
    }
}

/// Parsed aggregate and CPU count from `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuStat {
    /// Total system ticks summed across all CPUs (first 8 `cpu` columns).
    pub total_ticks: u64,
    /// Number of CPUs reported by `cpuN` lines (at least 1).
    pub cpu_count: usize,
}

/// Parsed fields of `/proc/<pid>/status` used by the sampler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusInfo {
    /// Thread count from the `Threads:` line, when present.
    pub threads: Option<u32>,
    /// Resident set size from `VmRSS:`, when present.
    pub vm_rss_bytes: Option<u64>,
}

/// Memory values from `smaps_rollup`, or the `status` RSS fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryInfo {
    /// Resident set size in bytes.
    pub rss_bytes: u64,
    /// Proportional set size in bytes (equals RSS when using the fallback).
    pub pss_bytes: u64,
}

/// Read-only access to a procfs tree rooted at a configurable path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcSource {
    root: PathBuf,
}

impl Default for ProcSource {
    fn default() -> Self {
        Self::new("/proc")
    }
}

impl ProcSource {
    /// Create a source rooted at `root` (use `/proc` for the real system).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Root path of this source.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn pid_path(&self, pid: i32, name: &str) -> PathBuf {
        self.root.join(pid.to_string()).join(name)
    }

    fn read_to_string(&self, path: &Path) -> Result<String, ProcError> {
        fs::read_to_string(path).map_err(|source| ProcError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// List numeric PID directories in the procfs root, sorted ascending.
    pub fn pids(&self) -> Result<Vec<i32>, ProcError> {
        let entries = fs::read_dir(&self.root).map_err(|source| ProcError::Io {
            path: self.root.clone(),
            source,
        })?;
        let mut pids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| ProcError::Io {
                path: self.root.clone(),
                source,
            })?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if let Ok(pid) = name.parse::<i32>() {
                if pid > 0 {
                    pids.push(pid);
                }
            }
        }
        pids.sort_unstable();
        Ok(pids)
    }

    /// Read and parse `/proc/<pid>/stat`.
    pub fn stat(&self, pid: i32) -> Result<ProcStat, ProcError> {
        let path = self.pid_path(pid, "stat");
        let contents = self.read_to_string(&path)?;
        parse_stat(&contents).map_err(|message| ProcError::Parse { path, message })
    }

    /// Read `/proc/<pid>/cmdline` as a space-joined string.
    pub fn cmdline(&self, pid: i32) -> Result<String, ProcError> {
        let path = self.pid_path(pid, "cmdline");
        let bytes = fs::read(&path).map_err(|source| ProcError::Io {
            path: path.clone(),
            source,
        })?;
        let args: Vec<String> = bytes
            .split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect();
        Ok(args.join(" "))
    }

    fn read_status(&self, pid: i32) -> Result<(PathBuf, StatusInfo), ProcError> {
        let path = self.pid_path(pid, "status");
        let contents = self.read_to_string(&path)?;
        let status = parse_status(&contents).map_err(|message| ProcError::Parse {
            path: path.clone(),
            message,
        })?;
        Ok((path, status))
    }

    fn read_smaps_rollup(&self, pid: i32) -> Option<MemoryInfo> {
        let path = self.pid_path(pid, "smaps_rollup");
        let contents = self.read_to_string(&path).ok()?;
        parse_smaps_rollup(&contents)
    }

    fn fallback_memory(status_path: PathBuf, status: &StatusInfo) -> Result<MemoryInfo, ProcError> {
        let rss_bytes = status.vm_rss_bytes.ok_or_else(|| ProcError::Parse {
            path: status_path,
            message: "missing VmRSS line in status".to_string(),
        })?;
        Ok(MemoryInfo {
            rss_bytes,
            pss_bytes: rss_bytes,
        })
    }

    /// Read and parse `/proc/<pid>/status`.
    pub fn status(&self, pid: i32) -> Result<StatusInfo, ProcError> {
        Ok(self.read_status(pid)?.1)
    }

    /// Read the thread count from `/proc/<pid>/status`.
    pub fn threads(&self, pid: i32) -> Result<u32, ProcError> {
        let (path, status) = self.read_status(pid)?;
        status.threads.ok_or_else(|| ProcError::Parse {
            path,
            message: "missing Threads line in status".to_string(),
        })
    }

    /// Read RSS/PSS from `/proc/<pid>/smaps_rollup`, falling back to `VmRSS`
    /// from `/proc/<pid>/status` when `smaps_rollup` is unavailable or unusable.
    pub fn memory(&self, pid: i32) -> Result<MemoryInfo, ProcError> {
        if let Some(memory) = self.read_smaps_rollup(pid) {
            return Ok(memory);
        }
        let (status_path, status) = self.read_status(pid)?;
        Self::fallback_memory(status_path, &status)
    }

    /// Count entries in `/proc/<pid>/fd`.
    pub fn fd_count(&self, pid: i32) -> Result<u32, ProcError> {
        let path = self.pid_path(pid, "fd");
        let entries = fs::read_dir(&path).map_err(|source| ProcError::Io {
            path: path.clone(),
            source,
        })?;
        let mut count = 0u32;
        for entry in entries {
            entry.map_err(|source| ProcError::Io {
                path: path.clone(),
                source,
            })?;
            count = count.saturating_add(1);
        }
        Ok(count)
    }

    /// Read `/proc/stat` aggregate ticks and CPU count.
    pub fn cpu_stat(&self) -> Result<CpuStat, ProcError> {
        let path = self.root.join("stat");
        let contents = self.read_to_string(&path)?;
        parse_cpu_stat(&contents).map_err(|message| ProcError::Parse { path, message })
    }

    /// Build a [`ProcessSample`] for `pid` using the supplied CPU percentage.
    pub fn sample_process(&self, pid: i32, cpu_pct: f64) -> Result<ProcessSample, ProcError> {
        let stat = self.stat(pid)?;
        let cmdline = self.cmdline(pid)?;
        let (status_path, status) = self.read_status(pid)?;
        let memory = match self.read_smaps_rollup(pid) {
            Some(memory) => memory,
            None => Self::fallback_memory(status_path.clone(), &status)?,
        };
        let threads = status.threads.ok_or_else(|| ProcError::Parse {
            path: status_path,
            message: "missing Threads line in status".to_string(),
        })?;
        let fds = self.fd_count(pid)?;
        Ok(ProcessSample {
            pid,
            ppid: stat.ppid,
            name: stat.comm,
            cmdline,
            cpu_pct,
            rss_bytes: memory.rss_bytes,
            pss_bytes: memory.pss_bytes,
            threads,
            fds,
            gpu_pct: None,
            vram_bytes: None,
        })
    }

    /// Like [`ProcSource::sample_process`], but logs a warning and returns
    /// `None` for unreadable or vanished entries instead of aborting sampling.
    pub fn sample_process_or_skip(&self, pid: i32, cpu_pct: f64) -> Option<ProcessSample> {
        match self.sample_process(pid, cpu_pct) {
            Ok(sample) => Some(sample),
            Err(error) => {
                tracing::warn!(pid, error = %error, "skipping unreadable /proc entry");
                None
            }
        }
    }
}

fn parse_stat(contents: &str) -> Result<ProcStat, String> {
    let line = contents
        .lines()
        .next()
        .ok_or_else(|| "empty stat file".to_string())?;
    let open = line
        .find('(')
        .ok_or_else(|| "missing '(' before comm".to_string())?;
    let close = line
        .rfind(')')
        .ok_or_else(|| "missing ')' after comm".to_string())?;
    if close <= open {
        return Err("malformed comm delimiters".to_string());
    }

    let pid = line[..open]
        .trim()
        .parse::<i32>()
        .map_err(|error| format!("invalid pid: {error}"))?;
    let comm = line[open + 1..close].to_string();
    let fields: Vec<&str> = line[close + 1..].split_whitespace().collect();
    if fields.len() < 13 {
        return Err(format!(
            "expected at least 13 fields after comm, found {}",
            fields.len()
        ));
    }

    let state = fields[0]
        .chars()
        .next()
        .ok_or_else(|| "missing process state".to_string())?;
    let ppid = parse_field::<i32>(fields[1], "ppid")?;
    let pgrp = parse_field::<i32>(fields[2], "pgrp")?;
    let utime = parse_field::<u64>(fields[11], "utime")?;
    let stime = parse_field::<u64>(fields[12], "stime")?;

    Ok(ProcStat {
        pid,
        comm,
        state,
        ppid,
        pgrp,
        utime,
        stime,
    })
}

fn parse_field<T: std::str::FromStr>(value: &str, name: &str) -> Result<T, String>
where
    T::Err: std::fmt::Display,
{
    value
        .parse::<T>()
        .map_err(|error| format!("invalid {name} value {value:?}: {error}"))
}

fn parse_kb(value: &str) -> Option<u64> {
    let mut parts = value.split_whitespace();
    let number = parts.next()?.parse::<u64>().ok()?;
    match parts.next() {
        None | Some("kB") => Some(number),
        Some(_) => None,
    }
}

fn parse_status(contents: &str) -> Result<StatusInfo, String> {
    let mut threads = None;
    let mut vm_rss_bytes = None;
    for line in contents.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "Threads" => {
                threads = Some(
                    value
                        .trim()
                        .parse::<u32>()
                        .map_err(|error| format!("invalid Threads value {value:?}: {error}"))?,
                );
            }
            "VmRSS" => {
                let kb = parse_kb(value).ok_or_else(|| format!("invalid VmRSS value {value:?}"))?;
                vm_rss_bytes = Some(kb.saturating_mul(1024));
            }
            _ => {}
        }
    }
    Ok(StatusInfo {
        threads,
        vm_rss_bytes,
    })
}

fn parse_smaps_rollup(contents: &str) -> Option<MemoryInfo> {
    let mut rss_kb = None;
    let mut pss_kb = None;
    for line in contents.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "Rss" => rss_kb = parse_kb(value),
            "Pss" => pss_kb = parse_kb(value),
            _ => {}
        }
    }
    let rss_kb = rss_kb?;
    let pss_kb = pss_kb.unwrap_or(rss_kb);
    Some(MemoryInfo {
        rss_bytes: rss_kb.saturating_mul(1024),
        pss_bytes: pss_kb.saturating_mul(1024),
    })
}

fn parse_cpu_stat(contents: &str) -> Result<CpuStat, String> {
    let mut total_ticks = None;
    let mut cpu_count = 0usize;
    for line in contents.lines() {
        let mut parts = line.split_whitespace();
        let Some(label) = parts.next() else {
            continue;
        };
        if label == "cpu" {
            let mut sum = 0u64;
            for (index, value) in parts.enumerate().take(8) {
                let parsed = value.parse::<u64>().map_err(|error| {
                    format!("invalid cpu tick column {index} value {value:?}: {error}")
                })?;
                sum = sum
                    .checked_add(parsed)
                    .ok_or_else(|| "cpu ticks overflow".to_string())?;
            }
            total_ticks = Some(sum);
        } else if let Some(suffix) = label.strip_prefix("cpu") {
            if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()) {
                cpu_count += 1;
            }
        }
    }
    let total_ticks =
        total_ticks.ok_or_else(|| "missing aggregate 'cpu' line in stat".to_string())?;
    Ok(CpuStat {
        total_ticks,
        cpu_count: cpu_count.max(1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn stat_line(pid: i32, comm: &str, ppid: i32, pgrp: i32, utime: u64, stime: u64) -> String {
        format!(
            "{pid} ({comm}) S {ppid} {pgrp} {pgrp} 0 -1 0 0 0 0 0 {utime} {stime} 0 0 20 0 1 0 0"
        )
    }

    #[test]
    fn parses_stat_with_spaces_and_parentheses_in_comm() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let line = stat_line(321, "my (weird) app", 45, 321, 7, 3);
        write_file(&root.join("321").join("stat"), &line);

        let source = ProcSource::new(root);
        let stat = source.stat(321).unwrap();
        assert_eq!(stat.pid, 321);
        assert_eq!(stat.comm, "my (weird) app");
        assert_eq!(stat.state, 'S');
        assert_eq!(stat.ppid, 45);
        assert_eq!(stat.pgrp, 321);
        assert_eq!(stat.utime, 7);
        assert_eq!(stat.stime, 3);
        assert_eq!(stat.cpu_ticks(), 10);
    }

    #[test]
    fn reads_memory_threads_fds_and_cmdline_from_fixture() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let pid_dir = root.join("400");
        write_file(
            &pid_dir.join("stat"),
            &stat_line(400, "worker", 1, 400, 1, 1),
        );
        write_file(&pid_dir.join("cmdline"), "worker\0--jobs\0=4\0");
        write_file(
            &pid_dir.join("smaps_rollup"),
            "Rss:                120 kB\nPss:                 80 kB\n",
        );
        write_file(
            &pid_dir.join("status"),
            "Name:\tworker\nVmRSS:\t     120 kB\nThreads:\t9\n",
        );
        for fd in 0..7 {
            write_file(&pid_dir.join("fd").join(fd.to_string()), "");
        }

        let source = ProcSource::new(root);
        let sample = source.sample_process(400, 12.5).unwrap();
        assert_eq!(sample.pid, 400);
        assert_eq!(sample.ppid, 1);
        assert_eq!(sample.name, "worker");
        assert_eq!(sample.cmdline, "worker --jobs =4");
        assert_eq!(sample.cpu_pct, 12.5);
        assert_eq!(sample.rss_bytes, 120 * 1024);
        assert_eq!(sample.pss_bytes, 80 * 1024);
        assert_eq!(sample.threads, 9);
        assert_eq!(sample.fds, 7);
        assert_eq!(sample.gpu_pct, None);
        assert_eq!(sample.vram_bytes, None);

        assert_eq!(source.threads(400).unwrap(), 9);
        assert_eq!(source.fd_count(400).unwrap(), 7);
    }

    #[test]
    fn falls_back_to_status_vm_rss_when_smaps_rollup_is_missing() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let pid_dir = root.join("401");
        write_file(
            &pid_dir.join("stat"),
            &stat_line(401, "fallback", 1, 401, 0, 0),
        );
        write_file(&pid_dir.join("cmdline"), "fallback\0");
        write_file(&pid_dir.join("fd").join("0"), "");

        // The RSS fallback must not depend on the Threads line being present.
        write_file(&pid_dir.join("status"), "VmRSS:\t     100 kB\n");
        let source = ProcSource::new(root);
        let memory = source.memory(401).unwrap();
        assert_eq!(memory.rss_bytes, 100 * 1024);
        assert_eq!(memory.pss_bytes, 100 * 1024);
        assert!(source.threads(401).is_err());

        // With Threads present, sample_process uses the same fallback and reads
        // status only once.
        write_file(
            &pid_dir.join("status"),
            "VmRSS:\t     100 kB\nThreads:\t4\n",
        );
        let sample = source.sample_process(401, 0.0).unwrap();
        assert_eq!(sample.rss_bytes, 100 * 1024);
        assert_eq!(sample.pss_bytes, 100 * 1024);
        assert_eq!(sample.threads, 4);
        assert_eq!(source.threads(401).unwrap(), 4);
    }

    #[test]
    fn vanished_and_unreadable_entries_are_skipped() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let pid_dir = root.join("500");
        write_file(
            &pid_dir.join("stat"),
            &stat_line(500, "alive", 1, 500, 1, 1),
        );
        write_file(&pid_dir.join("cmdline"), "alive\0");
        write_file(&pid_dir.join("smaps_rollup"), "Rss: 64 kB\nPss: 32 kB\n");
        write_file(&pid_dir.join("status"), "VmRSS: 64 kB\nThreads:\t2\n");
        write_file(&pid_dir.join("fd").join("0"), "");

        let broken_dir = root.join("502");
        write_file(&broken_dir.join("stat"), "not a stat line");

        let source = ProcSource::new(root);
        assert!(source.sample_process(999, 0.0).is_err());
        assert_eq!(source.sample_process_or_skip(999, 0.0), None);
        assert_eq!(source.sample_process_or_skip(502, 0.0), None);

        let alive = source
            .sample_process_or_skip(500, 0.0)
            .expect("valid fixture must still sample");
        assert_eq!(alive.pid, 500);
        assert_eq!(alive.rss_bytes, 64 * 1024);
    }
}
