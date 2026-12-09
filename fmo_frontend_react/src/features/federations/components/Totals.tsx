import { useId, useState } from 'react';
import { Link } from 'react-router-dom';
import { Alert } from '../../../components/ui/Alert';
import { Icon } from '../../../components/ui/Icon';
import type { FederationActivity } from '../../../types/api';
import { formatBitcoinAmount, formatNumber } from '../../../utils/format';
import { formatUtcDate } from '../../../utils/time';
import type { useTotals } from '../hooks/useTotals';
import { activeAssetsStat } from '../lib/activeAssets';
import { PUBLIC_FEDERATION_SCOPE } from '../lib/federationList';
import { CUSTODY_HISTORY_ID } from '../../activity/view';
import { monthlySummary, sampledCustody, transactionSummary, WEEK_DAYS, weeklyChange, weeklySnapshots, type TransactionSample } from '../lib/summaryTrends';
import { CustodyTrend } from './CustodyTrend';
import { SummaryBars } from './SummaryBars';
import { SummaryInfo, SummaryNote, type SummaryDetail, type SummaryDisclosure } from './SummaryInfo';
import { SummaryTrend } from './SummaryTrend';

const compact = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 });
const percent = new Intl.NumberFormat('en-US', { style: 'percent', maximumFractionDigits: 1 });
const valueClass = 'font-semibold leading-tight tracking-tight text-ink tabular';
const shortDay = { month: 'short', day: 'numeric' } as const;
const shortMonth = { month: 'short', year: 'numeric' } as const;
const longMonth = { month: 'long', year: 'numeric' } as const;
const lastSevenDays = { heading: 'Last 7 days', span: 'over the last seven days' };

export interface FederationGroupCounts {
  active: number | null;
  offline: number | null;
}

function knownGroups(groups: FederationGroupCounts | undefined) {
  if (!groups || groups.active == null || groups.offline == null) return null;
  const total = groups.active + groups.offline;
  return total > 0 ? { active: groups.active, offline: groups.offline, total } : null;
}

function FederationRing({ active, offline, total }: NonNullable<ReturnType<typeof knownGroups>>) {
  const parts = [
    { label: 'active', count: active, stroke: 'stroke-accent', fill: 'bg-accent' },
    { label: 'offline', count: offline, stroke: 'stroke-accent/50', fill: 'bg-accent/50' },
  ];
  const shown = parts.filter((part) => part.count > 0);
  const gap = shown.length > 1 ? 2 : 0;
  let start = 0;
  const arcs = shown.map((part) => {
    const length = part.count / total * 100;
    const arc = { ...part, dash: `${Math.max(0, length - gap)} ${100 - Math.max(0, length - gap)}`, offset: -start };
    start += length;
    return arc;
  });
  return (
    <div className="flex flex-col items-start gap-3">
      <span className="relative inline-flex size-24 shrink-0 items-center justify-center">
        <svg viewBox="0 0 36 36" aria-hidden="true" className="absolute inset-0 -rotate-90">
          {arcs.map((arc) => (
            <circle key={arc.label} cx="18" cy="18" r="15.9155" fill="none" strokeWidth="3" strokeDasharray={arc.dash} strokeDashoffset={arc.offset} className={arc.stroke} />
          ))}
        </svg>
        <span className="flex flex-col items-center leading-tight">
          <span className={`${valueClass} text-2xl`}>{formatNumber(active)}</span>
          <span className="text-xs text-ink-3">of {formatNumber(total)}</span>
        </span>
      </span>
      <ul className="space-y-0.5 text-xs text-ink-2">
        {parts.map((part) => (
          <li key={part.label} className="flex items-center gap-1.5 whitespace-nowrap">
            <span aria-hidden="true" className={`size-2 shrink-0 rounded-full ${part.fill}`} />
            <span className="font-medium text-ink tabular">{formatNumber(part.count)}</span>
            {part.label}
          </li>
        ))}
      </ul>
    </div>
  );
}

function changeDetail(id: string, name: string, change: number, description: string, unit: 'count' | 'percent' = 'percent', period = lastSevenDays): SummaryDetail | null {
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
    label: `${name} ${direction} by ${changeText} ${period.span}`,
    trigger: <span aria-hidden="true">{up ? '▲' : '▼'} {tiny ? '<' : ''}{magnitude}</span>,
    triggerClassName: `inline-flex items-center whitespace-nowrap rounded-full px-1.5 py-0.5 text-xs font-medium tabular sm:px-2 ${colors}`,
    content: <><strong className="text-ink">{period.heading}.</strong> {name} {direction} by {changeText}. {description}</>,
  };
}

