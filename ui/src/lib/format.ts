const BYTE_UNITS = ['KiB', 'MiB', 'GiB', 'TiB', 'PiB'] as const;

export function formatBytes(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) {
    return '—';
  }

  if (Math.abs(value) < 1024) {
    return `${Math.round(value)} B`;
  }

  let scaled = value;
  let unit: (typeof BYTE_UNITS)[number] = 'KiB';
  for (const nextUnit of BYTE_UNITS) {
    unit = nextUnit;
    scaled /= 1024;
    if (Math.abs(scaled) < 1024) {
      break;
    }
  }

  return `${scaled.toFixed(1)} ${unit}`;
}

export function formatPercent(value: number | null | undefined, digits = 1): string {
  if (value == null || !Number.isFinite(value)) {
    return '—';
  }

  return `${value.toFixed(digits)}%`;
}

export function formatDeltaPercent(value: number | null | undefined, digits = 1): string {
  if (value == null || !Number.isFinite(value)) {
    return '—';
  }

  const rounded = Number(value.toFixed(digits));
  if (rounded === 0) {
    return `${(0).toFixed(digits)}%`;
  }

  return `${rounded > 0 ? '+' : ''}${rounded.toFixed(digits)}%`;
}

export function formatDateTime(epochMs: number): string {
  const iso = new Date(epochMs).toISOString();
  return `${iso.slice(0, 10)} ${iso.slice(11, 19)} UTC`;
}

export function formatDuration(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) {
    return '—';
  }

  if (ms < 1000) {
    return `${Math.round(ms)} ms`;
  }

  if (ms < 60_000) {
    return `${(ms / 1000).toFixed(1)} s`;
  }

  const elapsedSeconds = Math.floor(ms / 1000);
  const minutes = Math.floor(elapsedSeconds / 60);
  const seconds = elapsedSeconds % 60;
  return `${minutes}m ${String(seconds).padStart(2, '0')}s`;
}
