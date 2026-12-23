import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react';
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

/** The modal dialog around the trigger, whose focus trap and accessibility tree the popover has to stay in, or the page */
function popoverHost(trigger: Element | null): Element {
  return trigger?.closest('[aria-modal="true"]') ?? document.body;
}

/** An "i" that opens its help in a popover: pinned by click, tap, Enter or Space, and shown while a mouse rests on it */
export function HelpTip({ label, title, children, className = '' }: HelpTipProps) {
  const id = useId();
  const [mode, setMode] = useState<Mode>('closed');
  const [placement, setPlacement] = useState<PopoverPlacement | null>(null);
  const [host, setHost] = useState<Element | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const open = mode !== 'closed';

  const close = useCallback(() => {
    clearTimeout(timer.current);
    setMode('closed');
  }, []);

  const hover = (next: Mode) => (event: PointerEvent) => {
    if (event.pointerType !== 'mouse') return;
    if (next === 'peek') setHost(popoverHost(button.current));
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setMode((current) => (current === 'pinned' ? current : next)), HOVER_DELAY_MS);
  };

  useEffect(() => () => clearTimeout(timer.current), []);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const anchor = button.current?.getBoundingClientRect();
      const tip = panel.current;
      const inner = content.current;
      if (!anchor || !tip || !inner) return;
      setPlacement(placePopover(
        anchor,
        { width: tip.offsetWidth, height: tip.offsetHeight - inner.offsetHeight + inner.scrollHeight },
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
    if (mode === 'pinned') content.current?.focus({ preventScroll: true });
  }, [mode]);

  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    const { signal } = controller;
    const inside = (target: EventTarget | null) =>
      target instanceof Node && (button.current?.contains(target) || panel.current?.contains(target));
    const closeFromOutside = (event: Event) => {
      if (!inside(event.target)) close();
    };
    document.addEventListener('pointerdown', closeFromOutside, { signal, capture: true });
    document.addEventListener('focusin', closeFromOutside, { signal });
    document.addEventListener('keydown', (event) => {
      if (event.key !== 'Escape') return;
      if (inside(document.activeElement)) {
        event.stopPropagation();
        button.current?.focus();
      }
      close();
    }, { signal, capture: true });
    return () => controller.abort();
  }, [open, close]);

  const onPanelKeyDown = (event: KeyboardEvent) => {
    if (event.key !== 'Tab' || !panel.current) return;
    const items = [...panel.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
    const active = document.activeElement;
    if (event.shiftKey) {
      if (items.some((item, index) => index > 0 && item === active)) return;
      event.preventDefault();
      button.current?.focus();
    } else if (items.length === 0 || active === items[items.length - 1]) {
      button.current?.focus();
    } else {
      return;
    }
    close();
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
          setHost(popoverHost(event.currentTarget));
          setMode((current) => (current === 'pinned' ? 'closed' : 'pinned'));
        }}
        onPointerEnter={hover('peek')}
        onPointerLeave={hover('closed')}
        className={`relative inline-flex size-5 shrink-0 items-center justify-center rounded-full align-middle text-ink-3 before:absolute before:-inset-1 before:content-[''] hover:text-ink aria-expanded:text-accent-ink ${className}`}
      >
        <Icon name="info" className="size-3.5" />
      </button>
      {open && host && createPortal(
        <div
          ref={panel}
          id={id}
          role="dialog"
          aria-label={title ? undefined : label}
          aria-labelledby={title ? `${id}-title` : undefined}
          onClick={(event) => event.stopPropagation()}
          onKeyDown={onPanelKeyDown}
          onPointerEnter={hover('peek')}
          onPointerLeave={hover('closed')}
          style={{ left: placement?.left ?? 0, top: placement?.top ?? 0 }}
          className="fixed z-[70] w-72 max-w-[calc(100vw-1.5rem)] rounded-lg border border-line-strong bg-surface text-left text-xs font-normal leading-relaxed tracking-normal text-ink-2 shadow-lg"
        >
          {placement && (
            <span
              aria-hidden="true"
              style={{ left: placement.arrow - 4 }}
              className={`absolute size-2 rotate-45 border-line-strong bg-surface ${placement.side === 'bottom' ? '-top-[5px] border-t border-l' : '-bottom-[5px] border-r border-b'}`}
            />
          )}
          <div ref={content} tabIndex={-1} style={{ maxHeight: placement ? placement.maxHeight - 2 : undefined }} className="fmo-scroll-cue overflow-y-auto overscroll-contain rounded-lg px-3.5 py-3 outline-none">
            {title && <p id={`${id}-title`} className="mb-1 text-sm font-medium text-ink">{title}</p>}
            {children}
          </div>
        </div>,
        host,
      )}
    </>
  );
}
