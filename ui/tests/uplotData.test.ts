import { describe, expect, it } from 'vitest';
import {
  fixtureProcessSamples,
  fixtureSeries,
  fixtureSeriesNoGpu,
  MIB,
} from '../src/fixtures/contract';
import {
  buildProcessChartDatasets,
  buildProcessMetricData,
  buildTotalChartDatasets,
  buildTotalUplotData,
  isGpuUnavailable,
  isMetricUnavailable,
} from '../src/lib/uplotData';

describe('buildTotalUplotData', () => {
  it('copies the timestamps and selected metric arrays while preserving nulls', () => {
    const data = buildTotalUplotData(fixtureSeries, ['rss_bytes', 'cpu_pct']);

    expect(data).toEqual([
      fixtureSeries.t_ms,
      fixtureSeries.rss_bytes,
      fixtureSeries.cpu_pct,
    ]);
    expect(data[1][2]).toBeNull();
    expect(data[0]).not.toBe(fixtureSeries.t_ms);
    expect(data[1]).not.toBe(fixtureSeries.rss_bytes);
    expect(data[2]).not.toBe(fixtureSeries.cpu_pct);
  });

  it('returns only a copied x axis when no metrics are selected', () => {
    const data = buildTotalUplotData(fixtureSeries, []);
    expect(data).toEqual([fixtureSeries.t_ms]);
    expect(data[0]).not.toBe(fixtureSeries.t_ms);
  });
});

describe('buildTotalChartDatasets', () => {
  it('builds RAM, CPU, GPU, and VRAM datasets with their titles and labels', () => {
    const datasets = buildTotalChartDatasets(fixtureSeries);

    expect(datasets.ram).toEqual({
      key: 'ram',
      title: 'Memory (RSS / PSS)',
      metricLabels: ['RSS', 'PSS'],
      data: [fixtureSeries.t_ms, fixtureSeries.rss_bytes, fixtureSeries.pss_bytes],
    });
    expect(datasets.cpu).toEqual({
      key: 'cpu',
      title: 'CPU %',
      metricLabels: ['CPU %'],
      data: [fixtureSeries.t_ms, fixtureSeries.cpu_pct],
    });
    expect(datasets.gpu).toEqual({
      key: 'gpu',
      title: 'GPU %',
      metricLabels: ['GPU %'],
      data: [fixtureSeries.t_ms, fixtureSeries.gpu_pct],
    });
    expect(datasets.vram).toEqual({
      key: 'vram',
      title: 'VRAM',
      metricLabels: ['VRAM'],
      data: [fixtureSeries.t_ms, fixtureSeries.vram_bytes],
    });
  });
});

describe('isGpuUnavailable', () => {
  it('is true when GPU and VRAM contain only null samples', () => {
    expect(isGpuUnavailable(fixtureSeriesNoGpu)).toBe(true);
  });

  it('is true for empty, undefined, and non-finite samples', () => {
    expect(
      isGpuUnavailable({ ...fixtureSeriesNoGpu, t_ms: [], gpu_pct: [], vram_bytes: [] }),
    ).toBe(true);
    expect(
      isGpuUnavailable({
        ...fixtureSeriesNoGpu,
        gpu_pct: [Number.NaN, Number.POSITIVE_INFINITY, null],
        vram_bytes: [Number.NEGATIVE_INFINITY],
      }),
    ).toBe(true);
  });

  it('is false when either GPU metric contains any finite number', () => {
    expect(isGpuUnavailable(fixtureSeries)).toBe(false);
    expect(
      isGpuUnavailable({ ...fixtureSeriesNoGpu, gpu_pct: [null, 0, null] }),
    ).toBe(false);
    expect(
      isGpuUnavailable({ ...fixtureSeriesNoGpu, vram_bytes: [null, MIB, null] }),
    ).toBe(false);
  });
});

describe('isMetricUnavailable', () => {
  it('treats finite byte and percentage samples as available', () => {
    expect(
      isMetricUnavailable({ ...fixtureSeriesNoGpu, rss_bytes: [0, 1024] }, 'rss_bytes'),
    ).toBe(false);
    expect(
      isMetricUnavailable({ ...fixtureSeriesNoGpu, cpu_pct: [null, 12.5] }, 'cpu_pct'),
    ).toBe(false);
  });

  it('treats all-null, undefined, and non-finite samples as unavailable', () => {
    const samples = [
      null,
      undefined,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      Number.NEGATIVE_INFINITY,
    ] as unknown as (number | null)[];

    expect(isMetricUnavailable({ ...fixtureSeriesNoGpu, gpu_pct: samples }, 'gpu_pct')).toBe(
      true,
    );
  });

  it('treats partial-null data as available when any sample is finite', () => {
    expect(
      isMetricUnavailable({ ...fixtureSeriesNoGpu, vram_bytes: [null, MIB, null] }, 'vram_bytes'),
    ).toBe(false);
  });

  it('treats an empty metric as unavailable', () => {
    expect(isMetricUnavailable({ ...fixtureSeriesNoGpu, pss_bytes: [] }, 'pss_bytes')).toBe(
      true,
    );
  });
});

describe('buildProcessMetricData', () => {
  it('merges process samples onto a sorted unique timestamp union', () => {
    const result = buildProcessMetricData(fixtureProcessSamples.processes, 'pss_bytes');

    expect(result).toEqual({
      data: [
        [0, 250, 500, 750, 1000],
        [50 * MIB, 58 * MIB, 62 * MIB, 66 * MIB, 72 * MIB],
        [25 * MIB, null, 40 * MIB, null, 45 * MIB],
      ],
      labels: ['firefox (#100)', 'Web Content (#101)'],
      pids: [100, 101],
    });
    expect(result.data.every((column) => column.length === result.data[0].length)).toBe(true);
  });

  it('preserves null values at timestamps where a process has a sample', () => {
    const [process] = fixtureProcessSamples.processes;
    const result = buildProcessMetricData(
      [
        {
          ...process,
          series: { ...process.series, pss_bytes: [null, ...process.series.pss_bytes.slice(1)] },
        },
      ],
      'pss_bytes',
    );

    expect(result.data[1][0]).toBeNull();
  });

  it('returns an empty x axis and no process columns for empty input', () => {
    expect(buildProcessMetricData([], 'cpu_pct')).toEqual({
      data: [[]],
      labels: [],
      pids: [],
    });
  });
});

describe('buildProcessChartDatasets', () => {
  it('uses PSS, CPU, GPU, and VRAM for the corresponding process charts', () => {
    const datasets = buildProcessChartDatasets(fixtureProcessSamples.processes);

    expect(datasets.ram).toEqual(
      buildProcessMetricData(fixtureProcessSamples.processes, 'pss_bytes'),
    );
    expect(datasets.cpu).toEqual(
      buildProcessMetricData(fixtureProcessSamples.processes, 'cpu_pct'),
    );
    expect(datasets.gpu).toEqual(
      buildProcessMetricData(fixtureProcessSamples.processes, 'gpu_pct'),
    );
    expect(datasets.vram).toEqual(
      buildProcessMetricData(fixtureProcessSamples.processes, 'vram_bytes'),
    );
  });
});
