import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Button } from '../../../components/ui/Button';
import { Icon } from '../../../components/ui/Icon';
import type { Box } from '../../../utils/popoverPosition';
import { cardInsets, cardMaxHeight, fitsRoom, goesBeside, placeTourCard, scrollDelta, sheetMaxHeight, spotlightBox, usesSheet, type TourCardPlacement } from '../lib/tourGeometry';
import type { TourId } from '../lib/tourRoutes';
import { keepStep, stepBeside, TOURS, type TourStep } from '../lib/tours';
import { TopicBody } from './TopicBody';

const EDGE = 16;
const NARROW_CARD_REM = 22;
const WIDE_CARD_REM = 40;
const SCROLL_STEP_PX = 48;
const TARGET_ATTRIBUTES = ['data-tour', 'data-tour-figure', 'class', 'hidden', 'inert', 'aria-hidden'];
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
  maxHeight: number;
}

/** The element a step points at, if it is on the page and shown */
function findTarget(name: string): HTMLElement | null {
  for (const element of document.querySelectorAll<HTMLElement>(`[data-tour="${name}"]`)) {
    if (element.getClientRects().length > 0 && !element.closest('[inert]:not(#root), [aria-hidden="true"]')) return element;
  }
  return null;
}

/** The chart, table or list inside a step's element, or the element itself when none is marked */
function findFigure(target: HTMLElement): HTMLElement {
  const figure = target.querySelector<HTMLElement>('[data-tour-figure]');
  return figure && figure.getClientRects().length > 0 ? figure : target;
}

function presentSteps(tour: TourId): TourStep[] {
  return TOURS[tour].filter((step) => findTarget(step.target) !== null);
}

