//! Domain types shared by the collector, storage, anomaly engine and API.

use serde::{Deserialize, Serialize};

/// Metrics collected for a single process on one sampling tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessSample {
    /// Process identifier.
    pub pid: i32,
    /// Parent process identifier reported by `/proc/<pid>/stat`.
    pub ppid: i32,
    /// Short process name (`comm`), which may contain spaces and parentheses.
    pub name: String,
    /// Full command line joined with spaces (empty for kernel threads/zombies).
    pub cmdline: String,
    /// CPU usage percentage consistent with `top` (100% = one core).
    pub cpu_pct: f64,
    /// Resident set size in bytes.
    pub rss_bytes: u64,
    /// Proportional set size in bytes, falling back to RSS when unavailable.
    pub pss_bytes: u64,
    /// Number of threads.
    pub threads: u32,
    /// Number of open file descriptors.
    pub fds: u32,
    /// GPU utilization percentage, when a GPU backend reports it.
    pub gpu_pct: Option<f64>,
    /// VRAM used in bytes, when a GPU backend reports it.
    pub vram_bytes: Option<u64>,
}

/// Aggregated metrics for the whole process tree on one sampling tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeSample {
    /// Milliseconds relative to the run start.
    pub t_ms: u64,
    /// Total resident set size in bytes.
    pub rss_bytes: u64,
    /// Total proportional set size in bytes.
    pub pss_bytes: u64,
    /// Total CPU usage percentage across the tree.
    pub cpu_pct: f64,
    /// Total GPU utilization percentage, when available.
    pub gpu_pct: Option<f64>,
    /// Total VRAM used in bytes, when available.
    pub vram_bytes: Option<u64>,
    /// Total number of threads in the tree.
    pub threads: u64,
    /// Total number of open file descriptors in the tree.
    pub fds: u64,
}

/// Output stream of a captured application log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// Timestamped line captured from the profiled application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// Milliseconds relative to the run start.
    pub t_ms: u64,
    /// Whether the line came from stdout or stderr.
    pub stream: LogStream,
    /// Process that emitted the line, when known.
    pub pid: Option<i32>,
    /// Text of the line without the trailing newline.
    pub line: String,
}

/// Process tree membership change detected between two scans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessEvent {
    /// A process entered the tracked tree.
    Spawn {
        /// Process identifier.
        pid: i32,
        /// Parent process identifier at spawn time.
        ppid: i32,
        /// Short process name (`comm`).
        name: String,
    },
    /// A previously tracked process disappeared or exited.
    Exit {
        /// Process identifier.
        pid: i32,
        /// Short process name (`comm`) last seen for this process.
        name: String,
    },
}

/// Whether a run launched its target or attached to an existing process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    Run,
    Attach,
}

/// Metadata describing a recorded or live run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunMeta {
    /// Database identifier, absent until the run is persisted.
    pub id: Option<i64>,
    /// Application name (executable basename or attached process name).
    pub app: String,
    /// Command and arguments used to launch or identify the target.
    pub command: Vec<String>,
    /// Optional user-provided label.
    pub tag: Option<String>,
    /// Git branch at run start, when available.
    pub git_branch: Option<String>,
    /// Git commit at run start, when available.
    pub git_commit: Option<String>,
    /// Launch or attach mode.
    pub mode: RunMode,
    /// Sampling interval in milliseconds.
    pub interval_ms: u64,
    /// Unix epoch milliseconds when the run started.
    pub started_at_ms: u64,
    /// Unix epoch milliseconds when the run ended.
    pub ended_at_ms: Option<u64>,
    /// Target exit code, when the run launched the target and it exited.
    pub exit_code: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_and_tree_samples_roundtrip_json() {
        let sample = ProcessSample {
            pid: 42,
            ppid: 1,
            name: "web (renderer)".to_string(),
            cmdline: "web --renderer".to_string(),
            cpu_pct: 12.5,
            rss_bytes: 1024,
            pss_bytes: 512,
            threads: 4,
            fds: 7,
            gpu_pct: None,
            vram_bytes: None,
        };
        let json = serde_json::to_string(&sample).unwrap();
        assert!(json.contains("\"gpu_pct\":null"));
        assert_eq!(
            serde_json::from_str::<ProcessSample>(&json).unwrap(),
            sample
        );

        let tree = TreeSample {
            t_ms: 250,
            rss_bytes: 2048,
            pss_bytes: 1024,
            cpu_pct: 25.0,
            gpu_pct: Some(30.0),
            vram_bytes: Some(4096),
            threads: 8,
            fds: 14,
        };
        let json = serde_json::to_string(&tree).unwrap();
        assert_eq!(serde_json::from_str::<TreeSample>(&json).unwrap(), tree);
    }

    #[test]
    fn process_events_and_run_meta_roundtrip_json() {
        let spawn = ProcessEvent::Spawn {
            pid: 10,
            ppid: 5,
            name: "child".to_string(),
        };
        let spawn_json = serde_json::to_value(&spawn).unwrap();
        assert_eq!(spawn_json["kind"], "spawn");
        assert_eq!(
            serde_json::from_value::<ProcessEvent>(spawn_json).unwrap(),
            spawn
        );

        let exit = ProcessEvent::Exit {
            pid: 10,
            name: "child".to_string(),
        };
        let exit_json = serde_json::to_value(&exit).unwrap();
        assert_eq!(exit_json["kind"], "exit");
        assert_eq!(
            serde_json::from_value::<ProcessEvent>(exit_json).unwrap(),
            exit
        );

        let meta = RunMeta {
            id: Some(3),
            app: "web".to_string(),
            command: vec!["web".to_string(), "--dev".to_string()],
            tag: Some("baseline".to_string()),
            git_branch: Some("main".to_string()),
            git_commit: Some("abc123".to_string()),
            mode: RunMode::Run,
            interval_ms: 250,
            started_at_ms: 1_700_000_000_000,
            ended_at_ms: None,
            exit_code: None,
        };
        let json = serde_json::to_string(&meta).unwrap();
        assert!(json.contains("\"mode\":\"run\""));
        assert_eq!(serde_json::from_str::<RunMeta>(&json).unwrap(), meta);
    }
}
