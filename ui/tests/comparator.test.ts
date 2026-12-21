import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { ApiClient } from '../src/api';
import type { AppContext } from '../src/appContext';
import type { UplotData } from '../src/lib/uplotData';
import {
  fixtureCompare,
  fixtureRuns,
  fixtureSeriesNoGpu,
  fixtureStatTable,
  MIB,
} from '../src/fixtures/contract';
import { mountComparator, renderComparisonTable } from '../src/views/comparator';

interface MockChart {
  options: {
    series: { label?: string; stroke?: string }[];
  };
  data: UplotData;
  host: HTMLElement;
  destroy: ReturnType<typeof vi.fn>;
  setSize: ReturnType<typeof vi.fn>;
}

const uplotState = vi.hoisted(() => ({
  instances: [] as MockChart[],
}));

vi.mock('uplot', () => ({
  default: class FakeUPlot {
    readonly options: MockChart['options'];
    readonly data: UplotData;
    readonly host: HTMLElement;
    readonly destroy = vi.fn();
    readonly setSize = vi.fn();

    constructor(options: MockChart['options'], data: UplotData, host: HTMLElement) {
      this.options = options;
      this.data = data;
      this.host = host;
      uplotState.instances.push(this);
    }
  },
}));

function makeContext(): {
  ctx: AppContext;
  compare: ReturnType<typeof vi.fn<ApiClient['compare']>>;
  navigate: ReturnType<typeof vi.fn<AppContext['navigate']>>;
} {
  const listRuns = vi.fn<ApiClient['listRuns']>().mockResolvedValue(fixtureRuns);
  const compare = vi.fn<ApiClient['compare']>().mockResolvedValue(fixtureCompare);
  const navigate = vi.fn<AppContext['navigate']>();
  const api = { listRuns, compare } as unknown as ApiClient;

  return { ctx: { api, navigate }, compare, navigate };
}

function runOptions(select: HTMLSelectElement): HTMLOptionElement[] {
  return [...select.querySelectorAll<HTMLOptionElement>('option:not([value=""])')];
}

describe('renderComparisonTable', () => {
  beforeEach(() => {
    uplotState.instances.length = 0;
  });

  it('renders fixture rows, formatted statistics, and delta classes without creating charts', () => {
    const container = document.createElement('div');

    renderComparisonTable(container, fixtureStatTable);

    const rows = [...container.querySelectorAll<HTMLTableRowElement>('tbody tr[data-metric]')];
    expect(rows.map((row) => row.dataset.metric)).toEqual([
      'rss_bytes',
      'pss_bytes',
      'cpu_pct',
      'gpu_pct',
      'vram_bytes',
      'peak_count',
    ]);
    expect(rows.map((row) => row.querySelector('.metric-name')?.textContent)).toEqual([
      'RAM RSS',
      'RAM PSS',
      'CPU %',
      'GPU %',
      'VRAM',
      'Peaks',
    ]);
    expect(container.querySelector('.compare-table-wrap')).not.toBeNull();
    expect(container.querySelector('table.compare-table')).not.toBeNull();
    expect(container.querySelector('thead')?.textContent).toContain('Run A');
    expect(container.querySelector('thead')?.textContent).toContain('Run B');
    expect(container.querySelector('thead')?.textContent).toContain('Δ B vs. A');

    const rss = rows[0];
    const cpu = rows[2];
    const gpu = rows[3];
    const peaks = rows[5];

    expect(rss.querySelector('[data-stat="a.p50"]')?.textContent).toBe('110.0 MiB');
    expect(cpu.querySelector('[data-stat="a.p50"]')?.textContent).toBe('30.0%');
    expect(peaks.querySelector('[data-stat="a.max"]')?.textContent).toBe('3');
    expect(rss.querySelector('[data-stat="a.p50"]')?.classList).toContain('stat-value');

    for (const cell of gpu.querySelectorAll('[data-stat^="b."], [data-delta]')) {
      expect(cell.textContent).toBe('—');
    }

    const rssP95Delta = rss.querySelector('[data-delta="p95"]');
    expect(rssP95Delta?.textContent).toBe('+8.0%');
    expect(rssP95Delta?.classList).toContain('delta-regression');

    const cpuP50Delta = cpu.querySelector('[data-delta="p50"]');
    expect(cpuP50Delta?.textContent).toBe('-16.7%');
    expect(cpuP50Delta?.classList).toContain('delta-improvement');

    const rssP50Delta = rss.querySelector('[data-delta="p50"]');
    expect(rssP50Delta?.textContent).toBe('0.0%');
    expect(rssP50Delta?.classList).toContain('delta-neutral');

    const gpuP50Delta = gpu.querySelector('[data-delta="p50"]');
    expect(gpuP50Delta?.textContent).toBe('—');
    expect(gpuP50Delta?.classList).toContain('delta-neutral');
    expect(container.querySelectorAll('[data-delta]')).toHaveLength(18);
    expect(uplotState.instances).toHaveLength(0);
  });
});

