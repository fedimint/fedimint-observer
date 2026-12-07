import { chartSegments } from '../../../utils/chartSegments';

interface SummaryTrendProps {
  values: (number | null)[];
  stepped?: boolean;
  declining?: boolean;
  className: string;
}

export function SummaryTrend({ values, stepped = false, declining = false, className }: SummaryTrendProps) {
  const segments = chartSegments(values).filter((segment) => segment.length > 1);
  if (!segments.length) return null;

  const seen = segments.flat().map(({ value }) => value);
  const min = Math.min(...seen);
  const range = Math.max(...seen) - min;
  const fill = declining ? 'from-crit/22 via-crit/10' : 'from-ok/22 via-ok/10';
  const stroke = declining ? 'bg-crit/45' : 'bg-ok/45';

  return (
    <span aria-hidden="true" className={`pointer-events-none -z-10 ${className}`}>
      {segments.map((segment) => {
        const points: { x: number; y: number }[] = [];
        for (const { index, value } of segment) {
          const x = index / (values.length - 1) * 100;
          const y = range === 0 ? 67 : 77 - (value - min) / range * 64;
          const last = points.at(-1);
          if (stepped && last) points.push({ x, y: last.y });
          points.push({ x, y });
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
  );
}
