import type { ActivityBucket, ActivityInterval, ActivityModule, ActivityScope, ActivitySeries, CustodySnapshot } from '../../types/api';
import { formatBitcoinAmount } from '../../utils/format.ts';
import { formatUtcDate } from '../../utils/time.ts';

const DAY_MS = 86_400_000;
const DEFAULT_ACTIVITY_DAYS = 90;
const FIRST_DATE = '0001-01-01';
export const MAX_ACTIVITY_DAYS = 366;
export const CUSTODY_HISTORY_ID = 'custody-history';
export const MAX_SELECTED_FEDERATIONS = 64;
export const MAX_GUARDIANS = 65_535;

export const INTERVALS = {
  day: 'Day',
  week: 'Week',
  month: 'Month',
  weekday: 'Day of week',
} satisfies Record<ActivityInterval, string>;

export const SCOPES = {
  all: 'All listed',
  manifold: 'Manifold',
  selected: 'Custom',
} satisfies Record<ActivityScope, string>;

export interface ActivityView {
  from: string;
  to: string;
  interval: ActivityInterval;
  scope: ActivityScope;
  ids: string[];
  minGuardians: string;
  maxGuardians: string;
  grain: 'federation' | 'user';
  measure: 'count' | 'volume';
}

function isoDate(date: Date) {
  return date.toISOString().slice(0, 10);
}

export function todayUtc() {
  return isoDate(new Date());
}

function parseDate(value: string | null) {
  if (!value || !/^\d{4}-\d{2}-\d{2}$/.test(value) || value < FIRST_DATE) return null;
  const date = new Date(value);
  return Number.isFinite(date.valueOf()) && isoDate(date) === value ? value : null;
}

function defaultStart(to: string) {
  const startMs = Date.parse(to) - (DEFAULT_ACTIVITY_DAYS - 1) * DAY_MS;
  return isoDate(new Date(Math.max(Date.parse(FIRST_DATE), startMs)));
}

export function validDateRange(from: string, to: string, today: string) {
  return Boolean(parseDate(from) && parseDate(to) && from <= to && to <= today
    && Date.parse(to) - Date.parse(from) < MAX_ACTIVITY_DAYS * DAY_MS);
}

export function guardianCount(value: string) {
  const count = Number(value);
  return Number.isInteger(count) && count >= 1 && count <= MAX_GUARDIANS ? String(count) : '';
}

export function readActivityView(params: URLSearchParams, today: string): ActivityView {
  const end = parseDate(params.get('to'));
  const to = end && end <= today ? end : today;
  const start = params.get('from');
  const from = start && validDateRange(start, to, today) ? start : defaultStart(to);
  const scope = (Object.keys(SCOPES) as ActivityScope[])
    .find((candidate) => candidate === params.get('scope')) ?? 'all';
  const interval = (Object.keys(INTERVALS) as ActivityInterval[])
    .find((candidate) => candidate === params.get('interval')) ?? 'day';
  const ids = scope === 'selected' ? [...new Set((params.get('ids') ?? '').toLowerCase().split(',')
    .filter((id) => /^[0-9a-f]{64}$/.test(id)))].slice(0, MAX_SELECTED_FEDERATIONS).sort() : [];
  const minGuardians = guardianCount(params.get('min_guardians') ?? '');
  const maxGuardians = guardianCount(params.get('max_guardians') ?? '');
  return {
    from, to, interval, scope, ids, minGuardians,
    maxGuardians: minGuardians && maxGuardians && Number(minGuardians) > Number(maxGuardians) ? '' : maxGuardians,
    grain: params.get('grain') === 'user' ? 'user' : 'federation',
    measure: params.get('measure') === 'volume' ? 'volume' : 'count',
  };
}

export function activityParams(view: ActivityView) {
  const params = new URLSearchParams({ from: view.from, to: view.to, interval: view.interval, scope: view.scope });
  if (view.scope === 'selected' && view.ids.length) params.set('ids', [...view.ids].sort().join(','));
  if (view.minGuardians) params.set('min_guardians', view.minGuardians);
  if (view.maxGuardians) params.set('max_guardians', view.maxGuardians);
  return params;
}

export function activityViewParams(view: ActivityView) {
  const params = activityParams(view);
  params.set('grain', view.grain);
  params.set('measure', view.measure);
  return params;
}

const WEEKDAYS = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const shortDate = new Intl.DateTimeFormat('en', { month: 'short', day: 'numeric', timeZone: 'UTC' });
const monthDate = new Intl.DateTimeFormat('en', { month: 'short', year: 'numeric', timeZone: 'UTC' });

export function activityPeriods({ from, to, interval }: Pick<ActivitySeries, 'from' | 'to' | 'interval'>) {
  if (interval === 'weekday') {
    return WEEKDAYS.map((label, index) => ({ key: String(index + 1), axis: label.slice(0, 3), label }));
  }

  const date = new Date(from);
  if (interval === 'week') date.setUTCDate(date.getUTCDate() - (date.getUTCDay() + 6) % 7);
  if (interval === 'month') date.setUTCDate(1);

  const periods = [];
  for (const end = new Date(to); date <= end;) {
    const key = isoDate(date);
    const axis = interval === 'month' ? monthDate.format(date) : shortDate.format(date);
    const label = interval === 'week' ? `Week of ${key}` : interval === 'day' ? key : axis;
    periods.push({ key, axis, label });

    if (interval === 'month') date.setUTCMonth(date.getUTCMonth() + 1);
    else date.setUTCDate(date.getUTCDate() + (interval === 'week' ? 7 : 1));
  }
  return periods;
}

export function bucketValue(bucket: ActivityBucket, { grain, measure }: Pick<ActivityView, 'grain' | 'measure'>) {
  if (grain === 'user') return measure === 'volume' ? bucket.user_volume_msat : bucket.user_count;
  return measure === 'volume' ? bucket.federation_volume_msat : bucket.federation_count;
}

/** "Dec 12, 2026 · 2.6673 BTC · 14 reporting · Measured" */
export function custodyDayText(day: string, snapshot: CustodySnapshot | undefined) {
  if (!snapshot) return `${formatUtcDate(day)} · No snapshot`;
  const { assets, reporting, unknown, estimated } = snapshot;
  const coverage = unknown > 0 ? `Partial: ${reporting} of ${reporting + unknown} reported` : `${reporting} reporting`;
  return [formatUtcDate(day), formatBitcoinAmount(assets), coverage, estimated ? 'Estimated' : 'Measured'].join(' · ');
}

/** Every UTC period of the range with each module's value, zero where the sparse response has no bucket */
export function activityGrid(data: ActivitySeries, view: Pick<ActivityView, 'grain' | 'measure'>) {
  const periods = activityPeriods(data);
  const values = new Map<string, number>();
  const totals = new Map<ActivityModule, number>();
  for (const bucket of data.buckets) {
    const value = bucketValue(bucket, view);
    values.set(`${bucket.bucket}/${bucket.module}`, value);
    totals.set(bucket.module, (totals.get(bucket.module) ?? 0) + value);
  }
  const series = (module: ActivityModule) => periods.map(({ key }) => values.get(`${key}/${module}`) ?? 0);
  return { periods, totals, series };
}
