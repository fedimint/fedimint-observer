import type { CustodySnapshot, FederationActivity, FedimintTotals } from '../../../types/api';

export const WEEK_DAYS = 7;
const COMPARISON_DAYS = 2 * WEEK_DAYS;

function sumActivity(days: FederationActivity[]) {
  return days.reduce((total, day) => ({
    num_transactions: total.num_transactions + day.num_transactions,
    amount_transferred: total.amount_transferred + day.amount_transferred,
  }), { num_transactions: 0, amount_transferred: 0 });
}

export function transactionSummary(totals: FedimintTotals | null) {
  const history = totals?.recent_activity;
  if (history?.length !== COMPARISON_DAYS) return { weekly: null, weeklyTrend: [], lifetimeTrend: [] };

  const lastWeek = history.slice(-WEEK_DAYS);
  const weekly = sumActivity(lastWeek);
  if (totals?.activity_pending) return { weekly, weeklyTrend: [], lifetimeTrend: [] };

  const weeklyTrend = Array.from({ length: WEEK_DAYS + 1 }, (_, start) =>
    sumActivity(history.slice(start, start + WEEK_DAYS)).num_transactions);

  const today = totals?.today_tx_count;
  const beforeWeek = totals && today != null ? totals.tx_count - today - weekly.num_transactions : -1;
  let running = beforeWeek;
  const lifetimeTrend = beforeWeek >= 0
    ? [beforeWeek, ...lastWeek.map((day) => running += day.num_transactions)]
    : [];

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

export function weeklyChange(values: (number | null)[], unit: 'count' | 'percent' = 'percent') {
  const before = values[0];
  const after = values.at(-1);
  if (before == null || after == null) return 0;
  if (unit === 'count') return after - before;
  return before > 0 ? (after - before) / before : 0;
}
