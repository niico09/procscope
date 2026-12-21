import type { MetricKey, Series, SeriesMetricKey } from '../api/types';
import { alignSeriesColumns } from './align';
import { formatBytes, formatPercent } from './format';
import type { UplotData } from './uplotData';

export interface AlignedSeries {
  x: number[];
  a: (number | null)[];
  b: (number | null)[];
}

export function alignMetricSeries(
  a: Series,
  b: Series,
  metric: SeriesMetricKey,
): AlignedSeries {
  const { x, columns } = alignSeriesColumns([a, b], metric);
  return { x, a: columns[0] ?? [], b: columns[1] ?? [] };
}

export function buildOverlayUplotData(aligned: AlignedSeries): UplotData {
  return [aligned.x.slice(), aligned.a.slice(), aligned.b.slice()];
}

export type DeltaClass = 'improvement' | 'regression' | 'neutral';

export function deltaClass(delta: number | null | undefined): DeltaClass {
  if (delta == null || !Number.isFinite(delta) || Math.abs(delta) < 0.005) {
    return 'neutral';
  }

  return delta < 0 ? 'improvement' : 'regression';
}

const METRIC_LABELS: Record<MetricKey, string> = {
  rss_bytes: 'RAM RSS',
  pss_bytes: 'RAM PSS',
  cpu_pct: 'CPU %',
  gpu_pct: 'GPU %',
  vram_bytes: 'VRAM',
  peak_count: 'Peaks',
};

export function metricLabel(metric: MetricKey): string {
  return METRIC_LABELS[metric];
}

export function formatMetricValue(
  metric: MetricKey,
  value: number | null | undefined,
): string {
  if (value == null || !Number.isFinite(value)) {
    return '—';
  }

  if (metric === 'peak_count') {
    return String(Math.round(value));
  }
  if (metric === 'cpu_pct' || metric === 'gpu_pct') {
    return formatPercent(value);
  }
  return formatBytes(value);
}
