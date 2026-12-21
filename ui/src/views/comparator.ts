import type { AppContext } from '../appContext';
import type { CompareResponse, RunSummary, StatRow, StatValues } from '../api/types';
import { createComparatorCharts } from '../charts/comparatorCharts';
import { deltaClass, metricLabel, formatMetricValue } from '../lib/compare';
import { node, renderErrorBanner } from '../lib/dom';
import { formatDateTime, formatDeltaPercent, formatDuration } from '../lib/format';

const STAT_KEYS = ['p50', 'p95', 'max'] as const;
type StatKey = (typeof STAT_KEYS)[number];

function statCell(stat: StatValues, key: StatKey, side: 'a' | 'b', metric: StatRow['metric']): HTMLTableCellElement {
  const cell = document.createElement('td');
  cell.className = 'stat-value';
  cell.dataset.stat = `${side}.${key}`;
  cell.textContent = formatMetricValue(metric, stat[key]);
  return cell;
}

/** Render only the statistics table; chart construction lives in comparatorCharts. */
export function renderComparisonTable(container: HTMLElement, table: StatRow[]): void {
  const wrap = document.createElement('div');
  wrap.className = 'compare-table-wrap';
  const element = document.createElement('table');
  element.className = 'compare-table';

  const thead = document.createElement('thead');
  const groups = document.createElement('tr');
  const metricHeader = document.createElement('th');
  metricHeader.textContent = 'Metric';
  metricHeader.rowSpan = 2;
  metricHeader.scope = 'col';
  groups.append(metricHeader);

  for (const label of ['Run A', 'Run B', 'Δ B vs. A']) {
    const header = document.createElement('th');
    header.textContent = label;
    header.colSpan = 3;
    header.scope = 'colgroup';
    groups.append(header);
  }

  const statistics = document.createElement('tr');
  for (const group of ['A', 'B', 'Δ']) {
    for (const key of STAT_KEYS) {
      const header = document.createElement('th');
      header.textContent = key;
      header.scope = 'col';
      header.setAttribute('aria-label', `${group} ${key}`);
      statistics.append(header);
    }
  }
  thead.append(groups, statistics);

  const tbody = document.createElement('tbody');
  for (const row of table) {
    const tr = document.createElement('tr');
    tr.dataset.metric = row.metric;

    const name = document.createElement('td');
    name.className = 'metric-name';
    name.textContent = metricLabel(row.metric);
    tr.append(name);

    for (const key of STAT_KEYS) {
      tr.append(statCell(row.a, key, 'a', row.metric));
    }
    for (const key of STAT_KEYS) {
      tr.append(statCell(row.b, key, 'b', row.metric));
    }
    for (const key of STAT_KEYS) {
      const delta = row.delta_pct[key];
      const cell = document.createElement('td');
      cell.className = `stat-value delta-${deltaClass(delta)}`;
      cell.dataset.delta = key;
      cell.textContent = formatDeltaPercent(delta);
      tr.append(cell);
    }
    tbody.append(tr);
  }

  element.append(thead, tbody);
  wrap.append(element);
  container.replaceChildren(wrap);
}

function renderLoading(container: HTMLElement, message: string): void {
  container.replaceChildren(node('div', 'loading', message));
}

function runOptionLabel(run: RunSummary): string {
  const branchCommit = `${run.git_branch ?? '—'} / ${run.git_commit ?? '—'}`;
  return `${run.app} #${run.id} — ${run.tag ?? 'no tag'} — ${branchCommit} — ${formatDateTime(run.started_at_ms)}`;
}

function renderSummarySide(side: 'a' | 'b', run: RunSummary): HTMLElement {
  const card = document.createElement('article');
  card.className = 'compare-side';

  const heading = document.createElement('h3');
  const badge = document.createElement('span');
  badge.className = `badge badge-${side}`;
  badge.textContent = side.toUpperCase();
  heading.append(badge, document.createTextNode(`${run.app} #${run.id}`));
  card.append(heading);

  const duration = run.ended_at_ms === null ? null : run.ended_at_ms - run.started_at_ms;
  const details: [string, string][] = [
    ['Tag', run.tag ?? 'no tag'],
    ['Branch / commit', `${run.git_branch ?? '—'} / ${run.git_commit ?? '—'}`],
    ['Mode', run.mode],
    ['Interval', formatDuration(run.interval_ms)],
    ['Start', formatDateTime(run.started_at_ms)],
    ['Duration', formatDuration(duration)],
    ['Exit code', run.exit_code === null ? '—' : String(run.exit_code)],
  ];
  for (const [label, value] of details) {
    const paragraph = document.createElement('p');
    const strong = document.createElement('strong');
    strong.textContent = `${label}: `;
    paragraph.append(strong, document.createTextNode(value));
    card.append(paragraph);
  }

  const link = document.createElement('a');
  link.className = 'detail-link';
  link.href = `#/runs/${run.id}`;
  link.textContent = 'View run details';
  card.append(link);
  return card;
}

