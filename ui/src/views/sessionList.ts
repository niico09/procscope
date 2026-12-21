import type { RunSummary } from '../api/types';
import type { AppContext } from '../appContext';
import { node, renderErrorBanner } from '../lib/dom';
import { dateRangeToMs, filterRuns } from '../lib/filters';
import {
  formatBytes,
  formatDateTime,
  formatDuration,
  formatPercent,
} from '../lib/format';

export interface SessionListState {
  app: string;
  tag: string;
  branch: string;
  commit: string;
  fromDate: string;
  toDate: string;
  selection: { a: number | null; b: number | null };
}

export function defaultSessionListState(): SessionListState {
  return {
    app: '',
    tag: '',
    branch: '',
    commit: '',
    fromDate: '',
    toDate: '',
    selection: { a: null, b: null },
  };
}

export interface SessionListHandlers {
  onFiltersChange?: (state: SessionListState) => void;
  onSelectionChange?: (selection: SessionListState['selection']) => void;
  onCompare?: (a: number, b: number) => void;
}

type FilterField = {
  filter: 'app' | 'tag' | 'branch' | 'commit' | 'from' | 'to';
  stateKey: 'app' | 'tag' | 'branch' | 'commit' | 'fromDate' | 'toDate';
  label: string;
  placeholder: string;
  type: 'text' | 'date';
};

const FILTER_FIELDS: FilterField[] = [
  { filter: 'app', stateKey: 'app', label: 'App', placeholder: 'app', type: 'text' },
  { filter: 'tag', stateKey: 'tag', label: 'Tag', placeholder: 'tag', type: 'text' },
  {
    filter: 'branch',
    stateKey: 'branch',
    label: 'Branch',
    placeholder: 'branch',
    type: 'text',
  },
  {
    filter: 'commit',
    stateKey: 'commit',
    label: 'Commit',
    placeholder: 'commit',
    type: 'text',
  },
  {
    filter: 'from',
    stateKey: 'fromDate',
    label: 'From date',
    placeholder: 'YYYY-MM-DD',
    type: 'date',
  },
  {
    filter: 'to',
    stateKey: 'toDate',
    label: 'To date',
    placeholder: 'YYYY-MM-DD',
    type: 'date',
  },
];

function summaryCard(key: string, label: string, value: string): HTMLDivElement {
  const card = node('div', 'summary-card');
  card.dataset.summary = key;
  card.append(
    node('span', 'summary-card-label', label),
    node('span', 'summary-card-value', value),
  );
  return card;
}

