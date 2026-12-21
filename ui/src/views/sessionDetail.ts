import type {
  Event,
  EventKind,
  LogLine,
  LogStream,
  ProcessInfo,
  ProcessSeries,
  RunDetail,
  RunSummary,
  Series,
} from '../api/types';
import type { ApiClient } from '../api';
import type { AppContext } from '../appContext';
import {
  createSessionCharts,
  type SessionChartSpec,
  type SessionChartsHandle,
} from '../charts/sessionCharts';
import { node, renderErrorBanner } from '../lib/dom';
import { filterEvents, filterLogs, filterProcesses } from '../lib/filters';
import { formatDateTime, formatDuration } from '../lib/format';
import { filterMarkerEvents, isMarkerKind, markerLogWindow } from '../lib/markers';
import {
  buildProcessChartDatasets,
  buildTotalChartDatasets,
  isGpuUnavailable,
  type ChartKey,
} from '../lib/uplotData';

type DetailMode = 'total' | 'subprocess';
type LogStreamFilter = LogStream | 'all';

const CHART_KEYS: ChartKey[] = ['ram', 'cpu', 'gpu', 'vram'];
const PROCESS_CHART_TITLES: Record<ChartKey, string> = {
  ram: 'Memory (PSS per subprocess)',
  cpu: 'CPU % per subprocess',
  gpu: 'GPU % per subprocess',
  vram: 'VRAM per subprocess',
};

interface HeaderRefs {
  element: HTMLElement;
  totalButton: HTMLButtonElement;
  subprocessButton: HTMLButtonElement;
}

interface EventsPanelRefs {
  element: HTMLElement;
  kindCheckboxes: HTMLDivElement;
  eventList: HTMLDivElement;
}

interface ProcessesPanelRefs {
  element: HTMLElement;
  processInput: HTMLInputElement;
  processList: HTMLDivElement;
}

interface LogsPanelRefs {
  element: HTMLElement;
  streamSelect: HTMLSelectElement;
  logQueryInput: HTMLInputElement;
  logList: HTMLDivElement;
}

interface DetailRefs {
  markerPanelHost: HTMLDivElement;
  chartGrid: HTMLDivElement;
  header: HeaderRefs;
  events: EventsPanelRefs;
  processes: ProcessesPanelRefs;
  logs: LogsPanelRefs;
}

interface DetailState {
  runDetail: RunDetail;
  samples: Series;
  processSamples: ProcessSeries[];
  events: Event[];
  logs: LogLine[];
  markerEvents: Event[];
  eventKinds: EventKind[];
  acceptedKinds: Set<EventKind>;
  mode: DetailMode;
  selectedEventId: number | null;
  highlightedPid: number | null;
  processQuery: string;
  logStream: LogStreamFilter;
  logQuery: string;
  markerLogRequest: number;
  charts: SessionChartsHandle | null;
}

interface DetailContext {
  state: DetailState;
  refs: DetailRefs;
  api: ApiClient;
  runId: number;
  isCancelled: () => boolean;
}

function appendMeta(parent: HTMLElement, label: string, value: string): void {
  parent.append(node('span', undefined, `${label}: ${value}`));
}

function emptyState(message: string): HTMLDivElement {
  return node('div', 'empty-state', message);
}

function buildHeader(run: RunSummary): HeaderRefs {
  const header = node('header', 'detail-header');
  const heading = node('div');
  const backLink = node('a', 'button button-small', '← Sessions');
  backLink.href = '#/';
  const title = node('h1', undefined, run.app);
  const meta = node('div', 'detail-meta');
  appendMeta(meta, 'App', run.app);
  appendMeta(meta, 'Tag', run.tag ?? '—');
  appendMeta(meta, 'Branch', run.git_branch ?? '—');
  appendMeta(meta, 'Commit', run.git_commit ?? '—');
  appendMeta(meta, 'Mode', run.mode);
  appendMeta(meta, 'Interval', formatDuration(run.interval_ms));
  appendMeta(meta, 'Start', formatDateTime(run.started_at_ms));
  appendMeta(
    meta,
    'Duration',
    formatDuration(run.ended_at_ms == null ? null : run.ended_at_ms - run.started_at_ms),
  );
  appendMeta(meta, 'Exit code', run.exit_code == null ? '—' : String(run.exit_code));
  heading.append(backLink, title, meta);

  const toolbar = node('div', 'toolbar');
  const modeToggle = node('div', 'mode-toggle');
  const totalButton = node('button', undefined, 'Total');
  totalButton.type = 'button';
  totalButton.dataset.mode = 'total';
  const subprocessButton = node('button', undefined, 'Per subprocess');
  subprocessButton.type = 'button';
  subprocessButton.dataset.mode = 'subprocess';
  modeToggle.append(totalButton, subprocessButton);
  toolbar.append(modeToggle);
  header.append(heading, toolbar);

  return { element: header, totalButton, subprocessButton };
}

