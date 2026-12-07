import type { ReactNode } from 'react';
import { Icon } from '../../../components/ui/Icon';
import { InfoTip } from '../../../components/ui/Tooltip';

export interface SummaryDetail {
  id: string;
  label: string;
  content: ReactNode;
  align?: 'center' | 'end';
  trigger?: ReactNode;
  triggerClassName?: string;
}

export interface SummaryDisclosure {
  expanded: string | null;
  toggle: (id: string) => void;
}

export function SummaryInfo({ detail, disclosure }: { detail: SummaryDetail; disclosure: SummaryDisclosure }) {
  const { id, label, content, align, trigger, triggerClassName } = detail;
  const open = disclosure.expanded === id;

  return (
    <>
      <span className="hidden lg:inline-flex">
        <InfoTip label={label} icon="info" align={align} trigger={trigger} triggerClassName={triggerClassName}>
          {content}
        </InfoTip>
      </span>
      <button
        type="button"
        aria-label={label}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => disclosure.toggle(id)}
        onKeyDown={(event) => { if (open && event.key === 'Escape') disclosure.toggle(id); }}
        className={`inline-flex min-h-8 shrink-0 items-center justify-center rounded-full lg:hidden ${trigger ? 'px-1' : 'w-8 text-ink-3 hover:text-ink'}`}
      >
        {trigger ? <span className={triggerClassName}>{trigger}</span> : <Icon name="info" className="size-4" />}
      </button>
    </>
  );
}

export function SummaryNote({ label, details, disclosure }: {
  label: string;
  details: (SummaryDetail | null)[];
  disclosure: SummaryDisclosure;
}) {
  const open = details.find((detail) => detail?.id === disclosure.expanded);
  if (!open) return null;

  return (
    <div className="col-span-full border-t border-line bg-surface-2 px-4 py-3 text-sm leading-relaxed text-ink-2 last:rounded-b-2xl sm:px-6 lg:hidden">
      <dt className="sr-only">{label}</dt>
      <dd id={open.id}><p role="note">{open.content}</p></dd>
    </div>
  );
}
