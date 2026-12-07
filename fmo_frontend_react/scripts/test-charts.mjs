import assert from 'node:assert/strict';
import { test } from 'node:test';
import { chartSegments } from '../src/utils/chartSegments.ts';
import { transactionSummary, weeklyChange, weeklySnapshots } from '../src/features/federations/lib/summaryTrends.ts';

test('availability lines preserve gaps and isolated observations', () => {
  assert.deepEqual(chartSegments([null, 100, 50, null, 0, null, 75]), [
    [{ index: 1, value: 100 }, { index: 2, value: 50 }],
    [{ index: 4, value: 0 }],
    [{ index: 6, value: 75 }],
  ]);
});

test('unknown coverage does not become zero uptime or a connecting line', () => {
  assert.deepEqual(chartSegments([null, null]), []);
  assert.deepEqual(chartSegments([100, Number.NaN, 100]), [
    [{ index: 0, value: 100 }], [{ index: 2, value: 100 }],
  ]);
});

test('header compares rolling weeks and uses completed UTC days for lifetime change', () => {
  const totals = {
    tx_count: 200,
    today_tx_count: 10,
    recent_activity: Array.from({ length: 14 }, (_, i) => ({ num_transactions: i + 1, amount_transferred: (i + 1) * 1000 })),
  };
  const { weekly, weeklyTrend, lifetimeTrend } = transactionSummary(totals);
  assert.deepEqual(weekly, { num_transactions: 77, amount_transferred: 77_000 });
  assert.deepEqual(weeklyTrend, [28, 35, 42, 49, 56, 63, 70, 77]);
  assert.deepEqual(lifetimeTrend, [113, 121, 130, 140, 151, 163, 176, 190]);
  assert.equal(weeklyChange(weeklyTrend), 1.75);
  assert.deepEqual(transactionSummary({ ...totals, today_tx_count: undefined }).lifetimeTrend, []);
  assert.deepEqual(transactionSummary({ ...totals, activity_pending: true }), { weekly, weeklyTrend: [], lifetimeTrend: [] });
});

test('snapshot changes need both days exactly a week apart', () => {
  const today = new Date('2026-12-07T01:00:00Z');
  const older = { day: '2026-11-30', assets: 100, observed_federations: 18 };
  const newer = { day: '2026-12-07', assets: 125, observed_federations: 20 };
  const series = weeklySnapshots([older, newer], today);
  assert.deepEqual(series, [older, undefined, undefined, undefined, undefined, undefined, undefined, newer]);
  assert.equal(weeklyChange(series.map((point) => point?.assets ?? null)), 0.25);
  assert.equal(weeklyChange(series.map((point) => point?.observed_federations ?? null), 'count'), 2);
  assert.equal(weeklyChange([null, 125]), 0);
});
