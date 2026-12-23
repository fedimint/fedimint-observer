import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Button } from '../../../components/ui/Button';
import { Icon } from '../../../components/ui/Icon';
import type { Box } from '../../../utils/popoverPosition';
import { placeTourCard, scrollDelta, spotlightBox, type TourCardPlacement } from '../lib/tourGeometry';
import type { TourId } from '../lib/tourRoutes';
import { indexAfterLoss, TOURS, type TourStep } from '../lib/tours';
import { TopicBody } from './TopicBody';

const SHEET_BELOW_PX = 640;
const EDGE = 16;
const SCROLL_STEP_PX = 48;
const FOCUSABLE = 'a[href], button:not([disabled])';
const ARROW: Record<'bottom' | 'top' | 'right' | 'left', string> = {
  bottom: '-top-[5px] border-t border-l',
  top: '-bottom-[5px] border-r border-b',
  right: '-left-[5px] border-b border-l',
  left: '-right-[5px] border-t border-r',
};

interface Geometry {
  spot: Box;
  card: TourCardPlacement | null;
}

/** The element a step points at, if it is on the page and shown */
function findTarget(name: string): HTMLElement | null {
  for (const element of document.querySelectorAll<HTMLElement>(`[data-tour="${name}"]`)) {
    if (element.getClientRects().length > 0 && !element.closest('[inert]:not(#root), [aria-hidden="true"]')) return element;
  }
  return null;
}

function presentSteps(tour: TourId): TourStep[] {
  return TOURS[tour].filter((step) => findTarget(step.target) !== null);
}

