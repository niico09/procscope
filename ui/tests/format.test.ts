import { describe, expect, it } from 'vitest';
import { BASE_TS, GIB, MIB } from '../src/fixtures/contract';
import {
  formatBytes,
  formatDateTime,
  formatDeltaPercent,
  formatDuration,
  formatPercent,
} from '../src/lib/format';

describe('formatBytes', () => {
  it.each([
    [null, '—'],
    [undefined, '—'],
    [Number.NaN, '—'],
    [Number.POSITIVE_INFINITY, '—'],
    [0, '0 B'],
    [512, '512 B'],
    [1.4, '1 B'],
    [1023, '1023 B'],
    [1024, '1.0 KiB'],
    [1536, '1.5 KiB'],
    [MIB, '1.0 MiB'],
    [512 * MIB, '512.0 MiB'],
    [1.5 * GIB, '1.5 GiB'],
    [1024 * GIB, '1.0 TiB'],
    [1024 * 1024 * GIB, '1.0 PiB'],
    [-GIB, '-1.0 GiB'],
  ])('formats %s as %s', (value, expected) => {
    expect(formatBytes(value)).toBe(expected);
  });
});

describe('formatPercent', () => {
  it.each([
    [null, '—'],
    [undefined, '—'],
    [Number.NaN, '—'],
    [Number.POSITIVE_INFINITY, '—'],
    [0, '0.0%'],
    [12.34, '12.3%'],
    [-2.25, '-2.3%'],
  ])('formats %s as %s', (value, expected) => {
    expect(formatPercent(value)).toBe(expected);
  });

  it('supports custom decimal digits', () => {
    expect(formatPercent(12.345, 2)).toBe('12.35%');
    expect(formatPercent(12, 0)).toBe('12%');
  });
});

describe('formatDeltaPercent', () => {
  it.each([
    [12.34, '+12.3%'],
    [-12.34, '-12.3%'],
    [0, '0.0%'],
    [-0, '0.0%'],
    [0.004, '0.0%'],
    [-0.004, '0.0%'],
    [null, '—'],
    [undefined, '—'],
    [Number.NaN, '—'],
    [Number.POSITIVE_INFINITY, '—'],
  ])('formats %s as %s', (value, expected) => {
    expect(formatDeltaPercent(value)).toBe(expected);
  });

  it('supports custom decimal digits and signs rounded values', () => {
    expect(formatDeltaPercent(1.234, 2)).toBe('+1.23%');
    expect(formatDeltaPercent(-1.234, 2)).toBe('-1.23%');
    expect(formatDeltaPercent(1, 0)).toBe('+1%');
  });
});

describe('formatDateTime', () => {
  it('formats epoch milliseconds deterministically in UTC', () => {
    expect(formatDateTime(BASE_TS)).toBe('2023-11-14 22:13:20 UTC');
    expect(formatDateTime(0)).toBe('1970-01-01 00:00:00 UTC');
  });
});

describe('formatDuration', () => {
  it.each([
    [null, '—'],
    [undefined, '—'],
    [Number.NaN, '—'],
    [Number.POSITIVE_INFINITY, '—'],
    [0, '0 ms'],
    [999.4, '999 ms'],
    [999.6, '1000 ms'],
    [1000, '1.0 s'],
    [1500, '1.5 s'],
    [59_999, '60.0 s'],
    [60_000, '1m 00s'],
    [61_999, '1m 01s'],
    [3_599_999, '59m 59s'],
    [3_600_000, '60m 00s'],
  ])('formats %s as %s', (value, expected) => {
    expect(formatDuration(value)).toBe(expected);
  });
});
