import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import type { ApiClient } from '../src/api';
import type {
  Event,
  LogLine,
  ProcessSamplesResponse,
  RunDetail,
  Series,
} from '../src/api/types';
import { createApp, type AppController } from '../src/app';
import {
  fixtureEvents,
  fixtureLogs,
  fixtureProcessSamples,
  fixtureRunDetail,
  fixtureRuns,
  fixtureSeries,
} from '../src/fixtures/contract';

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

interface DeferredDetail {
  getRun: Deferred<RunDetail>;
  getSamples: Deferred<Series>;
  getProcessSamples: Deferred<ProcessSamplesResponse>;
  getEvents: Deferred<Event[]>;
  getLogs: Deferred<LogLine[]>;
  signals: (AbortSignal | undefined)[];
}

function makeDeferredDetail(): DeferredDetail {
  return {
    getRun: deferred<RunDetail>(),
    getSamples: deferred<Series>(),
    getProcessSamples: deferred<ProcessSamplesResponse>(),
    getEvents: deferred<Event[]>(),
    getLogs: deferred<LogLine[]>(),
    signals: [],
  };
}

function makeApi(detail: DeferredDetail): ApiClient {
  return {
    listRuns: vi.fn<ApiClient['listRuns']>().mockResolvedValue(fixtureRuns),
    getRun: vi.fn<ApiClient['getRun']>((_id, signal) => {
      detail.signals.push(signal);
      return detail.getRun.promise;
    }),
    getSamples: vi.fn<ApiClient['getSamples']>((_id, signal) => {
      detail.signals.push(signal);
      return detail.getSamples.promise;
    }),
    getProcessSamples: vi.fn<ApiClient['getProcessSamples']>((_id, _query, signal) => {
      detail.signals.push(signal);
      return detail.getProcessSamples.promise;
    }),
    getEvents: vi.fn<ApiClient['getEvents']>((_id, _query, signal) => {
      detail.signals.push(signal);
      return detail.getEvents.promise;
    }),
    getLogs: vi.fn<ApiClient['getLogs']>((_id, _query, signal) => {
      detail.signals.push(signal);
      return detail.getLogs.promise;
    }),
    compare: vi.fn<ApiClient['compare']>(),
    exportRun: vi.fn<ApiClient['exportRun']>(),
  };
}

function runCardIds(root: HTMLElement): number[] {
  return [...root.querySelectorAll<HTMLElement>('.run-card')].map((card) =>
    Number(card.dataset.runId),
  );
}

describe('app route mounting', () => {
  let root: HTMLDivElement;
  let app: AppController | undefined;

  beforeEach(() => {
    root = document.createElement('div');
    document.body.append(root);
  });

  afterEach(() => {
    app?.destroy();
    app = undefined;
    root.remove();
  });

  it('never lets a superseded slow detail mount overwrite the newer session list', async () => {
    const detail = makeDeferredDetail();
    app = createApp(root, makeApi(detail));

    const detailRender = app.renderRoute('#/runs/1');
    const sessionsRender = app.renderRoute('#/');
    await sessionsRender;

    expect(runCardIds(root)).toEqual([1, 2, 3, 4]);
    expect(root.querySelector('.detail-view')).toBeNull();
    expect(root.querySelectorAll('[data-route-sequence]')).toHaveLength(1);
    expect(detail.signals.length).toBeGreaterThanOrEqual(5);
    expect(detail.signals.every((signal) => signal?.aborted)).toBe(true);

    detail.getRun.resolve(fixtureRunDetail);
    detail.getSamples.resolve(fixtureSeries);
    detail.getProcessSamples.resolve(fixtureProcessSamples);
    detail.getEvents.resolve(fixtureEvents);
    detail.getLogs.resolve(fixtureLogs);
    await detailRender;

    expect(runCardIds(root)).toEqual([1, 2, 3, 4]);
    expect(root.querySelector('.detail-view')).toBeNull();
    expect(root.querySelectorAll('[data-route-sequence]')).toHaveLength(1);
  });

  it('ignores a superseded mount that rejects after navigation', async () => {
    const detail = makeDeferredDetail();
    app = createApp(root, makeApi(detail));

    const detailRender = app.renderRoute('#/runs/1');
    const sessionsRender = app.renderRoute('#/');
    await sessionsRender;

    detail.getRun.reject(new Error('stale detail failure'));
    await detailRender;

    expect(root.querySelector('.error-banner')).toBeNull();
    expect(runCardIds(root)).toEqual([1, 2, 3, 4]);
  });

  it('marks the active navigation section and cleans up on destroy', async () => {
    const detail = makeDeferredDetail();
    const api = makeApi(detail);
    app = createApp(root, api);

    await app.renderRoute('#/');
    expect(root.querySelector('.app-nav a[aria-current="page"]')?.textContent).toBe('Sessions');

    const detailRender = app.renderRoute('#/runs/1');
    expect(root.querySelector('.app-nav a[aria-current="page"]')?.textContent).toBe('Sessions');
    expect(root.querySelector('.loading')?.textContent).toContain('Loading session detail');

    app.destroy();
    app = undefined;
    expect(root.querySelector('.app')).toBeNull();
    // Resolve after destroy so the pending promise settles without leaking work.
    detail.getRun.resolve(fixtureRunDetail);
    detail.getSamples.resolve(fixtureSeries);
    detail.getProcessSamples.resolve(fixtureProcessSamples);
    detail.getEvents.resolve(fixtureEvents);
    detail.getLogs.resolve(fixtureLogs);
    await detailRender;
  });

  it('renders the route shell rows for the session list', async () => {
    const listRuns = vi.fn<ApiClient['listRuns']>().mockResolvedValue(fixtureRuns);
    app = createApp(root, { ...makeApi(makeDeferredDetail()), listRuns });

    await app.renderRoute('#/');

    expect(listRuns).toHaveBeenCalledTimes(1);
    expect(runCardIds(root)).toEqual([1, 2, 3, 4]);
  });
});
