/** Where a chart's typical measurement sits, as a share of the figure's height from its top (0) to its bottom (1): the part to show when the figure does not fit the screen */
export function figureFocus(values: readonly (number | null)[], max: number, plot: { top: number; height: number; of: number }): number {
  const measured = values.filter((value): value is number => value !== null && Number.isFinite(value)).sort((a, b) => a - b);
  if (measured.length === 0) return 0;
  const median = measured[Math.floor((measured.length - 1) / 2)];
  const level = max > 0 ? Math.min(1, Math.max(0, median / max)) : 0;
  return Number(((plot.top + plot.height * (1 - level)) / plot.of).toFixed(3));
}
