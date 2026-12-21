import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const uplotHarness = vi.hoisted(() => {
  const instances: FakeUPlot[] = [];
  const syncKeys: string[] = [];

  class FakeUPlot {
    static sync(key: string) {
      syncKeys.push(key);
      return { key, plots: [], sub: vi.fn(), unsub: vi.fn(), pub: vi.fn() };
    }

    readonly opts: any;
    readonly data: any;
    readonly root: HTMLDivElement;
    readonly over: HTMLDivElement;
    readonly bbox = { left: 0, top: 0, width: 600, height: 200 };
    readonly ctx = {
      save: vi.fn(),
      restore: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      stroke: vi.fn(),
      strokeStyle: '',
      lineWidth: 1,
    };
    destroyed = false;

    constructor(opts: any, data: any, target?: HTMLElement) {
      this.opts = opts;
      this.data = data;
      this.root = document.createElement('div');
      this.over = document.createElement('div');
      this.root.append(this.over);
      target?.append(this.root);
      instances.push(this);

      for (const plugin of opts.plugins ?? []) {
        const draw = plugin.hooks?.draw;
        const callbacks = Array.isArray(draw) ? draw : draw ? [draw] : [];
        for (const callback of callbacks) {
          callback(this);
        }
      }
    }

    destroy() {
      if (this.destroyed) {
        return;
      }
      this.destroyed = true;
      for (const plugin of this.opts.plugins ?? []) {
        const destroy = plugin.hooks?.destroy;
        const callbacks = Array.isArray(destroy) ? destroy : destroy ? [destroy] : [];
        for (const callback of callbacks) {
          callback(this);
        }
      }
      this.root.remove();
    }

    setSize({ width, height }: { width: number; height: number }) {
      this.opts.width = width;
      this.opts.height = height;
    }

    valToPos(value: number) {
      return value / 10;
    }

    posToVal(position: number) {
      return position * 10;
    }
  }

  return { instances, syncKeys, FakeUPlot };
});

vi.mock('uplot', () => ({ default: uplotHarness.FakeUPlot }));

import type { ApiClient } from '../src/api';
import type { LogsQuery, Series } from '../src/api/types';
import type { AppContext } from '../src/appContext';
import { SESSION_SYNC_KEY } from '../src/charts/sessionCharts';
import {
  fixtureEvents,
  fixtureLogs,
  fixtureProcessSamples,
  fixtureRunDetail,
  fixtureSeries,
  fixtureSeriesNoGpu,
} from '../src/fixtures/contract';
import { mountSessionDetail } from '../src/views/sessionDetail';

function element<T extends HTMLElement>(root: ParentNode, selector: string): T {
  const found = root.querySelector(selector);
  if (!found) {
    throw new Error(`Missing element: ${selector}`);
  }
  return found as T;
}

function change(input: HTMLInputElement | HTMLSelectElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event(input instanceof HTMLSelectElement ? 'change' : 'input', { bubbles: true }));
}

interface MountedDetail {
  container: HTMLDivElement;
  api: ApiClient;
  getLogs: ReturnType<typeof vi.fn>;
  signals: AbortSignal[];
  cleanup: () => void;
}

const cleanups: (() => void)[] = [];

async function mount(options: { noGpu?: boolean; loadError?: Error } = {}): Promise<MountedDetail> {
  const signals: AbortSignal[] = [];
  const samples: Series = options.noGpu ? fixtureSeriesNoGpu : fixtureSeries;
  const processSamples = options.noGpu
    ? {
        processes: fixtureProcessSamples.processes.map((process) => ({
          ...process,
          series: {
            ...process.series,
            gpu_pct: process.series.gpu_pct.map(() => null),
            vram_bytes: process.series.vram_bytes.map(() => null),
          },
        })),
      }
    : fixtureProcessSamples;

  const getLogs = vi.fn(async (_id: number, query: LogsQuery = {}, signal?: AbortSignal) => {
    if (signal) {
      signals.push(signal);
    }
    if (query.from_ms == null && query.to_ms == null) {
      return fixtureLogs;
    }
    return fixtureLogs.filter(
      (log) =>
        (query.from_ms == null || log.t_ms >= query.from_ms) &&
        (query.to_ms == null || log.t_ms <= query.to_ms),
    );
  });

  const api = {
    listRuns: vi.fn(),
    getRun: vi.fn(async (_id: number, signal?: AbortSignal) => {
      if (signal) signals.push(signal);
      if (options.loadError) throw options.loadError;
      return fixtureRunDetail;
    }),
    getSamples: vi.fn(async (_id: number, signal?: AbortSignal) => {
      if (signal) signals.push(signal);
      return samples;
    }),
    getProcessSamples: vi.fn(async (_id: number, _query?: { pid?: number }, signal?: AbortSignal) => {
      if (signal) signals.push(signal);
      return processSamples;
    }),
    getEvents: vi.fn(async (_id: number, _query?: unknown, signal?: AbortSignal) => {
      if (signal) signals.push(signal);
      return fixtureEvents;
    }),
    getLogs,
    compare: vi.fn(),
    exportRun: vi.fn(),
  } as unknown as ApiClient;
  const ctx: AppContext = { api, navigate: vi.fn() };
  const container = document.createElement('div');
  document.body.append(container);
  const cleanup = await mountSessionDetail(container, ctx, 1);
  cleanups.push(cleanup);
  return { container, api, getLogs, signals, cleanup };
}

