import { useEffect, useRef } from 'react';
import { Link } from 'react-router-dom';
import { Button } from '../components/ui/Button';
import { ListCard } from '../components/ui/ListCard';
import { CursorPager } from '../components/ui/CursorPager';
import { Totals } from '../features/federations/components/Totals';
import { FederationSearchBox } from '../features/federations/components/FederationSearchBox';
import { FederationSortControl } from '../features/federations/components/FederationSortControl';
import { FederationList, FederationListSkeleton } from '../features/federations/components/FederationList';
import { CollapsibleFederations } from '../features/federations/components/CollapsibleFederations';
import { useFederationGroup } from '../features/federations/hooks/useFederationGroup';
import { useFederationSort } from '../features/federations/hooks/useFederationSort';
import { useFederationSearch } from '../features/federations/hooks/useFederationSearch';
import { useTotals } from '../features/federations/hooks/useTotals';
import { PUBLIC_FEDERATION_SCOPE } from '../features/federations/lib/federationList';
import { TopicHelp } from '../features/help/components/TopicHelp';
import { HOME_HELP } from '../features/help/lib/homeTopics';
import { useDebouncedValue } from '../hooks/useDebouncedValue';
import { usePageSize } from '../hooks/usePageSize';
import type { PageSize } from '../utils/pageSize';

type GroupPages = ReturnType<typeof useFederationGroup>;

function GroupPager({ group, label, pageSize, onPageSizeChange }: { group: GroupPages; label: string; pageSize: PageSize; onPageSizeChange: (size: PageSize) => void }) {
  if (group.page === null) return null;
  return (
    <CursorPager
      label={label}
      page={group.pageNumber}
      hasNext={group.hasNext}
      loading={group.loadingPage}
      onPrevious={group.previous}
      onNext={group.next}
      pageSize={pageSize}
      onPageSizeChange={onPageSizeChange}
      total={group.total ?? undefined}
    />
  );
}

const LG = '(min-width: 64rem)';

/** Scrolls to the matches of a search made in the top bar, unless they already start in the upper half of the window */
function useMatchesInView(search: string, loaded: boolean) {
  const start = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!search || !loaded || !start.current || !window.matchMedia(LG).matches) return;
    const { top } = start.current.getBoundingClientRect();
    if (top < 0 || top > window.innerHeight / 2) start.current.scrollIntoView();
  }, [search, loaded]);
  return start;
}

