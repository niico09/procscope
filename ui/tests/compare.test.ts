import { describe, expect, it } from 'vitest';
import type { MetricKey } from '../src/api/types';
import { fixtureSeries, fixtureSeriesB, GIB, MIB } from '../src/fixtures/contract';
import { alignSeriesColumns } from '../src/lib/align';
import {
  alignMetricSeries,
  buildOverlayUplotData,
  deltaClass,
  formatMetricValue,
  metricLabel,
} from '../src/lib/compare';

describe('alignSeriesColumns', () => {
  it('returns empty x and column arrays for empty input', () => {
    expect(alignSeriesColumns([], 'cpu_pct')).toEqual({ x: [], columns: [] });
  });

  it('aligns any number of series on a sorted unique timestamp union', () => {
    const a = {
      ...fixtureSeries,
      t_ms: [500, 0],
      cpu_pct: [50, null],
    };
    const b = {
      ...fixtureSeriesB,
      t_ms: [250, 500],
      cpu_pct: [25, 75],
    };
    const aBefore = structuredClone(a);
    const bBefore = structuredClone(b);

    expect(alignSeriesColumns([a, b], 'cpu_pct')).toEqual({
      x: [0, 250, 500],
      columns: [
        [null, null, 50],
        [null, 25, 75],
      ],
    });
    expect(a).toEqual(aBefore);
    expect(b).toEqual(bBefore);
  });
});

describe('alignMetricSeries', () => {
  it('aligns different lengths and intervals on a sorted unique timestamp union', () => {
    const aligned = alignMetricSeries(fixtureSeries, fixtureSeriesB, 'rss_bytes');

    expect(aligned).toEqual({
      x: [0, 250, 500, 750, 1000],
      a: [100 * MIB, 110 * MIB, null, 120 * MIB, 130 * MIB],
      b: [90 * MIB, null, 110 * MIB, null, 140 * MIB],
    });
  });

  it('preserves existing nulls and fills only missing timestamps with null', () => {
    const aligned = alignMetricSeries(fixtureSeries, fixtureSeriesB, 'gpu_pct');

    expect(aligned.x).toEqual([0, 250, 500, 750, 1000]);
    expect(aligned.a).toEqual([10, null, 62.5, 15, 12]);
    expect(aligned.b).toEqual([8, null, 50, null, 10]);
  });

  it('does not mutate either input series', () => {
    const aBefore = structuredClone(fixtureSeries);
    const bBefore = structuredClone(fixtureSeriesB);

    alignMetricSeries(fixtureSeries, fixtureSeriesB, 'cpu_pct');

    expect(fixtureSeries).toEqual(aBefore);
    expect(fixtureSeriesB).toEqual(bBefore);
  });
});

describe('buildOverlayUplotData', () => {
  it('copies x, A, and B into uPlot column order', () => {
    const aligned = alignMetricSeries(fixtureSeries, fixtureSeriesB, 'cpu_pct');
    const data = buildOverlayUplotData(aligned);

    expect(data).toEqual([aligned.x, aligned.a, aligned.b]);
    expect(data[0]).not.toBe(aligned.x);
    expect(data[1]).not.toBe(aligned.a);
    expect(data[2]).not.toBe(aligned.b);
  });
});

describe('deltaClass', () => {
  it.each([
    [-10, 'improvement'],
    [-0.005, 'improvement'],
    [10, 'regression'],
    [0.005, 'regression'],
    [0.0049, 'neutral'],
    [-0.0049, 'neutral'],
    [0, 'neutral'],
    [-0, 'neutral'],
    [null, 'neutral'],
    [undefined, 'neutral'],
    [Number.NaN, 'neutral'],
    [Number.POSITIVE_INFINITY, 'neutral'],
  ] as const)('classifies %s as %s', (delta, expected) => {
    expect(deltaClass(delta)).toBe(expected);
  });
});

describe('metricLabel', () => {
  it.each([
    ['rss_bytes', 'RAM RSS'],
    ['pss_bytes', 'RAM PSS'],
    ['cpu_pct', 'CPU %'],
    ['gpu_pct', 'GPU %'],
    ['vram_bytes', 'VRAM'],
    ['peak_count', 'Peaks'],
  ] as const)('labels %s as %s', (metric, expected) => {
    expect(metricLabel(metric)).toBe(expected);
  });
});

describe('formatMetricValue', () => {
  it.each([
    ['rss_bytes', 1.5 * GIB, '1.5 GiB'],
    ['pss_bytes', 1024, '1.0 KiB'],
    ['vram_bytes', 512 * MIB, '512.0 MiB'],
    ['cpu_pct', 12.34, '12.3%'],
    ['gpu_pct', 0, '0.0%'],
    ['peak_count', 2.6, '3'],
  ] as const)('formats %s values with the metric formatter', (metric, value, expected) => {
    expect(formatMetricValue(metric, value)).toBe(expected);
  });

  it.each([
    'rss_bytes',
    'pss_bytes',
    'cpu_pct',
    'gpu_pct',
    'vram_bytes',
    'peak_count',
  ] as MetricKey[])('renders unavailable and non-finite %s values as a dash', (metric) => {
    expect(formatMetricValue(metric, null)).toBe('—');
    expect(formatMetricValue(metric, undefined)).toBe('—');
    expect(formatMetricValue(metric, Number.NaN)).toBe('—');
    expect(formatMetricValue(metric, Number.POSITIVE_INFINITY)).toBe('—');
  });
});
