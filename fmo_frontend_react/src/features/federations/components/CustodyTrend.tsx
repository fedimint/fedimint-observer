import { useState, type PointerEvent } from 'react';
import type { CustodySnapshot } from '../../../types/api';
import { formatBitcoinAmount } from '../../../utils/format';
import { formatUtcDate } from '../../../utils/time';
import { sampledCustody } from '../lib/summaryTrends';
import { SummaryTrend } from './SummaryTrend';

interface CustodyTrendProps {
  snapshots: (CustodySnapshot | undefined)[];
  className: string;
}

function markerTone(snapshot: CustodySnapshot | undefined) {
  if (snapshot?.estimated) return snapshot.unknown ? 'border border-warn bg-surface' : 'border border-accent bg-surface';
  return snapshot?.unknown ? 'bg-warn' : 'bg-accent';
}

/** The custody line with a mouse-only readout, so the chart can sit inside a link */
export function CustodyTrend({ snapshots, className }: CustodyTrendProps) {
  const [active, setActive] = useState<number | null>(null);
  const recorded = snapshots.flatMap((snapshot, index) => snapshot ? [index] : []);
  if (!recorded.length) return null;

  const last = snapshots.length - 1;
  const hover = (event: PointerEvent<HTMLSpanElement>) => {
    if (event.pointerType !== 'mouse') return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const target = Math.round(Math.min(1, Math.max(0, (event.clientX - bounds.left) / Math.max(1, bounds.width))) * last);
    setActive(recorded.reduce((best, index) => Math.abs(index - target) < Math.abs(best - target) ? index : best));
  };
  const point = active === null ? null : snapshots[active];
  const x = (active ?? 0) / Math.max(1, last) * 100;

  return (
    <span aria-hidden="true" className={`relative mx-1 block ${className}`} onPointerMove={hover} onPointerLeave={() => setActive(null)}>
      <SummaryTrend
        className="pointer-events-none absolute inset-0 block"
        values={snapshots.map(sampledCustody)}
        accent
        markers={{
          values: snapshots.map((snapshot) => snapshot?.assets ?? null),
          render: (index) => (
            <span className={`block rounded-full ring-2 ring-surface ${index === active ? 'size-2.5' : 'size-1.5'} ${markerTone(snapshots[index])}`} />
          ),
        }}
      />
      {point && <span className="pointer-events-none absolute inset-y-0 w-px bg-accent opacity-60" style={{ left: `${x}%` }} />}
      {point && (
        <span
          className="pointer-events-none absolute bottom-full z-30 mb-2 block w-max max-w-80 rounded-lg border border-line-strong bg-surface px-3 py-2 text-left text-xs leading-relaxed text-ink-2 shadow-lg"
          style={{ left: `${x}%`, transform: `translateX(-${x}%)` }}
        >
          <strong className="text-ink">{formatUtcDate(point.day)} (UTC) · {formatBitcoinAmount(point.assets)}</strong>
          <br />{point.reporting} of {point.reporting + point.unknown} active public federations reporting
          <br />{point.estimated ? 'Estimated from peg-ins and peg-outs, so left out of the 7-day change' : 'Last successful observation of the day'}
        </span>
      )}
    </span>
  );
}
