use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use procscope_core::model::{EventKind, LogStream, NewEvent, RunMeta, RunMode, TreeSample};
use procscope_core::store::{BatchWriter, LogFilter, RunFilter, Store};
use tempfile::{tempdir, TempDir};

const WAIT_TIMEOUT: Duration = Duration::from_secs(10);
static TEST_SERIAL: Mutex<()> = Mutex::new(());

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_procscope")
}

struct TestEnv {
    _serial: MutexGuard<'static, ()>,
    _dir: TempDir,
    root: PathBuf,
    db: PathBuf,
    runtime: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let serial = TEST_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let runtime = root.join("runtime");
        fs::create_dir_all(&runtime).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        Self {
            _serial: serial,
            _dir: dir,
            db: root.join("sessions.db"),
            root,
            runtime,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(binary());
        command
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("HOME", self.root.join("home"));
        command
    }

    fn run_cli(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn spawn_cli(&self, args: &[&str]) -> ChildGuard {
        let mut command = self.command();
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ChildGuard::new(command.spawn().unwrap())
    }

    fn db_arg(&self) -> String {
        self.db.display().to_string()
    }

    fn socket_dir(&self) -> PathBuf {
        self.runtime.join("procscope")
    }
}

struct ChildGuard {
    child: Option<Child>,
    finished: bool,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self {
            child: Some(child),
            finished: false,
        }
    }

    fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().unwrap()
    }

    fn release_stdin(&mut self) {
        self.child_mut().stdin.take();
    }

    fn wait(&mut self) -> std::process::ExitStatus {
        let status = self.child_mut().wait().unwrap();
        self.finished = true;
        status
    }

    fn wait_with_output(mut self) -> Output {
        self.finished = true;
        self.child.take().unwrap().wait_with_output().unwrap()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            if !self.finished {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn wait_until<T>(description: &str, mut condition: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Some(value) = condition() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        std::thread::yield_now();
    }
}

fn wait_for_path(path: &Path) -> PathBuf {
    wait_until(&format!("path {}", path.display()), || {
        fs::symlink_metadata(path).ok().map(|_| path.to_path_buf())
    })
}

fn socket_paths(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| {
                    fs::symlink_metadata(entry.path())
                        .map(|meta| meta.file_type().is_socket())
                        .unwrap_or(false)
                })
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

fn wait_for_socket_count(dir: &Path, expected: usize) -> Vec<PathBuf> {
    wait_until(&format!("{expected} sockets in {}", dir.display()), || {
        let sockets = socket_paths(dir);
        (sockets.len() == expected).then_some(sockets)
    })
}

fn wait_for_persisted_sample(store: &Store) -> i64 {
    wait_until("a run with a persisted tree sample", || {
        let runs = store.list_runs(&RunFilter::default()).ok()?;
        let run = runs.first()?;
        let series = store.tree_series(run.id).ok()?;
        (!series.t_ms.is_empty()).then_some(run.id)
    })
}

fn spawn_blocking_target(arg0: Option<&str>) -> ChildGuard {
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg("read procscope_release || true")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(arg0) = arg0 {
        use std::os::unix::process::CommandExt;
        command.arg0(arg0);
    }
    ChildGuard::new(command.spawn().unwrap())
}

fn seed_git_repo(root: &Path, branch: &str, commit: &str) {
    let git = root.join(".git");
    fs::create_dir_all(git.join("refs/heads").join(branch).parent().unwrap()).unwrap();
    fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
    fs::write(git.join("refs/heads").join(branch), format!("{commit}\n")).unwrap();
}

fn summary_json(db: &Path, run_id: i64) -> serde_json::Value {
    let conn = rusqlite::Connection::open(db).unwrap();
    let text: String = conn
        .query_row("SELECT summary FROM runs WHERE id = ?1", [run_id], |row| {
            row.get(0)
        })
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn run_captures_tree_logs_and_exit_code() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let script = "sh -c 'read procscope_release || true' & sh -c 'read procscope_release || true' & echo hi; echo err 1>&2; wait; exit 0";
    let mut command = env.command();
    command
        .args([
            "run",
            "--db",
            &db,
            "--interval",
            "200ms",
            "--",
            "sh",
            "-c",
            script,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut run = ChildGuard::new(command.spawn().unwrap());
    let store = Store::open(&env.db).unwrap();
    let run_id = wait_for_persisted_sample(&store);
    run.release_stdin();
    let output = run.wait_with_output();

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("hi"), "stdout missing hi: {stdout:?}");
    assert!(stderr.contains("err"), "stderr missing err: {stderr:?}");

    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(run.id, run_id);
    assert_eq!(run.mode, RunMode::Run);
    assert_eq!(run.interval_ms, 200);
    assert_eq!(run.exit_code, Some(0));
    assert!(run.ended_at_ms.is_some());
    assert_eq!(
        run.command,
        vec!["sh".to_string(), "-c".to_string(), script.to_string()]
    );

    let series = store.process_series(run.id, None).unwrap();
    let pids: BTreeSet<i32> = series.iter().map(|process| process.pid).collect();
    assert!(
        pids.len() >= 2,
        "expected samples for at least two pids, got {pids:?}"
    );
    assert!(series.iter().all(|process| !process.series.t_ms.is_empty()));
    assert!(!store.tree_series(run.id).unwrap().t_ms.is_empty());

    let spawns = store.events(run.id, &[EventKind::Spawn]).unwrap();
    let exits = store.events(run.id, &[EventKind::Exit]).unwrap();
    assert!(spawns.len() >= 2, "expected spawn events: {spawns:?}");
    assert!(!exits.is_empty());

    let logs = store.logs(run.id, &LogFilter::default()).unwrap();
    let hi = logs
        .iter()
        .find(|log| log.line == "hi" && log.stream == LogStream::Stdout)
        .unwrap_or_else(|| panic!("missing stdout log in {logs:?}"));
    assert!(hi.t_ms <= 5_000, "unexpected log timestamp {}", hi.t_ms);
    let err = logs
        .iter()
        .find(|log| log.line == "err" && log.stream == LogStream::Stderr)
        .unwrap_or_else(|| panic!("missing stderr log in {logs:?}"));
    assert!(err.t_ms <= 5_000, "unexpected log timestamp {}", err.t_ms);

    let id = run.id.to_string();
    let exported = env.run_cli(&["export", &id, "--db", &db]);
    assert!(exported.status.success());
    let document: serde_json::Value = serde_json::from_slice(&exported.stdout).unwrap();
    assert_eq!(document["run"]["id"], run.id);
    assert_eq!(document["schema_version"], 1);

    let out_path = env.root.join("export.json");
    let out = out_path.display().to_string();
    let exported_file = env.run_cli(&["export", &id, "--out", &out, "--db", &db]);
    assert!(exported_file.status.success());
    let file_doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(file_doc["run"]["id"], run.id);
}

#[test]
fn run_propagates_nonzero_exit_code() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let output = env.run_cli(&[
        "run",
        "--db",
        &db,
        "--interval",
        "200ms",
        "--",
        "sh",
        "-c",
        "exit 7",
    ]);
    assert_eq!(output.status.code(), Some(7));

    let store = Store::open(&env.db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].exit_code, Some(7));
}

#[test]
fn out_of_range_interval_is_rejected() {
    let env = TestEnv::new();
    let db = env.db_arg();
    for bad in ["100ms", "199ms", "501ms", "1s"] {
        let output = env.run_cli(&["run", "--db", &db, "--interval", bad, "--", "true"]);
        assert!(
            !output.status.success(),
            "interval {bad} should have been rejected"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("interval"), "stderr: {stderr}");
        assert!(stderr.contains("200ms"), "stderr: {stderr}");
        assert!(stderr.contains("500ms"), "stderr: {stderr}");
    }
}

#[test]
fn run_detects_git_branch_and_commit_from_files() {
    let env = TestEnv::new();
    let repo = env.root.join("repo");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    seed_git_repo(&repo, "feature/demo", commit);
    let db = env.db_arg();
    let output = env
        .command()
        .current_dir(&repo)
        .args([
            "run",
            "--db",
            &db,
            "--interval",
            "500ms",
            "--",
            "sh",
            "-c",
            "exit 0",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));

    let store = Store::open(&env.db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].git_branch.as_deref(), Some("feature/demo"));
    assert_eq!(runs[0].git_commit.as_deref(), Some(commit));
}

