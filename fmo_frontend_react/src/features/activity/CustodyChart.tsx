import { useId } from 'react';
import type { EChartsOption } from 'echarts';
import type { LineSeriesOption } from 'echarts/charts';
import { Chart } from '../../components/ui/Chart';
import { Icon } from '../../components/ui/Icon';
import { Panel } from '../../components/ui/Panel';
import { ErrorState, Skeleton } from '../../components/ui/States';
import { InfoTip } from '../../components/ui/Tooltip';
import { useTheme } from '../../hooks/useTheme';
import type { CustodySnapshot } from '../../types/api';
import { errorMessage } from '../../utils/errors';
import { formatBitcoinAmount, MSATS_PER_BTC } from '../../utils/format';
import { axisStyle, chartTheme, tooltipStyle } from '../reliability/lib/chartTheme';
import { activityPeriods, CUSTODY_HISTORY_ID } from './view';

const axisNumber = new Intl.NumberFormat('en-US', { maximumFractionDigits: 4 });

interface CustodyChartProps {
  snapshots: CustodySnapshot[] | null | undefined;
  loading: boolean;
  error: unknown;
  onRetry: () => void;
}

function coverageText(point: CustodySnapshot) {
  return point.unknown > 0
    ? `Partial: ${point.reporting} of ${point.reporting + point.unknown} active public federations reported`
    : `${point.reporting} active public ${point.reporting === 1 ? 'federation' : 'federations'} reporting`;
}

function sourceText(point: CustodySnapshot) {
  return point.estimated ? 'Estimated from stored history' : 'Measured: last successful observation of the day';
}

function pointText(label: string, point: CustodySnapshot | undefined) {
  if (!point) return `${label}\nNo snapshot`;
  return `${label}\n${formatBitcoinAmount(point.assets)}\n${coverageText(point)}\n${sourceText(point)}`;
}

