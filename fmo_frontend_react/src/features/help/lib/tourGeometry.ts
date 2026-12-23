import type { Box, Size } from '../../../utils/popoverPosition.ts';

export type TourSide = 'bottom' | 'top' | 'right' | 'left' | 'corner';

export interface TourCardPlacement {
  left: number;
  top: number;
  side: TourSide;
  arrow: number | null;
  maxHeight: number;
}

export interface TourInsets {
  top: number;
  bottom: number;
}

const ARROW_INSET = 18;
const MIN_CARD_HEIGHT = 240;
const SHEET_BELOW: Size = { width: 640, height: 480 };
const MIN_SHEET_HEIGHT = 176;
const TARGET_BAND = 96;

function clamp(value: number, min: number, max: number) {
  return Math.min(Math.max(min, max), Math.max(min, value));
}

/** The first side of the target with room for the card: below, above, right, left; otherwise the viewport's bottom right corner. A card taller than `maxHeight` has to scroll */
export function placeTourCard(target: Box, card: Size, viewport: Size, insetTop = 0, gap = 14, margin = 12): TourCardPlacement {
  const right = target.left + target.width;
  const bottom = target.top + target.height;
  const minTop = Math.min(insetTop + margin, Math.max(margin, viewport.height - margin - MIN_CARD_HEIGHT));
  const maxHeight = viewport.height - margin - minTop;
  const height = Math.min(card.height, maxHeight);
  const maxTop = viewport.height - margin - height;
  const maxLeft = viewport.width - margin - card.width;
  const centreX = target.left + target.width / 2;
  const centreY = target.top + target.height / 2;
  const alongX = () => {
    const left = clamp(centreX - card.width / 2, margin, maxLeft);
    return { left, arrow: clamp(centreX - left, ARROW_INSET, card.width - ARROW_INSET) };
  };
  const alongY = () => {
    const top = clamp(centreY - height / 2, minTop, maxTop);
    return { top, arrow: clamp(centreY - top, ARROW_INSET, height - ARROW_INSET) };
  };

  if (bottom + gap + height <= viewport.height - margin) return { ...alongX(), top: bottom + gap, side: 'bottom', maxHeight };
  if (target.top - gap - height >= minTop) return { ...alongX(), top: target.top - gap - height, side: 'top', maxHeight };
  if (right + gap + card.width <= viewport.width - margin) return { ...alongY(), left: right + gap, side: 'right', maxHeight };
  if (target.left - gap - card.width >= margin) return { ...alongY(), left: target.left - gap - card.width, side: 'left', maxHeight };
  return { left: Math.max(margin, maxLeft), top: Math.max(minTop, maxTop), side: 'corner', arrow: null, maxHeight };
}

/** Whether the step card is a sheet at the bottom: a narrow or short screen has no room beside the target */
export function usesSheet(viewport: Size): boolean {
  return viewport.width < SHEET_BELOW.width || viewport.height < SHEET_BELOW.height;
}

/** How tall the sheet may grow while a band of the page stays visible between it and the header */
export function sheetMaxHeight(viewportHeight: number, headerBottom: number, margin = 12): number {
  return Math.max(MIN_SHEET_HEIGHT, Math.min(viewportHeight * 0.7, viewportHeight - headerBottom - TARGET_BAND - margin));
}

/** Whether the target fits the part of the viewport the header and the step card leave free */
export function fitsRoom(target: Box, viewportHeight: number, insets: TourInsets): boolean {
  return target.height <= viewportHeight - insets.top - insets.bottom;
}

/** How far to scroll so the target sits in the part of the viewport the header and the step card leave free; 0 when it already does. `focus` picks the part of a taller target to show, from its top (0) to its bottom (1) */
export function scrollDelta(target: Box, viewportHeight: number, insets: TourInsets, focus = 0): number {
  const safeTop = insets.top;
  const room = viewportHeight - insets.bottom - safeTop;
  if (target.top >= safeTop && target.top + target.height <= safeTop + room) return 0;
  const wanted = target.height >= room ? safeTop - (target.height - room) * focus : safeTop + (room - target.height) / 2;
  return Math.round(target.top - wanted);
}

/** The target's box grown by `pad` and cut to the viewport below the header, so the spotlight never leaves the screen */
export function spotlightBox(target: Box, viewport: Size, insetTop = 0, pad = 6): Box {
  const left = Math.max(0, target.left - pad);
  const top = Math.max(insetTop, target.top - pad);
  const right = Math.min(viewport.width, target.left + target.width + pad);
  const bottom = Math.min(viewport.height, target.top + target.height + pad);
  return { left, top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) };
}
