import type { EChartsOption } from 'echarts';
import { Chart } from '../../components/ui/Chart';
import { Panel } from '../../components/ui/Panel';
import { InfoTip } from '../../components/ui/Tooltip';
import { useTheme } from '../../hooks/useTheme';
import type { CustodySnapshot } from '../../types/api';
import { formatBitcoinAmount, MSATS_PER_BTC } from '../../utils/format';
import { axisStyle, chartTheme, tooltipStyle } from '../reliability/lib/chartTheme';
import { activityPeriods } from './view';

const axisNumber = new Intl.NumberFormat('en-US', { maximumFractionDigits: 4 });

export function CustodyChart({ snapshots }: { snapshots: CustodySnapshot[] }) {
  const { isDark } = useTheme();
  const theme = chartTheme(isDark);
  const first = snapshots[0];
  const last = snapshots.at(-1);
  const periods = first && last ? activityPeriods({ from: first.day, to: last.day, interval: 'day' }) : [];
  const byDay = new Map(snapshots.map((snapshot) => [snapshot.day, snapshot]));
  const daily = periods.map(({ key }) => byDay.get(key));
  const axes = axisStyle(theme);
  const option: EChartsOption = {
    animation: false,
    grid: { top: 16, left: 12, right: 15, bottom: 16 },
    tooltip: {
      ...tooltipStyle(theme),
      trigger: 'axis',
      confine: true,
      renderMode: 'richText',
      valueFormatter: (_, index) => {
        const point = daily[index];
        if (!point) return 'No snapshot';
        const available = `${point.reporting} of ${point.reporting + point.unknown} active public federations reporting`;
        return `${formatBitcoinAmount(point.assets)}\n${available}`;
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
    series: [{
      name: 'Custodied bitcoin',
      type: 'line',
      connectNulls: false,
      showSymbol: true,
      symbolSize: 5,
      lineStyle: { color: theme.series, width: 2 },
      areaStyle: { color: theme.seriesSoft },
      data: daily.map((point) => point ? {
        value: point.assets / MSATS_PER_BTC,
        itemStyle: { color: point.unknown > 0 ? theme.warn : theme.series },
      } : null),
    }],
  };

  return (
    <Panel>
      <div className="flex items-start justify-between gap-2">
        <div>
          <h2 className="text-base font-semibold text-ink">BTC custody over time</h2>
          <p className="mt-1 text-xs text-ink-3">All active public federations listed here · Last 90 days (UTC)</p>
        </div>
        <InfoTip label="About custody history" align="end" icon="info">
          Each point shows the latest daily balance across this Observer’s active public federations. Amber points indicate incomplete balance coverage.
        </InfoTip>
      </div>
      {snapshots.length === 0 ? (
        <p className="mt-4 text-sm text-ink-2">Daily custody snapshots will appear here as they’re recorded.</p>
      ) : (
        <Chart label="Daily BTC custodied by active public federations" option={option} height={220} />
      )}
    </Panel>
  );
}
