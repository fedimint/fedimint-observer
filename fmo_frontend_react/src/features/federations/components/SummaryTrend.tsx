import type { ReactNode } from 'react';
import { chartSegments } from '../../../utils/chartSegments';

interface SummaryTrendProps {
  values: (number | null)[];
  stepped?: boolean;
  declining?: boolean;
  accent?: boolean;
  className: string;
  markers?: { values: (number | null)[]; render: (index: number) => ReactNode };
}

export function SummaryTrend({ values, stepped = false, declining = false, accent = false, className, markers }: SummaryTrendProps) {
  const segments = chartSegments(values).filter((segment) => segment.length > 1);
  const shown = markers ? chartSegments(markers.values).flat() : segments.flat();
  if (!shown.length) return null;

  const seen = shown.map(({ value }) => value);
  const min = Math.min(...seen);
  const range = Math.max(...seen) - min;
  const fill = accent ? 'from-accent/25 via-accent/8' : declining ? 'from-crit/22 via-crit/10' : 'from-ok/22 via-ok/10';
  const stroke = accent ? 'bg-accent/80' : declining ? 'bg-crit/45' : 'bg-ok/45';
  const position = (index: number, value: number) => ({
    x: index / Math.max(1, values.length - 1) * 100,
    y: range === 0 ? (markers ? 54 : 67) : 77 - (value - min) / range * 64,
  });

  return (
    <span className={`${className} ${markers ? '' : 'pointer-events-none -z-10'}`}>
      <span aria-hidden="true" className="pointer-events-none absolute inset-0">
        {segments.map((segment) => {
          const points: { x: number; y: number }[] = [];
          for (const { index, value } of segment) {
            const point = position(index, value);
            const last = points.at(-1);
            if (stepped && last) points.push({ x: point.x, y: last.y });
            points.push(point);
          }

          const line = points.map(({ x, y }) => `${x}% ${y}%`);
          const edge = [...points].reverse().map(({ x, y }) => {
            const horizontal = stepped ? `calc(${x}% + 1px)` : `${x}%`;
            return `${horizontal} calc(${y}% + 1.5px)`;
          });
          const first = points[0].x;
          const last = points[points.length - 1].x;

          return (
            <span key={segment[0].index} className="absolute inset-0">
              <span className={`absolute inset-0 bg-linear-to-b to-transparent ${fill}`}
                style={{ clipPath: `polygon(${first}% 100%, ${line.join(', ')}, ${last}% 100%)` }} />
              <span className={`absolute inset-0 ${stroke}`}
                style={{ clipPath: `polygon(${[...line, ...edge].join(', ')})` }} />
            </span>
          );
        })}
      </span>
      {markers && shown.map(({ index, value }) => {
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