function renderSummary(container: HTMLElement, comparison: CompareResponse): void {
  const summary = document.createElement('div');
  summary.className = 'compare-summary';
  summary.append(
    renderSummarySide('a', comparison.a.run),
    renderSummarySide('b', comparison.b.run),
  );
  container.append(summary);
}

/** Mount the comparator, finish its initial load, and return its cleanup function. */
export async function mountComparator(
  container: HTMLElement,
  ctx: AppContext,
  initial: { a: number | null; b: number | null },
  routerSignal?: AbortSignal,
): Promise<() => void> {
  if (routerSignal?.aborted) {
    return () => {};
  }

  let active = true;
  let selectedA = initial.a;
  let selectedB = initial.b;
  let destroyCharts: (() => void) | null = null;
  const requestController = new AbortController();
  const listenerCleanups: (() => void)[] = [];

  const root = document.createElement('div');
  root.className = 'comparator';
  const cleanup = (): void => {
    if (!active) return;
    active = false;
    routerSignal?.removeEventListener('abort', cleanup);
    requestController.abort();
    for (const removeListener of listenerCleanups) {
      removeListener();
    }
    destroyCharts?.();
    destroyCharts = null;
    root.remove();
  };
  routerSignal?.addEventListener('abort', cleanup, { once: true });

  const pageHeading = document.createElement('div');
  pageHeading.className = 'page-heading';
  const headingText = document.createElement('div');
  const heading = document.createElement('h1');
  heading.textContent = 'Run A vs. Run B';
  const subtitle = document.createElement('p');
  subtitle.className = 'page-subtitle';
  subtitle.textContent = 'Overlay resource curves from each run start and compare percentile statistics.';
  headingText.append(heading, subtitle);
  pageHeading.append(headingText);

  const content = document.createElement('div');
  root.append(pageHeading, content);
  container.replaceChildren(root);
  renderLoading(content, 'Loading runs…');

  function createSelector(side: 'a' | 'b', runs: RunSummary[]): HTMLElement {
    const field = document.createElement('div');
    field.className = 'field';
    const label = document.createElement('label');
    label.className = 'field-label';
    label.htmlFor = `compare-run-${side}`;
    label.textContent = `Run ${side.toUpperCase()}`;

    const select = document.createElement('select');
    select.className = 'select';
    select.id = label.htmlFor;
    select.dataset.select = side;
    const placeholder = document.createElement('option');
    placeholder.value = '';
    placeholder.textContent = 'Select run…';
    select.append(placeholder);

    for (const run of runs) {
      const option = document.createElement('option');
      option.value = String(run.id);
      option.textContent = runOptionLabel(run);
      select.append(option);
    }

    const selected = side === 'a' ? selectedA : selectedB;
    select.value = selected === null ? '' : String(selected);
    const onChange = (): void => {
      const value = select.value === '' ? null : Number(select.value);
      if (side === 'a') {
        selectedA = value;
      } else {
        selectedB = value;
      }
      ctx.navigate({ name: 'compare', a: selectedA, b: selectedB });
    };
    select.addEventListener('change', onChange);
    listenerCleanups.push(() => select.removeEventListener('change', onChange));

    field.append(label, select);
    return field;
  }

  async function renderSelection(): Promise<void> {
    if (!active) return;
    destroyCharts?.();
    destroyCharts = null;

    if (selectedA === null || selectedB === null || selectedA === selectedB) {
      const empty = node(
        'div',
        'empty-state',
        'Select two different runs to compare their curves and statistics.',
      );
      content.replaceChildren(empty);
      return;
    }

    const a = selectedA;
    const b = selectedB;
    renderLoading(content, 'Comparing runs…');
    const comparison = await ctx.api.compare(a, b, requestController.signal);
    if (!active) return;

    content.replaceChildren();
    renderSummary(content, comparison);
    const charts = document.createElement('div');
    charts.className = 'compare-charts';
    content.append(charts);
    const table = document.createElement('div');
    renderComparisonTable(table, comparison.table);
    content.append(table);
    destroyCharts = createComparatorCharts(charts, comparison);
  }

  async function initialize(): Promise<void> {
    try {
      const runs = await ctx.api.listRuns({}, requestController.signal);
      if (!active) return;
      selectedA = runs.some((run) => run.id === selectedA) ? selectedA : null;
      selectedB = runs.some((run) => run.id === selectedB) ? selectedB : null;

      const selectors = document.createElement('div');
      selectors.className = 'compare-selectors';
      selectors.append(createSelector('a', runs), createSelector('b', runs));
      root.insertBefore(selectors, content);
      await renderSelection();
    } catch (error) {
      if (active) {
        destroyCharts?.();
        destroyCharts = null;
        renderErrorBanner(content, error);
      }
    }
  }

  await initialize();
  return cleanup;
}
