import { describe, expect, it, vi } from 'vitest';

import { ApiError, createApiClient } from '../src/api';
import type { RunsQuery } from '../src/api';

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json; charset=utf-8' },
  });
}

function setup(body: unknown, status = 200) {
  const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(jsonResponse(body, status));
  const client = createApiClient({ fetch: fetchMock });
  return { client, fetchMock };
}

async function rejectionOf(promise: Promise<unknown>): Promise<unknown> {
  return promise.then(
    () => {
      throw new Error('Expected the request to reject');
    },
    (error: unknown) => error,
  );
}

describe('API client success responses', () => {
  it('serializes run filters, omits empty values, and performs a plain GET', async () => {
    const runs = [{ id: 1, app: 'firefox' }, { id: 2, app: 'godot' }];
    const { client, fetchMock } = setup(runs);
    const query: RunsQuery = {
      app: 'fire fox',
      tag: '',
      branch: undefined,
      commit: 'abc123',
      from_ms: 0,
      to_ms: 1_000,
      limit: 200,
    };
    const originalQuery = { ...query };

    await expect(client.listRuns(query)).resolves.toEqual(runs);

    expect(query).toEqual(originalQuery);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe('/api/runs?app=fire+fox&commit=abc123&from_ms=0&to_ms=1000&limit=200');
    expect(init?.method).toBe('GET');
    expect(new Headers(init?.headers).has('content-type')).toBe(false);
  });

  it('gets a run detail and forwards the abort signal', async () => {
    const detail = { run: { id: 7 }, processes: [{ pid: 70, name: 'demo' }] };
    const { client, fetchMock } = setup(detail);
    const controller = new AbortController();

    await expect(client.getRun(7, controller.signal)).resolves.toEqual(detail);

    expect(fetchMock.mock.calls[0][0]).toBe('/api/runs/7');
    expect(fetchMock.mock.calls[0][1]?.signal).toBe(controller.signal);
  });

  it('gets tree samples', async () => {
    const samples = {
      t_ms: [0, 250],
      rss_bytes: [100, null],
      pss_bytes: [80, 90],
      cpu_pct: [10, 20],
      gpu_pct: [null, null],
      vram_bytes: [null, null],
      threads: [2, 3],
      fds: [4, 5],
    };
    const { client, fetchMock } = setup(samples);

    await expect(client.getSamples(7)).resolves.toEqual(samples);

    expect(fetchMock.mock.calls[0][0]).toBe('/api/runs/7/samples');
  });

  it('gets process samples with the optional pid filter', async () => {
    const processSamples = { processes: [{ pid: 71, name: 'worker', series: { t_ms: [0] } }] };
    const { client, fetchMock } = setup(processSamples);

    await expect(client.getProcessSamples(7, { pid: 71 })).resolves.toEqual(processSamples);

    expect(fetchMock.mock.calls[0][0]).toBe('/api/runs/7/process-samples?pid=71');
  });

  it('gets events and comma-joins kind filters without mutating them', async () => {
    const events = [{ id: 1, kind: 'spike_ram', t_ms: 500 }];
    const { client, fetchMock } = setup(events);
    const kind = ['spike_ram', 'mark'] as const;

    await expect(client.getEvents(7, { kind: [...kind] })).resolves.toEqual(events);

    expect(kind).toEqual(['spike_ram', 'mark']);
    expect(fetchMock.mock.calls[0][0]).toBe('/api/runs/7/events?kind=spike_ram%2Cmark');
  });

  it('gets logs with every supported filter', async () => {
    const logs = [{ t_ms: 400, stream: 'stderr', pid: 71, line: 'GPU memory high' }];
    const { client, fetchMock } = setup(logs);

    await expect(
      client.getLogs(7, {
        from_ms: 0,
        to_ms: 1_000,
        stream: 'stderr',
        q: 'GPU memory',
        limit: 1_000,
      }),
    ).resolves.toEqual(logs);

    expect(fetchMock.mock.calls[0][0]).toBe(
      '/api/runs/7/logs?from_ms=0&to_ms=1000&stream=stderr&q=GPU+memory&limit=1000',
    );
  });

  it('compares two runs', async () => {
    const comparison = {
      a: { run: { id: 1 }, samples: { t_ms: [0] } },
      b: { run: { id: 2 }, samples: { t_ms: [0] } },
      table: [{ metric: 'rss_bytes', delta_pct: { p50: 10, p95: 20, max: 30 } }],
    };
    const { client, fetchMock } = setup(comparison);

    await expect(client.compare(1, 2)).resolves.toEqual(comparison);

    expect(fetchMock.mock.calls[0][0]).toBe('/api/compare?a=1&b=2');
  });

  it('exports a run', async () => {
    const runExport = { run: { id: 7 }, samples: { t_ms: [0, 250] }, logs: [] };
    const { client, fetchMock } = setup(runExport);

    await expect(client.exportRun(7)).resolves.toEqual(runExport);

    expect(fetchMock.mock.calls[0][0]).toBe('/api/runs/7/export');
  });
});

describe('API client errors', () => {
  it('maps a 404 error body to ApiError', async () => {
    const { client } = setup(
      { error: { code: 'not_found', message: 'run 999 not found' } },
      404,
    );

    const error = await rejectionOf(client.getRun(999));

    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({
      name: 'ApiError',
      status: 404,
      code: 'not_found',
      message: 'run 999 not found',
    });
  });

  it('maps a 400 bad_request error body to ApiError', async () => {
    const { client } = setup(
      { error: { code: 'bad_request', message: 'invalid query parameter' } },
      400,
    );

    await expect(client.listRuns()).rejects.toMatchObject({
      status: 400,
      code: 'bad_request',
      message: 'invalid query parameter',
    });
  });

  it('maps a 500 internal error body to ApiError', async () => {
    const { client } = setup(
      { error: { code: 'internal', message: 'storage failure' } },
      500,
    );

    await expect(client.exportRun(7)).rejects.toMatchObject({
      status: 500,
      code: 'internal',
      message: 'storage failure',
    });
  });

  it('uses code unknown for a malformed error body', async () => {
    const { client } = setup({ error: { code: 'not_found' } }, 404);

    const error = await rejectionOf(client.getRun(999));

    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({ status: 404, code: 'unknown' });
    expect((error as ApiError).message).toContain('404');
  });

  it('uses code unknown for a non-JSON error body', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(
      new Response('storage exploded', { status: 500 }),
    );
    const client = createApiClient({ fetch: fetchMock });

    const error = await rejectionOf(client.getSamples(7));

    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({ status: 500, code: 'unknown' });
    expect((error as ApiError).message).toContain('500');
  });

  it('uses code unknown for invalid JSON in a success response', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(
      new Response('{not json', { status: 200 }),
    );
    const client = createApiClient({ fetch: fetchMock });

    const error = await rejectionOf(client.getSamples(7));

    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({ status: 200, code: 'unknown' });
    expect((error as ApiError).message).toContain('200');
  });

  it('rejects an empty successful response body', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(
      new Response('', { status: 200 }),
    );
    const client = createApiClient({ fetch: fetchMock });

    const error = await rejectionOf(client.getSamples(7));

    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({
      status: 200,
      code: 'unknown',
      message: 'Empty response body',
    });
  });

  it('rethrows transport failures unchanged', async () => {
    const transportError = new TypeError('network unavailable');
    const fetchMock = vi.fn<typeof fetch>().mockRejectedValue(transportError);
    const client = createApiClient({ fetch: fetchMock });

    const error = await rejectionOf(client.listRuns());

    expect(error).toBe(transportError);
  });
});
