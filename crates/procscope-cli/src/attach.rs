//! `procscope attach`: follow an already-running process tree.
//!
//! Attach mode does not capture stdout/stderr logs because the target was not
//! launched with pipes owned by procscope.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use procscope_core::gpu::detect_gpu_collector;
use procscope_core::model::{RunMeta, RunMode};
use procscope_core::procfs::ProcSource;
use procscope_core::store::BatchWriter;

use crate::git;
use crate::sampler::{drive_sampler, DriverHooks, Sampler, SystemClock, TickOutcome};
use crate::storage;

/// Options for `procscope attach`.
pub struct AttachOptions {
    /// Existing process identifier to attach to.
    pub pid: Option<i32>,
    /// Process name (`comm` or cmdline token) to resolve.
    pub name: Option<String>,
    /// Optional label stored with the run.
    pub tag: Option<String>,
    /// Sampling interval.
    pub interval: Duration,
    /// Explicit database path.
    pub db: Option<PathBuf>,
}

/// Resolved attach target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachTarget {
    /// Target process identifier.
    pub pid: i32,
    /// Target process short name (`comm`).
    pub name: String,
}

struct Candidate {
    pid: i32,
    name: String,
    cmdline: String,
}

struct AttachHooks;

impl DriverHooks for AttachHooks {
    fn should_stop(&mut self, outcome: &TickOutcome, _sampler: &mut Sampler<'_>) -> bool {
        !outcome.root_alive
    }
}

/// Execute `procscope attach`, returning zero when the run finishes cleanly.
pub async fn execute(options: AttachOptions) -> Result<i32> {
    let interval_ms = u64::try_from(options.interval.as_millis())
        .context("sampling interval does not fit in milliseconds")?;
    let proc_source = ProcSource::default();
    let target = resolve_target(&proc_source, options.pid, options.name.as_deref())?;
    let store = storage::open(options.db.as_deref())?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let git_info = git::detect(&cwd);
    let started_at_ms = storage::unix_now_ms();
    let start = Instant::now();
    let command = match options.pid {
        Some(pid) => vec!["attach".to_string(), "--pid".to_string(), pid.to_string()],
        None => vec![
            "attach".to_string(),
            "--name".to_string(),
            options.name.clone().unwrap_or_default(),
        ],
    };
    let meta = RunMeta {
        id: None,
        app: target.name.clone(),
        command,
        tag: options.tag,
        git_branch: git_info.branch,
        git_commit: git_info.commit,
        mode: RunMode::Attach,
        interval_ms,
        started_at_ms,
        ended_at_ms: None,
        exit_code: None,
    };
    let run_id = store.create_run(&meta)?;

    let writer = BatchWriter::new(&store);
    let sampler = Sampler::new(
        proc_source,
        detect_gpu_collector(),
        writer,
        Box::new(SystemClock),
        target.pid,
        None,
        start,
    );
    let mut hooks = AttachHooks;
    drive_sampler(sampler, &store, run_id, options.interval, &mut hooks).await
}

/// Resolve an attach target from `--pid` or `--name`.
pub fn resolve_target(
    source: &ProcSource,
    pid: Option<i32>,
    name: Option<&str>,
) -> Result<AttachTarget> {
    match (pid, name) {
        (Some(pid), None) => {
            let stat = source
                .stat(pid)
                .with_context(|| format!("failed to read process {pid} from /proc"))?;
            Ok(AttachTarget {
                pid,
                name: stat.comm,
            })
        }
        (None, Some(name)) => resolve_name(source, name),
        _ => bail!("specify exactly one of --pid or --name"),
    }
}

