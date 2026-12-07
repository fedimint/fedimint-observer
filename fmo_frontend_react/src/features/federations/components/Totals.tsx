import { useId, useState } from 'react';
import { Alert } from '../../../components/ui/Alert';
import type { CustodySnapshot, FederationActivity } from '../../../types/api';
import { formatBitcoinAmount, formatNumber } from '../../../utils/format';
import { formatUtcDate } from '../../../utils/time';
import type { useTotals } from '../hooks/useTotals';
import { activeAssetsStat } from '../lib/activeAssets';
import { PUBLIC_FEDERATION_SCOPE } from '../lib/federationList';
import { transactionSummary, WEEK_DAYS, weeklyChange, weeklySnapshots, type TransactionSample } from '../lib/summaryTrends';
import { SummaryInfo, SummaryNote, type SummaryDetail, type SummaryDisclosure } from './SummaryInfo';
import { SummaryTrend } from './SummaryTrend';

const compact = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 });
const percent = new Intl.NumberFormat('en-US', { style: 'percent', maximumFractionDigits: 1 });
const valueClass = 'font-semibold leading-tight tracking-tight text-ink tabular';
const shortDay = { month: 'short', day: 'numeric' } as const;

function changeDetail(id: string, name: string, change: number, description: string, unit: 'count' | 'percent' = 'percent'): SummaryDetail | null {
  if (change === 0) return null;
  const up = change > 0;
  const absolute = Math.abs(change);
  const tiny = unit === 'percent' && absolute < 0.0005;
  const magnitude = unit === 'count' ? formatNumber(absolute) : tiny ? '0.1%' : percent.format(absolute);
  const changeText = tiny ? `less than ${magnitude}` : magnitude;
  const direction = up ? 'rose' : 'fell';
  const colors = up ? 'bg-ok-soft text-ok-ink' : 'bg-crit-soft text-crit-ink';
  return {
    id,
    align: 'end',
    label: `${name} ${direction} by ${changeText} over the last seven days`,
    trigger: <span aria-hidden="true">{up ? '▲' : '▼'} {tiny ? '<' : ''}{magnitude}</span>,
    triggerClassName: `inline-flex items-center whitespace-nowrap rounded-full px-1.5 py-0.5 text-xs font-medium tabular sm:px-2 ${colors}`,
    content: <><strong className="text-ink">Last 7 days.</strong> {name} {direction} by {changeText}. {description}</>,
  };
}

function custodySnapshotDetail(id: string, snapshot: CustodySnapshot): SummaryDetail {
  const date = `${formatUtcDate(snapshot.day)} (UTC)`;
  const amount = formatBitcoinAmount(snapshot.assets);
  const color = snapshot.unknown > 0 ? 'bg-warn' : 'bg-ok';
  return {
    id,
    label: `Custody snapshot, ${date}, ${amount}`,
    trigger: <span aria-hidden="true" className={`size-2.5 rounded-full ring-2 ring-surface ${color}`} />,
    triggerClassName: 'inline-flex size-7 items-center justify-center rounded-full hover:bg-surface-3/70',
    content: <><strong className="text-ink">{date} · {amount}</strong><br />
      {snapshot.reporting} of {snapshot.reporting + snapshot.unknown} active public federations reporting</>,
  };
}

function transactionSampleDetail(id: string, label: string, period: 'Week ending' | 'Through', sample: TransactionSample): SummaryDetail {
  const date = `${period} ${formatUtcDate(sample.day)} (UTC)`;
  const count = `${formatNumber(sample.count)} ${sample.count === 1 ? 'transaction' : 'transactions'}`;
  const volume = sample.volume == null ? null : formatBitcoinAmount(sample.volume);
  return {
    id,
    label: `${label}, ${date}`,
    trigger: <span aria-hidden="true" className="pointer-events-none h-full w-px bg-accent opacity-0 group-hover/point:opacity-60 group-focus-visible/point:opacity-60 group-aria-expanded/point:opacity-60" />,
    triggerClassName: 'group/point flex size-full cursor-crosshair items-center justify-center rounded-sm focus-visible:outline-offset-[-2px]',
    content: <><strong className="text-ink">{date}</strong><br />{count}{volume && <> · {volume} volume</>}</>,
  };
}

interface TransactionTotalProps {
  className: string;
  label: string;
  activity: FederationActivity | null;
  loading: boolean;
  trend: number[];
  points: SummaryDetail[];
  detail: SummaryDetail | null;
  pending?: boolean;
  disclosure: SummaryDisclosure;
}

