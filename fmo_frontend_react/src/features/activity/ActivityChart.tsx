import type { BarSeriesOption } from 'echarts/charts';
import type { EChartsOption } from 'echarts';
import { Chart } from '../../components/ui/Chart';
import { EmptyState } from '../../components/ui/States';
import { useTheme } from '../../hooks/useTheme';
import type { ActivityModule, ActivitySeries } from '../../types/api';
import { formatBitcoinAmount, formatNumber, MSATS_PER_BTC } from '../../utils/format';
import { axisStyle, chartTheme, tooltipStyle } from '../reliability/lib/chartTheme';
import { activityPeriods, bucketValue, type ActivityView } from './view';

const MODULES: Record<ActivityModule, { label: string; color: string }> = {
  mint: { label: 'Mint', color: '#2877CE' },
  mintv2: { label: 'Mint v2', color: '#52AAE8' },
  ln: { label: 'Lightning', color: '#7458CC' },
  lnv2: { label: 'Lightning v2', color: '#B76CD6' },
  wallet: { label: 'Wallet', color: '#D87D26' },
  walletv2: { label: 'Wallet v2', color: '#E9B953' },
  stability_pool: { label: 'Stability pool', color: '#239B80' },
  other: { label: 'Other modules', color: '#8493A8' },
};

const compact = new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 2 });
const bitcoin = new Intl.NumberFormat('en', { maximumFractionDigits: 4 });

export function ActivityChart({ data, view }: { data: ActivitySeries; view: ActivityView }) {
  const { isDark } = useTheme();
  const theme = chartTheme(isDark);
  const isVolume = view.measure === 'volume';
  const scale = isVolume ? MSATS_PER_BTC : 1;
  const format = isVolume ? (btc: number) => formatBitcoinAmount(btc * MSATS_PER_BTC) : formatNumber;
  const periods = activityPeriods(data);
  const values = new Map<string, number>();
  const totals = new Map<ActivityModule, number>();
  let count = 0;
  let volume = 0;
  for (const bucket of data.buckets) {
    const value = bucketValue(bucket, view);
    values.set(`${bucket.bucket}/${bucket.module}`, value);
    totals.set(bucket.module, (totals.get(bucket.module) ?? 0) + value);
    count += bucketValue(bucket, { grain: view.grain, measure: 'count' });
    volume += bucketValue(bucket, { grain: view.grain, measure: 'volume' });
  }
  const visible = (Object.keys(MODULES) as ActivityModule[]).filter((module) => (totals.get(module) ?? 0) > 0);

  const metric = `${view.grain === 'user' ? 'User' : 'Federation'} transaction ${view.measure}`;
  const axes = axisStyle(theme);
  const series: BarSeriesOption[] = visible.map((module) => ({
    name: MODULES[module].label,
    type: 'bar',
    stack: 'total',
    barMaxWidth: 76,
    itemStyle: { color: MODULES[module].color },
    data: periods.map(({ key }) => (values.get(`${key}/${module}`) ?? 0) / scale),
    emphasis: { focus: 'series' },
  }));
  const option: EChartsOption = {
    animation: false,
    grid: { top: 18, left: 12, right: 14, bottom: 16, outerBoundsMode: 'same' },
    tooltip: {
      ...tooltipStyle(theme),
      trigger: 'axis',
      confine: true,
      renderMode: 'richText',
      axisPointer: { type: 'shadow' },
      valueFormatter: (value) => format(Number(value)),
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
      minInterval: 1 / scale,
      axisLabel: {
        ...axes.axisLabel,
        formatter: (value: number) => isVolume && value < 1 ? bitcoin.format(value) : compact.format(value),
      },
    },
    series,
  };

  return (
    <>
      <div className="flex flex-wrap gap-x-8 gap-y-3">
        <div>
          <h2 className="text-sm font-medium text-ink-3">{view.grain === 'user' ? 'User' : 'Federation'} transactions</h2>
          <p className="mt-1 text-2xl font-semibold tracking-tight text-ink tabular">{formatNumber(count)}</p>
        </div>
        <div>
          <h2 className="text-sm font-medium text-ink-3">Transaction volume</h2>
          <p className="mt-1 text-2xl font-semibold tracking-tight text-ink tabular">{formatBitcoinAmount(volume)}</p>
        </div>
      </div>
      {visible.length === 0 ? (
        <EmptyState icon="signal" title={isVolume ? 'No recorded volume in this view' : 'No transactions in this view'} />
      ) : (
        <>
          <Chart label={`${metric} by module as stacked bars`} option={option} height={344} features={['bar']} />
          <ul aria-label="Module totals" className="flex flex-wrap gap-x-5 gap-y-2 border-t border-line pt-3">
            {visible.map((module) => (
              <li key={module} className="flex items-center gap-2 text-xs text-ink-2">
                <span aria-hidden="true" className="size-2.5 rounded-sm" style={{ backgroundColor: MODULES[module].color }} />
                {MODULES[module].label}
                <span className="font-medium text-ink tabular">{format((totals.get(module) ?? 0) / scale)}</span>
              </li>
            ))}
          </ul>
        </>
      )}
    </>
  );
}
