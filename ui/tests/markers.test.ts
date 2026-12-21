import { describe, expect, it } from 'vitest';
import type { EventKind } from '../src/api/types';
import { fixtureEvents } from '../src/fixtures/contract';
import {
  filterMarkerEvents,
  findMarkerAt,
  isMarkerKind,
  MARKER_LOG_WINDOW_MS,
  markerLogWindow,
} from '../src/lib/markers';

describe('isMarkerKind', () => {
  it.each([
    ['spike_ram', true],
    ['spike_cpu', true],
    ['spike_gpu', true],
    ['memory_leak', true],
    ['fd_leak', true],
    ['thread_leak', true],
    ['mark', true],
    ['spawn', false],
    ['exit', false],
  ] as [EventKind, boolean][])('classifies %s as %s', (kind, expected) => {
    expect(isMarkerKind(kind)).toBe(expected);
  });
});

describe('filterMarkerEvents', () => {
  it('keeps marker kinds only and returns a new array sorted by timestamp', () => {
    const input = [...fixtureEvents].reverse();
    const originalOrder = input.map((event) => event.id);
    const result = filterMarkerEvents(input);

    expect(result.map((event) => event.id)).toEqual([3, 1, 7, 8, 2, 6, 9]);
    expect(result.every((event) => isMarkerKind(event.kind))).toBe(true);
    expect(result).not.toBe(input);
    expect(input.map((event) => event.id)).toEqual(originalOrder);
  });
});

describe('markerLogWindow', () => {
  it('uses a ±3 second window by default', () => {
    expect(MARKER_LOG_WINDOW_MS).toBe(3000);
    expect(markerLogWindow(10_000)).toEqual({ from_ms: 7000, to_ms: 13_000 });
  });

  it('clamps the lower bound to zero', () => {
    expect(markerLogWindow(1000)).toEqual({ from_ms: 0, to_ms: 4000 });
  });

  it('supports a custom window', () => {
    expect(markerLogWindow(1000, 500)).toEqual({ from_ms: 500, to_ms: 1500 });
  });
});

describe('findMarkerAt', () => {
  const markers = [
    { t_ms: 1000, label: 'first' },
    { t_ms: 1070, label: 'nearest' },
    { t_ms: 2000, label: 'last' },
  ];

  it('returns the nearest marker within tolerance', () => {
    expect(findMarkerAt(markers, 1040, 50)).toEqual({ t_ms: 1070, label: 'nearest' });
  });

  it('includes markers exactly at the tolerance boundary', () => {
    expect(findMarkerAt(markers, 1050, 20)?.label).toBe('nearest');
  });

  it('breaks equal-distance ties by the smaller timestamp', () => {
    const tied = [
      { t_ms: 1020, label: 'later' },
      { t_ms: 1000, label: 'earlier' },
    ];
    expect(findMarkerAt(tied, 1010, 10)?.label).toBe('earlier');
  });

  it('returns null when no marker is within tolerance', () => {
    expect(findMarkerAt(markers, 1500, 100)).toBeNull();
    expect(findMarkerAt([], 1000, 10)).toBeNull();
  });
});
