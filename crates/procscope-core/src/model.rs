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

impl RunMode {
    /// Every supported run mode.
    pub const ALL: [RunMode; 2] = [RunMode::Run, RunMode::Attach];

    /// String stored in SQLite and exposed by the JSON API.
    pub fn as_str(self) -> &'static str {
        match self {
            RunMode::Run => "run",
            RunMode::Attach => "attach",
        }
    }

    /// Parse the database representation of a run mode.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }
}

/// Summary row returned by the run list and detail endpoints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSummary {
    /// Database identifier.
    pub id: i64,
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
    /// Target exit code, when available.
    pub exit_code: Option<i32>,
    /// Maximum tree RSS in bytes across all samples.
    pub max_rss_bytes: Option<u64>,
    /// Maximum tree PSS in bytes across all samples.
    pub max_pss_bytes: Option<u64>,
    /// Maximum tree CPU percentage across all samples.
    pub max_cpu_pct: Option<f64>,
    /// Maximum tree GPU percentage across all samples.
    pub max_gpu_pct: Option<f64>,
    /// Maximum tree VRAM in bytes across all samples.
    pub max_vram_bytes: Option<u64>,
    /// Number of events of kind `spike_*` or `*_leak`.
    pub alert_count: u64,
}

/// Aggregated metadata for a process observed during a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    /// Process identifier.
    pub pid: i32,
    /// Parent process identifier last observed.
    pub ppid: i32,
    /// Short process name last observed.
    pub name: String,
    /// Command line last observed.
    pub cmdline: String,
    /// First sample timestamp relative to run start.
    pub first_seen_ms: u64,
    /// Last sample timestamp relative to run start.
    pub last_seen_ms: u64,
    /// Whether an `exit` event was recorded for this process.
    pub exited: bool,
}

/// Time series with one value per observed tick; unavailable metrics are `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Series {
    /// Milliseconds relative to run start.
    pub t_ms: Vec<u64>,
    /// Resident set size in bytes.
    pub rss_bytes: Vec<Option<u64>>,
    /// Proportional set size in bytes.
    pub pss_bytes: Vec<Option<u64>>,
    /// CPU percentage.
    pub cpu_pct: Vec<Option<f64>>,
    /// GPU utilization percentage.
    pub gpu_pct: Vec<Option<f64>>,
    /// VRAM used in bytes.
    pub vram_bytes: Vec<Option<u64>>,
    /// Thread count.
    pub threads: Vec<Option<u64>>,
    /// Open file descriptor count.
    pub fds: Vec<Option<u64>>,
}

impl Series {
    /// Append one observed row to every column of the series.
    #[allow(clippy::too_many_arguments)]
    pub fn push_row(
        &mut self,
        t_ms: u64,
        rss_bytes: u64,
        pss_bytes: u64,
        cpu_pct: f64,
        gpu_pct: Option<f64>,
        vram_bytes: Option<u64>,
        threads: u64,
        fds: u64,
    ) {
        self.t_ms.push(t_ms);
        self.rss_bytes.push(Some(rss_bytes));
        self.pss_bytes.push(Some(pss_bytes));
        self.cpu_pct.push(Some(cpu_pct));
        self.gpu_pct.push(gpu_pct);
        self.vram_bytes.push(vram_bytes);
        self.threads.push(Some(threads));
        self.fds.push(Some(fds));
    }
}

/// Time series for one process of a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessSeries {
    /// Process identifier.
    pub pid: i32,
    /// Process name last observed.
    pub name: String,
    /// Per-process metrics.
    pub series: Series,
}

/// Kinds of events stored for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// RAM spike.
    SpikeRam,
    /// CPU spike.
    SpikeCpu,
    /// GPU spike.
    SpikeGpu,
    /// Suspected memory leak.
    MemoryLeak,
    /// Suspected file descriptor leak.
    FdLeak,
    /// Suspected thread leak.
    ThreadLeak,
    /// Manual marker.
    Mark,
    /// Process entered the tracked tree.
    Spawn,
    /// Process exited or disappeared.
    Exit,
}

