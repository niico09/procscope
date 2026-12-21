import type { CompareResponse, SeriesMetricKey } from '../api/types';
import { alignMetricSeries, buildOverlayUplotData, metricLabel } from '../lib/compare';
import { isMetricUnavailable } from '../lib/uplotData';
import { createCharts, type ChartEntry } from './chartKit';

const METRICS: SeriesMetricKey[] = [
  'rss_bytes',
  'pss_bytes',
  'cpu_pct',
  'gpu_pct',
  'vram_bytes',
];

/** Create the five A/B overlays and return their complete cleanup function. */
export function createComparatorCharts(
  container: HTMLElement,
  comparison: CompareResponse,
): () => void {
  const entries: ChartEntry[] = METRICS.map((metric) => {
    const title = metricLabel(metric);
    if (
      isMetricUnavailable(comparison.a.samples, metric) &&
      isMetricUnavailable(comparison.b.samples, metric)
    ) {
      return { key: metric, title, unavailable: 'unavailable' };
    }

    const aligned = alignMetricSeries(comparison.a.samples, comparison.b.samples, metric);
    return {
      key: metric,
      title,
      data: buildOverlayUplotData(aligned),
      yMetric: metric,
      series: [
        {
          label: `A — ${comparison.a.run.app} #${comparison.a.run.id}`,
          stroke: '#4c9aff',
          width: 2,
        },
        {
          label: `B — ${comparison.b.run.app} #${comparison.b.run.id}`,
          stroke: '#4cc38a',
          width: 2,
        },
      ],
    };
  });

  const handle = createCharts(container, entries);
  return () => handle.destroy();
}
