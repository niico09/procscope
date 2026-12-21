import type {
  Event,
  EventKind,
  LogLine,
  LogStream,
  ProcessInfo,
  RunSummary,
} from '../api/types';

export interface RunFilters {
  app?: string;
  tag?: string;
  branch?: string;
  commit?: string;
  from_ms?: number | null;
  to_ms?: number | null;
}

function matchesSubstring(value: string | null, query: string | undefined): boolean {
  const normalizedQuery = query?.trim().toLowerCase();
  if (!normalizedQuery) {
    return true;
  }
  return value?.toLowerCase().includes(normalizedQuery) ?? false;
}

export function filterRuns(runs: RunSummary[], filters: RunFilters): RunSummary[] {
  const fromMs = filters.from_ms;
  const toMs = filters.to_ms;

  return runs.filter((run) => {
    const afterFrom =
      typeof fromMs !== 'number' || !Number.isFinite(fromMs) || run.started_at_ms >= fromMs;
    const beforeTo =
      typeof toMs !== 'number' || !Number.isFinite(toMs) || run.started_at_ms <= toMs;

    return (
      matchesSubstring(run.app, filters.app) &&
      matchesSubstring(run.tag, filters.tag) &&
      matchesSubstring(run.git_branch, filters.branch) &&
      matchesSubstring(run.git_commit, filters.commit) &&
      afterFrom &&
      beforeTo
    );
  });
}

function parseLocalDate(value: string | null | undefined): Date | null {
  const match = value?.trim().match(/^(\d{4})-(\d{2})-(\d{2})$/);
  if (!match) {
    return null;
  }

  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const date = new Date(0);
  date.setFullYear(year, month - 1, day);
  date.setHours(0, 0, 0, 0);

  if (date.getFullYear() !== year || date.getMonth() !== month - 1 || date.getDate() !== day) {
    return null;
  }
  return date;
}

export function dateRangeToMs(
  fromDate: string | null | undefined,
  toDate: string | null | undefined,
): { from_ms?: number; to_ms?: number } {
  const result: { from_ms?: number; to_ms?: number } = {};
  const from = parseLocalDate(fromDate);
  const to = parseLocalDate(toDate);

  if (from) {
    result.from_ms = from.getTime();
  }
  if (to) {
    to.setHours(23, 59, 59, 999);
    result.to_ms = to.getTime();
  }

  return result;
}

export function filterEvents(
  events: Event[],
  kinds: EventKind[] | null | undefined,
): Event[] {
  if (kinds == null) {
    return events.slice();
  }

  const acceptedKinds = new Set(kinds);
  return events.filter((event) => acceptedKinds.has(event.kind));
}

export function filterLogs(
  logs: LogLine[],
  filter: { stream?: LogStream | 'all'; q?: string },
): LogLine[] {
  const query = filter.q?.trim().toLowerCase() ?? '';
  return logs.filter((log) => {
    const streamMatches =
      filter.stream == null || filter.stream === 'all' || log.stream === filter.stream;
    return streamMatches && (!query || log.line.toLowerCase().includes(query));
  });
}

export function filterProcesses(processes: ProcessInfo[], query: string): ProcessInfo[] {
  const normalizedQuery = query.trim().toLowerCase();
  if (!normalizedQuery) {
    return processes.slice();
  }

  return processes.filter((process) =>
    [process.name, process.cmdline, String(process.pid)].some((value) =>
      value.toLowerCase().includes(normalizedQuery),
    ),
  );
}