impl EventKind {
    /// Every event kind.
    pub const ALL: [EventKind; 9] = [
        EventKind::SpikeRam,
        EventKind::SpikeCpu,
        EventKind::SpikeGpu,
        EventKind::MemoryLeak,
        EventKind::FdLeak,
        EventKind::ThreadLeak,
        EventKind::Mark,
        EventKind::Spawn,
        EventKind::Exit,
    ];

    /// String stored in SQLite and exposed by the JSON API.
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::SpikeRam => "spike_ram",
            EventKind::SpikeCpu => "spike_cpu",
            EventKind::SpikeGpu => "spike_gpu",
            EventKind::MemoryLeak => "memory_leak",
            EventKind::FdLeak => "fd_leak",
            EventKind::ThreadLeak => "thread_leak",
            EventKind::Mark => "mark",
            EventKind::Spawn => "spawn",
            EventKind::Exit => "exit",
        }
    }

    /// Parse the database/API representation of an event kind.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// Whether this event contributes to `RunSummary::alert_count`.
    pub fn is_alert(self) -> bool {
        matches!(
            self,
            EventKind::SpikeRam
                | EventKind::SpikeCpu
                | EventKind::SpikeGpu
                | EventKind::MemoryLeak
                | EventKind::FdLeak
                | EventKind::ThreadLeak
        )
    }
}

/// Stored event belonging to a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Database identifier.
    pub id: i64,
    /// Event kind.
    pub kind: EventKind,
    /// Milliseconds relative to run start.
    pub t_ms: u64,
    /// Related process identifier, when applicable.
    pub pid: Option<i32>,
    /// Related process name, when applicable.
    pub process_name: Option<String>,
    /// Human-readable description.
    pub message: String,
    /// Optional numeric value (for example a slope or peak).
    pub value: Option<f64>,
    /// Arbitrary structured details stored as a JSON object.
    pub details: serde_json::Value,
}

/// Event to insert; the database assigns its identifier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEvent {
    /// Event kind.
    pub kind: EventKind,
    /// Milliseconds relative to run start.
    pub t_ms: u64,
    /// Related process identifier, when applicable.
    pub pid: Option<i32>,
    /// Related process name, when applicable.
    pub process_name: Option<String>,
    /// Human-readable description.
    pub message: String,
    /// Optional numeric value (for example a slope or peak).
    pub value: Option<f64>,
    /// Arbitrary structured details stored as a JSON object.
    pub details: serde_json::Value,
}

impl NewEvent {
    /// Create an event with an empty `details` object and no process/value.
    pub fn new(kind: EventKind, t_ms: u64, message: impl Into<String>) -> Self {
        Self {
            kind,
            t_ms,
            pid: None,
            process_name: None,
            message: message.into(),
            value: None,
            details: serde_json::json!({}),
        }
    }

    /// Attach the process responsible for the event.
    pub fn with_pid(mut self, pid: i32, process_name: Option<String>) -> Self {
        self.pid = Some(pid);
        self.process_name = process_name;
        self
    }

    /// Attach the numeric value of the event.
    pub fn with_value(mut self, value: Option<f64>) -> Self {
        self.value = value;
        self
    }

    /// Attach structured JSON details.
    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = details;
        self
    }
}

/// Output stream of a captured log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

impl LogStream {
    /// Every supported log stream.
    pub const ALL: [LogStream; 2] = [LogStream::Stdout, LogStream::Stderr];

    /// String stored in SQLite and exposed by the JSON API.
    pub fn as_str(self) -> &'static str {
        match self {
            LogStream::Stdout => "stdout",
            LogStream::Stderr => "stderr",
        }
    }

    /// Parse the database/API representation of a log stream.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|stream| stream.as_str() == value)
    }
}

