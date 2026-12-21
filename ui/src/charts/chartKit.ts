import uPlot from 'uplot';

import type { MetricKey } from '../api/types';
import { formatMetricValue } from '../lib/compare';
import type { UplotData } from '../lib/uplotData';

export const CHART_HEIGHT = 200;
export const DEFAULT_CHART_WIDTH = 600;

const AXIS_STROKE = '#8b98a5';
const GRID_STROKE = '#2b343f';
const AXIS_LINE_WIDTH = 1;

export function chartWidth(host: HTMLElement, fallback?: HTMLElement): number {
  return host.clientWidth || fallback?.clientWidth || DEFAULT_CHART_WIDTH;
}

export function formatRelativeTimeTick(value: number): string {
  return `${(value / 1000).toFixed(1)}s`;
}

export function relativeTimeAxis(): uPlot.Axis {
  return {
    stroke: AXIS_STROKE,
    grid: { stroke: GRID_STROKE, width: AXIS_LINE_WIDTH },
    ticks: { stroke: GRID_STROKE, width: AXIS_LINE_WIDTH },
    values: (_chart, splits) => splits.map(formatRelativeTimeTick),
  };
}

export function metricValueAxis(metric: MetricKey): uPlot.Axis {
  return {
    stroke: AXIS_STROKE,
    grid: { stroke: GRID_STROKE, width: AXIS_LINE_WIDTH },
    ticks: { stroke: GRID_STROKE, width: AXIS_LINE_WIDTH },
    values: (_chart, splits) => splits.map((value) => formatMetricValue(metric, value)),
  };
}

export interface ChartSpecBase {
  key: string;
  title: string;
  legend?: HTMLElement;
}

export interface AvailableChartSpec extends ChartSpecBase {
  data: UplotData;
  series: uPlot.Series[];
  yMetric: MetricKey;
  cursor?: uPlot.Cursor;
  plugins?: uPlot.Plugin[];
  onReady?: (chart: uPlot, host: HTMLElement) => (() => void) | undefined;
}

export interface UnavailableChartSpec extends ChartSpecBase {
  unavailable: string;
}

export type ChartEntry = AvailableChartSpec | UnavailableChartSpec;

export interface ChartsHandle {
  destroy: () => void;
}

function isUnavailable(entry: ChartEntry): entry is UnavailableChartSpec {
  return 'unavailable' in entry;
}

/**
 * Shared uPlot lifecycle for every dashboard chart: host/card creation, shared
 * axis styling and tick formatting, resize handling, and complete teardown.
 */
export function createCharts(container: HTMLElement, entries: ChartEntry[]): ChartsHandle {
  const created: { chart: uPlot; host: HTMLElement; cleanup?: () => void }[] = [];
  let destroyed = false;

  container.replaceChildren();

  for (const entry of entries) {
    const card = document.createElement('section');
    card.className = 'chart-card';
    card.dataset.chartKey = entry.key;

    const title = document.createElement('h3');
    title.className = 'chart-title';
    title.textContent = entry.title;
    card.append(title);

    if (isUnavailable(entry)) {
      const unavailable = document.createElement('div');
      unavailable.className = 'chart-unavailable';
      unavailable.textContent = entry.unavailable;
      card.append(unavailable);
      container.append(card);
      continue;
    }

    const host = document.createElement('div');
    host.className = 'chart-host';
    card.append(host);

    const chart = new uPlot(
      {
        width: chartWidth(host, container),
        height: CHART_HEIGHT,
        legend: { show: false },
        cursor: entry.cursor,
        scales: { x: { time: false } },
        series: [{ label: 'Relative time' }, ...entry.series],
        axes: [relativeTimeAxis(), metricValueAxis(entry.yMetric)],
        plugins: entry.plugins,
      },
      entry.data,
      host,
    );

    const cleanupResult = entry.onReady?.(chart, host);
    const cleanup = typeof cleanupResult === 'function' ? cleanupResult : undefined;
    created.push({ chart, host, cleanup });

    if (entry.legend) {
      card.append(entry.legend);
    }
    container.append(card);
  }

  const onResize = (): void => {
    if (destroyed) {
      return;
    }
    for (const item of created) {
      item.chart.setSize({
        width: chartWidth(item.host, container),
        height: CHART_HEIGHT,
      });
    }
  };
  window.addEventListener('resize', onResize);

  return {
    destroy: () => {
      if (destroyed) {
        return;
      }
      destroyed = true;
      window.removeEventListener('resize', onResize);
      for (const item of created) {
        item.cleanup?.();
        item.chart.destroy();
      }
      created.length = 0;
      container.replaceChildren();
    },
  };
}
