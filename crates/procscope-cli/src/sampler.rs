//! Sampling loop that turns `/proc` readings into persisted run data.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use procscope_core::gpu::GpuCollector;
use procscope_core::model::{EventKind, LogLine, NewEvent, ProcessEvent, TreeSample};
use procscope_core::procfs::{CpuTracker, ProcSource};
use procscope_core::store::{BatchWriter, Store, StoreResult};
use procscope_core::tree::ProcessTree;
use tokio::signal::unix::{signal, SignalKind};

use crate::storage;

/// Monotonic clock used by the sampler; tests inject a controllable clock.
pub trait Clock {
    /// Current monotonic instant.
    fn now(&self) -> Instant;
}

/// Monotonic clock backed by `Instant::now`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Result of one sampling tick.
#[derive(Debug, Clone, PartialEq)]
pub struct TickOutcome {
    /// Milliseconds relative to the sampler start.
    pub t_ms: u64,
    /// Aggregated tree sample written on this tick.
    pub sample: TreeSample,
    /// Whether the tracked process tree is empty after this tick.
    pub tree_empty: bool,
    /// Whether the tree's root process is still present.
    pub root_alive: bool,
}

/// Command-specific behavior plugged into [`drive_sampler`].
pub trait DriverHooks {
    /// Called after every tick; return `true` to stop the run.
    fn should_stop(&mut self, outcome: &TickOutcome, sampler: &mut Sampler<'_>) -> bool;
    /// Called after the loop and before flushing the writer.
    ///
    /// `completed` is false when a signal or sampling error interrupted the run.
    fn before_finish(&mut self, _sampler: &mut Sampler<'_>, _completed: bool) {}
    /// Exit code stored for the run, evaluated just before `finish_run`.
    fn exit_code(&mut self) -> Option<i32> {
        None
    }
    /// Error recorded asynchronously by a hook, if any.
    fn take_error(&mut self) -> Option<anyhow::Error> {
        None
    }
}

/// Samples a process tree, writes metrics/events to storage and tracks logs.
pub struct Sampler<'a> {
    proc_source: ProcSource,
    gpu: Box<dyn GpuCollector>,
    writer: BatchWriter<'a>,
    cpu: CpuTracker,
    tree: ProcessTree,
    clock: Box<dyn Clock>,
    start: Instant,
}

impl<'a> Sampler<'a> {
    /// Create a sampler rooted at `root_pid`.
    ///
    /// Every dependency (procfs source, GPU collector, batched writer and
    /// clock) is injected so the loop stays deterministic in unit tests.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        proc_source: ProcSource,
        gpu: Box<dyn GpuCollector>,
        writer: BatchWriter<'a>,
        clock: Box<dyn Clock>,
        root_pid: i32,
        pgid: Option<i32>,
        start: Instant,
    ) -> Self {
        Self {
            proc_source,
            gpu,
            writer,
            cpu: CpuTracker::new(),
            tree: ProcessTree::new(root_pid, pgid),
            clock,
            start,
        }
    }