function buildEventsPanel(): EventsPanelRefs {
  const panel = node('section', 'panel');
  const title = node('h2', 'panel-title', 'Events');
  const kindCheckboxes = node('div', 'kind-checkboxes');
  const body = node('div', 'panel-body');
  const eventList = node('div', 'event-list');
  body.append(eventList);
  panel.append(title, kindCheckboxes, body);
  return { element: panel, kindCheckboxes, eventList };
}

function buildProcessesPanel(): ProcessesPanelRefs {
  const panel = node('section', 'panel');
  const title = node('h2', 'panel-title', 'Subprocesses');
  const filterRow = node('div', 'filter-row');
  const field = node('label', 'field');
  const processInput = node('input', 'input');
  processInput.type = 'search';
  processInput.placeholder = 'Name, command, or pid';
  processInput.setAttribute('aria-label', 'Filter subprocesses');
  processInput.dataset.filter = 'processes';
  field.append(node('span', 'field-label', 'Filter'), processInput);
  filterRow.append(field);
  const body = node('div', 'panel-body');
  const processList = node('div', 'process-list');
  body.append(processList);
  panel.append(title, filterRow, body);
  return { element: panel, processInput, processList };
}

function buildLogsPanel(): LogsPanelRefs {
  const panel = node('section', 'panel');
  const title = node('h2', 'panel-title', 'Logs');
  const filterRow = node('div', 'filter-row');
  const streamField = node('label', 'field');
  const streamSelect = node('select', 'select');
  streamSelect.setAttribute('aria-label', 'Filter logs by stream');
  streamSelect.dataset.filter = 'log-stream';
  for (const stream of ['all', 'stdout', 'stderr'] as const) {
    const option = node('option', undefined, stream === 'all' ? 'All streams' : stream);
    option.value = stream;
    streamSelect.append(option);
  }
  streamField.append(node('span', 'field-label', 'Stream'), streamSelect);
  const logQueryField = node('label', 'field');
  const logQueryInput = node('input', 'input');
  logQueryInput.type = 'search';
  logQueryInput.placeholder = 'Filter log text';
  logQueryInput.setAttribute('aria-label', 'Filter log text');
  logQueryInput.dataset.filter = 'log-query';
  logQueryField.append(node('span', 'field-label', 'Text'), logQueryInput);
  filterRow.append(streamField, logQueryField);
  const body = node('div', 'panel-body');
  const logList = node('div', 'log-list');
  body.append(logList);
  panel.append(title, filterRow, body);
  return { element: panel, streamSelect, logQueryInput, logList };
}

function renderLogLines(container: HTMLElement, logs: LogLine[]): void {
  container.replaceChildren();
  if (logs.length === 0) {
    container.append(emptyState('No log lines match.'));
    return;
  }

  for (const log of logs) {
    const row = node('div', 'log-line');
    row.dataset.stream = log.stream;
    const streamClass = log.stream === 'stderr' ? 'log-stream log-stream-stderr' : 'log-stream';
    row.append(
      node('span', 'log-time', formatDuration(log.t_ms)),
      node('span', streamClass, log.stream),
      node('span', undefined, log.pid == null ? '—' : String(log.pid)),
      node('span', 'log-text', log.line),
    );
    container.append(row);
  }
}

function unavailableCard(key: 'gpu' | 'vram'): HTMLElement {
  const card = node('section', 'chart-card');
  card.dataset.chartKey = key;
  card.dataset.gpuUnavailable = 'true';
  const title = key === 'gpu' ? 'GPU %' : 'VRAM';
  card.append(
    node('h3', 'chart-title', title),
    node('div', 'chart-unavailable', `${title} unavailable for this run.`),
  );
  return card;
}

function kindBadge(kind: EventKind): HTMLSpanElement {
  const severity = kind.endsWith('_leak')
    ? 'badge badge-danger'
    : kind.startsWith('spike_')
      ? 'badge badge-warning'
      : 'badge';
  return node('span', severity, kind);
}

