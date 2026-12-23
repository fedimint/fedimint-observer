import { useState, type ReactNode } from 'react';
import { Icon } from './Icon';
import { ListCard } from './ListCard';

interface CollapsibleCardProps {
  id: string;
  title: string;
  description: string;

  count?: number | null;
  help?: ReactNode;
  className?: string;
  children: ReactNode;
  onOpenChange?: (open: boolean) => void;
}


export function CollapsibleCard({ id, title, description, count, help, className = 'mt-6', children, onOpenChange }: CollapsibleCardProps) {
  const [open, setOpen] = useState(false);
  const [opened, setOpened] = useState(false);
  const [settled, setSettled] = useState(false);

  return (
    <ListCard className={className}>
      <div className="flex items-start bg-surface transition-colors hover:bg-surface-2">
        <button
          type="button"
          aria-expanded={open}
          aria-controls={id}
          onClick={() => {
            setOpened(true);
            setOpen(!open);
            setSettled(!open && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
            onOpenChange?.(!open);
          }}
          className="flex min-w-0 flex-1 items-start gap-2 p-4 text-left sm:p-5"
        >
          <Icon name="chevronRight" className={`mt-0.5 size-4 text-ink-3 transition-transform duration-200 ease-[var(--fmo-ease)] motion-reduce:transition-none ${open ? 'rotate-90' : ''}`} />
          <span className="min-w-0">
            <span className="text-base font-medium text-ink">{title}</span>
            {count !== null && count !== undefined && <span className="ml-2 text-sm text-ink-3 tabular">({count})</span>}
            <span className="mt-0.5 block text-xs text-ink-3 sm:text-sm">{description}</span>
          </span>
        </button>
        {help && <div className="flex py-4 pr-4 sm:py-5 sm:pr-5">{help}</div>}
      </div>

      <div
        id={id}
        inert={!open}
        aria-hidden={!open}
        onTransitionEnd={(event) => { if (event.target === event.currentTarget) setSettled(open); }}
        className={`grid transition-[grid-template-rows] duration-300 ease-[var(--fmo-ease)] motion-reduce:transition-none ${open ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'}`}
      >
        <div className={`min-h-0 ${settled ? 'overflow-visible' : 'overflow-hidden'}`}>{opened && children}</div>
      </div>
    </ListCard>
  );
}
