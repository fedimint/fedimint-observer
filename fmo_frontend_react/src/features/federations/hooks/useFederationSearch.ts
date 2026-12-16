import { createContext, useCallback, useContext, useEffect, useReducer, useRef } from 'react';
import { useLocation } from 'react-router-dom';
import { api } from '../../../services/api';
import {
  INITIAL_FEDERATION_SEARCH,
  isInviteCodeQuery,
  keepsFederationSearch,
  lookupForInput,
  reduceFederationSearch,
  searchKey,
} from '../lib/federationList';

interface InFlightLookup {
  query: string;
  controller: AbortController;
}

/** Search query plus explicit invite lookup, keyed by query; kept out of the URL because an invite can carry a secret */
export function useFederationSearchState() {
  const { pathname } = useLocation();
  const [{ searchQuery, lookup }, dispatch] = useReducer(reduceFederationSearch, INITIAL_FEDERATION_SEARCH);
  const inFlightRef = useRef<InFlightLookup | null>(null);

  const current = lookupForInput(lookup, searchQuery);
  const resolvedFederationId = current?.status === 'done' ? current.federationId : null;
  const isResolvingInvite = current?.status === 'loading';
  const lookupError = current?.status === 'error' ? current.message : null;

  const abortInFlight = useCallback(() => {
    inFlightRef.current?.controller.abort();
    inFlightRef.current = null;
  }, []);

  useEffect(() => abortInFlight, [abortInFlight]);

  const changeSearchQuery = useCallback(
    (value: string) => {
      if (inFlightRef.current && inFlightRef.current.query !== searchKey(value)) {
        abortInFlight();
      }
      dispatch({ type: 'input', value });
    },
    [abortInFlight],
  );

  useEffect(() => {
    if (keepsFederationSearch(pathname)) return;
    abortInFlight();
    dispatch({ type: 'route_change', pathname });
  }, [pathname, abortInFlight]);

  const startInviteLookup = useCallback(
    async (rawQuery: string) => {
      const query = searchKey(rawQuery);
      if (!isInviteCodeQuery(query)) return;

      abortInFlight();
      const controller = new AbortController();
      inFlightRef.current = { query, controller };
      dispatch({ type: 'lookup_start', query });

      try {
        const federationId = await api.getFederationIdByInvite(query, controller.signal);
        if (!controller.signal.aborted) dispatch({ type: 'lookup_done', query, federationId });
      } catch (err: unknown) {
        if (!controller.signal.aborted) {
          const message = err instanceof Error ? err.message : 'Could not resolve federation ID for this invite code';
          dispatch({ type: 'lookup_error', query, message });
        }
      } finally {
        if (inFlightRef.current?.controller === controller) inFlightRef.current = null;
      }
    },
    [abortInFlight],
  );

  const resolveInvite = useCallback(() => startInviteLookup(searchQuery), [startInviteLookup, searchQuery]);

  const submitSearch = useCallback(
    (value: string) => {
      if (inFlightRef.current && inFlightRef.current.query !== searchKey(value)) {
        abortInFlight();
      }
      dispatch({ type: 'submit', value });
      const currentForValue = lookupForInput(lookup, value);
      if (isInviteCodeQuery(value) && currentForValue?.status !== 'done' && currentForValue?.status !== 'loading') {
        void startInviteLookup(value);
      }
    },
    [abortInFlight, lookup, startInviteLookup],
  );

  return {
    searchQuery,
    setSearchQuery: changeSearchQuery,
    submitSearch,
    isInvite: isInviteCodeQuery(searchQuery),
    resolveInvite,
    resolvedFederationId,
    isResolvingInvite,
    lookupError,
  };
}

export const FederationSearchContext = createContext<ReturnType<typeof useFederationSearchState> | null>(null);

/** The one search shared by the top bar and the federation list */
export function useFederationSearch() {
  const search = useContext(FederationSearchContext);
  if (!search) throw new Error('useFederationSearch must be used within a FederationSearchProvider');
  return search;
}