function CustodyTable({ snapshots }: { snapshots: CustodySnapshot[] }) {
  return (
    <details className="group mt-3 border-t border-line pt-3">
      <summary className="flex cursor-pointer list-none items-center gap-1 text-xs font-medium text-ink-2 hover:text-ink">
        <Icon name="chevronRight" className="size-3.5 transition-transform group-open:rotate-90" />
        Daily values
      </summary>
      <div className="mt-3 max-h-80 overflow-auto">
        <table className="w-full text-left text-xs">
          <caption className="sr-only">Daily reported BTC subtotals, newest first</caption>
          <thead className="text-ink-3">
            <tr>
              <th scope="col" className="py-1 pr-3 font-medium">Day (UTC)</th>
              <th scope="col" className="py-1 pr-3 font-medium">Subtotal</th>
              <th scope="col" className="py-1 pr-3 font-medium">Coverage</th>
              <th scope="col" className="py-1 font-medium">Source</th>
            </tr>
          </thead>
          <tbody className="text-ink-2">
            {[...snapshots].reverse().map((point) => (
              <tr key={point.day} className="border-t border-line">
                <th scope="row" className="py-1 pr-3 font-normal whitespace-nowrap">{point.day}</th>
                <td className="py-1 pr-3 whitespace-nowrap tabular-nums">{formatBitcoinAmount(point.assets)}</td>
                <td className="py-1 pr-3">{coverageText(point)}</td>
                <td className="py-1">{point.estimated ? 'Estimated' : 'Measured'}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </details>
  );
}

function CustodyLine({ snapshots }: { snapshots: CustodySnapshot[] }) {
  const { isDark } = useTheme();
  const theme = chartTheme(isDark);
  const first = snapshots[0];
  const last = snapshots.at(-1);
  const periods = first && last ? activityPeriods({ from: first.day, to: last.day, interval: 'day' }) : [];
  const byDay = new Map(snapshots.map((snapshot) => [snapshot.day, snapshot]));
  const daily = periods.map(({ key }) => byDay.get(key));
  const btc = (point: CustodySnapshot) => point.assets / MSATS_PER_BTC;
  const axes = axisStyle(theme);
  const measured: LineSeriesOption = {
    name: 'Measured',
    type: 'line',
    connectNulls: false,
    symbol: 'circle',
    symbolSize: 5,
    itemStyle: { color: theme.series },
    lineStyle: { color: theme.series, width: 2 },
    areaStyle: { color: theme.seriesSoft },
    data: daily.map((point) => point && !point.estimated && point.unknown === 0 ? btc(point) : null),
  };
  const estimated: LineSeriesOption = {
    name: 'Estimated',
    type: 'line',
    connectNulls: false,
    symbol: 'emptyCircle',
    symbolSize: 5,
    itemStyle: { color: theme.series },
    lineStyle: { color: theme.series, width: 1.5, type: 'dashed' },
    data: daily.map((point) => point && point.estimated && point.unknown === 0 ? btc(point) : null),
  };
  const incomplete: LineSeriesOption = {
    name: 'Partial',
    type: 'line',
    connectNulls: false,
    symbolSize: 6,
    itemStyle: { color: theme.warn },
    lineStyle: { width: 0 },
    data: daily.map((point) => point && point.unknown > 0
      ? { value: btc(point), symbol: point.estimated ? 'emptyCircle' : 'circle' }
      : null),
  };
  const option: EChartsOption = {
    animation: false,
    grid: { top: 16, left: 12, right: 15, bottom: 16 },
    tooltip: {
      ...tooltipStyle(theme),
      trigger: 'axis',
      confine: true,
      renderMode: 'richText',
      formatter: (params) => {
        const index = (Array.isArray(params) ? params[0] : params)?.dataIndex ?? 0;
        return pointText(periods[index]?.label ?? '', daily[index]);
      },
    },
    xAxis: {
      ...axes,
      type: 'category',
      data: periods.map(({ label }) => label),
      axisLabel: { ...axes.axisLabel, hideOverlap: true, formatter: (_, index) => periods[index].axis },
    },
    yAxis: {
      ...axes,
      type: 'value',
      axisLabel: { ...axes.axisLabel, formatter: (amount: number) => axisNumber.format(amount) },
    },
    series: [measured, estimated, incomplete],
  };

  return (
    <>
      <Chart label="Daily reported BTC subtotals for active public federations" option={option} height={220} />
      <ul aria-label="Point types" className="mt-3 flex flex-wrap gap-x-5 gap-y-2 border-t border-line pt-3 text-xs text-ink-2">
        <li className="flex items-center gap-2"><span aria-hidden="true" className="size-2 rounded-full bg-accent" />Measured</li>
        <li className="flex items-center gap-2"><span aria-hidden="true" className="size-2 rounded-full border border-accent" />Estimated</li>
        <li className="flex items-center gap-2"><span aria-hidden="true" className="size-2 rounded-full bg-warn" />Partial: some active public federations did not report</li>
      </ul>
      <CustodyTable snapshots={snapshots} />
    </>
  );
}

/** Mounted in every state, so a link to the custody history always has a target */
export function CustodyChart({ snapshots, loading, error, onRetry }: CustodyChartProps) {
  const headingId = useId();

  return (
    <section id={CUSTODY_HISTORY_ID} tabIndex={-1} aria-labelledby={headingId} className="scroll-mt-18 outline-none lg:scroll-mt-6">
      <Panel>
        <div className="flex items-start justify-between gap-2">
          <div>
            <h2 id={headingId} className="text-base font-semibold text-ink">BTC Custody over Time</h2>
            <p className="mt-1 text-xs text-ink-3">Reported subtotal across active public federations listed here · Last 90 days (UTC)</p>
          </div>
          <InfoTip label="About custody history" align="end" icon="info">
            Each point is the reported subtotal across active public federations listed here. A measured point is the last successful observation of that UTC day, not a closing balance, over federations active then: quorum guardians had answered health checks within the previous 5 minutes (recent guardian health, not instantaneous reachability) and their latest known expiry had not passed. Days this Observer did not measure are estimated from its own record of peg-ins and peg-outs: there a federation counts as active if it closed a session that day and its latest known expiry had not passed, not from guardian health. Wallet v2 balances on estimated days come from each wallet's on-chain history, and federations whose stored wallet amounts are unresolved or whose session ingestion has not reached the cutoff count as not reporting. Amber partial points cover only some active federations and sum only those with reportable balances. The 7-day change on the overview uses only measured days when all active public federations reported, and the active federations can differ between them.
          </InfoTip>
        </div>
        <div className="mt-4">
          {snapshots ? (
            snapshots.length ? <CustodyLine snapshots={snapshots} />
              : <p className="text-sm text-ink-2">Daily custody snapshots will appear here as they’re recorded.</p>
          ) : loading ? (
            <div role="status" aria-label="Loading custody history"><Skeleton className="h-55" /></div>
          ) : error ? (
            <ErrorState title="Could not load custody history" message={errorMessage(error)} onRetry={onRetry} />
          ) : (
            <p className="text-sm text-ink-2">This server does not report custody history.</p>
          )}
        </div>
      </Panel>
    </section>
  );
}