export function Home() {
  const totals = useTotals();
  const { sortKey, sortDirection, setSort } = useFederationSort();
  const {
    searchQuery,
    isInvite,
    resolveInvite,
    resolvedFederationId,
    isResolvingInvite,
    lookupError,
  } = useFederationSearch();
  const [pageSize, setPageSize] = usePageSize('federations', 25);
  const wanted = resolvedFederationId ?? searchQuery;
  const search = useDebouncedValue(wanted);
  const active = useFederationGroup('active', search, sortKey, sortDirection, pageSize);
  const offline = useFederationGroup('offline', search, sortKey, sortDirection, pageSize);
  const shutDown = useFederationGroup('shut_down', search, sortKey, sortDirection, pageSize);
  const matchesStart = useMatchesInView(search, !totals.loading && !active.loading);
  const pagerProps = { pageSize, onPageSizeChange: setPageSize };

  const groups = [active, offline, shutDown];
  const noMatches =
    search === wanted && groups.every((g) => g.page !== null && g.error === null && g.total === 0);
  const unobservedFederationId = resolvedFederationId && noMatches ? resolvedFederationId : null;
  const offersLookup = isInvite && !resolvedFederationId && !isResolvingInvite && noMatches;
  const hasLookupNote = isResolvingInvite || lookupError !== null || offersLookup;

  return (
    <div className="pb-4">
      <div className="mb-6 sm:mb-8">
        <Totals {...totals} />
      </div>

      <div ref={matchesStart} className="scroll-mt-20" />
      <div className={`mb-6 space-y-2 ${hasLookupNote ? '' : 'lg:hidden'}`}>
        <FederationSearchBox className="lg:hidden" />
        {isResolvingInvite && (
          <div role="status" className="flex items-center gap-2 text-xs text-accent-ink">
            <svg className="w-3.5 h-3.5 animate-spin" aria-hidden="true" xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24">
              <circle className="opacity-25" cx="12" cy="12" r="10" stroke="currentColor" strokeWidth="4"></circle>
              <path className="opacity-75" fill="currentColor" d="M4 12a8 8 0 018-8V0C5.373 0 0 5.373 0 12h4zm2 5.291A7.962 7.962 0 014 12H0c0 3.042 1.135 5.824 3 7.938l3-2.647z"></path>
            </svg>
            <span>Looking up federation on Observer API…</span>
          </div>
        )}
        {lookupError && (
          <p role="alert" className="text-xs text-crit-ink">
            {lookupError}
          </p>
        )}
        {offersLookup && (
          <div className="flex items-center justify-between gap-3 p-3 text-sm rounded-lg bg-surface-2 border border-line">
            <span className="text-ink-2">
              Non-matching invite code. Look up federation ID on Observer API?
            </span>
            <Button variant="primary" onClick={resolveInvite}>
              Look up on Observer API
            </Button>
          </div>
        )}
      </div>

      {unobservedFederationId && (
        <div
          role="status"
          className="mb-6 p-4 text-sm text-accent-ink rounded-lg bg-accent-soft border border-accent/30"
        >
          <span className="font-semibold">Valid federation invite: </span>
          Federation <code className="font-mono">{unobservedFederationId.slice(0, 8)}…{unobservedFederationId.slice(-8)}</code> is outside this Observer’s public directory.
          {' '}<Link
            to="/nostr"
            className="underline font-medium hover:text-accent-ink"
          >
            Inspect it on the Nostr page
          </Link>
          .
        </div>
      )}

      <ListCard>
        <div className="p-4 sm:p-5 flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between bg-surface">
          <div className="text-base font-medium text-left rtl:text-right text-ink">
            <div className="flex items-center gap-1.5">
              <h1>Active Public Federations</h1>
              <TopicHelp topic={HOME_HELP.list} />
            </div>
            <p className="mt-0.5 text-xs sm:text-sm font-normal text-ink-3">
              {PUBLIC_FEDERATION_SCOPE}
            </p>
            {active.error && active.page && (
              <p role="status" className="mt-1 text-xs font-normal text-warn-ink">
                {active.error.kind === 'refresh'
                  ? 'Could not refresh the list; showing the last data that loaded. Retrying automatically.'
                  : 'Could not load that page. Try again.'}
              </p>
            )}
          </div>
          <FederationSortControl sortKey={sortKey} sortDirection={sortDirection} onChange={setSort} />
        </div>
        <FederationList
          federations={active.federations}
          failed={active.failed}
          scale={active.scale}
          loading={active.loading ? <FederationListSkeleton /> : null}
          emptyText={search ? 'No active public federations match your search' : 'No active public federations found'}
          pager={<GroupPager group={active} label="Active public federation pages" {...pagerProps} />}
        />
      </ListCard>

      <CollapsibleFederations
        id="offline-federations"
        title="Offline Public Federations"
        description="Federations where fewer guardians answered the observer in the last 5 minutes than consensus needs"
        help={<TopicHelp topic={HOME_HELP.list} />}
        emptyText={search ? 'No offline public federations match your search' : 'No offline public federations'}
        federations={offline.federations}
        total={offline.total}
        loading={offline.loading}
        failed={offline.failed}
        scale={active.page ? active.scale : offline.scale}
        pager={<GroupPager group={offline} label="Offline public federation pages" {...pagerProps} />}
      />

      <CollapsibleFederations
        id="shut-down-federations"
        title="Shut-Down Public Federations"
        description="Federations whose announced expiry date has passed, or whose guardians have not answered the observer for 30 days"
        emptyText={search ? 'No shut-down public federations match your search' : 'No shut-down public federations'}
        federations={shutDown.federations}
        total={shutDown.total}
        loading={shutDown.loading}
        failed={shutDown.failed}
        scale={active.page ? active.scale : shutDown.scale}
        pager={<GroupPager group={shutDown} label="Shut-down public federation pages" {...pagerProps} />}
        secondaryColumn="operational"
      />
    </div>
  );
}