function processForEvent(processes: ProcessInfo[], event: Event): ProcessInfo | undefined {
  return event.pid == null ? undefined : processes.find((process) => process.pid === event.pid);
}

function createDetailState(
  runDetail: RunDetail,
  samples: Series,
  processSamples: ProcessSeries[],
  events: Event[],
  logs: LogLine[],
): DetailState {
  const eventKinds = [...new Set(events.map((event) => event.kind))];
  return {
    runDetail,
    samples,
    processSamples,
    events,
    logs,
    markerEvents: filterMarkerEvents(events),
    eventKinds,
    acceptedKinds: new Set(eventKinds),
    mode: 'total',
    selectedEventId: null,
    highlightedPid: null,
    processQuery: '',
    logStream: 'all',
    logQuery: '',
    markerLogRequest: 0,
    charts: null,
  };
}

function syncModeButtons(ctx: DetailContext): void {
  const { state, refs } = ctx;
  refs.header.totalButton.setAttribute('aria-pressed', String(state.mode === 'total'));
  refs.header.subprocessButton.setAttribute('aria-pressed', String(state.mode === 'subprocess'));
}

function renderCharts(ctx: DetailContext): void {
  const { state, refs } = ctx;
  state.charts?.destroy();
  state.charts = null;
  refs.chartGrid.replaceChildren();

  const gpuUnavailable =
    state.mode === 'total'
      ? isGpuUnavailable(state.samples)
      : state.processSamples.every((process) => isGpuUnavailable(process.series));
  const markers = state.markerEvents;
  const onMarkerClick = (event: Event) => selectMarker(ctx, event);
  const specs: SessionChartSpec[] = [];

  if (state.mode === 'total') {
    const datasets = buildTotalChartDatasets(state.samples);
    for (const key of CHART_KEYS) {
      if ((key === 'gpu' || key === 'vram') && gpuUnavailable) {
        continue;
      }
      const dataset = datasets[key];
      specs.push({
        key,
        title: dataset.title,
        data: dataset.data,
        seriesLabels: dataset.metricLabels,
        highlightedPid: state.highlightedPid,
        markers,
        onMarkerClick,
      });
    }
  } else {
    const datasets = buildProcessChartDatasets(state.processSamples);
    for (const key of CHART_KEYS) {
      if ((key === 'gpu' || key === 'vram') && gpuUnavailable) {
        continue;
      }
      const dataset = datasets[key];
      specs.push({
        key,
        title: PROCESS_CHART_TITLES[key],
        data: dataset.data,
        seriesLabels: dataset.labels,
        pids: dataset.pids,
        highlightedPid: state.highlightedPid,
        markers,
        onMarkerClick,
      });
    }
  }

  state.charts = createSessionCharts(refs.chartGrid, specs);
  if (gpuUnavailable) {
    refs.chartGrid.append(unavailableCard('gpu'), unavailableCard('vram'));
  }
}

function renderEventList(ctx: DetailContext): void {
  const { state, refs } = ctx;
  const filtered = filterEvents(state.events, [...state.acceptedKinds]);
  refs.events.eventList.replaceChildren();
  if (filtered.length === 0) {
    refs.events.eventList.append(emptyState('No events match the selected kinds.'));
    return;
  }

  for (const event of filtered) {
    const interactive = isMarkerKind(event.kind);
    const row = interactive ? node('button', 'event-row') : node('div', 'event-row');
    row.dataset.eventId = String(event.id);
    row.dataset.kind = event.kind;
    row.classList.toggle('selected', state.selectedEventId === event.id);
    if (row instanceof HTMLButtonElement) {
      row.type = 'button';
      row.setAttribute('aria-pressed', String(state.selectedEventId === event.id));
      row.addEventListener('click', () => selectMarker(ctx, event));
    }

    const processName =
      event.process_name ?? (event.pid == null ? '—' : `PID ${event.pid}`);
    row.append(
      node('span', 'event-time', formatDuration(event.t_ms)),
      kindBadge(event.kind),
      node('span', 'muted', processName),
      node('span', 'event-message', event.message),
    );
    refs.events.eventList.append(row);
  }
}

