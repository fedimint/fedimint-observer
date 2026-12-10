import { useEffect, useId, useState } from 'react';
import { useLocation, useSearchParams } from 'react-router-dom';
import { Button } from '../components/ui/Button';
import { PageHeader } from '../components/ui/PageHeader';
import { Panel } from '../components/ui/Panel';
import { Segmented } from '../components/ui/Segmented';
import { Select } from '../components/ui/Select';
import { EmptyState, ErrorState, Skeleton } from '../components/ui/States';
import { TextInput } from '../components/ui/TextInput';
import { InfoTip } from '../components/ui/Tooltip';
import { ActivityChart } from '../features/activity/ActivityChart';
import { CustodyChart } from '../features/activity/CustodyChart';
import { FederationFilter } from '../features/activity/FederationFilter';
import {
  activityParams, activityViewParams, CUSTODY_HISTORY_ID, INTERVALS, MAX_ACTIVITY_DAYS,
  readActivityView, todayUtc, validDateRange, type ActivityView,
} from '../features/activity/view';
import { useTotals } from '../features/federations/hooks/useTotals';
import { PUBLIC_FEDERATION_SCOPE } from '../features/federations/lib/federationList';
import { useApiResource } from '../hooks/useApiResource';
import { api } from '../services/api';
import type { ActivityInterval } from '../types/api';
import { errorMessage } from '../utils/errors';

const GRAINS = [{ value: 'federation', label: 'Federation transactions' }, { value: 'user', label: 'User operations' }] as const;
const MEASURES = [{ value: 'count', label: 'Count' }, { value: 'volume', label: 'Volume' }] as const;
const FILTER_LABEL = 'flex min-w-0 flex-col gap-1.5 text-xs font-medium text-ink-2';
const ACTIVITY_RETRY_MS = 30_000;

function CopyActivityLink({ query }: { query: string }) {
  const [feedback, setFeedback] = useState<'copied' | 'error' | null>(null);

  useEffect(() => {
    if (feedback !== 'copied') return;
    const timer = window.setTimeout(() => setFeedback(null), 2000);
    return () => window.clearTimeout(timer);
  }, [feedback]);

  const copy = async () => {
    const link = new URL(window.location.href);
    link.search = query;
    try {
      await navigator.clipboard.writeText(link.href);
      setFeedback('copied');
    } catch {
      setFeedback('error');
    }
  };

  return (
    <div className="relative">
      <Button
        variant="ghost"
        size="md"
        icon={feedback === 'copied' ? 'check' : 'share'}
        aria-label="Copy view link"
        title={feedback === 'copied' ? 'Link copied' : 'Copy view link'}
        onClick={() => { void copy(); }}
      />
      <span role="status" className={feedback === 'error'
        ? 'absolute top-full right-0 z-10 mt-1 w-max max-w-56 rounded-md border border-line bg-surface px-2 py-1 text-xs text-crit-ink shadow-sm'
        : 'sr-only'}>
        {feedback === 'copied' && 'Link copied'}
        {feedback === 'error' && 'Copy the URL from the address bar.'}
      </span>
    </div>
  );
}

type DateRange = Pick<ActivityView, 'from' | 'to'>;

interface ActivityToolbarProps {
  view: ActivityView;
  today: string;
  matched?: number;
  onChange: (changes: Partial<ActivityView>) => void;
}

