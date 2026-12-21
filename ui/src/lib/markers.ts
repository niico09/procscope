import type { Event, EventKind } from '../api/types';

export const MARKER_LOG_WINDOW_MS = 3000;

export function isMarkerKind(kind: EventKind): boolean {
  return kind.startsWith('spike_') || kind.endsWith('_leak') || kind === 'mark';
}

export function filterMarkerEvents(events: Event[]): Event[] {
  return events
    .filter((event) => isMarkerKind(event.kind))
    .sort((a, b) => a.t_ms - b.t_ms);
}

export function markerLogWindow(
  tMs: number,
  windowMs = MARKER_LOG_WINDOW_MS,
): { from_ms: number; to_ms: number } {
  return { from_ms: Math.max(0, tMs - windowMs), to_ms: tMs + windowMs };
}

export function findMarkerAt<T extends { t_ms: number }>(
  markers: T[],
  tMs: number,
  toleranceMs: number,
): T | null {
  let nearest: T | null = null;
  let nearestDistance = Number.POSITIVE_INFINITY;

  for (const marker of markers) {
    const distance = Math.abs(marker.t_ms - tMs);
    if (distance > toleranceMs) {
      continue;
    }
    if (
      nearest === null ||
      distance < nearestDistance ||
      (distance === nearestDistance && marker.t_ms < nearest.t_ms)
    ) {
      nearest = marker;
      nearestDistance = distance;
    }
  }

  return nearest;
}
