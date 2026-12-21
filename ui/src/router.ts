export type Route =
  | { name: 'sessions' }
  | { name: 'detail'; runId: number }
  | { name: 'compare'; a: number | null; b: number | null };

function parseId(raw: string | null): number | null {
  if (raw === null || raw.trim() === '') return null;
  const value = Number(raw);
  return Number.isInteger(value) && value >= 0 ? value : null;
}

export function parseRoute(hash: string): Route {
  const withoutHash = hash.startsWith('#') ? hash.slice(1) : hash;
  const [pathPart = '', queryPart = ''] = withoutHash.split('?');
  const path = pathPart.startsWith('/') ? pathPart : `/${pathPart}`;
  const segments = path.split('/').filter(Boolean);

  if (segments[0] === 'runs' && segments.length === 2) {
    const runId = parseId(segments[1] ?? null);
    return runId === null ? { name: 'sessions' } : { name: 'detail', runId };
  }

  if (segments[0] === 'compare') {
    const params = new URLSearchParams(queryPart);
    return {
      name: 'compare',
      a: parseId(params.get('a')),
      b: parseId(params.get('b')),
    };
  }

  return { name: 'sessions' };
}

export function routeToHash(route: Route): string {
  switch (route.name) {
    case 'sessions':
      return '#/';
    case 'detail':
      return `#/runs/${route.runId}`;
    case 'compare': {
      const params = new URLSearchParams();
      if (route.a !== null) params.set('a', String(route.a));
      if (route.b !== null) params.set('b', String(route.b));
      const query = params.toString();
      return query ? `#/compare?${query}` : '#/compare';
    }
    default: {
      const exhaustive: never = route;
      return exhaustive;
    }
  }
}
