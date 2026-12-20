import { useCallback, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import { api } from '../../../services/api';
import type { GatewayV2Registry, GatewayWindow } from '../../../types/api';
import { errorMessage } from '../../../utils/errors';
import { useCursorPages } from '../../../hooks/useCursorPages';
import { CursorPager } from '../../../components/ui/CursorPager';
import { usePageSize } from '../../../hooks/usePageSize';
import { FilterChips } from '../../../components/ui/FilterChips';
import { SearchInput } from '../../../components/ui/SearchInput';
import { Select } from '../../../components/ui/Select';
import { StatTile } from '../../../components/ui/StatTile';
import { card, muted } from '../../../components/ui/styles';
import { GATEWAY_V2_FILTERS, observedDate, visibleGateways, type GatewayV2Filter, type GatewayV2Sort } from '../lib/gatewaysV2';
import { GatewayV2AvailabilityTrend } from './GatewayV2AvailabilityTrend';
import { GatewayV2Row } from './GatewayV2Row';
import { GatewayV2Detail } from './GatewayV2Detail';
import { capitalize } from '../../../utils/format';
import { TopicHelp } from '../../help/components/TopicHelp';
import { GATEWAY_V2_HELP } from '../../help/lib/gatewayTopics';

const REFRESH_MS = 60_000;
const nextAfter = (registry: GatewayV2Registry) => registry.next_after;

interface GatewayV2DirectoryProps {
  id: string;
  instance: number;
  timeWindow: GatewayWindow;
}

/** One Lightning v2 module's gateways: headline figures, the availability trend, and the paged directory */
export function GatewayV2Directory({ id, instance, timeWindow }: GatewayV2DirectoryProps) {
  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState<GatewayV2Filter>('all');
  const [sort, setSort] = useState<GatewayV2Sort>('name');
  const [pageSize, setPageSize] = usePageSize('gateways-v2', 25);
  const fetchPage = useCallback(
    (after: string | undefined, signal: AbortSignal) => api.getGatewayV2Registry(id, instance, timeWindow, pageSize, after, signal),
    [id, instance, timeWindow, pageSize],
  );
  const pages = useCursorPages({ fetchPage, nextCursor: nextAfter, refreshMs: REFRESH_MS });
  const registry = pages.page;
  const error = pages.error && `${
    pages.error.kind === 'refresh' ? 'Could not refresh gateways' : 'Could not load that page of gateways'
  }: ${errorMessage(pages.error.cause)}`;

  const gateways = registry?.gateways ?? [];
  const totals = registry?.totals;
  const samples = totals?.samples ?? 0;
  const successful = totals?.online_samples ?? 0;
  const medianLatency = totals?.median_latency_ms ?? null;
  const visible = visibleGateways(gateways, filter, search, sort);
  const pagedTotal = totals ? totals.registered + totals.removed : undefined;

  const [searchParams, setSearchParams] = useSearchParams();
  const selectedEndpoint = searchParams.get('gateway');
  const selected = gateways.find((gateway) => gateway.api_endpoint === selectedEndpoint) ?? null;
  const selectGateway = (endpoint: string | null) => {
    const next = new URLSearchParams(window.location.search);
    if (endpoint === null) next.delete('gateway');
    else next.set('gateway', endpoint);
    setSearchParams(next, { replace: endpoint === null });
  };

  return (
    <>
      {error && <p role="alert" className="mb-4 rounded-lg bg-warn-soft p-4 text-sm text-warn-ink">{error}. <button type="button" className="underline" onClick={pages.restart}>Try again</button></p>}
      <div className="mb-4 grid grid-cols-2 gap-3 lg:grid-cols-4">
        <StatTile help={<TopicHelp topic={GATEWAY_V2_HELP.registered} />} label="Registered gateways" value={totals ? totals.registered.toLocaleString() : '—'} detail={registry?.next_after || pages.onLaterPage ? 'Across all pages' : 'With this federation'} />
        <StatTile help={<TopicHelp topic={GATEWAY_V2_HELP.onlineNow} />} tour={totals ? 'gateways-v2-online' : undefined} label="Online now" value={totals ? totals.online.toLocaleString() : '—'} detail={totals ? `${totals.degraded} degraded · ${totals.offline} offline · ${totals.unknown} unknown` : '—'} />
        <StatTile help={<TopicHelp topic={GATEWAY_V2_HELP.probeSuccess} />} tour={samples ? 'gateways-v2-probes' : undefined} label={`${timeWindow.toUpperCase()} probe success`} value={samples ? `${(successful / samples * 100).toFixed(1)}%` : '—'} detail={samples ? `${samples.toLocaleString()} checks` : 'History starts with the first probe'} />
        <StatTile help={<TopicHelp topic={GATEWAY_V2_HELP.medianResponse} />} label="Median response" value={medianLatency === null ? '—' : `${medianLatency.toLocaleString()} ms`} detail="Latest successful checks" />
      </div>
      {registry && !registry.activity_caught_up && <p role="status" className={`mb-3 text-xs ${muted}`}>Historical contract activity is being indexed. Totals may increase as the backfill catches up.</p>}
      <GatewayV2AvailabilityTrend trend={registry?.availability_trend ?? []} timeWindow={timeWindow} />
      {registry && (
        <div className={`mb-4 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs ${muted}`}>
          <span className="inline-flex items-center gap-1">Registry: {registry.successful_guardians}/{registry.total_guardians} guardians answered<TopicHelp topic={GATEWAY_V2_HELP.registry} /></span>
          <span>Updated {observedDate(registry.observed_at)}</span>
          {registry.stale && <span className="text-warn-ink">Registry collection delayed</span>}
          {registry.successful_guardians < registry.total_guardians && <span>Previous registrations are retained during partial coverage.</span>}
        </div>
      )}
      <section className={`${card} overflow-hidden`}>
        <div className="border-b border-line p-4 sm:p-5">
          <div className="flex flex-col justify-between gap-3 lg:flex-row lg:items-start">
            <div>
              <div className="flex items-center gap-1.5">
                <h2 className="text-base font-medium text-ink">Gateway directory</h2>
                <TopicHelp topic={GATEWAY_V2_HELP.directory} />
              </div>
              <p className={`mt-1 text-xs ${muted}`}>{visible.length} of {gateways.length} {gateways.length === 1 ? 'gateway' : 'gateways'} · {timeWindow.toUpperCase()} history{(pages.hasNext || pages.onLaterPage) && ' · Search, sort and filters cover this page only'} · Select one for keys, fees and activity</p>
            </div>
            <div className="flex flex-col gap-2 sm:flex-row">
              <SearchInput value={search} onChange={setSearch} label="Search gateways" placeholder="Search this page" className="sm:w-56" />
              <Select value={sort} onChange={(event) => setSort(event.target.value as GatewayV2Sort)} aria-label="Sort gateways">
                <option value="name">Gateway name</option>
                <option value="status">Status</option>
                <option value="latency">Response time</option>
                <option value="activity">Contract activity</option>
              </Select>
            </div>
          </div>
          <FilterChips
            className="mt-4"
            label="Filter gateways by status"
            options={GATEWAY_V2_FILTERS}
            value={filter}
            onChange={setFilter}
            renderLabel={(status) => <>{status === 'all' ? 'All active' : capitalize(status)}{totals && ` (${status === 'all' ? totals.registered : totals[status]})`}</>}
          />
        </div>
        {!registry && !error && <p className={`p-8 text-center text-sm ${muted}`}>Loading gateway details…</p>}
        {registry && visible.length === 0 && <p className={`p-8 text-center text-sm ${muted}`}>{gateways.length ? (pages.hasNext || pages.onLaterPage ? 'No gateways on this page match this view; other pages may have some.' : 'No gateways match this view.') : registry.observed_at ? 'No registered gateways have been reported.' : 'Collecting gateway registrations…'}</p>}
        <div className="divide-y divide-line">
          {visible.map((gateway) => <GatewayV2Row key={gateway.api_endpoint} gateway={gateway} timeWindow={timeWindow} onSelect={() => selectGateway(gateway.api_endpoint)} />)}
        </div>
        {registry && (
          <div className="border-t border-line p-3 empty:hidden">
            <CursorPager label="Gateway pages" page={pages.pageNumber} hasNext={pages.hasNext} loading={pages.loadingPage} onPrevious={pages.previous} onNext={pages.next} pageSize={pageSize} onPageSizeChange={setPageSize} total={pagedTotal} />
          </div>
        )}
      </section>
      <p className={`mt-3 text-xs ${muted}`}>Online: answered a routing-info check and supports this federation. Contract counts show federation activity, not routing capacity.</p>
      {selected && <GatewayV2Detail gateway={selected} timeWindow={timeWindow} onClose={() => selectGateway(null)} />}
      {pages.onLaterPage && <button type="button" onClick={pages.restart} className="mt-2 text-sm text-accent-ink">Back to page 1 and resume refresh</button>}
    </>
  );
}
