//! Read-only `/proc` readers with an injectable root path for tests.
//!
//! Nothing in this module writes to `/proc` or spawns external processes.

use std::collections::{BTreeMap, HashMap};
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
    /// Read `/proc/<pid>/cmdline` as individual arguments.
    pub fn cmdline_args(&self, pid: i32) -> Result<Vec<String>, ProcError> {
        let path = self.pid_path(pid, "cmdline");
        let bytes = fs::read(&path).map_err(|source| ProcError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(bytes
            .split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect())
    }

    /// Read `/proc/<pid>/cmdline` as a space-joined string.
    pub fn cmdline(&self, pid: i32) -> Result<String, ProcError> {
        Ok(self.cmdline_args(pid)?.join(" "))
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

    /// Read the thread count from `/proc/<pid>/status`.
    pub fn threads(&self, pid: i32) -> Result<u32, ProcError> {
        let (path, status) = self.read_status(pid)?;
        status.threads.ok_or_else(|| ProcError::Parse {
            path,
            message: "missing Threads line in status".to_string(),
        })
    }

    fn memory_with(
        &self,
        pid: i32,
        status_path: &Path,
        status: &StatusInfo,
    ) -> Result<MemoryInfo, ProcError> {
        if let Some(memory) = self.read_smaps_rollup(pid) {
            return Ok(memory);
        }
        Self::fallback_memory(status_path.to_path_buf(), status)
    }

    /// Read RSS/PSS from `/proc/<pid>/smaps_rollup`, falling back to `VmRSS`
    /// from `/proc/<pid>/status` when `smaps_rollup` is unavailable or unusable.
    pub fn memory(&self, pid: i32) -> Result<MemoryInfo, ProcError> {
        let (status_path, status) = self.read_status(pid)?;
        self.memory_with(pid, &status_path, &status)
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
}
