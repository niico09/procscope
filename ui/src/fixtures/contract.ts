// Contract fixtures for the procscope local HTTP API v1.
// Used by tests and documented in ui/README.md; every shape mirrors ui/src/api/types.ts.

import type {
  ApiErrorBody,
  CompareResponse,
  Event,
  LogLine,
  ProcessInfo,
  ProcessSamplesResponse,
  RunDetail,
  RunSummary,
  Series,
  StatRow,
} from '../api/types';

export const MIB = 1024 * 1024;
export const GIB = 1024 * MIB;

/** 2023-11-14T22:13:20.000Z — stable anchor for fixture timestamps. */
export const BASE_TS = 1_700_000_000_000;
export const DAY_MS = 86_400_000;

export const fixtureRuns: RunSummary[] = [
  {
    id: 1,
    app: 'firefox',
    command: ['firefox', '--new-instance'],
    tag: 'after',
    git_branch: 'main',
    git_commit: 'abc1234',
    mode: 'run',
    interval_ms: 250,
    started_at_ms: BASE_TS,
    ended_at_ms: BASE_TS + 30_000,
    exit_code: 0,
    max_rss_bytes: 536_870_912,
    max_pss_bytes: 419_430_400,
    max_cpu_pct: 145.2,
    max_gpu_pct: 62.5,
    max_vram_bytes: GIB,
    alert_count: 3,
  },
  {
    id: 2,
    app: 'firefox',
    command: ['firefox'],
    tag: 'before',
    git_branch: 'main',
    git_commit: 'def5678',
    mode: 'run',
    interval_ms: 250,
    started_at_ms: BASE_TS - DAY_MS,
    ended_at_ms: BASE_TS - DAY_MS + 30_000,
    exit_code: 0,
    max_rss_bytes: 402_653_184,
    max_pss_bytes: 314_572_800,
    max_cpu_pct: 120,
    max_gpu_pct: 55,
    max_vram_bytes: 768 * MIB,
    alert_count: 1,
  },
  {
    id: 3,
    app: 'godot',
    command: ['godot', '--path', 'project'],
    tag: null,
    git_branch: 'feature/level',
    git_commit: '999ffff',
    mode: 'attach',
    interval_ms: 500,
    started_at_ms: BASE_TS - 2 * DAY_MS,
    ended_at_ms: null,
    exit_code: null,
    max_rss_bytes: 200 * MIB,
    max_pss_bytes: 150 * MIB,
    max_cpu_pct: 80.5,
    max_gpu_pct: null,
    max_vram_bytes: null,
    alert_count: 0,
  },
  {
    id: 4,
    app: 'Electron App',
    command: ['electron', '.'],
    tag: 'release',
    git_branch: 'release/1.0',
    git_commit: 'aaa1111',
    mode: 'run',
    interval_ms: 250,
    started_at_ms: BASE_TS - 3 * DAY_MS,
    ended_at_ms: BASE_TS - 3 * DAY_MS + 12_500,
    exit_code: 1,
    max_rss_bytes: 320 * MIB,
    max_pss_bytes: 280 * MIB,
    max_cpu_pct: 95.4,
    max_gpu_pct: 30,
    max_vram_bytes: 512 * MIB,
    alert_count: 2,
  },
];

export const fixtureProcesses: ProcessInfo[] = [
  {
    pid: 100,
    ppid: 1,
    name: 'firefox',
    cmdline: '/usr/bin/firefox --new-instance',
    first_seen_ms: 0,
    last_seen_ms: 1200,
    exited: false,
  },
  {
    pid: 101,
    ppid: 100,
    name: 'Web Content',
    cmdline: '/usr/lib/firefox/firefox -contentproc',
    first_seen_ms: 250,
    last_seen_ms: 1000,
    exited: true,
  },
];

