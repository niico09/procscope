import { describe, expect, it } from 'vitest';
import {
  BASE_TS,
  DAY_MS,
  fixtureEvents,
  fixtureLogs,
  fixtureProcesses,
  fixtureRuns,
} from '../src/fixtures/contract';
import {
  dateRangeToMs,
  filterEvents,
  filterLogs,
  filterProcesses,
  filterRuns,
} from '../src/lib/filters';

describe('filterRuns', () => {
  it('matches app, tag, branch, and commit by trimmed case-insensitive substring', () => {
    expect(filterRuns(fixtureRuns, { app: ' FIRE ' }).map((run) => run.id)).toEqual([1, 2]);
    expect(filterRuns(fixtureRuns, { tag: 'BEFORE' }).map((run) => run.id)).toEqual([2]);
    expect(filterRuns(fixtureRuns, { branch: 'level' }).map((run) => run.id)).toEqual([3]);
    expect(filterRuns(fixtureRuns, { commit: 'AbC' }).map((run) => run.id)).toEqual([1]);
  });

  it('ignores empty filters and never matches a non-empty tag filter against null', () => {
    const result = filterRuns(fixtureRuns, { app: '  ', tag: '\t' });
    expect(result).toEqual(fixtureRuns);
    expect(result).not.toBe(fixtureRuns);

    expect(filterRuns(fixtureRuns, { tag: 'after' }).map((run) => run.id)).toEqual([1]);
    expect(filterRuns(fixtureRuns, { tag: 'e' }).map((run) => run.id)).toEqual([1, 2, 4]);
  });

  it('applies inclusive from_ms and to_ms bounds', () => {
    expect(
      filterRuns(fixtureRuns, { from_ms: BASE_TS - DAY_MS, to_ms: BASE_TS }).map(
        (run) => run.id,
      ),
    ).toEqual([1, 2]);
    expect(filterRuns(fixtureRuns, { from_ms: BASE_TS }).map((run) => run.id)).toEqual([1]);
    expect(
      filterRuns(fixtureRuns, { to_ms: BASE_TS - 2 * DAY_MS }).map((run) => run.id),
    ).toEqual([3, 4]);
  });

  it('ignores null and non-finite date bounds', () => {
    expect(
      filterRuns(fixtureRuns, { from_ms: null, to_ms: Number.NaN }),
    ).toEqual(fixtureRuns);
  });

  it('combines all filters while preserving run order', () => {
    const result = filterRuns(fixtureRuns, {
      app: 'fire',
      tag: 'bef',
      branch: 'mai',
      commit: '567',
      from_ms: BASE_TS - DAY_MS,
      to_ms: BASE_TS - DAY_MS,
    });

    expect(result.map((run) => run.id)).toEqual([2]);
  });
});

describe('dateRangeToMs', () => {
  it('uses local start and end of day for YYYY-MM-DD dates', () => {
    expect(dateRangeToMs('2023-11-14', '2023-11-14')).toEqual({
      from_ms: new Date(2023, 10, 14, 0, 0, 0, 0).getTime(),
      to_ms: new Date(2023, 10, 14, 23, 59, 59, 999).getTime(),
    });
  });

  it('omits missing, empty, malformed, and impossible dates independently', () => {
    expect(dateRangeToMs(null, undefined)).toEqual({});
    expect(dateRangeToMs('', '   ')).toEqual({});
    expect(dateRangeToMs('2023-2-14', 'not-a-date')).toEqual({});
    expect(dateRangeToMs('2023-02-30', '2023-11-14')).toEqual({
      to_ms: new Date(2023, 10, 14, 23, 59, 59, 999).getTime(),
    });
    expect(dateRangeToMs('2023-11-14', '2023-02-30')).toEqual({
      from_ms: new Date(2023, 10, 14, 0, 0, 0, 0).getTime(),
    });
  });
});

describe('filterEvents', () => {
  it.each([null, undefined])('returns all events in a new array for %s kinds', (kinds) => {
    const result = filterEvents(fixtureEvents, kinds);
    expect(result).toEqual(fixtureEvents);
    expect(result).not.toBe(fixtureEvents);
  });

  it('returns no events for an empty kind selection', () => {
    expect(filterEvents(fixtureEvents, [])).toEqual([]);
  });

  it('keeps only listed kinds in their original order', () => {
    expect(filterEvents(fixtureEvents, ['exit', 'spike_ram']).map((event) => event.id)).toEqual([
      1, 5,
    ]);
  });
});

describe('filterLogs', () => {
  it('filters by exact stream unless stream is all or undefined', () => {
    expect(filterLogs(fixtureLogs, { stream: 'stderr' }).map((log) => log.t_ms)).toEqual([
      495, 510,
    ]);
    expect(filterLogs(fixtureLogs, { stream: 'all' })).toEqual(fixtureLogs);
    expect(filterLogs(fixtureLogs, {})).toEqual(fixtureLogs);
  });

  it('filters line text by trimmed case-insensitive substring', () => {
    expect(filterLogs(fixtureLogs, { q: ' gpu MEMORY ' }).map((log) => log.t_ms)).toEqual([
      495,
    ]);
    expect(filterLogs(fixtureLogs, { q: '   ' })).toEqual(fixtureLogs);
  });

  it('combines stream and text filters', () => {
    expect(
      filterLogs(fixtureLogs, { stream: 'stderr', q: 'ERROR' }).map((log) => log.t_ms),
    ).toEqual([510]);
    expect(filterLogs(fixtureLogs, { stream: 'stderr', q: 'boot' })).toEqual([]);
  });
});

describe('filterProcesses', () => {
  it('matches name, cmdline, or pid case-insensitively', () => {
    expect(filterProcesses(fixtureProcesses, ' web ').map((process) => process.pid)).toEqual([
      101,
    ]);
    expect(filterProcesses(fixtureProcesses, 'CONTENTPROC').map((process) => process.pid)).toEqual([
      101,
    ]);
    expect(filterProcesses(fixtureProcesses, '100').map((process) => process.pid)).toEqual([
      100,
    ]);
  });

  it('returns all processes in order for an empty query', () => {
    const result = filterProcesses(fixtureProcesses, '  ');
    expect(result).toEqual(fixtureProcesses);
    expect(result).not.toBe(fixtureProcesses);
  });
});