    /// Run one sampling tick and persist its samples and events.
    ///
    /// A sample is written on every tick, including the terminal tick where
    /// the tree became empty and only exit events remain to be recorded.
    pub fn tick(&mut self, run_id: i64) -> Result<TickOutcome> {
        let now = self.clock.now();
        let t_ms = u64::try_from(now.saturating_duration_since(self.start).as_millis())
            .unwrap_or(u64::MAX);

        // Read every /proc/<pid>/stat once per tick and feed the same snapshot
        // to tree discovery, CPU accounting and process metric collection.
        let stats = self.proc_source.stat_snapshot()?;
        let process_events = self.tree.refresh_with_stats(&stats);
        let pids = self.tree.pids();
        let cpu = match self.proc_source.cpu_stat() {
            Ok(cpu_stat) => {
                let ticks: Vec<(i32, u64)> = pids
                    .iter()
                    .filter_map(|pid| stats.get(pid).map(|stat| (*pid, stat.cpu_ticks())))
                    .collect();
                self.cpu
                    .update(cpu_stat.total_ticks, cpu_stat.cpu_count, &ticks)
            }
            Err(error) => {
                tracing::warn!(error = %error, "failed to read /proc/stat; skipping CPU sample");
                HashMap::new()
            }
        };
        let gpu = self.gpu.sample(&pids);

        let mut process_samples = Vec::with_capacity(pids.len());
        for &pid in &pids {
            let Some(stat) = stats.get(&pid) else {
                continue;
            };
            let cpu_pct = cpu.get(&pid).copied().unwrap_or(0.0);
            let Some(mut sample) = self.proc_source.sample_process_or_skip_with(stat, cpu_pct)
            else {
                continue;
            };
            if let Some(gpu_process) = gpu.processes.get(&pid) {
                sample.gpu_pct = gpu_process.gpu_pct;
                sample.vram_bytes = gpu_process.vram_bytes;
            }
            process_samples.push(sample);
        }

        let mut rss_bytes = 0u64;
        let mut pss_bytes = 0u64;
        let mut cpu_pct = 0.0f64;
        let mut threads = 0u64;
        let mut fds = 0u64;
        let mut process_gpu_pct: Option<f64> = None;
        let mut process_vram_bytes: Option<u64> = None;
        for sample in &process_samples {
            rss_bytes = rss_bytes.saturating_add(sample.rss_bytes);
            pss_bytes = pss_bytes.saturating_add(sample.pss_bytes);
            cpu_pct += sample.cpu_pct;
            threads = threads.saturating_add(u64::from(sample.threads));
            fds = fds.saturating_add(u64::from(sample.fds));
            if let Some(value) = sample.gpu_pct {
                process_gpu_pct = Some(process_gpu_pct.unwrap_or(0.0) + value);
            }
            if let Some(value) = sample.vram_bytes {
                process_vram_bytes = Some(process_vram_bytes.unwrap_or(0).saturating_add(value));
            }
        }
        let gpu_pct = process_gpu_pct.or(gpu.device_gpu_pct);
        let vram_bytes = process_vram_bytes.or(gpu.device_vram_bytes);

        let sample = TreeSample {
            t_ms,
            rss_bytes,
            pss_bytes,
            cpu_pct,
            gpu_pct,
            vram_bytes,
            threads,
            fds,
        };

        self.writer.push_sample(run_id, &sample);
        for process_sample in &process_samples {
            self.writer
                .push_process_sample(run_id, t_ms, process_sample);
        }
        for event in &process_events {
            let new_event = match event {
                ProcessEvent::Spawn { pid, ppid, name } => NewEvent::new(
                    EventKind::Spawn,
                    t_ms,
                    format!("spawned {name} (pid {pid})"),
                )
                .with_pid(*pid, Some(name.clone()))
                .with_details(serde_json::json!({ "ppid": ppid })),
                ProcessEvent::Exit { pid, name } => {
                    NewEvent::new(EventKind::Exit, t_ms, format!("exited {name} (pid {pid})"))
                        .with_pid(*pid, Some(name.clone()))
                }
            };
            self.writer.push_event(run_id, &new_event);
        }
        match self.writer.flush_if_due(now) {
            Ok(_) => {}
            Err(error) if error.is_transient() => {
                tracing::warn!(
                    error = %error,
                    "transient storage error while flushing samples; retaining buffered rows for retry"
                );
            }
            Err(error) => return Err(error.into()),
        }

        let tree_empty = pids.is_empty();
        let root_alive = pids.contains(&self.tree.root_pid());
        Ok(TickOutcome {
            t_ms,
            sample,
            tree_empty,
            root_alive,
        })
    }

    /// Buffer one captured log line for storage.
    pub fn push_log(&mut self, run_id: i64, log: &LogLine) {
        self.writer.push_log(run_id, log);
    }

    /// Flush all buffered rows and consume the sampler.
    pub fn finish(self) -> StoreResult<()> {
        self.writer.finish()
    }
}

