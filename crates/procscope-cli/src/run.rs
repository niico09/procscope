//! `procscope run`: launch a command, sample its tree and capture its logs.

use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use procscope_core::gpu::detect_gpu_collector;
use procscope_core::model::{LogStream, RunMeta, RunMode};
use procscope_core::procfs::ProcSource;
use procscope_core::store::BatchWriter;

use crate::git;
use crate::logs::{self, LogMessage};
use crate::sampler::{drive_sampler, DriverHooks, Sampler, SystemClock, TickOutcome};
use crate::storage;

/// Options for `procscope run`.
pub struct RunOptions {
    /// Optional label stored with the run.
    pub tag: Option<String>,
    /// Sampling interval.
    pub interval: Duration,
    /// Explicit database path.
    pub db: Option<PathBuf>,
    /// Command and arguments to launch.
    pub command: Vec<String>,
}

struct RunHooks {
    run_id: i64,
    child: Child,
    exit_status: Option<ExitStatus>,
    log_rx: Receiver<LogMessage>,
    log_done: usize,
    stdout_handle: Option<JoinHandle<()>>,
    stderr_handle: Option<JoinHandle<()>>,
    error: Option<anyhow::Error>,
}

impl RunHooks {
    fn drain_logs(&mut self, sampler: &mut Sampler<'_>) {
        while let Ok(message) = self.log_rx.try_recv() {
            self.handle_log_message(message, sampler);
        }
    }

    fn wait_for_logs(&mut self, sampler: &mut Sampler<'_>) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.log_done < 2 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.log_rx.recv_timeout(remaining) {
                Ok(message) => self.handle_log_message(message, sampler),
                Err(_) => break,
            }
        }
    }

    fn handle_log_message(&mut self, message: LogMessage, sampler: &mut Sampler<'_>) {
        match message {
            LogMessage::Line(line) => sampler.push_log(self.run_id, &line),
            LogMessage::Done => self.log_done += 1,
        }
    }
}

impl DriverHooks for RunHooks {
    fn should_stop(&mut self, outcome: &TickOutcome, sampler: &mut Sampler<'_>) -> bool {
        self.drain_logs(sampler);
        if self.exit_status.is_none() {
            match self.child.try_wait() {
                Ok(Some(status)) => self.exit_status = Some(status),
                Ok(None) => {}
                Err(error) => {
                    self.error =
                        Some(anyhow::Error::new(error).context("failed to check target status"));
                    return true;
                }
            }
        }
        outcome.tree_empty
    }

    fn before_finish(&mut self, sampler: &mut Sampler<'_>, completed: bool) {
        if completed && self.error.is_none() && self.exit_status.is_none() {
            match self.child.try_wait() {
                Ok(Some(status)) => self.exit_status = Some(status),
                Ok(None) => match self.child.wait() {
                    Ok(status) => self.exit_status = Some(status),
                    Err(error) => {
                        self.error =
                            Some(anyhow::Error::new(error).context("failed to wait for target"));
                    }
                },
                Err(error) => {
                    self.error =
                        Some(anyhow::Error::new(error).context("failed to check target status"));
                }
            }
        }
        if completed && self.error.is_none() {
            self.wait_for_logs(sampler);
        }
        self.drain_logs(sampler);
        if self.log_done >= 2 {
            if let Some(handle) = self.stdout_handle.take() {
                let _ = handle.join();
            }
            if let Some(handle) = self.stderr_handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn exit_code(&mut self) -> Option<i32> {
        self.exit_status.map(status_exit_code)
    }

    fn take_error(&mut self) -> Option<anyhow::Error> {
        self.error.take()
    }
}

/// Execute `procscope run`, returning the target's exit code.
pub async fn execute(options: RunOptions) -> Result<i32> {
    let interval_ms = u64::try_from(options.interval.as_millis())
        .context("sampling interval does not fit in milliseconds")?;
    let store = storage::open(options.db.as_deref())?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let git_info = git::detect(&cwd);
    let app = app_name(&options.command);
    let started_at_ms = storage::unix_now_ms();
    let start = Instant::now();
    let meta = RunMeta {
        id: None,
        app,
        command: options.command.clone(),
        tag: options.tag,
        git_branch: git_info.branch,
        git_commit: git_info.commit,
        mode: RunMode::Run,
        interval_ms,
        started_at_ms,
        ended_at_ms: None,
        exit_code: None,
    };

    let mut command = Command::new(&options.command[0]);
    command.args(&options.command[1..]);
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.process_group(0);
    let mut child = command
        .spawn()
        .with_context(|| format!("failed to spawn {}", options.command[0]))?;
    let root_pid = i32::try_from(child.id()).context("target pid does not fit in i32")?;
    let stdout = child.stdout.take().context("target stdout pipe missing")?;
    let stderr = child.stderr.take().context("target stderr pipe missing")?;
    let run_id = store.create_run(&meta)?;

    let (log_tx, log_rx) = mpsc::channel::<LogMessage>();
    let stdout_handle = logs::spawn_reader(stdout, LogStream::Stdout, start, log_tx.clone());
    let stderr_handle = logs::spawn_reader(stderr, LogStream::Stderr, start, log_tx.clone());
    drop(log_tx);

    let writer = BatchWriter::new(&store);
    let sampler = Sampler::new(
        ProcSource::default(),
        detect_gpu_collector(),
        writer,
        Box::new(SystemClock),
        root_pid,
        Some(root_pid),
        start,
    );
    let mut hooks = RunHooks {
        run_id,
        child,
        exit_status: None,
        log_rx,
        log_done: 0,
        stdout_handle: Some(stdout_handle),
        stderr_handle: Some(stderr_handle),
        error: None,
    };
    drive_sampler(sampler, &store, run_id, options.interval, &mut hooks).await
}

fn status_exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

fn app_name(command: &[String]) -> String {
    let first = &command[0];
    Path::new(first)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| first.clone())
}
