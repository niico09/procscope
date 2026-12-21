import uPlot from 'uplot';

import type { Event, MetricKey } from '../api/types';
import { formatMetricValue } from '../lib/compare';
import { filterMarkerEvents, findMarkerAt } from '../lib/markers';
import type { ChartKey, UplotData } from '../lib/uplotData';
import { createCharts, type ChartEntry } from './chartKit';

export const SESSION_SYNC_KEY = 'procscope-session';

const MARKER_HIT_TOLERANCE_PX = 8;
const SERIES_COLORS = [
  '#4c9aff',
  '#4cc38a',
  '#e3b341',
  '#f47067',
  '#b083f0',
  '#39c5cf',
  '#f778ba',
  '#9aa7b4',
] as const;

const CHART_METRICS: Record<ChartKey, MetricKey> = {
  ram: 'rss_bytes',
  cpu: 'cpu_pct',
  gpu: 'gpu_pct',
  vram: 'vram_bytes',
};

export interface SessionChartSpec {
  key: ChartKey;
  title: string;
  data: UplotData;
  seriesLabels: string[];
  pids?: number[];
  highlightedPid?: number | null;
  markers: Event[];
  onMarkerClick?: (event: Event) => void;
}

export interface SessionChartsHandle {
  destroy: () => void;
}

function markerColor(event: Event): string {
  if (event.kind === 'mark') {
    return '#79b8ff';
  }
  if (event.kind.endsWith('_leak')) {
    return '#f47067';
  }
  return '#e3b341';
}

function markerPlugin(markers: Event[]): uPlot.Plugin {
  return {
    hooks: {
      draw: (chart) => {
        if (markers.length === 0) {
          return;
        }

        const { ctx, bbox } = chart;
        ctx.save();
        ctx.lineWidth = 1;
        for (const marker of markers) {
          const x = chart.valToPos(marker.t_ms, 'x', true);
          ctx.beginPath();
          ctx.strokeStyle = markerColor(marker);
          ctx.moveTo(x, bbox.top);
          ctx.lineTo(x, bbox.top + bbox.height);
          ctx.stroke();
        }
        ctx.restore();
      },
    },
  };
}

export function createSessionCharts(
  host: HTMLElement,
  specs: SessionChartSpec[],
): SessionChartsHandle {
  const sync = uPlot.sync(SESSION_SYNC_KEY);

  const entries: ChartEntry[] = specs.map((spec, specIndex) => {
    const metric = CHART_METRICS[spec.key];
    const markers = filterMarkerEvents(spec.markers);
    const legend = document.createElement('div');
    legend.className = 'chart-legend';
    const series: uPlot.Series[] = [];

    spec.seriesLabels.forEach((label, columnIndex) => {
      const pid = spec.pids?.[columnIndex];
      const highlighted = pid != null && pid === spec.highlightedPid;
      const color = SERIES_COLORS[(specIndex + columnIndex) % SERIES_COLORS.length];
      series.push({
        label,
        stroke: color,
        width: highlighted ? 3 : 1.5,
        alpha: spec.highlightedPid != null && !highlighted ? 0.45 : 1,
        value: (_chart, rawValue) => formatMetricValue(metric, rawValue),
      });

      const item = document.createElement('span');
      item.className = 'chart-legend-item';
      if (pid != null) {
        item.dataset.pid = String(pid);
      }
      item.classList.toggle('selected', highlighted);
      if (highlighted) {
        item.style.color = '#e6edf3';
        item.style.fontWeight = '700';
      }

      const swatch = document.createElement('span');
      swatch.className = 'chart-legend-swatch';
      swatch.style.backgroundColor = color;
      const text = document.createElement('span');
      text.textContent = label;
      item.append(swatch, text);
      legend.append(item);
    });

    return {
      key: spec.key,
      title: spec.title,
      data: spec.data,
      series,
      yMetric: metric,
      legend,
      cursor: {
        sync: {
          key: sync.key,
          scales: ['x', null],
        },
      },
      plugins: [markerPlugin(markers)],
      onReady: (chart) => {
        if (!spec.onMarkerClick) {
          return;
        }
        const onMarkerClick = spec.onMarkerClick;
        const onClick = (click: MouseEvent) => {
          if (markers.length === 0) {
            return;
          }

          const left = click.clientX - chart.over.getBoundingClientRect().left;
          const tMs = chart.posToVal(left, 'x');
          const lower = chart.posToVal(left - MARKER_HIT_TOLERANCE_PX, 'x');
          const upper = chart.posToVal(left + MARKER_HIT_TOLERANCE_PX, 'x');
          const toleranceMs = Math.abs(upper - lower) / 2;
          const marker = findMarkerAt(markers, tMs, toleranceMs);
          if (marker) {
            onMarkerClick(marker);
          }
        };
        chart.over.addEventListener('click', onClick);
        return () => chart.over.removeEventListener('click', onClick);
      },
    };
  });

  return createCharts(host, entries);
}