beforeEach(() => {
  uplotHarness.instances.length = 0;
  uplotHarness.syncKeys.length = 0;
  document.body.replaceChildren();
});

afterEach(() => {
  while (cleanups.length) {
    cleanups.pop()?.();
  }
  document.body.replaceChildren();
});

describe('session detail charts and header', () => {
  it('renders run metadata and four synchronized charts, and toggles per-pid series', async () => {
    const { container } = await mount();
    const header = element<HTMLElement>(container, '.detail-header');
    expect(header.textContent).toContain('firefox');
    expect(header.textContent).toContain('after');
    expect(header.textContent).toContain('main');
    expect(header.textContent).toContain('abc1234');
    expect(element<HTMLAnchorElement>(container, 'a[href="#/"]')).toBeTruthy();

    expect(uplotHarness.instances).toHaveLength(4);
    expect(uplotHarness.syncKeys).toEqual([SESSION_SYNC_KEY]);
    for (const chart of uplotHarness.instances) {
      expect(chart.opts.cursor.sync.key).toBe(SESSION_SYNC_KEY);
      expect(chart.opts.scales.x.time).toBe(false);
    }
    expect(container.querySelectorAll('.chart-card')).toHaveLength(4);
    expect(container.textContent).toContain('Memory (RSS / PSS)');
    expect(container.textContent).toContain('CPU %');
    expect(container.textContent).toContain('GPU %');
    expect(container.textContent).toContain('VRAM');

    element<HTMLButtonElement>(container, '[data-mode="subprocess"]').click();
    expect(uplotHarness.instances).toHaveLength(8);
    const subprocessCharts = uplotHarness.instances.slice(-4);
    expect(subprocessCharts[0].opts.series.slice(1).map((series: any) => series.label)).toEqual([
      'firefox (#100)',
      'Web Content (#101)',
    ]);
    expect(
      element<HTMLButtonElement>(container, '[data-mode="subprocess"]').getAttribute('aria-pressed'),
    ).toBe('true');

    element<HTMLButtonElement>(container, '[data-mode="total"]').click();
    const totalCharts = uplotHarness.instances.slice(-4);
    expect(totalCharts[0].opts.series.slice(1).map((series: any) => series.label)).toEqual([
      'RSS',
      'PSS',
    ]);
  });

  it('renders GPU and VRAM unavailable without constructing their charts', async () => {
    const { container } = await mount({ noGpu: true });
    expect(uplotHarness.instances).toHaveLength(2);
    expect(container.querySelectorAll('[data-gpu-unavailable="true"]')).toHaveLength(2);
    expect(container.querySelectorAll('.chart-unavailable')).toHaveLength(2);
    expect(container.textContent).toContain('unavailable');
    expect(container.textContent).toContain('Memory (RSS / PSS)');
    expect(container.textContent).toContain('CPU %');
  });
});

