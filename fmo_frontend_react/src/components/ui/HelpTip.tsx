import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { placePopover, type PopoverPlacement } from '../../utils/popoverPosition';
import { Icon } from './Icon';

interface HelpTipProps {
  label: string;
  title?: string;
  children: ReactNode;
  className?: string;
}

type Mode = 'closed' | 'peek' | 'pinned';

const HOVER_DELAY_MS = 120;
const FOCUSABLE = 'a[href], button:not([disabled])';

/** An "i" that opens its help in a popover: pinned by click, tap, Enter or Space, and shown while a mouse rests on it */
export function HelpTip({ label, title, children, className = '' }: HelpTipProps) {
  const id = useId();
  const [mode, setMode] = useState<Mode>('closed');
  const [placement, setPlacement] = useState<PopoverPlacement | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const open = mode !== 'closed';

  const hover = (next: Mode) => (event: PointerEvent) => {
    if (event.pointerType !== 'mouse') return;
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setMode((current) => (current === 'pinned' ? current : next)), HOVER_DELAY_MS);
  };

  useEffect(() => () => clearTimeout(timer.current), []);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const anchor = button.current?.getBoundingClientRect();
      const tip = panel.current;
      if (!anchor || !tip) return;
      setPlacement(placePopover(
        anchor,
        { width: tip.offsetWidth, height: tip.offsetHeight },
        { width: document.documentElement.clientWidth, height: window.innerHeight },
      ));
    };
    place();
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [open]);

  useEffect(() => {
    if (mode === 'pinned') panel.current?.focus({ preventScroll: true });
  }, [mode]);

  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    const { signal } = controller;
    const inside = (target: EventTarget | null) =>
      target instanceof Node && (button.current?.contains(target) || panel.current?.contains(target));
    const closeFromOutside = (event: Event) => {
      if (!inside(event.target)) setMode('closed');
    };
    document.addEventListener('pointerdown', closeFromOutside, { signal, capture: true });
    document.addEventListener('focusin', closeFromOutside, { signal });
    document.addEventListener('keydown', (event) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      if (inside(document.activeElement)) button.current?.focus();
      setMode('closed');
    }, { signal, capture: true });
    return () => controller.abort();
  }, [open]);

  const onPanelKeyDown = (event: KeyboardEvent) => {
    if (event.key !== 'Tab' || !panel.current) return;
    const items = [...panel.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
    const active = document.activeElement;
    if (event.shiftKey) {
      if (active !== panel.current && active !== items[0]) return;
      event.preventDefault();
      button.current?.focus();
    } else if (items.length === 0 || active === items[items.length - 1]) {
      button.current?.focus();
    } else {
      return;
    }
    setMode('closed');
  };

  return (
    <>
      <button
        ref={button}
        type="button"
        aria-label={label}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={(event) => {
          event.stopPropagation();
          clearTimeout(timer.current);
          setMode((current) => (current === 'pinned' ? 'closed' : 'pinned'));
        }}
        onPointerEnter={hover('peek')}
        onPointerLeave={hover('closed')}
        className={`relative inline-flex size-5 shrink-0 items-center justify-center rounded-full align-middle text-ink-3 before:absolute before:-inset-1 before:content-[''] hover:text-ink aria-expanded:text-accent-ink ${className}`}
      >
        <Icon name="info" className="size-3.5" />
      </button>
      {open && createPortal(
        <div
          ref={panel}
          id={id}
          role="dialog"
          aria-label={title ? undefined : label}
          aria-labelledby={title ? `${id}-title` : undefined}
          tabIndex={-1}
          onClick={(event) => event.stopPropagation()}
          onKeyDown={onPanelKeyDown}
          onPointerEnter={hover('peek')}
          onPointerLeave={hover('closed')}
          style={{ left: placement?.left ?? 0, top: placement?.top ?? 0 }}
          className="fixed z-[70] w-72 max-w-[calc(100vw-1.5rem)] rounded-lg border border-line-strong bg-surface text-left text-xs font-normal leading-relaxed tracking-normal text-ink-2 shadow-lg outline-none"
        >
          {placement && (
            <span
              aria-hidden="true"
              style={{ left: placement.arrow - 4 }}
              className={`absolute size-2 rotate-45 border-line-strong bg-surface ${placement.side === 'bottom' ? '-top-[5px] border-t border-l' : '-bottom-[5px] border-r border-b'}`}
            />
          )}
          <div className="max-h-[calc(100dvh-1.5rem)] overflow-y-auto px-3.5 py-3">
            {title && <p id={`${id}-title`} className="mb-1 text-sm font-medium text-ink">{title}</p>}
            {children}
          </div>
        </div>,
        document.body,
      )}
    </>
  );
}