function renderProcessList(ctx: DetailContext): void {
  const { state, refs } = ctx;
  const filtered = filterProcesses(state.runDetail.processes, state.processQuery);
  refs.processes.processList.replaceChildren();
  if (filtered.length === 0) {
    refs.processes.processList.append(emptyState('No subprocesses match.'));
    return;
  }

  for (const process of filtered) {
    const row = node('button', 'process-row');
    row.type = 'button';
    row.dataset.pid = String(process.pid);
    row.classList.toggle('highlighted', state.highlightedPid === process.pid);
    row.setAttribute('aria-pressed', String(state.highlightedPid === process.pid));
    const command = node('span', 'process-cmdline', process.cmdline);
    command.title = process.cmdline;
    row.append(
      node('span', 'process-pid', String(process.pid)),
      node('span', 'process-name', process.name),
      command,
      node('span', 'badge', process.exited ? 'exited' : 'live'),
    );
    row.addEventListener('click', () => selectProcess(ctx, process.pid));
    refs.processes.processList.append(row);
  }
}

function renderLogList(ctx: DetailContext): void {
  const { state, refs } = ctx;
  renderLogLines(
    refs.logs.logList,
    filterLogs(state.logs, { stream: state.logStream, q: state.logQuery }),
  );
}

function wireKindFilters(ctx: DetailContext): void {
  const { state, refs } = ctx;
  for (const kind of state.eventKinds) {
    const label = node('label', 'kind-checkbox');
    const checkbox = node('input');
    checkbox.type = 'checkbox';
    checkbox.value = kind;
    checkbox.checked = true;
    checkbox.addEventListener('change', () => {
      if (checkbox.checked) {
        state.acceptedKinds.add(kind);
      } else {
        state.acceptedKinds.delete(kind);
      }
      renderEventList(ctx);
    });
    label.append(checkbox, node('span', undefined, kind));
    refs.events.kindCheckboxes.append(label);
  }
}

function closeMarkerPanel(ctx: DetailContext): void {
  const { state, refs } = ctx;
  state.selectedEventId = null;
  state.highlightedPid = null;
  state.markerLogRequest += 1;
  refs.markerPanelHost.replaceChildren();
  renderCharts(ctx);
  renderEventList(ctx);
  renderProcessList(ctx);
}

function renderMarkerPanel(ctx: DetailContext, event: Event): void {
  const { state, refs, api, runId, isCancelled } = ctx;
  refs.markerPanelHost.replaceChildren();
  const request = ++state.markerLogRequest;
  const panel = node('section', 'panel marker-panel');
  panel.dataset.eventId = String(event.id);
  const panelHeader = node('div', 'marker-panel-header');
  panelHeader.append(node('h2', 'marker-panel-title', event.kind), kindBadge(event.kind));
  const closeButton = node('button', 'button button-small', 'Close');
  closeButton.type = 'button';
  closeButton.setAttribute('aria-label', 'Close marker details');
  closeButton.addEventListener('click', () => closeMarkerPanel(ctx));
  panelHeader.append(closeButton);

  const process = processForEvent(state.runDetail.processes, event);
  const responsible =
    event.pid == null
      ? 'No specific process'
      : (event.process_name ?? process?.name ?? `PID ${event.pid}`);
  const panelMeta = node('div', 'marker-panel-meta');
  appendMeta(panelMeta, 'Time', formatDuration(event.t_ms));
  appendMeta(panelMeta, 'Process', responsible);
  if (event.pid != null) {
    appendMeta(panelMeta, 'PID', String(event.pid));
  }

  const markerLogs = node('div', 'log-list');
  markerLogs.append(node('div', 'loading', 'Loading logs around this marker…'));
  panel.append(
    panelHeader,
    panelMeta,
    node('div', 'event-message', event.message),
    node('h3', 'panel-title', 'Logs within ±3 s'),
    markerLogs,
  );
  refs.markerPanelHost.append(panel);

  void api
    .getLogs(runId, markerLogWindow(event.t_ms))
    .then((markerLogLines) => {
      if (isCancelled() || request !== state.markerLogRequest || state.selectedEventId !== event.id) {
        return;
      }
      renderLogLines(markerLogs, markerLogLines);
    })
    .catch((error: unknown) => {
      if (isCancelled() || request !== state.markerLogRequest || state.selectedEventId !== event.id) {
        return;
      }
      const message = error instanceof Error ? error.message : String(error);
      renderErrorBanner(markerLogs, new Error(`Failed to load marker logs: ${message}`));
    });
}