/// Drive the sampling loop, signals, flush and run finalization for a command.
pub async fn drive_sampler<'a, H: DriverHooks>(
    mut sampler: Sampler<'a>,
    store: &'a Store,
    run_id: i64,
    interval: Duration,
    hooks: &mut H,
) -> Result<i32> {
    let mut sigint = signal(SignalKind::interrupt()).context("failed to install SIGINT handler")?;
    let mut sigterm =
        signal(SignalKind::terminate()).context("failed to install SIGTERM handler")?;
    let mut stop_signal: Option<i32> = None;
    let mut loop_error: Option<anyhow::Error> = None;

    loop {
        let outcome = match sampler.tick(run_id) {
            Ok(outcome) => outcome,
            Err(error) => {
                loop_error = Some(error);
                break;
            }
        };
        if hooks.should_stop(&outcome, &mut sampler) {
            if let Some(error) = hooks.take_error() {
                loop_error = Some(error);
            }
            break;
        }
        if let Some(error) = hooks.take_error() {
            loop_error = Some(error);
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = sigint.recv() => {
                stop_signal = Some(libc::SIGINT);
                break;
            }
            _ = sigterm.recv() => {
                stop_signal = Some(libc::SIGTERM);
                break;
            }
        }
    }

    let completed = stop_signal.is_none() && loop_error.is_none();
    hooks.before_finish(&mut sampler, completed);
    if let Some(error) = hooks.take_error() {
        if loop_error.is_none() {
            loop_error = Some(error);
        }
    }
    let stored_exit_code = hooks.exit_code();
    let flush_result = sampler.finish();
    let finish_result = store.finish_run(run_id, storage::unix_now_ms(), stored_exit_code, None);
    if let Some(error) = loop_error {
        let _ = flush_result;
        let _ = finish_result;
        return Err(error);
    }
    flush_result.context("failed to flush collected samples")?;
    finish_result.context("failed to finalize run")?;
    if let Some(signal) = stop_signal {
        return Ok(128 + signal);
    }
    Ok(stored_exit_code.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use procscope_core::gpu::NoopGpuCollector;
    use procscope_core::model::{EventKind, RunMeta, RunMode};
    use procscope_core::store::{BatchWriter, Store};
    use tempfile::tempdir;

    #[derive(Clone)]
    struct FakeClock {
        now: Arc<Mutex<Instant>>,
    }

    impl FakeClock {
        fn new(start: Instant) -> Self {
            Self {
                now: Arc::new(Mutex::new(start)),
            }
        }

        fn advance(&self, delta: Duration) {
            let mut guard = self.now.lock().unwrap();
            *guard += delta;
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }
    }

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn write_proc(root: &Path, pid: i32, comm: &str, ppid: i32, pgrp: i32, cmdline: &str) {
        let dir = root.join(pid.to_string());
        fs::create_dir_all(dir.join("fd")).unwrap();
        let line =
            format!("{pid} ({comm}) S {ppid} {pgrp} {pgrp} 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 0");
        write_file(&dir.join("stat"), &line);
        write_file(&dir.join("cmdline"), cmdline);
        write_file(&dir.join("smaps_rollup"), "Rss: 100 kB\nPss: 80 kB\n");
        write_file(&dir.join("status"), "VmRSS:\t100 kB\nThreads:\t2\n");
        write_file(&dir.join("fd").join("0"), "");
        write_file(&dir.join("fd").join("1"), "");
    }

    fn write_cpu_stat(root: &Path, ticks: u64) {
        let contents = format!(
            "cpu  {ticks} 0 {ticks} 0 0 0 0 0 0 0\n\
             cpu0 {ticks} 0 {ticks} 0 0 0 0 0 0 0\n"
        );
        write_file(&root.join("stat"), &contents);
    }

    #[test]
    fn transient_flush_error_keeps_buffer_and_retries() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("sessions.db");
        let proc_root = dir.path().join("proc");
        write_cpu_stat(&proc_root, 100);
        write_proc(&proc_root, 910, "root", 1, 910, "root\0");

        let store = Store::open(&db_path).unwrap();
        let run_id = store.create_run(&run_meta()).unwrap();
        let base = Instant::now();
        let clock = FakeClock::new(base);
        let writer = BatchWriter::with_interval_at(&store, Duration::from_secs(1), base);
        let mut sampler = Sampler::new(
            ProcSource::new(&proc_root),
            Box::new(NoopGpuCollector),
            writer,
            Box::new(clock.clone()),
            910,
            Some(910),
            base,
        );

        let blocker = rusqlite::Connection::open(&db_path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE;").unwrap();
        clock.advance(Duration::from_secs(1));
        let outcome = sampler
            .tick(run_id)
            .expect("a transient flush error must not abort the tick");
        assert!(!outcome.tree_empty);
        assert!(
            store.tree_series(run_id).unwrap().t_ms.is_empty(),
            "buffered rows must not be persisted while the database is locked"
        );
        blocker.execute_batch("ROLLBACK;").unwrap();
        drop(blocker);

        clock.advance(Duration::from_secs(1));
        sampler.tick(run_id).unwrap();
        sampler.finish().unwrap();

        let series = store.tree_series(run_id).unwrap();
        assert_eq!(series.t_ms, vec![1000, 2000]);
    }

    fn run_meta() -> RunMeta {
        RunMeta {
            id: None,
            app: "fixture".to_string(),
            command: vec!["fixture".to_string()],
            tag: None,
            git_branch: None,
            git_commit: None,
            mode: RunMode::Run,
            interval_ms: 250,
            started_at_ms: 0,
            ended_at_ms: None,
            exit_code: None,
        }
    }

    #[test]
    fn ticks_record_samples_and_spawn_exit_events() {
        let dir = tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        write_cpu_stat(&proc_root, 100);
        write_proc(&proc_root, 900, "root", 1, 900, "root\0--flag\0");
        write_proc(&proc_root, 901, "child", 900, 900, "child\0--work\0");

        let store = Store::open(dir.path().join("sessions.db")).unwrap();
        let run_id = store.create_run(&run_meta()).unwrap();

        let base = Instant::now();
        let clock = FakeClock::new(base);
        let writer = BatchWriter::with_interval_at(&store, Duration::from_secs(1), base);
        let mut sampler = Sampler::new(
            ProcSource::new(&proc_root),
            Box::new(NoopGpuCollector),
            writer,
            Box::new(clock.clone()),
            900,
            Some(900),
            base,
        );

        let first = sampler.tick(run_id).unwrap();
        assert_eq!(first.t_ms, 0);
        assert!(!first.tree_empty);
        assert!(first.root_alive);
        assert_eq!(first.sample.rss_bytes, 200 * 1024);
        assert_eq!(first.sample.pss_bytes, 160 * 1024);
        assert_eq!(first.sample.threads, 4);
        assert_eq!(first.sample.fds, 4);

        clock.advance(Duration::from_millis(250));
        fs::remove_dir_all(proc_root.join("901")).unwrap();
        let second = sampler.tick(run_id).unwrap();
        assert_eq!(second.t_ms, 250);
        assert!(!second.tree_empty);
        assert!(second.root_alive);
        assert_eq!(second.sample.rss_bytes, 100 * 1024);

        clock.advance(Duration::from_millis(250));
        fs::remove_dir_all(proc_root.join("900")).unwrap();
        let third = sampler.tick(run_id).unwrap();
        assert_eq!(third.t_ms, 500);
        assert!(third.tree_empty);
        assert!(!third.root_alive);
        assert_eq!(third.sample.rss_bytes, 0);

        sampler.finish().unwrap();

        let series = store.tree_series(run_id).unwrap();
        assert_eq!(series.t_ms, vec![0, 250, 500]);
        assert_eq!(
            series.rss_bytes,
            vec![Some(200 * 1024), Some(100 * 1024), Some(0)]
        );

        let processes = store.run_processes(run_id).unwrap();
        assert_eq!(
            processes
                .iter()
                .map(|process| process.pid)
                .collect::<Vec<_>>(),
            vec![900, 901]
        );
        let root = processes.iter().find(|process| process.pid == 900).unwrap();
        assert_eq!(root.first_seen_ms, 0);
        assert_eq!(root.last_seen_ms, 250);
        assert!(root.exited);
        let child = processes.iter().find(|process| process.pid == 901).unwrap();
        assert_eq!(child.first_seen_ms, 0);
        assert_eq!(child.last_seen_ms, 0);
        assert!(child.exited);

        let events = store.events(run_id, &[]).unwrap();
        let observed: Vec<(EventKind, Option<i32>)> =
            events.iter().map(|event| (event.kind, event.pid)).collect();
        assert!(observed.contains(&(EventKind::Spawn, Some(900))));
        assert!(observed.contains(&(EventKind::Spawn, Some(901))));
        assert!(observed.contains(&(EventKind::Exit, Some(901))));
        assert!(observed.contains(&(EventKind::Exit, Some(900))));
        assert_eq!(observed.len(), 4);

        let process_series = store.process_series(run_id, None).unwrap();
        assert_eq!(process_series.len(), 2);
    }
}