describe('session detail markers', () => {
  it('selects a chart marker, loads its log window, and highlights the responsible process', async () => {
    const { container, getLogs } = await mount();
    const ramChart = uplotHarness.instances[0];
    ramChart.over.dispatchEvent(new MouseEvent('click', { clientX: 50, bubbles: true }));

    const panel = element<HTMLElement>(container, '.marker-panel');
    await vi.waitFor(() => expect(panel.textContent).toContain('ERROR: texture cache overflow'));
    expect(panel.textContent).toContain('spike_ram');
    expect(panel.textContent).toContain('RSS spike detected');
    expect(panel.textContent).toContain('Web Content');
    expect(panel.textContent).toContain('Warning: GPU memory high');
    expect(getLogs).toHaveBeenCalledWith(1, { from_ms: 0, to_ms: 3500 });
    expect(
      element<HTMLButtonElement>(container, '[data-mode="subprocess"]').getAttribute('aria-pressed'),
    ).toBe('true');
    expect(element<HTMLElement>(container, '.event-row[data-event-id="1"]').classList).toContain(
      'selected',
    );
    expect(element<HTMLElement>(container, '.process-row[data-pid="101"]').classList).toContain(
      'highlighted',
    );
    for (const chart of uplotHarness.instances.slice(-4)) {
      const highlighted = chart.opts.series.find(
        (series: any) => series.label === 'Web Content (#101)',
      );
      expect(highlighted?.width).toBe(3);
    }
  });

  it('shows No specific process for a mark and closes the marker panel', async () => {
    const { container, getLogs } = await mount();
    element<HTMLButtonElement>(container, '.event-row[data-event-id="3"]').click();
    const panel = element<HTMLElement>(container, '.marker-panel');
    await vi.waitFor(() => expect(panel.textContent).toContain('opened inventory screen'));
    expect(panel.textContent).toContain('No specific process');
    expect(getLogs).toHaveBeenCalledWith(1, { from_ms: 0, to_ms: 3450 });

    element<HTMLButtonElement>(container, '.marker-panel .button').click();
    expect(container.querySelector('.marker-panel')).toBeNull();
    expect(container.querySelector('.event-row.selected')).toBeNull();
  });
});

describe('session detail filters and lifecycle', () => {
  it('filters event kinds, process text, and log stream/text locally', async () => {
    const { container } = await mount();
    expect(container.querySelectorAll('.event-row')).toHaveLength(fixtureEvents.length);

    const kindInputs = Array.from(
      container.querySelectorAll<HTMLInputElement>('.kind-checkbox input'),
    );
    for (const input of kindInputs) {
      if (!input.value.startsWith('spike_')) {
        input.checked = false;
        input.dispatchEvent(new Event('change', { bubbles: true }));
      }
    }
    expect(container.querySelectorAll('.event-row')).toHaveLength(3);
    for (const input of kindInputs) {
      input.checked = true;
      input.dispatchEvent(new Event('change', { bubbles: true }));
    }
    expect(container.querySelectorAll('.event-row')).toHaveLength(fixtureEvents.length);

    const processSearch = element<HTMLInputElement>(container, '[data-filter="processes"]');
    change(processSearch, 'content');
    expect(container.querySelectorAll('.process-row')).toHaveLength(1);
    expect(element<HTMLElement>(container, '.process-row').dataset.pid).toBe('101');
    change(processSearch, '');
    expect(container.querySelectorAll('.process-row')).toHaveLength(2);

    const stream = element<HTMLSelectElement>(container, '[data-filter="log-stream"]');
    const query = element<HTMLInputElement>(container, '[data-filter="log-query"]');
    change(stream, 'stderr');
    expect(container.querySelectorAll('.detail-lists .log-line')).toHaveLength(2);
    expect(container.querySelectorAll('.detail-lists .log-stream-stderr')).toHaveLength(2);
    change(query, 'overflow');
    expect(container.querySelectorAll('.detail-lists .log-line')).toHaveLength(1);
    expect(container.textContent).toContain('ERROR: texture cache overflow');
    change(query, '');
    expect(container.querySelectorAll('.detail-lists .log-line')).toHaveLength(2);
    change(stream, 'all');
    expect(container.querySelectorAll('.detail-lists .log-line')).toHaveLength(fixtureLogs.length);
  });

  it('aborts initial requests and destroys every chart on cleanup', async () => {
    const { signals, cleanup } = await mount();
    const charts = uplotHarness.instances.slice();
    expect(signals.length).toBeGreaterThanOrEqual(5);
    expect(signals.every((signal) => !signal.aborted)).toBe(true);
    cleanup();
    expect(signals.every((signal) => signal.aborted)).toBe(true);
    expect(charts.every((chart) => chart.destroyed)).toBe(true);
  });

  it('renders load failures as an alert', async () => {
    const { container } = await mount({ loadError: new Error('run unavailable') });
    const banner = element<HTMLElement>(container, '.error-banner[role="alert"]');
    expect(banner.textContent).toContain('run unavailable');
    expect(uplotHarness.instances).toHaveLength(0);
  });
});
