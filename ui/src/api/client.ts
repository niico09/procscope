import type {
  ApiErrorCode,
  CompareResponse,
  Event,
  EventKind,
  LogLine,
  LogsQuery,
  ProcessSamplesResponse,
  RunDetail,
  RunExport,
  RunSummary,
  RunsQuery,
  Series,
} from './types';

export class ApiError extends Error {
  readonly status: number;
  readonly code: ApiErrorCode | 'unknown';

  constructor(message: string, status: number, code: ApiErrorCode | 'unknown' = 'unknown') {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

export interface ApiClient {
  listRuns(query?: RunsQuery, signal?: AbortSignal): Promise<RunSummary[]>;
  getRun(id: number, signal?: AbortSignal): Promise<RunDetail>;
  getSamples(id: number, signal?: AbortSignal): Promise<Series>;
  getProcessSamples(
    id: number,
    query?: { pid?: number },
    signal?: AbortSignal,
  ): Promise<ProcessSamplesResponse>;
  getEvents(id: number, query?: { kind?: EventKind[] }, signal?: AbortSignal): Promise<Event[]>;
  getLogs(id: number, query?: LogsQuery, signal?: AbortSignal): Promise<LogLine[]>;
  compare(a: number, b: number, signal?: AbortSignal): Promise<CompareResponse>;
  exportRun(id: number, signal?: AbortSignal): Promise<RunExport>;
}

type QueryValue = string | number | readonly string[] | null | undefined;
type Query = Record<string, QueryValue>;

function buildUrl(path: string, query: Query): string {
  const params = new URLSearchParams();

  for (const [key, value] of Object.entries(query)) {
    if (value === undefined || value === null || value === '') {
      continue;
    }

    const serialized = Array.isArray(value) ? value.join(',') : String(value);
    if (serialized !== '') {
      params.append(key, serialized);
    }
  }

  const search = params.toString();
  return search === '' ? path : `${path}?${search}`;
}

function isApiErrorCode(value: unknown): value is ApiErrorCode {
  return value === 'bad_request' || value === 'not_found' || value === 'internal';
}

function parseErrorBody(body: string): { code: ApiErrorCode; message: string } | undefined {
  try {
    const parsed: unknown = JSON.parse(body);
    if (typeof parsed !== 'object' || parsed === null || !('error' in parsed)) {
      return undefined;
    }

    const error: unknown = parsed.error;
    if (typeof error !== 'object' || error === null) {
      return undefined;
    }

    const { code, message } = error as { code?: unknown; message?: unknown };
    if (isApiErrorCode(code) && typeof message === 'string') {
      return { code, message };
    }
  } catch {
    // The caller maps malformed and non-JSON error bodies to code "unknown".
  }

  return undefined;
}

export function createApiClient(
  options: { fetch?: typeof fetch; baseUrl?: string } = {},
): ApiClient {
  const fetchImpl = options.fetch ?? globalThis.fetch.bind(globalThis);
  const baseUrl = options.baseUrl ?? '';

  async function request<T>(path: string, query: Query = {}, signal?: AbortSignal): Promise<T> {
    const response = await fetchImpl(buildUrl(`${baseUrl}${path}`, query), {
      method: 'GET',
      signal,
    });
    const body = await response.text();

    if (!response.ok) {
      const error = parseErrorBody(body);
      if (error) {
        throw new ApiError(error.message, response.status, error.code);
      }
      throw new ApiError(
        `Request failed with HTTP ${response.status}: malformed error response`,
        response.status,
        'unknown',
      );
    }

    if (body.trim() === '') {
      throw new ApiError('Empty response body', response.status, 'unknown');
    }

    try {
      return JSON.parse(body) as T;
    } catch {
      throw new ApiError(
        `Invalid JSON in successful HTTP ${response.status} response`,
        response.status,
        'unknown',
      );
    }
  }

  return {
    listRuns: (query = {}, signal) => request<RunSummary[]>('/api/runs', query, signal),
    getRun: (id, signal) => request<RunDetail>(`/api/runs/${id}`, {}, signal),
    getSamples: (id, signal) => request<Series>(`/api/runs/${id}/samples`, {}, signal),
    getProcessSamples: (id, query = {}, signal) =>
      request<ProcessSamplesResponse>(`/api/runs/${id}/process-samples`, query, signal),
    getEvents: (id, query = {}, signal) =>
      request<Event[]>(`/api/runs/${id}/events`, query, signal),
    getLogs: (id, query = {}, signal) =>
      request<LogLine[]>(`/api/runs/${id}/logs`, query, signal),
    compare: (a, b, signal) => request<CompareResponse>('/api/compare', { a, b }, signal),
    exportRun: (id, signal) => request<RunExport>(`/api/runs/${id}/export`, {}, signal),
  };
}
