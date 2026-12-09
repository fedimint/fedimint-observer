import assert from 'node:assert/strict';
import { test } from 'node:test';
import { chartSegments } from '../src/utils/chartSegments.ts';
import { sampledCustody, transactionSummary, weeklyChange, weeklySnapshots } from '../src/features/federations/lib/summaryTrends.ts';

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
    tx_volume: 500_000,
    today_tx_count: 10,
    today_tx_volume: 13_000,
    activity_today: '2026-12-07',
    recent_activity: Array.from({ length: 14 }, (_, i) => ({ num_transactions: i + 1, amount_transferred: (i + 1) * 1000 })),
  };
  const nextDay = new Date('2026-12-08T00:03:00Z');
  const { weekly, weeklyTrend, lifetimeTrend } = transactionSummary(totals, nextDay);
  assert.deepEqual(weekly, { num_transactions: 77, amount_transferred: 77_000 });
  const weeklyCounts = weeklyTrend.map((sample) => sample.count);
  assert.deepEqual(weeklyCounts, [28, 35, 42, 49, 56, 63, 70, 77]);
  assert.deepEqual(weeklyTrend.map((sample) => sample.volume), [28_000, 35_000, 42_000, 49_000, 56_000, 63_000, 70_000, 77_000]);
  assert.deepEqual(lifetimeTrend.map((sample) => sample.count), [113, 121, 130, 140, 151, 163, 176, 190]);
  assert.deepEqual(lifetimeTrend.map((sample) => sample.volume), [410_000, 418_000, 427_000, 437_000, 448_000, 460_000, 473_000, 487_000]);
  assert.equal(weeklyTrend[0].day.toISOString().slice(0, 10), '2026-11-29');
  assert.equal(weeklyTrend.at(-1).day.toISOString().slice(0, 10), '2026-12-06');
  assert.deepEqual(weeklyTrend.map((sample) => sample.day), lifetimeTrend.map((sample) => sample.day));
  assert.equal(weeklyChange(weeklyCounts), 1.75);
  const older = transactionSummary({ ...totals, activity_today: undefined, today_tx_volume: undefined }, nextDay);
  assert.equal(older.lifetimeTrend.at(-1).day.toISOString().slice(0, 10), '2026-12-07');
  assert(older.lifetimeTrend.every((sample) => sample.volume === null));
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

test('the custody change compares only fully sampled days', () => {
  const sampled = { assets: 100, unknown: 0, estimated: false };
  const estimated = { ...sampled, assets: 80, estimated: true };
  const partial = { ...sampled, assets: 90, unknown: 2 };
  assert.equal(sampledCustody(sampled), 100);
  assert.equal(sampledCustody(estimated), null);
  assert.equal(sampledCustody(partial), null);
  assert.equal(sampledCustody(undefined), null);
  assert.equal(weeklyChange([estimated, sampled].map(sampledCustody)), 0);
  assert.equal(weeklyChange([sampled, { ...sampled, assets: 125 }].map(sampledCustody)), 0.25);
});