function selectMarker(ctx: DetailContext, event: Event): void {
  const { state } = ctx;
  state.selectedEventId = event.id;
  const hasProcessSeries =
    event.pid != null && state.processSamples.some((process) => process.pid === event.pid);
  state.highlightedPid = hasProcessSeries ? event.pid : null;
  if (hasProcessSeries) {
    state.mode = 'subprocess';
  }
  syncModeButtons(ctx);
  renderCharts(ctx);
  renderEventList(ctx);
  renderProcessList(ctx);
  renderMarkerPanel(ctx, event);
}

function selectProcess(ctx: DetailContext, pid: number): void {
  const { state } = ctx;
  state.highlightedPid = pid;
  state.mode = 'subprocess';
  syncModeButtons(ctx);
  renderCharts(ctx);
  renderProcessList(ctx);
}

function setMode(ctx: DetailContext, mode: DetailMode): void {
  const { state } = ctx;
  if (state.mode === mode) {
    return;
  }
  state.mode = mode;
  syncModeButtons(ctx);
  renderCharts(ctx);
}

export async function mountSessionDetail(
  container: HTMLElement,
  ctx: AppContext,
  runId: number,
  routerSignal?: AbortSignal,
): Promise<() => void> {
  if (routerSignal?.aborted) {
    return () => {};
  }

  const abortController = new AbortController();
  let cancelled = false;
  let detailContext: DetailContext | null = null;

  const cleanup = () => {
    if (cancelled) {
      return;
    }
    cancelled = true;
    routerSignal?.removeEventListener('abort', cleanup);
    abortController.abort();
    if (detailContext) {
      detailContext.state.charts?.destroy();
      detailContext.state.charts = null;
    }
  };
  routerSignal?.addEventListener('abort', cleanup, { once: true });
  const isCancelled = () => cancelled || routerSignal?.aborted === true;

  container.replaceChildren(node('div', 'loading', 'Loading session detail…'));

  try {
    const [runDetail, samples, processSamples, events, logs] = await Promise.all([
      ctx.api.getRun(runId, abortController.signal),
      ctx.api.getSamples(runId, abortController.signal),
      ctx.api.getProcessSamples(runId, {}, abortController.signal),
      ctx.api.getEvents(runId, {}, abortController.signal),
      ctx.api.getLogs(runId, { limit: 1000 }, abortController.signal),
    ]);

    if (isCancelled()) {
      cleanup();
      return cleanup;
    }

    const state = createDetailState(
      runDetail,
      samples,
      processSamples.processes,
      events,
      logs,
    );
    const header = buildHeader(runDetail.run);
    const eventsPanel = buildEventsPanel();
    const processesPanel = buildProcessesPanel();
    const logsPanel = buildLogsPanel();
    const markerPanelHost = node('div');
    const chartGrid = node('div', 'chart-grid');
    const detailLists = node('div', 'detail-lists');
    detailLists.append(eventsPanel.element, processesPanel.element, logsPanel.element);
    const root = node('div', 'detail-view');
    root.append(header.element, markerPanelHost, chartGrid, detailLists);
    container.replaceChildren(root);

    const detail: DetailContext = {
      state,
      refs: {
        markerPanelHost,
        chartGrid,
        header,
        events: eventsPanel,
        processes: processesPanel,
        logs: logsPanel,
      },
      api: ctx.api,
      runId,
      isCancelled,
    };
    detailContext = detail;

    header.totalButton.addEventListener('click', () => setMode(detail, 'total'));
    header.subprocessButton.addEventListener('click', () => setMode(detail, 'subprocess'));
    processesPanel.processInput.addEventListener('input', () => {
      state.processQuery = processesPanel.processInput.value;
      renderProcessList(detail);
    });
    logsPanel.streamSelect.addEventListener('change', () => {
      state.logStream = logsPanel.streamSelect.value as LogStreamFilter;
      renderLogList(detail);
    });
    logsPanel.logQueryInput.addEventListener('input', () => {
      state.logQuery = logsPanel.logQueryInput.value;
      renderLogList(detail);
    });

    wireKindFilters(detail);
    syncModeButtons(detail);
    renderCharts(detail);
    renderEventList(detail);
    renderProcessList(detail);
    renderLogList(detail);
    return cleanup;
  } catch (error: unknown) {
    if (!isCancelled()) {
      renderErrorBanner(container, error);
    }
    return cleanup;
  }
}
