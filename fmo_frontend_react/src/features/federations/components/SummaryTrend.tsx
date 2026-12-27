import type { ReactNode } from 'react';
import { chartSegments } from '../../../utils/chartSegments';

interface SummaryTrendProps {
  values: (number | null)[];
  className: string;
  markers: { values: (number | null)[]; render: (index: number) => ReactNode };
}

export function SummaryTrend({ values, className, markers }: SummaryTrendProps) {
  const segments = chartSegments(values).filter((segment) => segment.length > 1);
  const shown = chartSegments(markers.values).flat();
  if (!shown.length) return null;

  const seen = shown.map(({ value }) => value);
  const min = Math.min(...seen);
  const range = Math.max(...seen) - min;
  const position = (index: number, value: number) => ({
    x: index / Math.max(1, values.length - 1) * 100,
    y: range === 0 ? 54 : 77 - (value - min) / range * 64,
  });

  return (
    <span className={className}>
      <span aria-hidden="true" className="pointer-events-none absolute inset-0">
        {segments.map((segment) => {
          const points = segment.map(({ index, value }) => position(index, value));
          const line = points.map(({ x, y }) => `${x}% ${y}%`);
          const edge = [...points].reverse().map(({ x, y }) => `${x}% calc(${y}% + 1.5px)`);
          const first = points[0].x;
          const last = points[points.length - 1].x;

          return (
            <span key={segment[0].index} className="absolute inset-0">
              <span className="absolute inset-0 bg-linear-to-b from-accent/25 via-accent/8 to-transparent"
                style={{ clipPath: `polygon(${first}% 100%, ${line.join(', ')}, ${last}% 100%)` }} />
              <span className="absolute inset-0 bg-accent/80"
                style={{ clipPath: `polygon(${[...line, ...edge].join(', ')})` }} />
            </span>
          );
        })}
      </span>
      {shown.map(({ index, value }) => {
        const { x, y } = position(index, value);
        return (
          <span key={index} className="absolute -translate-x-1/2 -translate-y-1/2" style={{ left: `${x}%`, top: `${y}%` }}>
            {markers.render(index)}
          </span>
        );
      })}
    </span>
  );
}
