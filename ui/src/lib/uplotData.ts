import type { ProcessSeries, Series, SeriesMetricKey } from '../api/types';
import { alignSeriesColumns } from './align';

export type UplotData = [number[], ...(number | null)[][]];

export type ChartKey = 'ram' | 'cpu' | 'gpu' | 'vram';

export interface ChartDataset {
  key: ChartKey;
  title: string;
  metricLabels: string[];
  data: UplotData;
}

export function buildTotalUplotData(
  series: Series,
  metrics: SeriesMetricKey[],
): UplotData {
  return [
    series.t_ms.slice(),
    ...metrics.map((metric) => series[metric].slice()),
  ] as UplotData;
}

export function buildTotalChartDatasets(series: Series): {
  ram: ChartDataset;
  cpu: ChartDataset;
  gpu: ChartDataset;
  vram: ChartDataset;
} {
  return {
    ram: {
      key: 'ram',
      title: 'Memory (RSS / PSS)',
      metricLabels: ['RSS', 'PSS'],
      data: buildTotalUplotData(series, ['rss_bytes', 'pss_bytes']),
    },
    cpu: {
      key: 'cpu',
      title: 'CPU %',
      metricLabels: ['CPU %'],
      data: buildTotalUplotData(series, ['cpu_pct']),
    },
    gpu: {
      key: 'gpu',
      title: 'GPU %',
      metricLabels: ['GPU %'],
      data: buildTotalUplotData(series, ['gpu_pct']),
    },
    vram: {
      key: 'vram',
      title: 'VRAM',
      metricLabels: ['VRAM'],
      data: buildTotalUplotData(series, ['vram_bytes']),
    },
  };
}

export function isMetricUnavailable(series: Series, metric: SeriesMetricKey): boolean {
  return series[metric].every((value) => value == null || !Number.isFinite(value));
}

export function isGpuUnavailable(series: Series): boolean {
  return isMetricUnavailable(series, 'gpu_pct') && isMetricUnavailable(series, 'vram_bytes');
}

export interface ProcessMetricData {
  data: UplotData;
  labels: string[];
  pids: number[];
}

export function buildProcessMetricData(
  processes: ProcessSeries[],
  metric: SeriesMetricKey,
): ProcessMetricData {
  const { x, columns } = alignSeriesColumns(
    processes.map((process) => process.series),
    metric,
  );

  return {
    data: [x, ...columns],
    labels: processes.map((process) => `${process.name} (#${process.pid})`),
    pids: processes.map((process) => process.pid),
  };
}

export function buildProcessChartDatasets(processes: ProcessSeries[]): {
  ram: ProcessMetricData;
  cpu: ProcessMetricData;
  gpu: ProcessMetricData;
  vram: ProcessMetricData;
} {
  return {
    ram: buildProcessMetricData(processes, 'pss_bytes'),
    cpu: buildProcessMetricData(processes, 'cpu_pct'),
    gpu: buildProcessMetricData(processes, 'gpu_pct'),
    vram: buildProcessMetricData(processes, 'vram_bytes'),
  };
}