function monthSampleDetail(id: string, sample: TransactionSample): SummaryDetail {
  const month = `${formatUtcDate(sample.day, longMonth)} (UTC)`;
  const count = `${formatNumber(sample.count)} ${sample.count === 1 ? 'transaction' : 'transactions'}`;
  const volume = sample.volume == null ? null : formatBitcoinAmount(sample.volume);
  return {
    id,
    label: `Monthly transactions, ${month}`,
    trigger: <span aria-hidden="true" className="pointer-events-none size-full rounded-sm bg-ink/5 opacity-0 group-hover/point:opacity-100 group-focus-visible/point:opacity-100 group-aria-expanded/point:opacity-100" />,
    triggerClassName: 'group/point flex size-full cursor-default items-center justify-center rounded-sm focus-visible:outline-offset-[-2px]',
    content: <><strong className="text-ink">{month}</strong><br />{count}{volume && <> · {volume} volume</>}</>,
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
    triggerClassName: 'group/point flex size-full cursor-default items-center justify-center rounded-sm focus-visible:outline-offset-[-2px]',
    content: <><strong className="text-ink">{date}</strong><br />{count}{volume && <> · {volume} volume</>}</>,
  };
}

interface TransactionTotalProps {
  className: string;
  label: string;
  activity: FederationActivity | null;
  loading: boolean;
  trend: number[];
  days: Date[];
  points: SummaryDetail[];
  detail: SummaryDetail | null;
  caption?: string;
  bars?: boolean;
  pending?: boolean;
  disclosure: SummaryDisclosure;
}

function TransactionTotal({ className, label, activity, loading, trend, days, points, detail, caption, bars = false, pending, disclosure }: TransactionTotalProps) {
  const last = points.length - 1;
  const columns = bars ? `repeat(${points.length}, 1fr)` : last > 0 ? `1fr repeat(${last - 1}, 2fr) 1fr` : '1fr';
  const targets = bars ? points : points.map((point, index) => ({
    ...point,
    triggerClassName: point.triggerClassName?.replace('justify-center', index === 0 ? 'justify-start' : index === last ? 'justify-end' : 'justify-center'),
  }));
  const dayFormat = bars ? shortMonth : shortDay;
  return (
    <div className={`relative flex min-w-0 flex-col px-4 pt-3 pb-3 sm:px-6 lg:pt-4 ${className}`}>
      <dt className="text-xs font-medium text-ink-2 sm:text-sm">{label}</dt>
      <dd className={`${valueClass} mt-1.5 text-2xl sm:text-3xl`} title={activity ? formatNumber(activity.num_transactions) : undefined}>
        {loading ? '…' : activity ? compact.format(activity.num_transactions) : '—'}
      </dd>
      <dd className="mt-1 text-xs text-ink-2 tabular sm:text-sm">
        {activity && <>{formatBitcoinAmount(activity.amount_transferred)} <span className="text-xs text-ink-3">volume</span></>}
      </dd>
      {pending && <dd className="mt-1 text-xs text-warn-ink">Partial data</dd>}
      {detail && (
        <dd className="mt-0.5 flex items-center gap-1.5 lg:mt-1.5">
          <SummaryInfo detail={detail} disclosure={disclosure} />
          {caption && <span className="text-xs text-ink-3">{caption}</span>}
        </dd>
      )}
      {trend.some((count) => count > 0) && (
        <dd className="mt-auto pt-1.5">
          <div role="group" aria-label={`${label} trend`} className="relative mx-1 h-12 lg:h-14">
            {bars ? <SummaryBars className="pointer-events-none absolute inset-0" values={trend} /> : (
              <SummaryTrend
                className="pointer-events-none absolute inset-0 block"
                values={trend}
                accent
                markers={{ values: trend, render: () => <span className="block size-1.5 rounded-full bg-accent ring-2 ring-surface" /> }}
              />
            )}
            <div className="absolute inset-0 grid" style={{ gridTemplateColumns: columns }}>
              {targets.map((point) => (
                <div key={point.id}>
                  <SummaryInfo detail={point} disclosure={disclosure} fillArea />
                </div>
              ))}
            </div>
          </div>
          {days.length > 0 && (
            <span className="flex justify-between gap-2 border-t border-line pt-1 text-xs text-ink-3 tabular">
              <span>{formatUtcDate(days[0], dayFormat)}</span>
              <span>{formatUtcDate(days[days.length - 1], dayFormat)} UTC</span>
            </span>
          )}
        </dd>
      )}
    </div>
  );
}