function TransactionTotal({ className, label, activity, loading, trend, points, detail, pending, disclosure }: TransactionTotalProps) {
  return (
    <div className={`relative min-w-0 px-4 pt-4 pb-8 sm:px-6 lg:pt-6 lg:pb-12 ${className}`}>
      <dt className="text-xs font-medium text-ink-2 sm:text-sm">{label}</dt>
      <dd className={`${valueClass} mt-1.5 text-2xl sm:text-3xl`} title={activity ? formatNumber(activity.num_transactions) : undefined}>
        {loading ? '…' : activity ? compact.format(activity.num_transactions) : '—'}
      </dd>
      <dd className="mt-1 text-xs text-ink-2 tabular sm:text-sm">
        {activity && <>{formatBitcoinAmount(activity.amount_transferred)} <span className="text-xs text-ink-3">volume</span></>}
      </dd>
      {pending && <dd className="mt-1 text-xs text-warn-ink">Partial data</dd>}
      {detail && <dd className="mt-0.5 lg:mt-2"><SummaryInfo detail={detail} disclosure={disclosure} /></dd>}
      {trend.some((count) => count > 0) && (
        <dd className="absolute inset-x-3 bottom-0 sm:inset-x-5">
          <div role="group" aria-label={`${label} trend`} className="relative grid h-8 auto-cols-fr grid-flow-col lg:h-11">
            <div className="pointer-events-none absolute inset-y-0" style={{ insetInline: `${50 / points.length}%` }}>
              <SummaryTrend className="absolute inset-0 opacity-75" values={trend} declining={weeklyChange(trend) < 0} />
            </div>
            {points.map((point) => (
              <div key={point.id}>
                <SummaryInfo detail={point} disclosure={disclosure} fillArea />
              </div>
            ))}
          </div>
        </dd>
      )}
    </div>
  );
}