/** Tree totals per tick (250 ms interval, includes null samples). */
export const fixtureSeries: Series = {
  t_ms: [0, 250, 500, 750, 1000],
  rss_bytes: [100 * MIB, 110 * MIB, null, 120 * MIB, 130 * MIB],
  pss_bytes: [80 * MIB, 88 * MIB, 95 * MIB, 90 * MIB, 100 * MIB],
  cpu_pct: [10.5, 25, 145.2, 40, 30],
  gpu_pct: [10, null, 62.5, 15, 12],
  vram_bytes: [256 * MIB, 300 * MIB, 400 * MIB, 320 * MIB, 350 * MIB],
  threads: [4, 5, 6, 6, 5],
  fds: [20, 22, 30, 28, 26],
};

/** Run B with a different length and interval (500 ms). */
export const fixtureSeriesB: Series = {
  t_ms: [0, 500, 1000],
  rss_bytes: [90 * MIB, 110 * MIB, 140 * MIB],
  pss_bytes: [70 * MIB, 90 * MIB, 100 * MIB],
  cpu_pct: [12, 100, 25],
  gpu_pct: [8, 50, 10],
  vram_bytes: [200 * MIB, 350 * MIB, 300 * MIB],
  threads: [4, 5, 6],
  fds: [18, 20, 24],
};

/** Run with no supported GPU: every GPU/VRAM sample is null. */
export const fixtureSeriesNoGpu: Series = {
  t_ms: [0, 500, 1000],
  rss_bytes: [100 * MIB, 150 * MIB, 200 * MIB],
  pss_bytes: [80 * MIB, 120 * MIB, 150 * MIB],
  cpu_pct: [20, 40, 80.5],
  gpu_pct: [null, null, null],
  vram_bytes: [null, null, null],
  threads: [3, 4, 5],
  fds: [10, 12, 14],
};

/** Per-subprocess samples: pid 100 at 250 ms, pid 101 at 500 ms. */
export const fixtureProcessSamples: ProcessSamplesResponse = {
  processes: [
    {
      pid: 100,
      name: 'firefox',
      series: {
        t_ms: [0, 250, 500, 750, 1000],
        rss_bytes: [60 * MIB, 70 * MIB, 75 * MIB, 80 * MIB, 90 * MIB],
        pss_bytes: [50 * MIB, 58 * MIB, 62 * MIB, 66 * MIB, 72 * MIB],
        cpu_pct: [5, 15, 80, 20, 10],
        gpu_pct: [5, 10, 30, 8, 6],
        vram_bytes: [128 * MIB, 150 * MIB, 200 * MIB, 160 * MIB, 170 * MIB],
        threads: [2, 3, 4, 4, 3],
        fds: [12, 14, 18, 16, 15],
      },
    },
    {
      pid: 101,
      name: 'Web Content',
      series: {
        t_ms: [0, 500, 1000],
        rss_bytes: [30 * MIB, 50 * MIB, 60 * MIB],
        pss_bytes: [25 * MIB, 40 * MIB, 45 * MIB],
        cpu_pct: [2, 45, 12],
        gpu_pct: [1, 20, 4],
        vram_bytes: [64 * MIB, 128 * MIB, 96 * MIB],
        threads: [1, 2, 2],
        fds: [5, 8, 9],
      },
    },
  ],
};

