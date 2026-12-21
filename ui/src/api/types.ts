// TypeScript mirror of the procscope local HTTP API v1 contract.
// Keep this file in sync with docs/plan.md and the backend contract.

export type RunMode = 'run' | 'attach';

export type RunSummary = {
  id: number;
  app: string;
  command: string[];
  tag: string | null;
  git_branch: string | null;
  git_commit: string | null;
  mode: RunMode;
  interval_ms: number;
  started_at_ms: number;
  ended_at_ms: number | null;
  exit_code: number | null;
  max_rss_bytes: number | null;
  max_pss_bytes: number | null;
  max_cpu_pct: number | null;
  max_gpu_pct: number | null;
  max_vram_bytes: number | null;
  alert_count: number;
};

export type ProcessInfo = {
  pid: number;
  ppid: number;
  name: string;
  cmdline: string;
  first_seen_ms: number;
  last_seen_ms: number;
  exited: boolean;
};

export type Series = {
  t_ms: number[];
  rss_bytes: (number | null)[];
  pss_bytes: (number | null)[];
  cpu_pct: (number | null)[];
  gpu_pct: (number | null)[];
  vram_bytes: (number | null)[];
  threads: (number | null)[];
  fds: (number | null)[];
};

export type EventKind =
  | 'spike_ram'
  | 'spike_cpu'
  | 'spike_gpu'
  | 'memory_leak'
  | 'fd_leak'
  | 'thread_leak'
  | 'mark'
  | 'spawn'
  | 'exit';

export type Event = {
  id: number;
  kind: EventKind;
  t_ms: number;
  pid: number | null;
  process_name: string | null;
  message: string;
  value: number | null;
  details: Record<string, unknown>;
};

export type LogStream = 'stdout' | 'stderr';

export type LogLine = {
  t_ms: number;
  stream: LogStream;
  pid: number | null;
  line: string;
};

export type MetricKey =
  | 'rss_bytes'
  | 'pss_bytes'
  | 'cpu_pct'
  | 'gpu_pct'
  | 'vram_bytes'
  | 'peak_count';

export type SeriesMetricKey = Exclude<MetricKey, 'peak_count'>;

export type StatValues = {
  p50: number | null;
  p95: number | null;
  max: number | null;
};

export type StatRow = {
  metric: MetricKey;
  a: StatValues;
  b: StatValues;
  delta_pct: StatValues;
};

export type ApiErrorCode = 'bad_request' | 'not_found' | 'internal';

export type ApiErrorBody = {
  error: {
    code: ApiErrorCode;
    message: string;
  };
};

export type RunDetail = {
  run: RunSummary;
  processes: ProcessInfo[];
};

export type ProcessSeries = {
  pid: number;
  name: string;
  series: Series;
};

export type ProcessSamplesResponse = {
  processes: ProcessSeries[];
};

export type CompareSide = {
  run: RunSummary;
  samples: Series;
};

export type CompareResponse = {
  a: CompareSide;
  b: CompareSide;
  table: StatRow[];
};

export type RunsQuery = {
  app?: string;
  tag?: string;
  branch?: string;
  commit?: string;
  from_ms?: number;
  to_ms?: number;
  limit?: number;
};

export type LogsQuery = {
  from_ms?: number;
  to_ms?: number;
  stream?: LogStream;
  q?: string;
  limit?: number;
};

export type RunExport = Record<string, unknown>;
