export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface Size {
  width: number;
  height: number;
}

export interface PopoverPlacement {
  left: number;
  top: number;
  side: 'top' | 'bottom';
  arrow: number;
  maxHeight: number;
}

const ARROW_INSET = 14;
const MIN_POPOVER_HEIGHT = 160;

/** Below the anchor unless only the space above fits it, and never taller than `maxHeight`, the room on that side; `arrow` is the anchor's centre measured from the popover's left edge */
export function placePopover(anchor: Box, popover: Size, viewport: Size, gap = 8, margin = 12): PopoverPlacement {
  const below = viewport.height - (anchor.top + anchor.height) - gap - margin;
  const above = anchor.top - gap - margin;
  const side = popover.height <= below || below >= above ? 'bottom' : 'top';
  const maxHeight = Math.max(side === 'bottom' ? below : above, Math.min(MIN_POPOVER_HEIGHT, viewport.height - 2 * margin));
  const height = Math.min(popover.height, maxHeight);
  const top = side === 'bottom'
    ? Math.min(anchor.top + anchor.height + gap, viewport.height - margin - height)
    : Math.max(margin, anchor.top - gap - height);
  const centre = anchor.left + anchor.width / 2;
  const maxLeft = Math.max(margin, viewport.width - margin - popover.width);
  const left = Math.min(maxLeft, Math.max(margin, centre - popover.width / 2));
  const arrow = Math.min(Math.max(ARROW_INSET, popover.width - ARROW_INSET), Math.max(ARROW_INSET, centre - left));
  return { left, top, side, arrow, maxHeight };
}