export const fixtureEvents: Event[] = [
  {
    id: 4,
    kind: 'spawn',
    t_ms: 250,
    pid: 101,
    process_name: 'Web Content',
    message: 'spawned',
    value: null,
    details: {},
  },
  {
    id: 3,
    kind: 'mark',
    t_ms: 450,
    pid: null,
    process_name: null,
    message: 'opened inventory screen',
    value: null,
    details: {},
  },
  {
    id: 1,
    kind: 'spike_ram',
    t_ms: 500,
    pid: 101,
    process_name: 'Web Content',
    message: 'RSS spike detected',
    value: 110 * MIB,
    details: { pct: 45 },
  },
  {
    id: 7,
    kind: 'spike_cpu',
    t_ms: 600,
    pid: 100,
    process_name: 'firefox',
    message: 'CPU spike detected',
    value: 145.2,
    details: { pct: 60 },
  },
  {
    id: 8,
    kind: 'spike_gpu',
    t_ms: 650,
    pid: 100,
    process_name: 'firefox',
    message: 'GPU spike detected',
    value: 62.5,
    details: { pct: 50 },
  },
  {
    id: 2,
    kind: 'memory_leak',
    t_ms: 750,
    pid: 100,
    process_name: 'firefox',
    message: 'Suspected memory leak',
    value: 1.25,
    details: { slope_mb_per_min: 1.25 },
  },
  {
    id: 6,
    kind: 'fd_leak',
    t_ms: 800,
    pid: 100,
    process_name: 'firefox',
    message: 'FD leak suspected',
    value: 30,
    details: {},
  },
  {
    id: 9,
    kind: 'thread_leak',
    t_ms: 850,
    pid: 100,
    process_name: 'firefox',
    message: 'Thread leak suspected',
    value: 6,
    details: {},
  },
  {
    id: 5,
    kind: 'exit',
    t_ms: 900,
    pid: 101,
    process_name: 'Web Content',
    message: 'exited',
    value: null,
    details: {},
  },
];

export const fixtureLogs: LogLine[] = [
  { t_ms: 0, stream: 'stdout', pid: 100, line: 'boot complete' },
  { t_ms: 400, stream: 'stdout', pid: 100, line: 'opening inventory' },
  { t_ms: 495, stream: 'stderr', pid: 101, line: 'Warning: GPU memory high' },
  { t_ms: 510, stream: 'stderr', pid: 101, line: 'ERROR: texture cache overflow' },
  { t_ms: 900, stream: 'stdout', pid: 100, line: 'shutdown' },
];

export const fixtureStatTable: StatRow[] = [
  {
    metric: 'rss_bytes',
    a: { p50: 110 * MIB, p95: 125 * MIB, max: 130 * MIB },
    b: { p50: 110 * MIB, p95: 135 * MIB, max: 140 * MIB },
    delta_pct: { p50: 0, p95: 8, max: 7.69 },
  },
  {
    metric: 'pss_bytes',
    a: { p50: 90 * MIB, p95: 98 * MIB, max: 100 * MIB },
    b: { p50: 90 * MIB, p95: 95 * MIB, max: 100 * MIB },
    delta_pct: { p50: 0, p95: -3.06, max: 0 },
  },
  {
    metric: 'cpu_pct',
    a: { p50: 30, p95: 120, max: 145.2 },
    b: { p50: 25, p95: 80, max: 100 },
    delta_pct: { p50: -16.67, p95: -33.33, max: -31.13 },
  },
  {
    metric: 'gpu_pct',
    a: { p50: 15, p95: 50, max: 62.5 },
    b: { p50: null, p95: null, max: null },
    delta_pct: { p50: null, p95: null, max: null },
  },
  {
    metric: 'vram_bytes',
    a: { p50: 320 * MIB, p95: 390 * MIB, max: 400 * MIB },
    b: { p50: 300 * MIB, p95: 340 * MIB, max: 350 * MIB },
    delta_pct: { p50: -6.25, p95: -12.82, max: -12.5 },
  },
  {
    metric: 'peak_count',
    a: { p50: 2, p95: 3, max: 3 },
    b: { p50: 2, p95: 2, max: 2 },
    delta_pct: { p50: 0, p95: -33.33, max: -33.33 },
  },
];

export const fixtureRunDetail: RunDetail = {
  run: fixtureRuns[0],
  processes: fixtureProcesses,
};

export const fixtureCompare: CompareResponse = {
  a: { run: fixtureRuns[0], samples: fixtureSeries },
  b: { run: fixtureRuns[1], samples: fixtureSeriesB },
  table: fixtureStatTable,
};

export const fixtureNotFoundError: ApiErrorBody = {
  error: { code: 'not_found', message: 'run 999 not found' },
};

export const fixtureBadRequestError: ApiErrorBody = {
  error: { code: 'bad_request', message: 'invalid query parameter' },
};