#[test]
fn attach_by_pid_follows_root() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let mut target = spawn_blocking_target(None);
    let target_pid = target.child_mut().id().to_string();
    let mut attach = env.spawn_cli(&[
        "attach",
        "--pid",
        &target_pid,
        "--db",
        &db,
        "--interval",
        "200ms",
    ]);
    wait_for_path(&env.socket_dir().join("current.sock"));
    let store = Store::open(&env.db).unwrap();
    let run_id = wait_for_persisted_sample(&store);
    target.release_stdin();
    assert!(target.wait().success());
    assert_eq!(attach.wait().code(), Some(0));

    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(run.id, run_id);
    assert_eq!(run.mode, RunMode::Attach);
    assert_eq!(run.app, "sh");
    assert!(!store.tree_series(run.id).unwrap().t_ms.is_empty());
    assert!(!store.run_processes(run.id).unwrap().is_empty());
    let events = store.events(run.id, &[]).unwrap();
    assert!(events.iter().any(|event| event.kind == EventKind::Spawn));
    assert!(events.iter().any(|event| event.kind == EventKind::Exit));
    let summary = summary_json(&env.db, run.id);
    assert_eq!(summary["max_rss_bytes"].as_u64(), run.max_rss_bytes);
    assert_eq!(summary["alert_count"].as_u64(), Some(run.alert_count));
}

#[test]
fn attach_by_name_follows_root() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let marker = format!("procscope-name-{}", std::process::id());
    let mut target = spawn_blocking_target(Some(&marker));
    let target_pid = target.child_mut().id() as i32;
    let mut attach = env.spawn_cli(&[
        "attach",
        "--name",
        &marker,
        "--db",
        &db,
        "--interval",
        "200ms",
    ]);
    wait_for_path(&env.socket_dir().join("current.sock"));
    let store = Store::open(&env.db).unwrap();
    let run_id = wait_for_persisted_sample(&store);
    target.release_stdin();
    assert!(target.wait().success());
    assert_eq!(attach.wait().code(), Some(0));

    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, run_id);
    assert_eq!(runs[0].mode, RunMode::Attach);
    assert_eq!(runs[0].app, "sh");
    let processes = store.run_processes(run_id).unwrap();
    assert!(
        processes.iter().any(|process| process.pid == target_pid),
        "expected pid {target_pid} in {processes:?}"
    );
}

#[test]
fn live_mark_over_socket_is_persisted_and_sockets_are_cleaned() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let mut run = env.spawn_cli(&[
        "run",
        "--db",
        &db,
        "--interval",
        "200ms",
        "--",
        "sh",
        "-c",
        "read procscope_release || true",
    ]);
    let socket_dir = env.socket_dir();
    let current = socket_dir.join("current.sock");
    wait_for_path(&current);
    let mode = fs::metadata(&socket_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "runtime directory must be 0700");

    let sockets = wait_for_socket_count(&socket_dir, 1);
    let socket_name = sockets[0].file_name().unwrap().to_os_string();
    let name_text = socket_name.to_string_lossy();
    let run_id: i64 = name_text
        .strip_suffix(".sock")
        .unwrap()
        .split('-')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(name_text.starts_with("1-"));
    assert_eq!(fs::read_link(&current).unwrap(), Path::new(&socket_name));
    let db_link = wait_until("per-database current link", || {
        fs::read_dir(&socket_dir)
            .ok()?
            .filter_map(|entry| entry.ok())
            .find(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("current-") && name.ends_with(".sock")
            })
            .map(|entry| entry.path())
    });
    assert_eq!(fs::read_link(db_link).unwrap(), Path::new(&socket_name));

    let marked = env.run_cli(&["mark", "opened inventory screen", "--db", &db]);
    assert!(
        marked.status.success(),
        "mark failed: {}",
        String::from_utf8_lossy(&marked.stderr)
    );
    assert!(String::from_utf8_lossy(&marked.stdout).contains("opened inventory screen"));

    let id = run_id.to_string();
    let marked_by_id = env.run_cli(&["mark", "filter applied", "--run", &id, "--db", &db]);
    assert!(
        marked_by_id.status.success(),
        "mark --run failed: {}",
        String::from_utf8_lossy(&marked_by_id.stderr)
    );

    let marked_without_db = env
        .command()
        .env("HOME", "/nonexistent-procscope-home")
        .env_remove("XDG_DATA_HOME")
        .args(["mark", "global current fallback"])
        .output()
        .unwrap();
    assert!(
        marked_without_db.status.success(),
        "mark without --db failed: {}",
        String::from_utf8_lossy(&marked_without_db.stderr)
    );

    let store = Store::open(&env.db).unwrap();
    wait_until("three persisted marks", || {
        let marks = store.events(run_id, &[EventKind::Mark]).ok()?;
        (marks.len() == 3).then_some(marks)
    });
    run.release_stdin();
    assert_eq!(run.wait().code(), Some(0));
    assert!(fs::symlink_metadata(socket_dir.join(&socket_name)).is_err());
    assert!(fs::symlink_metadata(&current).is_err());

    let marks = store.events(run_id, &[EventKind::Mark]).unwrap();
    assert!(
        marks
            .iter()
            .any(|event| event.message == "opened inventory screen"),
        "missing first mark: {marks:?}"
    );
    assert!(
        marks.iter().any(|event| event.message == "filter applied"),
        "missing mark --run: {marks:?}"
    );
    assert!(
        marks
            .iter()
            .any(|event| event.message == "global current fallback"),
        "missing mark without --db: {marks:?}"
    );
    assert!(marks.iter().all(|event| event.t_ms <= 5_000));
}