/// Captured log line with its timestamp relative to run start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// Milliseconds relative to run start.
    pub t_ms: u64,
    /// Output stream.
    pub stream: LogStream,
    /// Process that wrote the line, when known.
    pub pid: Option<i32>,
    /// Line text without the trailing newline.
    pub line: String,
}

/// Metric row key in the `p50_p95_max` comparison table returned by
/// `procscope diff` and `/api/compare`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatMetric {
    /// Resident set size in bytes.
    RssBytes,
    /// Proportional set size in bytes.
    PssBytes,
    /// CPU percentage.
    CpuPct,
    /// GPU utilization percentage.
    GpuPct,
    /// VRAM used in bytes.
    VramBytes,
    /// Number of detected anomaly peaks.
    PeakCount,
}

impl StatMetric {
    /// Every metric row, in the stable table order.
    pub const ALL: [StatMetric; 6] = [
        StatMetric::RssBytes,
        StatMetric::PssBytes,
        StatMetric::CpuPct,
        StatMetric::GpuPct,
        StatMetric::VramBytes,
        StatMetric::PeakCount,
    ];

    /// String stored in JSON payloads and API responses.
    pub fn as_str(self) -> &'static str {
        match self {
            StatMetric::RssBytes => "rss_bytes",
            StatMetric::PssBytes => "pss_bytes",
            StatMetric::CpuPct => "cpu_pct",
            StatMetric::GpuPct => "gpu_pct",
            StatMetric::VramBytes => "vram_bytes",
            StatMetric::PeakCount => "peak_count",
        }
    }

    /// Parse the JSON/API representation of a metric row key.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|metric| metric.as_str() == value)
    }
}

/// Summary statistics (`p50`, `p95`, `max`) for one column of a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SeriesStats {
    /// Median (50th percentile), or `None` when the series has no values.
    pub p50: Option<f64>,
    /// 95th percentile, or `None` when the series has no values.
    pub p95: Option<f64>,
    /// Maximum observed value, or `None` when the series has no values.
    pub max: Option<f64>,
}

/// One row of the run A vs. run B comparison table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatRow {
    /// Metric represented by this row.
    pub metric: StatMetric,
    /// Run A statistics.
    pub a: SeriesStats,
    /// Run B statistics.
    pub b: SeriesStats,
    /// Percentage change `(b - a) / a * 100` for each statistic.
    pub delta_pct: SeriesStats,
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

    #[test]
    fn enum_string_helpers_match_serde_representation() {
        for mode in RunMode::ALL {
            let serialized = serde_json::to_value(mode).unwrap();
            assert_eq!(serialized, serde_json::json!(mode.as_str()));
            assert_eq!(RunMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(RunMode::parse("unknown"), None);

        for stream in LogStream::ALL {
            let serialized = serde_json::to_value(stream).unwrap();
            assert_eq!(serialized, serde_json::json!(stream.as_str()));
            assert_eq!(LogStream::parse(stream.as_str()), Some(stream));
        }
        assert_eq!(LogStream::parse("unknown"), None);

        for kind in EventKind::ALL {
            let serialized = serde_json::to_value(kind).unwrap();
            assert_eq!(serialized, serde_json::json!(kind.as_str()));
            assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
            assert_eq!(
                serde_json::from_value::<EventKind>(serialized).unwrap(),
                kind
            );
        }
        assert_eq!(EventKind::parse("unknown"), None);
    }

    #[test]
    fn event_kind_alert_predicate_matches_contract() {
        let alerts = [
            EventKind::SpikeRam,
            EventKind::SpikeCpu,
            EventKind::SpikeGpu,
            EventKind::MemoryLeak,
            EventKind::FdLeak,
            EventKind::ThreadLeak,
        ];
        for kind in EventKind::ALL {
            assert_eq!(kind.is_alert(), alerts.contains(&kind), "{kind:?}");
        }
        assert_eq!(
            EventKind::ALL.iter().filter(|kind| kind.is_alert()).count(),
            6
        );
    }
}
