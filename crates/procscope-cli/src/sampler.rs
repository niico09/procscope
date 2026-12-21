//! Sampling loop that turns `/proc` readings into persisted run data.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use procscope_core::gpu::{GpuCollector, GpuSnapshot};
use procscope_core::model::{
    EventKind, LogLine, NewEvent, ProcessEvent, ProcessSample, TreeSample,
};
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
    /// Milliseconds relative to the run start.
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

/// Injected dependencies for [`Sampler`].
pub struct SamplerDeps<'a> {
    /// Read-only `/proc` source.
    pub proc_source: ProcSource,
    /// GPU metrics backend.
    pub gpu: Box<dyn GpuCollector>,
    /// Batched persistence writer.
    pub writer: BatchWriter<'a>,
    /// Monotonic clock.
    pub clock: Box<dyn Clock>,
}

/// Samples a process tree, writes metrics/events to storage and tracks logs.
pub struct Sampler<'a> {
    deps: SamplerDeps<'a>,
    cpu: CpuTracker,
    tree: ProcessTree,
    start: Instant,
}

impl<'a> Sampler<'a> {
    /// Create a sampler from injected dependencies, a tracked tree and start instant.
    pub fn new(deps: SamplerDeps<'a>, tree: ProcessTree, start: Instant) -> Self {
        Self {
            deps,
            cpu: CpuTracker::new(),
            tree,
            start,
        }
    }

    /// Run one sampling tick and persist its samples and events.
    ///
    /// A sample is written on every tick, including the terminal tick where
    /// the tree became empty and only exit events remain to be recorded.
    pub fn tick(&mut self, run_id: i64) -> Result<TickOutcome> {
        let collected = collect_tick(
            &self.deps.proc_source,
            self.deps.gpu.as_mut(),
            &mut self.cpu,
            &mut self.tree,
            self.deps.clock.as_ref(),
            self.start,
        )?;
        self.deps.writer.push_sample(run_id, &collected.sample);
        for process_sample in &collected.process_samples {
            self.deps
                .writer
                .push_process_sample(run_id, collected.t_ms, process_sample);
        }
        for event in events_for_tick(collected.t_ms, &collected.process_events) {
            self.deps.writer.push_event(run_id, &event);
        }
        match self.deps.writer.flush_if_due(collected.now) {
            Ok(_) => {}
            Err(error) if error.is_transient() => {
                tracing::warn!(
                    error = %error,
                    "transient storage error while flushing samples; retaining buffered rows for retry"
                );
            }
            Err(error) => return Err(error.into()),
        }
        Ok(TickOutcome {
            t_ms: collected.t_ms,
            sample: collected.sample,
            tree_empty: collected.tree_empty,
            root_alive: collected.root_alive,
        })
    }

    /// Buffer one captured log line for storage.
    pub fn push_log(&mut self, run_id: i64, log: &LogLine) {
        self.deps.writer.push_log(run_id, log);
    }