export function renderSessionList(
  container: HTMLElement,
  runs: RunSummary[],
  state: Partial<SessionListState> = {},
  handlers: SessionListHandlers = {},
): void {
  const defaults = defaultSessionListState();
  const currentState: SessionListState = {
    ...defaults,
    ...state,
    selection: { ...defaults.selection, ...state.selection },
  };

  const root = node('section', 'session-list');
  const heading = node('div', 'page-heading');
  const headingText = node('div');
  headingText.append(
    node('h1', undefined, 'Sessions'),
    node('p', 'page-subtitle', 'Profiled application runs'),
  );
  heading.append(headingText);

  const resultsBar = node('div', 'results-bar');
  const resultCount = node('span');
  const compareButton = node('button', 'button button-primary', 'Compare A vs. B');
  compareButton.type = 'button';
  compareButton.dataset.action = 'compare';
  resultsBar.append(resultCount, compareButton);

  const resultsRegion = node('div');
  resultsRegion.dataset.region = 'runs';

  function selectRun(runId: number, role: 'a' | 'b'): void {
    if (role === 'a') {
      if (currentState.selection.b === runId) currentState.selection.b = null;
      currentState.selection.a = runId;
    } else {
      if (currentState.selection.a === runId) currentState.selection.a = null;
      currentState.selection.b = runId;
    }

    renderResults();
    handlers.onSelectionChange?.({ ...currentState.selection });
  }

  function runCard(run: RunSummary): HTMLElement {
    const selectedA = currentState.selection.a === run.id;
    const selectedB = currentState.selection.b === run.id;
    const card = node('article', 'run-card');
    card.dataset.runId = String(run.id);
    card.classList.toggle('selected-a', selectedA);
    card.classList.toggle('selected-b', selectedB);

    const header = node('div', 'run-card-header');
    const title = node('div', 'run-card-title');
    const detailLink = node('a', 'detail-link', run.app);
    detailLink.href = `#/runs/${run.id}`;
    title.append(detailLink);
    if (run.tag) title.append(node('span', 'badge', run.tag));

    const selectionBadges = node('div', 'card-actions');
    if (selectedA) selectionBadges.append(node('span', 'badge badge-a', 'A'));
    if (selectedB) selectionBadges.append(node('span', 'badge badge-b', 'B'));
    header.append(title, selectionBadges);

    const duration = run.ended_at_ms === null
      ? '—'
      : formatDuration(run.ended_at_ms - run.started_at_ms);
    const meta = node('div', 'run-card-meta');
    meta.append(
      node('span', undefined, `${run.mode} · ${run.interval_ms} ms`),
      node('span', undefined, formatDateTime(run.started_at_ms)),
      node('span', undefined, `Duration ${duration}`),
      node('span', undefined, `Branch ${run.git_branch ?? '—'}`),
      node('span', undefined, `Commit ${run.git_commit?.slice(0, 7) ?? '—'}`),
    );

    const command = node('div', 'run-card-command mono', run.command.join(' '));
    command.title = run.command.join(' ');

    const summaries = node('div', 'summary-grid');
    summaries.append(
      summaryCard('max-rss', 'Max RAM', formatBytes(run.max_rss_bytes)),
      summaryCard('max-cpu', 'Max CPU', formatPercent(run.max_cpu_pct)),
      summaryCard('max-gpu', 'Max GPU', formatPercent(run.max_gpu_pct)),
      summaryCard('alerts', 'Alerts', String(run.alert_count)),
    );

    const actions = node('div', 'card-actions');
    for (const role of ['a', 'b'] as const) {
      const selected = role === 'a' ? selectedA : selectedB;
      const button = node('button', 'button button-small', `Select as ${role.toUpperCase()}`);
      button.type = 'button';
      button.dataset.select = role;
      button.setAttribute('aria-pressed', String(selected));
      button.addEventListener('click', () => selectRun(run.id, role));
      actions.append(button);
    }

    card.append(header, meta, command, summaries, actions);
    return card;
  }

  function renderResults(): void {
    const visibleRuns = filterRuns(runs, {
      app: currentState.app,
      tag: currentState.tag,
      branch: currentState.branch,
      commit: currentState.commit,
      ...dateRangeToMs(currentState.fromDate, currentState.toDate),
    });

    resultCount.textContent = `${visibleRuns.length} ${visibleRuns.length === 1 ? 'run' : 'runs'}`;
    const { a, b } = currentState.selection;
    compareButton.disabled = a === null || b === null || a === b;

    if (visibleRuns.length === 0) {
      const empty = node('div', 'empty-state', 'No runs match these filters.');
      empty.dataset.state = 'empty';
      resultsRegion.replaceChildren(empty);
      return;
    }

    const cards = node('div', 'run-cards');
    cards.append(...visibleRuns.map(runCard));
    resultsRegion.replaceChildren(cards);
  }

  compareButton.addEventListener('click', () => {
    const { a, b } = currentState.selection;
    if (a !== null && b !== null && a !== b) handlers.onCompare?.(a, b);
  });

  const filterBar = node('div', 'filter-bar');
  for (const field of FILTER_FIELDS) {
    const label = node('label', 'field');
    const input = node('input', 'input');
    input.type = field.type;
    input.dataset.filter = field.filter;
    input.placeholder = field.placeholder;
    input.value = currentState[field.stateKey];
    const updateFilter = () => {
      if (currentState[field.stateKey] === input.value) return;
      currentState[field.stateKey] = input.value;
      renderResults();
      handlers.onFiltersChange?.({
        ...currentState,
        selection: { ...currentState.selection },
      });
    };
    input.addEventListener('input', updateFilter);
    input.addEventListener('change', updateFilter);
    label.append(node('span', 'field-label', field.label), input);
    filterBar.append(label);
  }

  root.append(heading, filterBar, resultsBar, resultsRegion);
  container.replaceChildren(root);
  renderResults();
}

export async function mountSessionList(
  container: HTMLElement,
  ctx: AppContext,
  routerSignal?: AbortSignal,
): Promise<() => void> {
  if (routerSignal?.aborted) {
    return () => {};
  }

  let cancelled = false;
  const cleanup = () => {
    if (cancelled) {
      return;
    }
    cancelled = true;
    routerSignal?.removeEventListener('abort', cleanup);
  };
  routerSignal?.addEventListener('abort', cleanup, { once: true });
  container.replaceChildren(node('div', 'loading', 'Loading sessions…'));

  try {
    const runs = await ctx.api.listRuns();
    if (!cancelled && !routerSignal?.aborted) {
      renderSessionList(container, runs, undefined, {
        onCompare: (a, b) => ctx.navigate({ name: 'compare', a, b }),
      });
    }
  } catch (error) {
    if (!cancelled && !routerSignal?.aborted) {
      renderErrorBanner(container, error);
    }
  }

  return cleanup;
}
