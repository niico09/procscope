use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use procscope_core::model::{EventKind, LogStream, RunMode};
use procscope_core::store::{LogFilter, RunFilter, Store};
use tempfile::tempdir;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_procscope")
}

fn db_arg(path: &Path) -> String {
    path.display().to_string()
}

fn seed_git_repo(root: &Path, branch: &str, commit: &str) {
    let git = root.join(".git");
    fs::create_dir_all(git.join("refs/heads").join(branch).parent().unwrap()).unwrap();
    fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
    fs::write(git.join("refs/heads").join(branch), format!("{commit}\n")).unwrap();
}

#[test]
fn run_captures_tree_logs_and_exit_code() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("sessions.db");
    let script = "sleep 0.6 & sleep 0.6 & echo hi; echo err 1>&2; wait";
    let output = Command::new(binary())
        .args([
            "run",
            "--db",
            &db_arg(&db),
            "--interval",
            "200ms",
            "--",
            "sh",
            "-c",
            script,
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("hi"), "stdout missing hi: {stdout:?}");
    assert!(stderr.contains("err"), "stderr missing err: {stderr:?}");

    let store = Store::open(&db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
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

    let exported = Command::new(binary())
        .args(["export", &run.id.to_string(), "--db", &db_arg(&db)])
        .output()
        .unwrap();
    assert!(exported.status.success());
    let document: serde_json::Value = serde_json::from_slice(&exported.stdout).unwrap();
    assert_eq!(document["run"]["id"], run.id);
    assert_eq!(document["schema_version"], 1);

    let out_path = dir.path().join("export.json");
    let exported_file = Command::new(binary())
        .args([
            "export",
            &run.id.to_string(),
            "--out",
            &out_path.display().to_string(),
            "--db",
            &db_arg(&db),
        ])
        .output()
        .unwrap();
    assert!(exported_file.status.success());
    let file_doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(file_doc["run"]["id"], run.id);
}

#[test]
fn run_propagates_nonzero_exit_code() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("sessions.db");
    let output = Command::new(binary())
        .args([
            "run",
            "--db",
            &db_arg(&db),
            "--interval",
            "200ms",
            "--",
            "sh",
            "-c",
            "exit 7",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));

    let store = Store::open(&db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].exit_code, Some(7));
}

#[test]
fn out_of_range_interval_is_rejected() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("sessions.db");
    for bad in ["100ms", "199ms", "501ms", "1s"] {
        let output = Command::new(binary())
            .args(["run", "--db", &db_arg(&db), "--interval", bad, "--", "true"])
            .output()
            .unwrap();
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
    let dir = tempdir().unwrap();
    let repo = dir.path().join("repo");
    let commit = "0123456789abcdef0123456789abcdef01234567";
    seed_git_repo(&repo, "feature/demo", commit);
    let db = dir.path().join("sessions.db");
    let output = Command::new(binary())
        .current_dir(&repo)
        .args([
            "run",
            "--db",
            &db_arg(&db),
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

    let store = Store::open(&db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].git_branch.as_deref(), Some("feature/demo"));
    assert_eq!(runs[0].git_commit.as_deref(), Some(commit));
}

#[test]
fn attach_by_pid_and_name_follows_root() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("sessions.db");

    let mut target = Command::new("sh")
        .args(["-c", "sleep 0.7; true"])
        .spawn()
        .unwrap();
    let target_pid = target.id();
    let output = Command::new(binary())
        .args([
            "attach",
            "--pid",
            &target_pid.to_string(),
            "--db",
            &db_arg(&db),
            "--interval",
            "200ms",
        ])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(target.wait().unwrap().success());

    let store = Store::open(&db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    let run = runs.last().unwrap();
    assert_eq!(run.mode, RunMode::Attach);
    assert_eq!(run.app, "sh");
    assert!(!store.tree_series(run.id).unwrap().t_ms.is_empty());
    let processes = store.run_processes(run.id).unwrap();
    assert!(!processes.is_empty());

    let marker = format!(
        "procscope-name-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    use std::os::unix::process::CommandExt;
    let mut named = Command::new("sleep")
        .arg("0.6")
        .arg0(&marker)
        .spawn()
        .unwrap();
    let named_pid = named.id();
    let named_output = Command::new(binary())
        .args([
            "attach",
            "--name",
            &marker,
            "--db",
            &db_arg(&db),
            "--interval",
            "200ms",
        ])
        .output()
        .unwrap();
    assert_eq!(
        named_output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&named_output.stderr)
    );
    assert!(named.wait().unwrap().success());

    let store = Store::open(&db).unwrap();
    let runs = store.list_runs(&RunFilter::default()).unwrap();
    let named_run = runs.first().unwrap();
    assert_eq!(named_run.mode, RunMode::Attach);
    assert_eq!(named_run.app, "sleep");
    let processes = store.run_processes(named_run.id).unwrap();
    assert!(
        processes
            .iter()
            .any(|process| process.pid == named_pid as i32),
        "expected pid {named_pid} in {processes:?}"
    );
}
