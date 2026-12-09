import type { CustodySnapshot, FederationActivity, FedimintTotals } from '../../../types/api';

export const WEEK_DAYS = 7;
const COMPARISON_DAYS = 2 * WEEK_DAYS;

export interface TransactionSample {
  day: Date;
  count: number;
  volume: number | null;
}

function sumActivity(days: FederationActivity[]) {
  return days.reduce((total, day) => ({
    num_transactions: total.num_transactions + day.num_transactions,
    amount_transferred: total.amount_transferred + day.amount_transferred,
  }), { num_transactions: 0, amount_transferred: 0 });
}

export function transactionSummary(totals: FedimintTotals | null, today = new Date()) {
  if (totals?.recent_activity?.length !== COMPARISON_DAYS) return { weekly: null, weeklyTrend: [], lifetimeTrend: [] };

  const history = totals.recent_activity;
  const lastWeek = history.slice(-WEEK_DAYS);
  const weekly = sumActivity(lastWeek);
  if (totals.activity_pending) return { weekly, weeklyTrend: [], lifetimeTrend: [] };

  const reportedDay = totals.activity_today ? new Date(totals.activity_today) : today;
  const unfinishedDay = Number.isNaN(reportedDay.getTime()) ? today : reportedDay;
  const sampleDay = (index: number) => {
    const day = new Date(unfinishedDay);
    day.setUTCDate(day.getUTCDate() - WEEK_DAYS - 1 + index);
    return day;
  };
  const weeklyTrend: TransactionSample[] = Array.from({ length: WEEK_DAYS + 1 }, (_, start) => {
    const activity = sumActivity(history.slice(start, start + WEEK_DAYS));
    return { day: sampleDay(start), count: activity.num_transactions, volume: activity.amount_transferred };
  });

  const { today_tx_count, today_tx_volume } = totals;
  let count = today_tx_count == null ? -1 : totals.tx_count - today_tx_count - weekly.num_transactions;
  if (count < 0) return { weekly, weeklyTrend, lifetimeTrend: [] };

  const beforeWeek = today_tx_volume == null ? -1 : totals.tx_volume - today_tx_volume - weekly.amount_transferred;
  let volume = beforeWeek >= 0 ? beforeWeek : null;
  const lifetimeTrend: TransactionSample[] = [{ day: sampleDay(0), count, volume }];
  for (const [index, activity] of lastWeek.entries()) {
    count += activity.num_transactions;
    if (volume != null) volume += activity.amount_transferred;
    lifetimeTrend.push({ day: sampleDay(index + 1), count, volume });
  }

  return { weekly, weeklyTrend, lifetimeTrend };
}

export function weeklySnapshots(history: CustodySnapshot[] = [], today = new Date()) {
  const byDay = new Map(history.map((snapshot) => [snapshot.day, snapshot]));
  return Array.from({ length: WEEK_DAYS + 1 }, (_, index) => {
    const day = new Date(today);
    day.setUTCDate(today.getUTCDate() - WEEK_DAYS + index);
    return byDay.get(day.toISOString().slice(0, 10));
  });
}

/** A sampled day on which every active public federation reported; estimates and partial days give `null` */
export function sampledCustody(snapshot: CustodySnapshot | undefined) {
  return snapshot && !snapshot.estimated && snapshot.unknown === 0 ? snapshot.assets : null;
}

export function weeklyChange(values: (number | null)[], unit: 'count' | 'percent' = 'percent') {
  const before = values[0];
  const after = values.at(-1);
  if (before == null || after == null) return 0;
  if (unit === 'count') return after - before;
  return before > 0 ? (after - before) / before : 0;
}