describe('mountComparator', () => {
  let container: HTMLElement;
  let cleanup: (() => void) | undefined;

  beforeEach(() => {
    uplotState.instances.length = 0;
    container = document.createElement('div');
    document.body.append(container);
  });

  afterEach(() => {
    cleanup?.();
    cleanup = undefined;
    container.remove();
    vi.clearAllMocks();
  });

  it('loads selectors and comparison data, creates aligned charts, and destroys them on cleanup', async () => {
    const { ctx, compare } = makeContext();

    cleanup = await mountComparator(container, ctx, { a: 1, b: 2 });

    await vi.waitFor(() => {
      expect(container.querySelectorAll('tbody tr[data-metric]')).toHaveLength(6);
    });

    expect(container.querySelector('h1')?.textContent).toBe('Run A vs. Run B');
    const selectA = container.querySelector<HTMLSelectElement>('select[data-select="a"]');
    const selectB = container.querySelector<HTMLSelectElement>('select[data-select="b"]');
    expect(selectA).not.toBeNull();
    expect(selectB).not.toBeNull();
    expect(runOptions(selectA!)).toHaveLength(4);
    expect(runOptions(selectB!)).toHaveLength(4);
    expect(selectA?.value).toBe('1');
    expect(selectB?.value).toBe('2');
    expect(selectA?.querySelector('option')?.textContent).toBe('Select run…');
    expect(runOptions(selectA!)[0].textContent).toContain('firefox #1');
    expect(runOptions(selectA!)[0].textContent).toContain('after');
    expect(runOptions(selectA!)[0].textContent).toContain('main / abc1234');
    expect(runOptions(selectA!)[2].textContent).toContain('no tag');
    expect(compare).toHaveBeenCalledWith(1, 2, expect.any(AbortSignal));

    const sides = container.querySelectorAll('.compare-summary .compare-side');
    expect(sides).toHaveLength(2);
    expect(sides[0].textContent).toContain('firefox #1');
    expect(sides[0].textContent).toContain('after');
    expect(sides[0].textContent).toContain('abc1234');
    expect(sides[1].textContent).toContain('firefox #2');
    expect(sides[1].textContent).toContain('before');
    expect(sides[0].querySelector<HTMLAnchorElement>('a.detail-link')?.getAttribute('href')).toBe(
      '#/runs/1',
    );
    expect(sides[1].querySelector<HTMLAnchorElement>('a.detail-link')?.getAttribute('href')).toBe(
      '#/runs/2',
    );

    expect([...container.querySelectorAll('.compare-charts .chart-title')].map((el) => el.textContent)).toEqual([
      'RAM RSS',
      'RAM PSS',
      'CPU %',
      'GPU %',
      'VRAM',
    ]);
    expect(uplotState.instances).toHaveLength(5);
    expect(uplotState.instances[0].options.series[1]).toMatchObject({
      label: 'A — firefox #1',
      stroke: '#4c9aff',
    });
    expect(uplotState.instances[0].options.series[2]).toMatchObject({
      label: 'B — firefox #2',
      stroke: '#4cc38a',
    });

    const rssData = uplotState.instances[0].data;
    expect(rssData[0]).toEqual([0, 250, 500, 750, 1000]);
    expect(rssData[1][1]).toBe(110 * MIB);
    expect(rssData[2][1]).toBeNull();
    expect(rssData[1]).toEqual([100 * MIB, 110 * MIB, null, 120 * MIB, 130 * MIB]);
    expect(rssData[2]).toEqual([90 * MIB, null, 110 * MIB, null, 140 * MIB]);

    window.dispatchEvent(new Event('resize'));
    for (const chart of uplotState.instances) {
      expect(chart.setSize).toHaveBeenCalledWith({ width: 600, height: 200 });
    }

    cleanup?.();
    cleanup = undefined;
    for (const chart of uplotState.instances) {
      expect(chart.destroy).toHaveBeenCalledTimes(1);
      const resizeCalls = chart.setSize.mock.calls.length;
      window.dispatchEvent(new Event('resize'));
      expect(chart.setSize).toHaveBeenCalledTimes(resizeCalls);
    }
  });

  it.each([
    [{ a: null, b: 2 }],
    [{ a: 1, b: 1 }],
  ])('requires two different runs for %j without calling compare', async (initial) => {
    const { ctx, compare } = makeContext();

    cleanup = await mountComparator(container, ctx, initial);

    await vi.waitFor(() => {
      expect(container.querySelector('.empty-state')).not.toBeNull();
    });
    expect(container.querySelector('.empty-state')?.textContent).toContain('two different runs');
    expect(compare).not.toHaveBeenCalled();
    expect(uplotState.instances).toHaveLength(0);
  });

  it('navigates with the updated selection and null for an empty selector', async () => {
    const { ctx, navigate } = makeContext();
    cleanup = await mountComparator(container, ctx, { a: 1, b: 2 });
    await vi.waitFor(() => {
      expect(container.querySelectorAll('tbody tr[data-metric]')).toHaveLength(6);
    });

    const selectA = container.querySelector<HTMLSelectElement>('select[data-select="a"]')!;
    selectA.value = '3';
    selectA.dispatchEvent(new Event('change', { bubbles: true }));
    expect(navigate).toHaveBeenLastCalledWith({ name: 'compare', a: 3, b: 2 });

    const selectB = container.querySelector<HTMLSelectElement>('select[data-select="b"]')!;
    selectB.value = '';
    selectB.dispatchEvent(new Event('change', { bubbles: true }));
    expect(navigate).toHaveBeenLastCalledWith({ name: 'compare', a: 3, b: null });
  });

  it('renders compare failures in an alert without creating charts', async () => {
    const { ctx, compare } = makeContext();
    compare.mockRejectedValue(new Error('compare exploded'));

    cleanup = await mountComparator(container, ctx, { a: 1, b: 2 });

    await vi.waitFor(() => {
      expect(container.querySelector('.error-banner[role="alert"]')?.textContent).toBe(
        'compare exploded',
      );
    });
    expect(uplotState.instances).toHaveLength(0);
  });

  it('shows GPU and VRAM as unavailable only when both runs have all-null samples', async () => {
    const { ctx, compare } = makeContext();
    compare.mockResolvedValue({
      ...fixtureCompare,
      a: { ...fixtureCompare.a, samples: fixtureSeriesNoGpu },
      b: { ...fixtureCompare.b, samples: fixtureSeriesNoGpu },
    });

    cleanup = await mountComparator(container, ctx, { a: 1, b: 2 });

    await vi.waitFor(() => {
      expect(container.querySelectorAll('.chart-unavailable')).toHaveLength(2);
    });
    expect(uplotState.instances).toHaveLength(3);
    expect([...container.querySelectorAll('.chart-unavailable')].map((el) => el.textContent)).toEqual([
      'unavailable',
      'unavailable',
    ]);
    expect([...container.querySelectorAll('.compare-charts .chart-title')].map((el) => el.textContent)).toEqual([
      'RAM RSS',
      'RAM PSS',
      'CPU %',
      'GPU %',
      'VRAM',
    ]);
  });
});