function reducedMotion() {
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

interface TourOverlayProps {
  tour: TourId;
  onClose: () => void;
}

/** Walks through the steps whose element is on the page, spotlighting each beside a card with its help text */
export function TourOverlay({ tour, onClose }: TourOverlayProps) {
  const id = useId();
  const [steps, setSteps] = useState(() => presentSteps(tour));
  const [index, setIndex] = useState(0);
  const [geometry, setGeometry] = useState<Geometry | null>(null);
  const card = useRef<HTMLDivElement>(null);
  const text = useRef<HTMLDivElement>(null);
  const next = useRef<HTMLButtonElement>(null);
  const step = steps[Math.min(index, steps.length - 1)] as TourStep | undefined;
  const last = index >= steps.length - 1;

  const measure = useCallback((scroll: boolean) => {
    if (!step || !card.current || !text.current) return;
    const target = findTarget(step.target);
    if (!target) {
      const present = presentSteps(tour);
      setSteps(present);
      setIndex(indexAfterLoss(TOURS[tour], present, step));
      return;
    }
    const viewport = { width: document.documentElement.clientWidth, height: window.innerHeight };
    const sheet = viewport.width < SHEET_BELOW_PX;
    const scrolledAway = sheet ? 0 : text.current.scrollHeight - text.current.offsetHeight;
    const size = { width: card.current.offsetWidth, height: card.current.offsetHeight + scrolledAway };
    document.body.style.paddingBottom = sheet ? `${size.height + 2 * EDGE}px` : '';
    const headerBottom = Math.max(0, document.querySelector('header')?.getBoundingClientRect().bottom ?? 0);
    const rect = target.getBoundingClientRect();
    if (scroll) {
      const delta = scrollDelta(rect, viewport.height, { top: headerBottom + EDGE, bottom: sheet ? size.height + 2 * EDGE : EDGE });
      if (delta !== 0) window.scrollBy({ top: delta, behavior: reducedMotion() ? 'auto' : 'smooth' });
    }
    const spot = spotlightBox(rect, viewport);
    const placed = sheet ? null : placeTourCard(spot, size, viewport, headerBottom);
    setGeometry((current) => {
      const same = current
        && current.spot.left === spot.left && current.spot.top === spot.top
        && current.spot.width === spot.width && current.spot.height === spot.height
        && current.card?.left === placed?.left && current.card?.top === placed?.top
        && current.card?.side === placed?.side && current.card?.arrow === placed?.arrow
        && current.card?.maxHeight === placed?.maxHeight;
      return same ? current : { spot, card: placed };
    });
  }, [step, tour]);

  useLayoutEffect(() => {
    if (text.current) text.current.scrollTop = 0;
    measure(true);
    let frame = 0;
    const follow = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => measure(false));
    };
    const resize = new ResizeObserver(follow);
    resize.observe(document.body);
    if (card.current) resize.observe(card.current);
    window.addEventListener('resize', follow);
    window.addEventListener('scroll', follow, { capture: true, passive: true });
    return () => {
      cancelAnimationFrame(frame);
      resize.disconnect();
      window.removeEventListener('resize', follow);
      window.removeEventListener('scroll', follow, { capture: true });
    };
  }, [measure]);

  useEffect(() => {
    const root = document.getElementById('root');
    root?.setAttribute('inert', '');
    card.current?.focus({ preventScroll: true });
    return () => {
      root?.removeAttribute('inert');
      document.body.style.paddingBottom = '';
      [...document.querySelectorAll<HTMLElement>('[data-tour-entry]')].find((entry) => entry.getClientRects().length > 0)?.focus();
    };
  }, []);

  const forward = useCallback(() => {
    if (last) onClose();
    else setIndex((current) => current + 1);
  }, [last, onClose]);
  const back = useCallback(() => {
    if (index === 1) next.current?.focus();
    setIndex((current) => Math.max(0, current - 1));
  }, [index]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation();
        onClose();
      } else if (event.altKey || event.ctrlKey || event.metaKey) {
        return;
      } else if (event.key === 'ArrowRight') {
        forward();
      } else if (event.key === 'ArrowLeft') {
        back();
      } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        text.current?.scrollBy({ top: event.key === 'ArrowDown' ? SCROLL_STEP_PX : -SCROLL_STEP_PX });
      } else if (event.key === 'Tab' && card.current) {
        const items = [...card.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
        const active = document.activeElement;
        const first = items[0];
        const final = items[items.length - 1];
        if (event.shiftKey && (active === first || !card.current.contains(active) || active === card.current)) {
          event.preventDefault();
          final?.focus();
        } else if (!event.shiftKey && (active === final || !card.current.contains(active))) {
          event.preventDefault();
          first?.focus();
        }
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [back, forward, onClose]);

  const placed = step ? geometry?.card ?? null : null;

  return createPortal(
    <div className="fixed inset-0 z-[90]">
      {step && geometry && (
        <div
          key={step.target}
          aria-hidden="true"
          style={geometry.spot}
          className="fmo-tour-spot pointer-events-none fixed rounded-xl"
        />
      )}
      {!step && <div aria-hidden="true" className="fixed inset-0 bg-black/50" />}
      <div
        ref={card}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        aria-describedby={`${id}-body`}
        tabIndex={-1}
        style={placed ? { left: placed.left, top: placed.top, maxHeight: placed.maxHeight } : undefined}
        className={`fixed flex flex-col rounded-xl border border-line-strong bg-surface p-4 text-left shadow-2xl outline-none ${
          placed ? 'w-88 max-w-[calc(100vw-1.5rem)]' : 'inset-x-3 bottom-3 max-h-[max(70dvh,min(16rem,calc(100dvh-1.5rem)))] sm:inset-x-auto sm:right-4 sm:bottom-4 sm:w-88'
        }`}
      >
        {placed && placed.side !== 'corner' && placed.arrow !== null && (
          <span
            aria-hidden="true"
            style={placed.side === 'bottom' || placed.side === 'top' ? { left: placed.arrow - 5 } : { top: placed.arrow - 5 }}
            className={`absolute size-2.5 rotate-45 border-line-strong bg-surface ${ARROW[placed.side]}`}
          />
        )}
        <div className="flex shrink-0 items-start justify-between gap-3">
          <p className="pt-1 text-xs font-medium text-accent-ink tabular">
            {step ? `Step ${Math.min(index, steps.length - 1) + 1} of ${steps.length}` : 'Tour'}
          </p>
          <button
            type="button"
            onClick={onClose}
            aria-label="End the tour"
            className="-mt-1 -mr-1 inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-ink-3 hover:bg-surface-3 hover:text-ink"
          >
            <Icon name="close" className="size-4" />
          </button>
        </div>
        <div ref={text} aria-live="polite" aria-atomic="true" className="fmo-scroll-cue -mx-1 min-h-0 overflow-y-auto overscroll-contain px-1">
          <div key={step?.target ?? 'empty'} className="fmo-section-enter">
            <h2 id={`${id}-title`} className="mt-1 text-base font-medium text-ink">{step ? step.topic.title : 'Nothing to show yet'}</h2>
            <div id={`${id}-body`} className="mt-1.5 text-sm leading-relaxed text-ink-2">
              {step ? <TopicBody topic={step.topic} /> : <p>This page is still loading, or it has no data to explain. Try the tour again in a moment.</p>}
            </div>
          </div>
        </div>
        <div className="mt-4 flex shrink-0 items-center justify-between gap-3">
          <span aria-hidden="true" className="flex items-center gap-1.5">
            {steps.map((item, position) => (
              <span key={item.target} className={`h-1.5 rounded-full ${position === index ? 'w-5 bg-accent' : 'w-1.5 bg-line-strong'}`} />
            ))}
          </span>
          <span className="flex items-center gap-2">
            {step && index > 0 && <Button variant="ghost" onClick={back}>Back</Button>}
            <Button ref={next} variant="primary" onClick={forward}>{!step ? 'Close' : last ? 'Done' : 'Next'}</Button>
          </span>
        </div>
      </div>
    </div>,
    document.body,
  );
}
