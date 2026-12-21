import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ApiClient } from '../src/api/client';
import type { AppContext } from '../src/appContext';
import { fixtureRuns } from '../src/fixtures/contract';
import {
  defaultSessionListState,
  mountSessionList,
  renderSessionList,
  type SessionListHandlers,
} from '../src/views/sessionList';

let container: HTMLDivElement;

beforeEach(() => {
  container = document.createElement('div');
  document.body.append(container);
});

afterEach(() => {
  container.remove();
  vi.restoreAllMocks();
});

function visibleRunIds(): number[] {
  return Array.from(container.querySelectorAll<HTMLElement>('.run-card')).map((card) =>
    Number(card.dataset.runId),
  );
}

function filterInput(name: string): HTMLInputElement {
  const input = container.querySelector<HTMLInputElement>(`[data-filter="${name}"]`);
  if (!input) throw new Error(`Missing filter input: ${name}`);
  return input;
}

function setFilter(name: string, value: string): void {
  const input = filterInput(name);
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

function selectRun(runId: number, role: 'a' | 'b'): void {
  const button = container.querySelector<HTMLButtonElement>(
    `[data-run-id="${runId}"] [data-select="${role}"]`,
  );
  if (!button) throw new Error(`Missing selection button for run ${runId}, role ${role}`);
  button.click();
}

function compareButton(): HTMLButtonElement {
  const button = container.querySelector<HTMLButtonElement>('[data-action="compare"]');
  if (!button) throw new Error('Missing compare button');
  return button;
}

function localDateString(epochMs: number): string {
  const date = new Date(epochMs);
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return `${date.getFullYear()}-${month}-${day}`;
}

function makeApi(listRuns: ApiClient['listRuns']): ApiClient {
  return {
    listRuns,
    getRun: vi.fn(),
    getSamples: vi.fn(),
    getProcessSamples: vi.fn(),
    getEvents: vi.fn(),
    getLogs: vi.fn(),
    compare: vi.fn(),
    exportRun: vi.fn(),
  };
}

function render(handlers?: SessionListHandlers): void {
  renderSessionList(container, fixtureRuns, undefined, handlers);
}

describe('renderSessionList', () => {
  it('renders fixture cards in API order with metadata and summary values', () => {
    render();

    expect(visibleRunIds()).toEqual([1, 2, 3, 4]);
    const runOne = container.querySelector<HTMLElement>('[data-run-id="1"]');
    expect(runOne).not.toBeNull();
    expect(runOne?.querySelector('a.detail-link')?.getAttribute('href')).toBe('#/runs/1');
    expect(runOne?.querySelector('a.detail-link')?.textContent).toBe('firefox');
    expect(runOne?.textContent).toContain('after');
    expect(runOne?.textContent).toContain('2023-11-14 22:13:20 UTC');
    expect(runOne?.textContent).toContain('30.0 s');
    expect(runOne?.textContent).toContain('main');
    expect(runOne?.textContent).toContain('abc1234');
    expect(runOne?.textContent).toContain('firefox --new-instance');

    const summaries = Array.from(
      runOne?.querySelectorAll<HTMLElement>('[data-summary]') ?? [],
    ).map((summary) => ({
      key: summary.dataset.summary,
      label: summary.querySelector('.summary-card-label')?.textContent,
      value: summary.querySelector('.summary-card-value')?.textContent,
    }));
    expect(summaries).toEqual([
      { key: 'max-rss', label: 'Max RAM', value: '512.0 MiB' },
      { key: 'max-cpu', label: 'Max CPU', value: '145.2%' },
      { key: 'max-gpu', label: 'Max GPU', value: '62.5%' },
      { key: 'alerts', label: 'Alerts', value: '3' },
    ]);

    const runThree = container.querySelector<HTMLElement>('[data-run-id="3"]');
    expect(
      runThree?.querySelector('[data-summary="max-gpu"] .summary-card-value')?.textContent,
    ).toBe('—');
    expect(runThree?.textContent).toContain('attach');
    expect(runThree?.textContent).toContain('feature/level');
  });

  it.each([
    ['app', 'fire', [1, 2]],
    ['tag', 'after', [1]],
    ['branch', 'feature', [3]],
    ['commit', 'aaa1', [4]],
  ])('filters by %s through DOM input events', (name, value, expectedIds) => {
    render();

    setFilter(name, value);

    expect(visibleRunIds()).toEqual(expectedIds);
  });

  it('filters by a local calendar date range', () => {
    render();
    const runOneDay = localDateString(fixtureRuns[0].started_at_ms);

    setFilter('to', runOneDay);
    const fromInput = filterInput('from');
    fromInput.value = runOneDay;
    fromInput.dispatchEvent(new Event('change', { bubbles: true }));

    expect(filterInput('from').type).toBe('date');
    expect(filterInput('to').type).toBe('date');
    expect(visibleRunIds()).toEqual([1]);
  });

  it('combines filters and reports their current state', () => {
    const onFiltersChange = vi.fn();
    render({ onFiltersChange });

    setFilter('app', 'FIRE');
    setFilter('tag', 'before');
    setFilter('branch', 'main');
    setFilter('commit', 'def5');
    const runTwoDay = localDateString(fixtureRuns[1].started_at_ms);
    setFilter('from', runTwoDay);
    setFilter('to', runTwoDay);

    expect(visibleRunIds()).toEqual([2]);
    expect(onFiltersChange).toHaveBeenLastCalledWith({
      ...defaultSessionListState(),
      app: 'FIRE',
      tag: 'before',
      branch: 'main',
      commit: 'def5',
      fromDate: runTwoDay,
      toDate: runTwoDay,
    });
  });

  it('shows an empty state for no matches and restores all runs when cleared', () => {
    render();

    setFilter('app', 'not-an-app');
    expect(visibleRunIds()).toEqual([]);
    expect(container.querySelector('[data-region="runs"] [data-state="empty"]')).not.toBeNull();

    setFilter('app', '');
    expect(visibleRunIds()).toEqual([1, 2, 3, 4]);
    expect(container.querySelector('[data-state="empty"]')).toBeNull();
  });

  it('updates results without rebuilding the focused filter and preserves selection', () => {
    const onFiltersChange = vi.fn();
    render({ onFiltersChange });
    selectRun(1, 'a');
    const input = filterInput('app');
    input.focus();

    input.value = 'fire';
    input.dispatchEvent(new Event('input', { bubbles: true }));

    expect(filterInput('app')).toBe(input);
    expect(document.activeElement).toBe(input);
    expect(visibleRunIds()).toEqual([1, 2]);
    expect(container.querySelector('[data-run-id="1"]')?.classList.contains('selected-a')).toBe(
      true,
    );
    expect(onFiltersChange).toHaveBeenLastCalledWith(
      expect.objectContaining({ app: 'fire', selection: { a: 1, b: null } }),
    );
  });

  it('tracks A/B selection and invokes onCompare for two different runs', () => {
    const onSelectionChange = vi.fn();
    const onCompare = vi.fn();
    render({ onSelectionChange, onCompare });

    expect(compareButton().disabled).toBe(true);
    selectRun(1, 'a');
    selectRun(2, 'b');

    const runOne = container.querySelector<HTMLElement>('[data-run-id="1"]');
    const runTwo = container.querySelector<HTMLElement>('[data-run-id="2"]');
    expect(runOne?.classList.contains('selected-a')).toBe(true);
    expect(runTwo?.classList.contains('selected-b')).toBe(true);
    expect(runOne?.querySelector('.badge-a')?.textContent).toBe('A');
    expect(runTwo?.querySelector('.badge-b')?.textContent).toBe('B');
    expect(runOne?.querySelector('[data-select="a"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(runTwo?.querySelector('[data-select="b"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(onSelectionChange).toHaveBeenLastCalledWith({ a: 1, b: 2 });
    expect(compareButton().disabled).toBe(false);

    compareButton().click();
    expect(onCompare).toHaveBeenCalledWith(1, 2);
  });

  it('clears the opposite role on the same run and keeps a role when clicked again', () => {
    const onCompare = vi.fn();
    render({ onCompare });

    selectRun(1, 'b');
    selectRun(1, 'b');
    expect(container.querySelector('[data-run-id="1"]')?.classList.contains('selected-b')).toBe(
      true,
    );
    selectRun(1, 'a');

    let runOne = container.querySelector<HTMLElement>('[data-run-id="1"]');
    expect(runOne?.classList.contains('selected-a')).toBe(true);
    expect(runOne?.classList.contains('selected-b')).toBe(false);
    expect(runOne?.querySelector('[data-select="a"]')?.getAttribute('aria-pressed')).toBe('true');
    expect(runOne?.querySelector('[data-select="b"]')?.getAttribute('aria-pressed')).toBe('false');
    expect(compareButton().disabled).toBe(true);

    selectRun(1, 'a');
    selectRun(1, 'b');
    runOne = container.querySelector<HTMLElement>('[data-run-id="1"]');
    expect(runOne?.classList.contains('selected-a')).toBe(false);
    expect(runOne?.classList.contains('selected-b')).toBe(true);
    expect(compareButton().disabled).toBe(true);

    compareButton().click();
    expect(onCompare).not.toHaveBeenCalled();
  });
});

describe('mountSessionList', () => {
  it('loads runs with a bare listRuns call and navigates to compare', async () => {
    const listRuns = vi.fn().mockResolvedValue(fixtureRuns);
    const navigate = vi.fn();
    const ctx: AppContext = { api: makeApi(listRuns), navigate };

    const mounting = mountSessionList(container, ctx);
    expect(container.querySelector('.loading')).not.toBeNull();
    const cleanup = await mounting;

    expect(listRuns).toHaveBeenCalledWith();
    expect(visibleRunIds()).toEqual([1, 2, 3, 4]);
    selectRun(1, 'a');
    selectRun(2, 'b');
    compareButton().click();
    expect(navigate).toHaveBeenCalledWith({ name: 'compare', a: 1, b: 2 });

    container.replaceChildren();
    expect(() => cleanup()).not.toThrow();
  });

  it('renders the error message in an alert and returns a cleanup function', async () => {
    const listRuns = vi.fn().mockRejectedValue(new Error('storage unavailable'));
    const ctx: AppContext = { api: makeApi(listRuns), navigate: vi.fn() };

    const cleanup = await mountSessionList(container, ctx);

    const alert = container.querySelector('.error-banner[role="alert"]');
    expect(alert?.textContent).toBe('storage unavailable');
    expect(container.querySelector('.loading')).toBeNull();
    expect(() => cleanup()).not.toThrow();
  });
});