function ActivityToolbar({ view, today, matched, onChange }: ActivityToolbarProps) {
  const { from, to, interval } = view;
  const [draft, setDraft] = useState({ from, to });
  const errorId = useId();
  const invalid = Boolean(draft.from && draft.to && !validDateRange(draft.from, draft.to, today));

  useEffect(() => setDraft({ from, to }), [from, to]);

  const editDates = (range: DateRange) => {
    setDraft(range);
    if (validDateRange(range.from, range.to, today)) onChange(range);
  };

  return (
    <Panel className="@container">
      <div className="grid grid-cols-2 items-start gap-3 @xl:flex">
        <div
          className="col-span-2 row-start-2 grid min-w-0 grid-cols-2 gap-3 @xl:flex"
          onBlur={(event) => {
            if (event.currentTarget.contains(event.relatedTarget) || (draft.from && draft.to)) return;
            editDates({ from: draft.from || from, to: draft.to || to });
          }}
        >
          <label className={FILTER_LABEL}>
            From (UTC)
            <TextInput type="date" aria-invalid={invalid} aria-describedby={invalid ? errorId : undefined}
              max={today} value={draft.from} onChange={(event) => editDates({ ...draft, from: event.target.value })} required />
          </label>
          <label className={FILTER_LABEL}>
            To (UTC)
            <TextInput type="date" aria-invalid={invalid} aria-describedby={invalid ? errorId : undefined}
              max={today} value={draft.to} onChange={(event) => editDates({ ...draft, to: event.target.value })} required />
          </label>
        </div>
        <label className={`${FILTER_LABEL} col-start-2 row-start-1`}>Group by
          <Select value={interval} onChange={(event) => onChange({ interval: event.target.value as ActivityInterval })}>
            {Object.entries(INTERVALS).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </Select>
        </label>
        <div className={`${FILTER_LABEL} col-start-1 row-start-1 @xl:ml-auto`}>
          <span>Public federations</span>
          <FederationFilter view={view} matched={matched} onApply={onChange} />
        </div>
      </div>
      {invalid && <p id={errorId} role="alert" className="mt-2 text-xs text-crit-ink">
        {draft.from > draft.to
          ? 'From must be on or before To.'
          : `Choose a range of up to ${MAX_ACTIVITY_DAYS} days ending today or earlier (UTC).`}
      </p>}
    </Panel>
  );
}

export function Activity() {
  const totals = useTotals();
  const [params, setParams] = useSearchParams();
  const today = todayUtc();
  const view = readActivityView(params, today);
  const query = activityParams(view).toString();
  const viewQuery = activityViewParams(view).toString();
  const result = useApiResource(
    async (signal) => ({ query, series: await api.getActivity(query, signal) }),
    [query],
  );
  const data = result.data?.query === query ? result.data.series : null;
  const update = (changes: Partial<ActivityView>) => {
    const next = activityViewParams({ ...view, ...changes });
    if (next.toString() !== viewQuery) setParams(next);
  };
  const { loading, reload } = result;
  const pending = data?.pending_federations ?? 0;
  const location = useLocation();
  const custodySettled = Boolean(totals.data) || totals.failed;

  useEffect(() => {
    if (!custodySettled || location.hash !== `#${CUSTODY_HISTORY_ID}`) return;
    const target = document.getElementById(CUSTODY_HISTORY_ID);
    target?.scrollIntoView({ block: 'start' });
    target?.focus({ preventScroll: true });
  }, [custodySettled, location.key, location.hash]);

  useEffect(() => {
    if (!pending || loading) return;
    const timer = window.setTimeout(reload, ACTIVITY_RETRY_MS);
    return () => window.clearTimeout(timer);
  }, [pending, loading, reload]);

  return (
    <>
      <PageHeader title="Public Federation Activity" description={PUBLIC_FEDERATION_SCOPE} inlineActions actions={<CopyActivityLink key={viewQuery} query={viewQuery} />} />
      <div className="space-y-4">
        <ActivityToolbar view={view} today={today} matched={data?.federations} onChange={update} />
        <Panel>
          <div className="mb-5 flex flex-wrap items-center justify-between gap-3 border-b border-line pb-3">
            <div className="flex flex-wrap gap-2">
              <Segmented label="Activity type" options={GRAINS} value={view.grain} onChange={(grain) => update({ grain })} />
              <Segmented label="Metric" options={MEASURES} value={view.measure} onChange={(measure) => update({ measure })} />
            </div>
            <div className="ml-auto flex items-center gap-2">
              {data && <span className="text-xs text-ink-3" aria-live="polite">{data.federations} public {data.federations === 1 ? 'federation' : 'federations'} matched</span>}
              <InfoTip label="How activity is counted" align="end" icon="info">
                Federation activity counts each recorded transaction once, under its primary module: Lightning, then wallet, then stability pool, then mint. Its volume is the sum of the transaction's inputs. User activity counts operations users start, such as deposits, withdrawals and Lightning contract fundings. Operations are not distinct users or payments: one person or one payment can account for several. Volume uses known amounts. Dates are in UTC.
              </InfoTip>
            </div>
          </div>
          {result.failed && !pending ? (
            <ErrorState title="Could not load activity" message={errorMessage(result.error)} onRetry={reload} />
          ) : !data ? (
            <div role="status" aria-label="Loading activity"><Skeleton className="h-88" /></div>
          ) : data.federations === 0 ? (
            <EmptyState title={view.scope === 'selected' && !view.ids.length ? 'Select public federations to compare' : 'No public federations match these filters'} />
          ) : (
            <>
              {pending > 0 && <p role="status" className="mb-4 text-sm text-ink-3">
                Preparing activity for {pending} of {data.federations} public {data.federations === 1 ? 'federation' : 'federations'}. {result.failed ? 'The last refresh failed; this view keeps retrying.' : 'This view refreshes automatically.'}
              </p>}
              {pending < data.federations && <ActivityChart data={data} view={view} />}
            </>
          )}
        </Panel>
        <CustodyChart
          snapshots={totals.data?.custody_history}
          loading={totals.loading}
          error={totals.failed ? totals.error : null}
          onRetry={totals.reload}
        />
      </div>
    </>
  );
}