export function Totals({ data: totals, loading, failed }: ReturnType<typeof useTotals>) {
  const id = useId();
  const [expanded, setExpanded] = useState<string | null>(null);
  const disclosure = { expanded, toggle: (next: string) => setExpanded((open) => open === next ? null : next) };

  if (failed && !totals) {
    return <Alert level="error" message="Could not load the totals. Please try again later." />;
  }

  const assets = activeAssetsStat(totals);
  const today = new Date();
  const { weekly, weeklyTrend, lifetimeTrend } = transactionSummary(totals, today);
  const weeklyCounts = weeklyTrend.map((sample) => sample.count);
  const lifetimeCounts = lifetimeTrend.map((sample) => sample.count);
  const weeklyPoints = weeklyTrend.map((sample, index) => transactionSampleDetail(`${id}-week-${index}`, 'Weekly transactions', 'Week ending', sample));
  const lifetimePoints = lifetimeTrend.map((sample, index) => transactionSampleDetail(`${id}-lifetime-${index}`, 'Lifetime transactions', 'Through', sample));
  const firstDay = new Date(today);
  firstDay.setUTCDate(today.getUTCDate() - WEEK_DAYS);
  const snapshots = weeklySnapshots(totals?.custody_history, today);
  const publicTrend = snapshots.map((snapshot) => snapshot?.observed_federations ?? null);
  const custodyTrend = snapshots.map((snapshot) => snapshot?.unknown === 0 ? snapshot.assets : null);
  const custodySamples = snapshots.map((snapshot) => snapshot?.assets ?? null);
  const custodyPoints = snapshots.map((snapshot) => snapshot ? custodySnapshotDetail(`${id}-snapshot-${snapshot.day}`, snapshot) : null);
  const publicChange = weeklyChange(publicTrend, 'count');
  const custodyChange = weeklyChange(custodyTrend);
  const loadingTotals = loading && !totals;
  const observed = totals?.observed_federations;
  const federationCount = observed ?? totals?.federations;
  const federationLabel = totals && observed == null ? 'Reachable public federations' : 'Public federations';
  const publicScope: SummaryDetail = {
    id: `${id}-public`,
    label: 'Which federations are included',
    content: PUBLIC_FEDERATION_SCOPE,
  };
  const publicNote = changeDetail(`${id}-count`, 'Public federation count', publicChange, 'The line shows the count recorded each day.', 'count');
  const custodyScope: SummaryDetail = {
    id: `${id}-custody`,
    label: 'About the custodied amount',
    align: 'end',
    content: assets.title,
  };
  const custodyNote = changeDetail(`${id}-balance`, 'Bitcoin held', custodyChange, 'The line shows daily BTC balances when all active public federations reported.');
  const weeklyNote = changeDetail(`${id}-weekly`, 'Weekly transactions', weeklyChange(weeklyCounts), 'The line shows the rolling seven-day count.');
  const lifetimeNote = changeDetail(`${id}-lifetime`, 'Lifetime transactions', weeklyChange(lifetimeCounts), 'The line follows the last seven completed UTC days.');

  return (
    <dl aria-label="Public federation totals" className="relative z-10 grid grid-cols-2 rounded-2xl border border-line bg-surface lg:grid-cols-[1.55fr_1fr_1fr]">
      <div className="relative col-span-2 min-w-0 px-5 pt-4 pb-4 before:absolute before:inset-0 before:-z-20 before:rounded-t-2xl before:bg-linear-to-br before:from-accent-soft/60 before:to-transparent sm:px-6 lg:col-span-1 lg:border-r lg:border-line lg:pt-6 lg:before:rounded-tr-none">
        <dt className="flex items-center gap-1.5 text-sm font-medium text-ink-2 sm:text-base">
          BTC custodied by public federations
          <SummaryInfo detail={custodyScope} disclosure={disclosure} />
        </dt>
        <dd className={`${valueClass} mt-1 flex items-center gap-2 text-4xl lg:mt-2`}>
          {loadingTotals ? '…' : assets.kind === 'held' ? (
            <>
              <span aria-hidden="true" className="inline-flex size-8 shrink-0 items-center justify-center rounded-full bg-ink text-2xl font-normal text-canvas">₿</span>
              <span className="min-w-0 wrap-break-word">{formatBitcoinAmount(assets.msat).slice(0, -4)}{' '}<span className="text-lg font-medium tracking-normal text-ink-2 sm:text-xl">BTC</span></span>
            </>
          ) : <span className="text-2xl">Unavailable</span>}
        </dd>
        <dd className="mt-1 flex flex-wrap items-center gap-x-2 text-xs text-ink-3 lg:mt-3">
          {custodyNote && <SummaryInfo detail={custodyNote} disclosure={disclosure} />}
          {!loadingTotals && assets.kind === 'held' && assets.coverage}
        </dd>
        {custodyPoints.some(Boolean) ? (
          <dd className="mt-3">
            <div role="group" aria-label="Public federation custody over the last seven days">
              <SummaryTrend
                className="relative mx-1 block h-10 lg:h-12"
                values={custodyTrend}
                declining={custodyChange < 0}
                markers={{ values: custodySamples, render: (index) => {
                  const point = custodyPoints[index];
                  return point && <SummaryInfo detail={point} disclosure={disclosure} />;
                } }}
              />
              <div className="flex justify-between gap-2 border-t border-line pt-1 text-xs text-ink-3 tabular">
                <span>{formatUtcDate(firstDay, shortDay)}</span>
                <span>{formatUtcDate(today, shortDay)} UTC</span>
              </div>
            </div>
          </dd>
        ) : !loadingTotals && <dd className="mt-3 text-xs text-ink-3">Waiting for recent custody snapshots.</dd>}
      </div>
      <SummaryNote label="Custody details" details={[custodyScope, custodyNote, ...custodyPoints]} disclosure={disclosure} />
      <TransactionTotal
        className="border-t border-line lg:border-t-0"
        label="Weekly transactions"
        activity={weekly}
        loading={loadingTotals}
        trend={weeklyCounts}
        points={weeklyPoints}
        detail={weeklyNote}
        pending={totals?.activity_pending}
        disclosure={disclosure}
      />
      <TransactionTotal
        className="border-t border-l border-line lg:border-t-0"
        label="Lifetime transactions"
        activity={totals ? { num_transactions: totals.tx_count, amount_transferred: totals.tx_volume } : null}
        loading={loadingTotals}
        trend={lifetimeCounts}
        points={lifetimePoints}
        detail={lifetimeNote}
        disclosure={disclosure}
      />
      <SummaryNote label="Transaction details" details={[weeklyNote, lifetimeNote, ...weeklyPoints, ...lifetimePoints]} disclosure={disclosure} />
      <div className="col-span-full grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2 rounded-b-2xl border-t border-line bg-surface-2/50 px-4 py-2 sm:px-6">
        <dt className="col-start-2 row-start-1 flex min-w-0 items-center gap-0.5 text-xs font-medium text-ink-2 sm:gap-1 sm:text-sm">
          {federationLabel}
          <SummaryInfo detail={publicScope} disclosure={disclosure} />
        </dt>
        <dd className={`${valueClass} col-start-1 row-start-1 text-xl`}>
          {loadingTotals ? '…' : federationCount == null ? '—' : formatNumber(federationCount)}
        </dd>
        <dd className="col-start-3 row-start-1 flex items-center gap-1 sm:gap-3">
          {publicNote && <SummaryInfo detail={publicNote} disclosure={disclosure} />}
          <SummaryTrend className="relative block h-5 w-8 opacity-75 sm:w-24" values={publicTrend} stepped declining={publicChange < 0} />
        </dd>
      </div>
      <SummaryNote label="Coverage details" details={[publicScope, publicNote]} disclosure={disclosure} />
    </dl>
  );
}