export function Totals({ data: totals, loading, failed, groups }: ReturnType<typeof useTotals> & { groups?: FederationGroupCounts }) {
  const id = useId();
  const [expanded, setExpanded] = useState<string | null>(null);
  const disclosure = { expanded, toggle: (next: string) => setExpanded((open) => open === next ? null : next) };

  if (failed && !totals) {
    return <Alert level="error" message="Could not load the totals. Please try again later." />;
  }

  const assets = activeAssetsStat(totals);
  const today = new Date();
  const { weekly, weeklyTrend } = transactionSummary(totals, today);
  const weeklyCounts = weeklyTrend.map((sample) => sample.count);
  const weeklyPoints = weeklyTrend.map((sample, index) => transactionSampleDetail(`${id}-week-${index}`, 'Weekly transactions', 'Week ending', sample));
  const lastDay = new Date(today);
  lastDay.setUTCDate(today.getUTCDate() - 1);
  const firstDay = new Date(lastDay);
  firstDay.setUTCDate(lastDay.getUTCDate() - WEEK_DAYS);
  const custodySeries = weeklySnapshots(totals?.custody_history, lastDay);
  const publicTrend = custodySeries.map((snapshot) => snapshot?.observed_federations ?? null);
  const publicChange = weeklyChange(publicTrend, 'count');
  const custodyChange = weeklyChange(custodySeries.map(sampledCustody));
  const hasCustodyHistory = Boolean(totals?.custody_history?.length);
  const estimatedCustody = custodySeries.some((snapshot) => snapshot?.estimated);
  const custodyHistory = `/activity#${CUSTODY_HISTORY_ID}`;
  const loadingTotals = loading && !totals;
  const breakdown = loadingTotals ? null : knownGroups(groups);
  const observed = totals?.observed_federations;
  const federationCount = observed ?? totals?.federations;
  const federationLabel = totals && observed == null ? 'Reachable Public Federations' : 'Public Federations';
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
    content: estimatedCustody
      ? <>{assets.title} Days this Observer did not sample are estimated from peg-ins and peg-outs and shown as hollow points.</>
      : assets.title,
  };
  const custodyNote = changeDetail(`${id}-balance`, 'The observed subtotal', custodyChange, 'Compares the last successful observation on each of two days a week apart, when all active public federations reported. Estimated days are left out. The active federations can differ between the two days, so one going offline or returning moves this too.');
  const weeklyNote = changeDetail(`${id}-weekly`, 'Weekly transactions', weeklyChange(weeklyCounts), 'The line shows the rolling seven-day count.');
  const months = monthlySummary(totals, today);
  const monthCounts = months.map((sample) => sample.count);
  const monthPoints = months.map((sample, index) => monthSampleDetail(`${id}-month-${index}`, sample));
  const [previousMonth, lastMonth] = months.slice(-2).map((sample) => sample.day);
  const monthNote = lastMonth && changeDetail(
    `${id}-monthly`,
    'Monthly transactions',
    weeklyChange(monthCounts.slice(-2)),
    'The bars show each of the last 12 completed UTC months.',
    'percent',
    {
      heading: `${formatUtcDate(lastMonth, longMonth)} vs ${formatUtcDate(previousMonth, longMonth)}`,
      span: `in ${formatUtcDate(lastMonth, longMonth)} compared with ${formatUtcDate(previousMonth, longMonth)}`,
    },
  );
  const monthCaption = lastMonth && `${formatUtcDate(lastMonth, { month: 'short' })} vs ${formatUtcDate(previousMonth, { month: 'short' })}`;

  return (
    <dl aria-label="Public federation totals" className="relative z-10 grid grid-cols-2 rounded-2xl border border-line bg-surface xl:grid-cols-[auto_1.5fr_1fr_1fr]">
      <div className="col-span-full flex flex-wrap items-center gap-x-2 rounded-t-2xl border-b border-line bg-surface-2/50 px-4 py-1.5 sm:px-6 xl:col-span-1 xl:flex-col xl:flex-nowrap xl:items-start xl:gap-0 xl:rounded-t-none xl:rounded-l-2xl xl:border-r xl:border-b-0 xl:pt-4 xl:pb-3">
        <dt className="order-2 flex min-w-0 items-center gap-0.5 text-xs font-medium text-ink-2 sm:gap-1 sm:text-sm xl:order-none">
          {breakdown ? 'Active Federations' : federationLabel}
          <SummaryInfo detail={publicScope} disclosure={disclosure} />
        </dt>
        {breakdown ? (
          <>
            <dd className={`${valueClass} order-1 text-lg xl:hidden`}>{formatNumber(breakdown.active)}</dd>
            <dd className="order-3 text-xs text-ink-3 xl:hidden">of {formatNumber(breakdown.total)}</dd>
            <dd className="hidden xl:my-auto xl:block xl:pt-3">
              <FederationRing {...breakdown} />
            </dd>
            <dd className="order-4 ml-auto text-xs text-ink-3 tabular xl:hidden">
              {formatNumber(breakdown.offline)} offline
            </dd>
          </>
        ) : (
          <dd className={`${valueClass} order-1 text-lg xl:order-none xl:mt-1 xl:text-4xl`}>
            {loadingTotals ? '…' : federationCount == null ? '—' : formatNumber(federationCount)}
          </dd>
        )}
        {publicNote && <dd className="order-5 xl:order-none xl:mt-1.5"><SummaryInfo detail={publicNote} disclosure={disclosure} /></dd>}
      </div>
      <SummaryNote label="Coverage details" details={[publicScope, publicNote]} disclosure={disclosure} />
      <div className="relative col-span-2 flex min-w-0 flex-col px-5 pt-3 pb-3 sm:px-6 lg:pt-4 xl:col-span-1 xl:border-r xl:border-line">
        <dt className="flex items-center gap-1.5 text-sm font-medium text-ink-2 sm:text-base">
          BTC Reported by Active Federations
          <SummaryInfo detail={custodyScope} disclosure={disclosure} />
        </dt>
        <dd className={`${valueClass} mt-1 flex items-center gap-2 text-4xl`}>
          {loadingTotals ? '…' : assets.kind === 'held' ? (
            <>
              <span aria-hidden="true" className="inline-flex size-8 shrink-0 items-center justify-center rounded-full bg-ink text-2xl font-normal text-canvas">₿</span>
              <span className="min-w-0 wrap-break-word">{formatBitcoinAmount(assets.msat).slice(0, -4)}{' '}<span className="text-lg font-medium tracking-normal text-ink-2 sm:text-xl">BTC</span></span>
            </>
          ) : <span className="text-2xl">Unavailable</span>}
        </dd>
        <dd className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-ink-3 lg:mt-1.5">
          {custodyNote && <SummaryInfo detail={custodyNote} disclosure={disclosure} />}
          {!loadingTotals && assets.kind === 'held' && assets.coverage}
          {hasCustodyHistory && (
            <Link to={custodyHistory} className="ml-auto inline-flex min-h-8 items-center gap-0.5 rounded-md font-medium text-accent-ink hover:underline">
              90-day history
              <Icon name="chevronRight" className="size-3.5" />
            </Link>
          )}
        </dd>
        {custodySeries.some(Boolean) ? (
          <dd className="mt-auto pt-1.5">
            <Link to={custodyHistory} tabIndex={-1} aria-hidden="true" className="block cursor-pointer">
              <CustodyTrend snapshots={custodySeries} className="h-12 lg:h-14" />
              <span className="flex justify-between gap-2 border-t border-line pt-1 text-xs text-ink-3 tabular">
                <span>{formatUtcDate(firstDay, shortDay)}</span>
                <span>{formatUtcDate(lastDay, shortDay)} UTC</span>
              </span>
            </Link>
          </dd>
        ) : !loadingTotals && <dd className="mt-3 text-xs text-ink-3">Waiting for recent custody snapshots.</dd>}
      </div>
      <SummaryNote label="Custody details" details={[custodyScope, custodyNote]} disclosure={disclosure} />
      <TransactionTotal
        className="border-t border-line xl:border-t-0"
        label="Weekly Transactions"
        activity={weekly}
        loading={loadingTotals}
        trend={weeklyCounts}
        days={weeklyTrend.map((sample) => sample.day)}
        points={weeklyPoints}
        detail={weeklyNote}
        pending={totals?.activity_pending}
        disclosure={disclosure}
      />
      <TransactionTotal
        className="border-t border-l border-line xl:border-t-0"
        label="Lifetime Transactions"
        activity={totals ? { num_transactions: totals.tx_count, amount_transferred: totals.tx_volume } : null}
        loading={loadingTotals}
        trend={monthCounts}
        days={months.map((sample) => sample.day)}
        points={monthPoints}
        detail={monthNote}
        caption={monthCaption}
        bars
        disclosure={disclosure}
      />
      <SummaryNote label="Transaction details" details={[weeklyNote, monthNote, ...weeklyPoints, ...monthPoints]} disclosure={disclosure} />
    </dl>
  );
}
