import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { Icon } from './Icon';


interface InfoTipProps {
  label: string;
  children: ReactNode;
  align?: 'center' | 'start' | 'end';
  icon?: 'help' | 'info';
  trigger?: ReactNode;
  triggerClassName?: string;
  className?: string;
}

export function InfoTip({ label, children, align = 'center', icon = 'help', trigger, triggerClassName, className = '' }: InfoTipProps) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  const popup = useRef<HTMLSpanElement>(null);
  const position = align === 'start' ? 'left-0' : align === 'end' ? 'right-0' : 'left-1/2 -translate-x-1/2';

  useLayoutEffect(() => {
    if (!open) return;
    const fit = () => {
      const tip = popup.current;
      const triggerBounds = anchor.current?.getBoundingClientRect();
      if (!tip || !triggerBounds) return;
      const edge = 12;
      tip.style.transform = '';
      const bounds = tip.getBoundingClientRect();
      const shift = Math.max(edge - bounds.left, Math.min(0, window.innerWidth - edge - bounds.right));
      const center = triggerBounds.left + triggerBounds.width / 2;
      const arrow = Math.max(4, Math.min(bounds.width - 12, center - bounds.left - shift - 4));
      tip.style.transform = `translateX(${shift}px)`;
      tip.style.setProperty('--tip-arrow', `${arrow}px`);
    };
    fit();
    window.addEventListener('resize', fit);
    return () => window.removeEventListener('resize', fit);
  }, [open]);
  return (
    <span
      ref={anchor}
      className={`relative inline-flex align-middle ${className}`}
      onPointerEnter={(event) => { if (event.pointerType === 'mouse') setOpen(true); }}
      onPointerLeave={(event) => { if (event.pointerType === 'mouse') setOpen(false); }}
    >
      <button
        type="button"
        aria-label={label}
        aria-describedby={open ? id : undefined}
        aria-expanded={open}
        onFocus={(event) => { if (event.currentTarget.matches(':focus-visible')) setOpen(true); }}
        onBlur={() => setOpen(false)}
        onClick={() => setOpen((value) => !value)}
        onKeyDown={(event) => event.key === 'Escape' && setOpen(false)}
        className={triggerClassName ?? 'inline-flex size-4.5 items-center justify-center rounded-full text-ink-3 hover:text-ink'}
      >
        {trigger ?? <Icon name={icon} className="size-3.5" />}
      </button>
      {open && (
        <span
          ref={popup}
          id={id}
          role="tooltip"
          className={`absolute top-full z-40 w-64 max-w-[calc(100vw-1.5rem)] pt-2 ${position}`}
        >
          <span aria-hidden="true" className="absolute top-1 left-(--tip-arrow) z-10 size-2 rotate-45 border-t border-l border-line-strong bg-surface" />
          <span className="relative block rounded-lg border border-line-strong bg-surface px-3 py-2 text-left text-xs font-normal normal-case leading-relaxed tracking-normal text-ink-2 shadow-lg">
            {children}
          </span>
        </span>
      )}
    </span>
  );
}