fn resolve_name(source: &ProcSource, name: &str) -> Result<AttachTarget> {
    let pids = source.pids().context("failed to list /proc")?;
    let mut ppids: HashMap<i32, i32> = HashMap::new();
    let mut candidates: Vec<Candidate> = Vec::new();
    for pid in pids {
        if u32::try_from(pid).ok() == Some(std::process::id()) {
            continue;
        }
        let stat = match source.stat(pid) {
            Ok(stat) => stat,
            Err(_) => continue,
        };
        ppids.insert(pid, stat.ppid);
        if stat.state == 'Z' {
            continue;
        }
        let cmdline_args = source.cmdline_args(pid).unwrap_or_default();
        if matches_name(name, &stat.comm, &cmdline_args) {
            candidates.push(Candidate {
                pid,
                name: stat.comm,
                cmdline: cmdline_args.join(" "),
            });
        }
    }

    match candidates.len() {
        0 => bail!("no process matching name {name:?}"),
        1 => {
            let candidate = candidates.remove(0);
            Ok(AttachTarget {
                pid: candidate.pid,
                name: candidate.name,
            })
        }
        _ => {
            let matched: HashSet<i32> = candidates.iter().map(|candidate| candidate.pid).collect();
            let mut roots: HashSet<i32> = HashSet::new();
            for candidate in &candidates {
                let mut root = candidate.pid;
                let mut seen: HashSet<i32> = HashSet::new();
                while seen.insert(root) {
                    let Some(&parent) = ppids.get(&root) else {
                        break;
                    };
                    if parent == root || !matched.contains(&parent) {
                        break;
                    }
                    root = parent;
                }
                roots.insert(root);
            }
            if roots.len() == 1 {
                if let Some(root_candidate) = roots
                    .iter()
                    .next()
                    .and_then(|root_pid| candidates.iter().find(|c| c.pid == *root_pid))
                {
                    return Ok(AttachTarget {
                        pid: root_candidate.pid,
                        name: root_candidate.name.clone(),
                    });
                }
            }
            let listing = candidates
                .iter()
                .map(|candidate| {
                    format!(
                        "pid {} ({}): {}",
                        candidate.pid, candidate.name, candidate.cmdline
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            bail!("multiple processes match name {name:?}: {listing}");
        }
    }
}

fn matches_name(name: &str, comm: &str, cmdline_args: &[String]) -> bool {
    if comm == name {
        return true;
    }
    cmdline_args.iter().any(|arg| {
        arg == name || Path::new(arg).file_name().and_then(|part| part.to_str()) == Some(name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    fn write_proc(root: &Path, pid: i32, comm: &str, ppid: i32, cmdline: &str) {
        let dir = root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        let line = format!("{pid} ({comm}) S {ppid} {pid} {pid} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 0");
        fs::write(dir.join("stat"), line).unwrap();
        fs::write(dir.join("cmdline"), cmdline).unwrap();
    }

    #[test]
    fn resolves_by_pid_and_name() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_proc(root, 500, "demo", 1, "demo\0--serve\0");
        let source = ProcSource::new(root);

        let by_pid = resolve_target(&source, Some(500), None).unwrap();
        assert_eq!(
            by_pid,
            AttachTarget {
                pid: 500,
                name: "demo".to_string()
            }
        );

        let by_name = resolve_target(&source, None, Some("demo")).unwrap();
        assert_eq!(by_name.pid, 500);
    }

    #[test]
    fn matches_cmdline_tokens_and_basenames() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_proc(root, 600, "python3", 1, "/usr/bin/python3\0worker-script\0");
        let source = ProcSource::new(root);

        let target = resolve_target(&source, None, Some("worker-script")).unwrap();
        assert_eq!(target.pid, 600);
        assert_eq!(target.name, "python3");

        let target = resolve_target(&source, None, Some("/usr/bin/python3")).unwrap();
        assert_eq!(target.pid, 600);
    }

    #[test]
    fn shared_matching_root_resolves_to_the_root() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_proc(root, 700, "app", 1, "app\0");
        write_proc(root, 701, "app", 700, "app\0--child\0");
        let source = ProcSource::new(root);

        let target = resolve_target(&source, None, Some("app")).unwrap();
        assert_eq!(target.pid, 700);
        assert_eq!(target.name, "app");
    }

    #[test]
    fn ambiguous_name_lists_candidates() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        write_proc(root, 800, "dup", 1, "dup\0--one\0");
        write_proc(root, 801, "dup", 1, "dup\0--two\0");
        let source = ProcSource::new(root);

        let error = resolve_target(&source, None, Some("dup")).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("800"), "{message}");
        assert!(message.contains("801"), "{message}");
        assert!(message.contains("dup"), "{message}");
        assert!(message.contains("--one"), "{message}");
        assert!(message.contains("--two"), "{message}");
    }

    #[test]
    fn unknown_pid_or_name_errors() {
        let dir = tempdir().unwrap();
        let source = ProcSource::new(dir.path());
        assert!(resolve_target(&source, Some(999), None).is_err());
        assert!(resolve_target(&source, None, Some("missing")).is_err());
        assert!(resolve_target(&source, None, None).is_err());
        assert!(resolve_target(&source, Some(1), Some("x")).is_err());
    }
}
