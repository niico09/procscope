import { describe, expect, it } from 'vitest';
import { parseRoute, routeToHash } from '../src/router';

describe('parseRoute', () => {
  it('defaults to the session list for empty or unknown hashes', () => {
    expect(parseRoute('')).toEqual({ name: 'sessions' });
    expect(parseRoute('#/')).toEqual({ name: 'sessions' });
    expect(parseRoute('#/unknown/path')).toEqual({ name: 'sessions' });
    expect(parseRoute('#/compare')).toEqual({ name: 'compare', a: null, b: null });
  });

  it('parses run detail routes with or without a leading hash slash', () => {
    expect(parseRoute('#/runs/1')).toEqual({ name: 'detail', runId: 1 });
    expect(parseRoute('/runs/42')).toEqual({ name: 'detail', runId: 42 });
    expect(parseRoute('#/runs/nope')).toEqual({ name: 'sessions' });
    expect(parseRoute('#/runs/-3')).toEqual({ name: 'sessions' });
  });

  it('parses compare routes and validates ids', () => {
    expect(parseRoute('#/compare?a=1&b=2')).toEqual({ name: 'compare', a: 1, b: 2 });
    expect(parseRoute('#/compare?b=7')).toEqual({ name: 'compare', a: null, b: 7 });
    expect(parseRoute('#/compare?a=bad&b=2')).toEqual({ name: 'compare', a: null, b: 2 });
  });
});

describe('routeToHash', () => {
  it('serializes every route', () => {
    expect(routeToHash({ name: 'sessions' })).toBe('#/');
    expect(routeToHash({ name: 'detail', runId: 9 })).toBe('#/runs/9');
    expect(routeToHash({ name: 'compare', a: 1, b: 2 })).toBe('#/compare?a=1&b=2');
    expect(routeToHash({ name: 'compare', a: 1, b: null })).toBe('#/compare?a=1');
    expect(routeToHash({ name: 'compare', a: null, b: null })).toBe('#/compare');
  });

  it('round-trips through parseRoute', () => {
    const routes = [
      { name: 'sessions' as const },
      { name: 'detail' as const, runId: 7 },
      { name: 'compare' as const, a: 1, b: 2 },
    ];
    for (const route of routes) {
      expect(parseRoute(routeToHash(route))).toEqual(route);
    }
  });
});
