import { formatUtcDateRange, formatUtcDateTime } from '../../../utils/time.ts';

export const PUBLIC_FEDERATION_SCOPE = 'Statistics cover only public federations listed on this Observer.';

/** Trims and strips a fedimint: URL scheme */
export function normalizeSearchInput(input: string): string {
  return input.trim().replace(/^(fedimint|web\+fedimint):\/\//i, '').replace(/^(fedimint|web\+fedimint):/i, '');
}

/** Bech32 fed1 or Base32 fedimint invite */
export function isInviteCodeQuery(input: string): boolean {
  const normalized = normalizeSearchInput(input).toLowerCase();
  return normalized.startsWith('fed1') || normalized.startsWith('fedimint');
}

export function searchKey(input: string): string {
  return normalizeSearchInput(input).toLowerCase();
}

export type InviteLookup =
  | { query: string; status: 'loading' }
  | { query: string; status: 'done'; federationId: string }
  | { query: string; status: 'error'; message: string };

export function lookupForInput(lookup: InviteLookup | null, input: string): InviteLookup | null {
  return lookup && lookup.query === searchKey(input) ? lookup : null;
}

/** Pages that keep the search text: the list, and a federation opened from it, so Back still shows the matches */
export function keepsFederationSearch(pathname: string): boolean {
  return pathname === '/' || pathname.startsWith('/federations/');
}

/** Input value the header search box starts with for `pathname`; hides raw invites on detail pages and stays blank off-section */
export function headerSearchSeed(pathname: string, searchQuery: string): string {
  if (pathname === '/') return searchQuery;
  if (!keepsFederationSearch(pathname) || isInviteCodeQuery(searchQuery)) return '';
  return searchQuery;
}

export interface FederationSearchState {
  searchQuery: string;
  lookup: InviteLookup | null;
}

export const INITIAL_FEDERATION_SEARCH: FederationSearchState = {
  searchQuery: '',
  lookup: null,
};

export type FederationSearchAction =
  | { type: 'input'; value: string }
  | { type: 'submit'; value: string }
  | { type: 'lookup_start'; query: string }
  | { type: 'lookup_done'; query: string; federationId: string }
  | { type: 'lookup_error'; query: string; message: string }
  | { type: 'route_change'; pathname: string };

/** Keeps the query and lookup across detail-to-list navigation; resets both when leaving the federation section */
export function reduceFederationSearch(
  state: FederationSearchState,
  action: FederationSearchAction,
): FederationSearchState {
  switch (action.type) {
    case 'input': {
      const nextKey = searchKey(action.value);
      const nextLookup =
        nextKey === '' || (state.lookup?.status === 'loading' && state.lookup.query !== nextKey)
          ? null
          : state.lookup;
      return { searchQuery: action.value, lookup: nextLookup };
    }
    case 'submit': {
      const nextKey = searchKey(action.value);
      const nextLookup = state.lookup?.query === nextKey ? state.lookup : null;
      return { searchQuery: action.value, lookup: nextLookup };
    }
    case 'lookup_start':
      return { ...state, lookup: { query: action.query, status: 'loading' } };
    case 'lookup_done':
      return { ...state, lookup: { query: action.query, status: 'done', federationId: action.federationId } };
    case 'lookup_error':
      return { ...state, lookup: { query: action.query, status: 'error', message: action.message } };
    case 'route_change':
      return keepsFederationSearch(action.pathname) ? state : INITIAL_FEDERATION_SEARCH;
  }
}


export interface ActivityScale {
  maxTransaction: number;

  maxVolume: number;
}

/** What a shut-down row shows for its observed sessions */
export interface ObservedSessionSpan {
  text: string;
  /** Exact bounds and what they measure, for the hover title */
  title: string;
}

const SPAN_NOTE = 'Estimated times of the first and last sessions this observer recorded, not announced start or shutdown dates';

/** Missing or omitted bounds (older servers send neither) read as unavailable */
export function observedSessionSpan(first: number | null | undefined, last: number | null | undefined): ObservedSessionSpan {
  const start = first == null ? null : first * 1000;
  const end = last == null ? null : last * 1000;
  if (start === null || end === null) return { text: formatUtcDateRange(null, null), title: SPAN_NOTE };
  return {
    text: formatUtcDateRange(start, end),
    title: `${formatUtcDateTime(start)} – ${formatUtcDateTime(end)}. ${SPAN_NOTE}`,
  };
}