#[test]
fn mark_without_live_run_fails_clearly() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let output = env.run_cli(&["mark", "nothing listening", "--db", &db]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no live run"), "stderr: {stderr}");
    assert!(!env.db.exists(), "mark must not create the database");

    let output = env.run_cli(&["mark", "nothing listening", "--run", "42", "--db", &db]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no live run"), "stderr: {stderr}");
}

#[test]
fn mark_without_db_reports_no_live_run_even_with_unwritable_home() {
    let env = TestEnv::new();
    let output = env
        .command()
        .env("HOME", "/nonexistent-procscope-home")
        .env_remove("XDG_DATA_HOME")
        .args(["mark", "probe"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no live run"), "stderr: {stderr}");
    assert!(!stderr.contains("Permission denied"), "stderr: {stderr}");
}

#[test]
fn attach_control_socket_failure_finalizes_run_with_error_summary() {
    let env = TestEnv::new();
    let victim = env.root.join("victim");
    fs::create_dir_all(&victim).unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&victim, env.socket_dir()).unwrap();
    let db = env.db_arg();
    let mut target = spawn_blocking_target(None);
    let target_pid = target.child_mut().id().to_string();

    let output = env.run_cli(&[
        "attach",
        "--pid",
        &target_pid,
        "--db",
        &db,
        "--interval",
        "200ms",
    ]);
    assert!(!output.status.success());
    target.release_stdin();
    assert!(target.wait().success());

    let store = Store::open(&env.db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert!(runs[0].ended_at_ms.is_some());
    let summary = summary_json(&env.db, runs[0].id);
    assert!(
        summary["error"]
            .as_str()
            .unwrap_or_default()
            .contains("failed to start control socket"),
        "summary: {summary}"
    );
    let victim_mode = fs::metadata(&victim).unwrap().permissions().mode() & 0o777;
    assert_eq!(victim_mode, 0o755, "symlink target must not be chmodded");
}

fn diff_run_meta(app: &str) -> RunMeta {
    RunMeta {
        id: None,
        app: app.to_string(),
        command: vec![app.to_string()],
        tag: None,
        git_branch: None,
        git_commit: None,
        mode: RunMode::Run,
        interval_ms: 250,
        started_at_ms: 1_000,
        ended_at_ms: None,
        exit_code: None,
    }
}

fn tree_sample(
    t_ms: u64,
    rss_mib: u64,
    pss_mib: u64,
    cpu_pct: f64,
    gpu_pct: Option<f64>,
    vram_mib: Option<u64>,
) -> TreeSample {
    let mib = 1024 * 1024;
    TreeSample {
        t_ms,
        rss_bytes: rss_mib * mib,
        pss_bytes: pss_mib * mib,
        cpu_pct,
        gpu_pct,
        vram_bytes: vram_mib.map(|value| value * mib),
        threads: 4,
        fds: 10,
    }
}

#[test]
fn diff_prints_aligned_stats_delta_and_peak_counts() {
    let env = TestEnv::new();
    let store = Store::open(&env.db).unwrap();
    let run_a = store.create_run(&diff_run_meta("demo")).unwrap();
    let run_b = store.create_run(&diff_run_meta("demo")).unwrap();

    let mut writer = BatchWriter::new(&store);
    for (t, rss, pss, cpu) in [
        (0, 100, 80, 10.0),
        (250, 200, 120, 20.0),
        (500, 300, 160, 30.0),
    ] {
        writer.push_sample(run_a, &tree_sample(t, rss, pss, cpu, None, None));
    }
    for (t, rss, pss, cpu) in [
        (0, 200, 160, 20.0),
        (250, 400, 240, 40.0),
        (500, 400, 240, 40.0),
    ] {
        writer.push_sample(run_b, &tree_sample(t, rss, pss, cpu, None, None));
    }
    writer.finish().unwrap();

    store
        .insert_events(
            run_a,
            &[
                NewEvent::new(EventKind::SpikeRam, 100, "ram spike"),
                NewEvent::new(EventKind::MemoryLeak, 200, "memory leak"),
            ],
        )
        .unwrap();
    store
        .insert_events(
            run_b,
            &[NewEvent::new(EventKind::SpikeCpu, 100, "cpu spike")],
        )
        .unwrap();
    store.finish_run(run_a, 1_500, Some(0), None).unwrap();
    store.finish_run(run_b, 1_500, Some(0), None).unwrap();

    let db = env.db_arg();
    let a = run_a.to_string();
    let b = run_b.to_string();
    let output = env.run_cli(&["diff", &a, &b, "--db", &db]);
    assert!(
        output.status.success(),
        "diff failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);

    for label in [
        "Diff run #1",
        "Metric",
        "p50",
        "p95",
        "max",
        "delta%",
        "RAM RSS",
        "RAM PSS",
        "CPU %",
        "GPU %",
        "VRAM",
        "Peaks",
    ] {
        assert!(stdout.contains(label), "missing {label:?} in:\n{stdout}");
    }

    let rss_line = stdout
        .lines()
        .find(|line| line.starts_with("RAM RSS"))
        .expect("RAM RSS row");
    assert!(rss_line.contains("200.0 MB"), "{rss_line}");
    assert!(rss_line.contains("290.0 MB"), "{rss_line}");
    assert!(rss_line.contains("300.0 MB"), "{rss_line}");
    assert!(rss_line.contains("400.0 MB"), "{rss_line}");
    assert!(rss_line.contains("+100.0%"), "{rss_line}");
    assert!(rss_line.contains("+37.9%"), "{rss_line}");
    assert!(rss_line.contains("+33.3%"), "{rss_line}");

    for label in ["GPU %", "VRAM"] {
        let line = stdout
            .lines()
            .find(|line| line.starts_with(label))
            .unwrap_or_else(|| panic!("missing {label} row in:\n{stdout}"));
        assert_eq!(line.matches("n/a").count(), 9, "row: {line}");
        assert!(!line.contains("MB"), "expected n/a-only row, got {line}");
    }

    let spike_ram = stdout
        .lines()
        .find(|line| line.trim_start().starts_with("spike_ram"))
        .unwrap();
    assert!(spike_ram.contains("1 / 0"), "{spike_ram}");
    let spike_cpu = stdout
        .lines()
        .find(|line| line.trim_start().starts_with("spike_cpu"))
        .unwrap();
    assert!(spike_cpu.contains("0 / 1"), "{spike_cpu}");
    let memory_leak = stdout
        .lines()
        .find(|line| line.trim_start().starts_with("memory_leak"))
        .unwrap();
    assert!(memory_leak.contains("1 / 0"), "{memory_leak}");
}

#[test]
fn run_finalizes_summary_and_persists_analysis_events() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let mut run = env.spawn_cli(&[
        "run",
        "--db",
        &db,
        "--interval",
        "200ms",
        "--",
        "sh",
        "-c",
        "read procscope_release || true",
    ]);
    wait_for_path(&env.socket_dir().join("current.sock"));
    let store = Store::open(&env.db).unwrap();
    let run_id = wait_for_persisted_sample(&store);
    run.release_stdin();
    assert_eq!(run.wait().code(), Some(0));

    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(run.id, run_id);
    assert!(run.max_rss_bytes.unwrap_or(0) > 0);
    assert!(run.max_pss_bytes.is_some());
    assert!(run.max_cpu_pct.is_some());

    let events = store.events(run.id, &[]).unwrap();
    assert!(events.iter().any(|event| event.kind == EventKind::Spawn));
    assert!(events.iter().any(|event| event.kind == EventKind::Exit));
    let alerts = events.iter().filter(|event| event.kind.is_alert()).count() as u64;
    assert_eq!(run.alert_count, alerts);

    let summary = summary_json(&env.db, run.id);
    assert_eq!(
        summary["max_rss_bytes"].as_u64(),
        run.max_rss_bytes,
        "summary: {summary}"
    );
    assert_eq!(summary["max_pss_bytes"].as_u64(), run.max_pss_bytes);
    assert_eq!(summary["max_cpu_pct"].as_f64(), run.max_cpu_pct);
    assert_eq!(summary["alert_count"].as_u64(), Some(run.alert_count));
}

#[test]
fn concurrent_runs_with_different_databases_do_not_collide() {
    let env = TestEnv::new();
    let db_a = env.db_arg();
    let db_b = env.root.join("b.db").display().to_string();
    let spawn_run = |db: &str| {
        env.spawn_cli(&[
            "run",
            "--db",
            db,
            "--interval",
            "200ms",
            "--",
            "sh",
            "-c",
            "read procscope_release || true",
        ])
    };
    let mut run_a = spawn_run(&db_a);
    let mut run_b = spawn_run(&db_b);

    let socket_dir = env.socket_dir();
    let sockets = wait_for_socket_count(&socket_dir, 2);
    let names: Vec<_> = sockets
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_ne!(names[0], names[1]);

    let out_a = env.run_cli(&["mark", "only in database a", "--db", &db_a]);
    assert!(
        out_a.status.success(),
        "mark a failed: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    let out_b = env.run_cli(&["mark", "only in database b", "--db", &db_b]);
    assert!(
        out_b.status.success(),
        "mark b failed: {}",
        String::from_utf8_lossy(&out_b.stderr)
    );

    run_a.release_stdin();
    run_b.release_stdin();
    assert_eq!(run_a.wait().code(), Some(0));
    assert_eq!(run_b.wait().code(), Some(0));
    for name in &names {
        assert!(
            fs::symlink_metadata(socket_dir.join(name)).is_err(),
            "socket {name} was not cleaned"
        );
    }
    assert!(fs::symlink_metadata(socket_dir.join("current.sock")).is_err());

    let store_a = Store::open(&env.db).unwrap();
    let store_b = Store::open(env.root.join("b.db")).unwrap();
    let run_a_id = store_a.list_runs(&RunFilter::default()).unwrap()[0].id;
    let run_b_id = store_b.list_runs(&RunFilter::default()).unwrap()[0].id;
    assert_eq!(run_a_id, 1);
    assert_eq!(run_b_id, 1);
    let marks_a = store_a.events(run_a_id, &[EventKind::Mark]).unwrap();
    let marks_b = store_b.events(run_b_id, &[EventKind::Mark]).unwrap();
    assert_eq!(
        marks_a
            .iter()
            .map(|event| event.message.as_str())
            .collect::<Vec<_>>(),
        vec!["only in database a"]
    );
    assert_eq!(
        marks_b
            .iter()
            .map(|event| event.message.as_str())
            .collect::<Vec<_>>(),
        vec!["only in database b"]
    );
}

#[test]
fn run_spawn_failure_finalizes_run_and_cleans_socket() {
    let env = TestEnv::new();
    let db = env.db_arg();
    let output = env.run_cli(&["run", "--db", &db, "--", "/nonexistent/procscope-command"]);
    assert!(!output.status.success());

    let store = Store::open(&env.db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert!(
        run.ended_at_ms.is_some(),
        "failed spawn run must be finalized"
    );
    let summary = summary_json(&env.db, run.id);
    assert!(
        summary["error"]
            .as_str()
            .unwrap_or_default()
            .contains("failed to spawn"),
        "summary: {summary}"
    );

    let leftovers: Vec<_> = fs::read_dir(env.socket_dir())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name())
        .collect();
    assert!(leftovers.is_empty(), "sockets left behind: {leftovers:?}");
}
