import type { ReactNode } from 'react';
import { card, muted } from './styles';

interface StatTileProps {
  label: string;
  value: string;
  detail: string;
  help?: ReactNode;
  tour?: string;
}

/** A headline figure with its label above and a note below */
export function StatTile({ label, value, detail, help, tour }: StatTileProps) {
  return (
    <div data-tour={tour} className={`${card} p-4`}>
      <p className={`flex items-center gap-1 text-xs ${muted}`}>{label}{help}</p>
      <p className="tabular mt-2 text-xl font-medium">{value}</p>
      <p className={`mt-1 text-xs ${muted}`}>{detail}</p>
    </div>
  );
}
