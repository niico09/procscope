import type { Series, SeriesMetricKey } from '../api/types';

export interface AlignedColumns {
  x: number[];
  columns: (number | null)[][];
}

export function alignSeriesColumns(
  seriesList: Series[],
  metric: SeriesMetricKey,
): AlignedColumns {
  const timestamps = new Set<number>();
  for (const series of seriesList) {
    for (const tMs of series.t_ms) {
      timestamps.add(tMs);
    }
  }
  const x = [...timestamps].sort((left, right) => left - right);

  const columns = seriesList.map((series) => {
    const valuesByTimestamp = new Map<number, number | null>();
    series.t_ms.forEach((tMs, index) => {
      valuesByTimestamp.set(tMs, series[metric][index] ?? null);
    });
    return x.map((tMs) => valuesByTimestamp.get(tMs) ?? null);
  });

  return { x, columns };
}