/** Another modal dialog on the page, which then keeps the focus */
function otherDialog(card: HTMLElement | null) {
  return [...document.querySelectorAll<HTMLElement>('[role="dialog"][aria-modal="true"]')].find((dialog) => dialog !== card);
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
  const [step, setStep] = useState<TourStep | undefined>(steps[0]);
  const [geometry, setGeometry] = useState<Geometry | null>(null);
  const card = useRef<HTMLDivElement>(null);
  const text = useRef<HTMLDivElement>(null);
  const next = useRef<HTMLButtonElement>(null);
  const spotted = useRef<{ element: HTMLElement; focus: number } | null>(null);
  const index = step ? steps.indexOf(step) : -1;
  const last = index === steps.length - 1;

  const reconcile = useCallback(() => {
    const present = presentSteps(tour);
    setSteps((current) => (current.length === present.length && current.every((item, position) => item === present[position]) ? current : present));
    setStep((current) => keepStep(TOURS[tour], present, current));
    return present;
  }, [tour]);

  const measure = useCallback((scroll: boolean) => {
    if (!step || !card.current || !text.current) return;
    const target = findTarget(step.target);
    if (!target) return;
    const viewport = { width: document.documentElement.clientWidth, height: window.innerHeight };
    const sheet = usesSheet(viewport);
    const headerBottom = Math.max(0, document.querySelector('header')?.getBoundingClientRect().bottom ?? 0);
    const top = headerBottom + EDGE;
    const room = viewport.height - top - 2 * EDGE;
    const sheetHeight = sheetMaxHeight(viewport.height, headerBottom, EDGE);
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
    const targetBox = target.getBoundingClientRect();
    const figure = findFigure(target);
    const beside = !sheet && goesBeside(targetBox, figure.getBoundingClientRect(), NARROW_CARD_REM * rem, viewport, room);
    card.current.style.width = `${beside ? NARROW_CARD_REM : WIDE_CARD_REM}rem`;
    const width = card.current.offsetWidth;
    const fullHeight = card.current.offsetHeight + text.current.scrollHeight - text.current.offsetHeight;
    const insetsFor = (cardHeight: number) => ({ top, bottom: beside ? EDGE : cardHeight + 2 * EDGE });
    const framed = fitsRoom(targetBox, viewport.height, insetsFor(sheet ? Math.min(fullHeight, sheetHeight) : fullHeight)) ? target : figure;
    const limit = sheet ? sheetHeight : cardMaxHeight(room, framed.getBoundingClientRect().height);
    const height = beside ? fullHeight : Math.min(fullHeight, limit);
    const insets = insetsFor(height);
    document.body.style.paddingBottom = beside ? '' : `${insets.bottom}px`;
    const rect = framed.getBoundingClientRect();
    const focus = Number(framed.dataset.tourFigure) || 0;
    const moved = spotted.current?.element !== framed || spotted.current.focus !== focus;
    spotted.current = { element: framed, focus };
    if (scroll || moved) {
      const delta = scrollDelta(rect, viewport.height, insets, focus);
      if (delta !== 0) window.scrollBy({ top: delta, behavior: reducedMotion() ? 'auto' : 'smooth' });
    }
    const size = { width, height };
    const spot = spotlightBox(rect, viewport, { top: headerBottom, ...(sheet ? { bottom: height + EDGE } : cardInsets(rect, size, viewport.width, beside)) });
    const placed = sheet ? null : placeTourCard(spot, size, viewport, headerBottom);
    const maxHeight = placed && beside ? placed.maxHeight : limit;
    setGeometry((current) => {
      const same = current
        && current.maxHeight === maxHeight
        && current.spot.left === spot.left && current.spot.top === spot.top
        && current.spot.width === spot.width && current.spot.height === spot.height
        && current.card?.left === placed?.left && current.card?.top === placed?.top
        && current.card?.side === placed?.side && current.card?.arrow === placed?.arrow;
      return same ? current : { spot, card: placed, maxHeight };
    });
  }, [step]);

  useLayoutEffect(() => {
    if (text.current) text.current.scrollTop = 0;
    measure(true);
    let frame = 0;
    let reposition = false;
    const follow = (scroll: boolean) => () => {
      reposition ||= scroll;
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        measure(reposition);
        reposition = false;
      });
    };
    const keepUp = follow(false);
    const bringBack = follow(true);
    const resize = new ResizeObserver(keepUp);
    resize.observe(document.body);
    if (card.current) resize.observe(card.current);
    window.addEventListener('resize', bringBack);
    window.addEventListener('scroll', keepUp, { capture: true, passive: true });
    return () => {
      cancelAnimationFrame(frame);
      resize.disconnect();
      window.removeEventListener('resize', bringBack);
      window.removeEventListener('scroll', keepUp, { capture: true });
    };
  }, [measure]);

  useLayoutEffect(() => {
    let frame = 0;
    const check = () => {
      if (otherDialog(card.current)) {
        onClose();
      } else {
        reconcile();
        measure(false);
      }
    };
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(check);
    };
    check();
    const page = new MutationObserver(schedule);
    page.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: TARGET_ATTRIBUTES });
    window.addEventListener('resize', schedule);
    return () => {
      cancelAnimationFrame(frame);
      page.disconnect();
      window.removeEventListener('resize', schedule);
    };
  }, [reconcile, measure, onClose]);

  useEffect(() => () => {
    document.body.style.paddingBottom = '';
  }, []);

  useEffect(() => {
    const own = card.current;
    if (otherDialog(own)) return;
    const root = document.getElementById('root');
    root?.setAttribute('inert', '');
    own?.focus({ preventScroll: true });
    return () => {
      root?.removeAttribute('inert');
      const dialog = otherDialog(own);
      if (!dialog) [...document.querySelectorAll<HTMLElement>('[data-tour-entry]')].find((entry) => entry.getClientRects().length > 0)?.focus();
      else if (!dialog.contains(document.activeElement)) dialog.focus();
    };
  }, []);

  const move = useCallback((direction: 1 | -1) => {
    const beside = step && stepBeside(TOURS[tour], reconcile(), step, direction);
    if (beside) setStep(beside);
    return beside;
  }, [step, tour, reconcile]);
  const forward = useCallback(() => {
    if (last) onClose();
    else move(1);
  }, [last, move, onClose]);
  const back = useCallback(() => {
    const beside = move(-1);
    if (beside && beside === steps[0]) next.current?.focus();
  }, [move, steps]);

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
        style={{ left: placed?.left, top: placed?.top, maxHeight: geometry?.maxHeight }}
        className={`fixed flex max-w-[calc(100vw-1.5rem)] flex-col rounded-xl border border-line-strong bg-surface p-4 text-left shadow-2xl outline-none ${
          placed ? '' : 'inset-x-3 bottom-3 max-h-[70dvh] sm:left-auto sm:w-88'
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
            {step ? `Step ${index + 1} of ${steps.length}` : 'Tour'}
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
