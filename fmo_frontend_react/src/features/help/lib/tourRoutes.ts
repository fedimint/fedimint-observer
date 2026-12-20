export type TourId = 'home' | 'federation' | 'gateways' | 'gatewaysV2';

export const TOUR_PROMPT_KEY = 'tourPromptDismissed';

const FEDERATION_SECTIONS = new Set(['', 'guardians', 'reliability', 'activity', 'utxos', 'assets', 'config']);

/** The tour of the page at `pathname`, or null where no tour exists */
export function tourForPath(pathname: string): TourId | null {
  if (pathname === '/') return 'home';
  const match = /^\/federations\/[^/]+(?:\/(.*))?$/.exec(pathname);
  if (!match) return null;
  const section = (match[1] ?? '').replace(/\/+$/, '').toLowerCase();
  if (section === 'gateways') return 'gateways';
  if (section === 'gateways/v2') return 'gatewaysV2';
  return FEDERATION_SECTIONS.has(section) ? 'federation' : null;
}