    /// Flush all buffered rows and consume the sampler.
    pub fn finish(self) -> StoreResult<()> {
        self.deps.writer.finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct TreeAggregate {
    rss_bytes: u64,
    pss_bytes: u64,
    cpu_pct: f64,
    gpu_pct: Option<f64>,
    vram_bytes: Option<u64>,
    threads: u64,
    fds: u64,
}

/// Sum per-process metrics and fall back to device-wide GPU values.
fn aggregate_tree(samples: &[ProcessSample], gpu: &GpuSnapshot) -> TreeAggregate {
    let mut aggregate = TreeAggregate {
        rss_bytes: 0,
        pss_bytes: 0,
        cpu_pct: 0.0,
        gpu_pct: None,
        vram_bytes: None,
        threads: 0,
        fds: 0,
    };
    for sample in samples {
        aggregate.rss_bytes = aggregate.rss_bytes.saturating_add(sample.rss_bytes);
        aggregate.pss_bytes = aggregate.pss_bytes.saturating_add(sample.pss_bytes);
        aggregate.cpu_pct += sample.cpu_pct;
        aggregate.threads = aggregate.threads.saturating_add(u64::from(sample.threads));
        aggregate.fds = aggregate.fds.saturating_add(u64::from(sample.fds));
        if let Some(value) = sample.gpu_pct {
            aggregate.gpu_pct = Some(aggregate.gpu_pct.unwrap_or(0.0) + value);
        }
        if let Some(value) = sample.vram_bytes {
            aggregate.vram_bytes = Some(aggregate.vram_bytes.unwrap_or(0).saturating_add(value));
        }
    }
    aggregate.gpu_pct = aggregate.gpu_pct.or(gpu.device_gpu_pct);
    aggregate.vram_bytes = aggregate.vram_bytes.or(gpu.device_vram_bytes);
    aggregate
}

/// Translate process-tree membership changes into persisted event rows.
fn events_for_tick(t_ms: u64, events: &[ProcessEvent]) -> Vec<NewEvent> {
    events
        .iter()
        .map(|event| match event {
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
        })
        .collect()
}

struct CollectedTick {
    now: Instant,
    t_ms: u64,
    sample: TreeSample,
    process_samples: Vec<ProcessSample>,
    process_events: Vec<ProcessEvent>,
    tree_empty: bool,
    root_alive: bool,
}

fn collect_tick(
    proc_source: &ProcSource,
    gpu: &mut dyn GpuCollector,
    cpu_tracker: &mut CpuTracker,
    tree: &mut ProcessTree,
    clock: &dyn Clock,
    start: Instant,
) -> Result<CollectedTick> {
    let now = clock.now();
    let t_ms = u64::try_from(now.saturating_duration_since(start).as_millis()).unwrap_or(u64::MAX);

    // Read every /proc/<pid>/stat once per tick and feed the same snapshot
    // to tree discovery, CPU accounting and process metric collection.
    let stats = proc_source.stat_snapshot()?;
    let process_events = tree.refresh_with_stats(&stats);
    let pids = tree.pids();
    let cpu = match proc_source.cpu_stat() {
        Ok(cpu_stat) => {
            let ticks: Vec<(i32, u64)> = pids
                .iter()
                .filter_map(|pid| stats.get(pid).map(|stat| (*pid, stat.cpu_ticks())))
                .collect();
            cpu_tracker.update(cpu_stat.total_ticks, cpu_stat.cpu_count, &ticks)
        }
        Err(error) => {
            tracing::warn!(error = %error, "failed to read /proc/stat; skipping CPU sample");
            Default::default()
        }
    };
    let gpu_snapshot = gpu.sample(&pids);

    let mut process_samples = Vec::with_capacity(pids.len());
    for &pid in &pids {
        let Some(stat) = stats.get(&pid) else {
            continue;
        };
        let cpu_pct = cpu.get(&pid).copied().unwrap_or(0.0);
        let Some(mut sample) = proc_source.sample_process_or_skip_with(stat, cpu_pct) else {
            continue;
        };
        if let Some(gpu_process) = gpu_snapshot.processes.get(&pid) {
            sample.gpu_pct = gpu_process.gpu_pct;
            sample.vram_bytes = gpu_process.vram_bytes;
        }
        process_samples.push(sample);
    }

    let aggregate = aggregate_tree(&process_samples, &gpu_snapshot);
    let sample = TreeSample {
        t_ms,
        rss_bytes: aggregate.rss_bytes,
        pss_bytes: aggregate.pss_bytes,
        cpu_pct: aggregate.cpu_pct,
        gpu_pct: aggregate.gpu_pct,
        vram_bytes: aggregate.vram_bytes,
        threads: aggregate.threads,
        fds: aggregate.fds,
    };
    let tree_empty = pids.is_empty();
    let root_alive = pids.contains(&tree.root_pid());
    Ok(CollectedTick {
        now,
        t_ms,
        sample,
        process_samples,
        process_events,
        tree_empty,
        root_alive,
    })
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
    if let Some(error) = loop_error {
        let _ = flush_result;
        let _ = store.finish_run(run_id, storage::unix_now_ms(), stored_exit_code, None);
        return Err(error);
    }
    flush_result.context("failed to flush collected samples")?;
    crate::analysis::analyze_and_finish(store, run_id, storage::unix_now_ms(), stored_exit_code)
        .context("failed to analyze and finalize run")?;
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
            SamplerDeps {
                proc_source: ProcSource::new(&proc_root),
                gpu: Box::new(NoopGpuCollector),
                writer,
                clock: Box::new(clock.clone()),
            },
            ProcessTree::new(910, Some(910)),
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
            SamplerDeps {
                proc_source: ProcSource::new(&proc_root),
                gpu: Box::new(NoopGpuCollector),
                writer,
                clock: Box::new(clock.clone()),
            },
            ProcessTree::new(900, Some(900)),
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

    struct FakeGpuCollector {
        snapshot: procscope_core::gpu::GpuSnapshot,
    }

    impl procscope_core::gpu::GpuCollector for FakeGpuCollector {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn sample(&mut self, _pids: &[i32]) -> procscope_core::gpu::GpuSnapshot {
            self.snapshot.clone()
        }
    }

    #[test]
    fn gpu_metrics_fill_process_and_tree_totals() {
        use procscope_core::gpu::{GpuProcessMetrics, GpuSnapshot};

        let dir = tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        write_cpu_stat(&proc_root, 100);
        write_proc(&proc_root, 950, "root", 1, 950, "root\0");
        write_proc(&proc_root, 951, "child", 950, 950, "child\0");

        let store = Store::open(dir.path().join("sessions.db")).unwrap();
        let run_id = store.create_run(&run_meta()).unwrap();
        let base = Instant::now();
        let clock = FakeClock::new(base);
        let writer = BatchWriter::with_interval_at(&store, Duration::from_secs(1), base);
        let mut snapshot = GpuSnapshot::default();
        snapshot.processes.insert(
            950,
            GpuProcessMetrics {
                gpu_pct: Some(12.5),
                vram_bytes: Some(1024),
            },
        );
        snapshot.processes.insert(
            951,
            GpuProcessMetrics {
                gpu_pct: Some(7.5),
                vram_bytes: Some(2048),
            },
        );
        snapshot.device_gpu_pct = Some(99.0);
        snapshot.device_vram_bytes = Some(9999);

        let mut sampler = Sampler::new(
            SamplerDeps {
                proc_source: ProcSource::new(&proc_root),
                gpu: Box::new(FakeGpuCollector { snapshot }),
                writer,
                clock: Box::new(clock),
            },
            ProcessTree::new(950, Some(950)),
            base,
        );
        let outcome = sampler.tick(run_id).unwrap();
        assert_eq!(outcome.sample.gpu_pct, Some(20.0));
        assert_eq!(outcome.sample.vram_bytes, Some(3072));
        sampler.finish().unwrap();

        let series = store.tree_series(run_id).unwrap();
        assert_eq!(series.gpu_pct, vec![Some(20.0)]);
        assert_eq!(series.vram_bytes, vec![Some(3072)]);
        let processes = store.process_series(run_id, None).unwrap();
        assert_eq!(processes.len(), 2);
        let root = processes.iter().find(|process| process.pid == 950).unwrap();
        assert_eq!(root.series.gpu_pct, vec![Some(12.5)]);
        assert_eq!(root.series.vram_bytes, vec![Some(1024)]);
        let child = processes.iter().find(|process| process.pid == 951).unwrap();
        assert_eq!(child.series.gpu_pct, vec![Some(7.5)]);
        assert_eq!(child.series.vram_bytes, vec![Some(2048)]);
    }

    #[test]
    fn aggregate_tree_falls_back_to_device_gpu_metrics() {
        use procscope_core::gpu::GpuSnapshot;
        use procscope_core::model::ProcessSample;

        let sample = ProcessSample {
            pid: 1,
            ppid: 0,
            name: "demo".to_string(),
            cmdline: "demo".to_string(),
            cpu_pct: 12.5,
            rss_bytes: 100,
            pss_bytes: 80,
            threads: 2,
            fds: 3,
            gpu_pct: None,
            vram_bytes: None,
        };
        let snapshot = GpuSnapshot {
            device_gpu_pct: Some(42.0),
            device_vram_bytes: Some(1024),
            ..GpuSnapshot::default()
        };
        let aggregate = aggregate_tree(&[sample], &snapshot);
        assert_eq!(aggregate.rss_bytes, 100);
        assert_eq!(aggregate.pss_bytes, 80);
        assert_eq!(aggregate.cpu_pct, 12.5);
        assert_eq!(aggregate.threads, 2);
        assert_eq!(aggregate.fds, 3);
        assert_eq!(aggregate.gpu_pct, Some(42.0));
        assert_eq!(aggregate.vram_bytes, Some(1024));
    }

    #[test]
    fn events_for_tick_translates_spawn_and_exit() {
        let events = events_for_tick(
            250,
            &[
                ProcessEvent::Spawn {
                    pid: 10,
                    ppid: 5,
                    name: "worker".to_string(),
                },
                ProcessEvent::Exit {
                    pid: 11,
                    name: "helper".to_string(),
                },
            ],
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, EventKind::Spawn);
        assert_eq!(events[0].t_ms, 250);
        assert_eq!(events[0].pid, Some(10));
        assert_eq!(events[1].kind, EventKind::Exit);
        assert_eq!(events[1].pid, Some(11));
    }
}
