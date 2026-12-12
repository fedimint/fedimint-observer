import assert from 'node:assert/strict';
import { test } from 'node:test';
import { activityGrid, activityParams, activityViewParams, custodyDayText, readActivityView } from '../src/features/activity/view.ts';

const TODAY = '2026-12-08';
const ALPHA = 'aa'.repeat(32);
const BRAVO = 'bb'.repeat(32);

function view(overrides = {}) {
  return {
    from: '2026-09-10',
    to: TODAY,
    interval: 'day',
    scope: 'all',
    ids: [],
    minGuardians: '',
    maxGuardians: '',
    grain: 'federation',
    measure: 'count',
    ...overrides,
  };
}

function bucket(key, module, federationCount) {
  return {
    bucket: key,
    module,
    federation_count: federationCount,
    federation_volume_msat: federationCount * 1_000,
    user_count: 1,
    user_volume_msat: 500,
  };
}

function series(from, to, interval, buckets) {
  return { from, to, interval, federations: 1, pending_federations: 0, selected: [], buckets };
}

test('a view survives the round trip through its share URL', () => {
  for (const shared of [
    view(),
    view({ interval: 'weekday', scope: 'manifold', minGuardians: '4', grain: 'user', measure: 'volume' }),
    view({ from: '2025-12-08', to: '2026-12-07', interval: 'month', scope: 'selected', ids: [ALPHA, BRAVO], minGuardians: '4', maxGuardians: '7' }),
  ]) {
    const url = new URLSearchParams(activityViewParams(shared).toString());
    assert.deepEqual(readActivityView(url, TODAY), shared);
  }
});

test('the share URL is normalized before it reaches the API', () => {
  const url = new URLSearchParams({
    from: '2026-02-30',
    to: '2027-01-01',
    interval: 'hour',
    scope: 'selected',
    ids: `${BRAVO.toUpperCase()},${ALPHA},${BRAVO},not-an-id`,
    min_guardians: '7',
    max_guardians: '4',
    grain: 'everyone',
  });
  const read = readActivityView(url, TODAY);
  assert.deepEqual(read, view({ scope: 'selected', ids: [ALPHA, BRAVO], minGuardians: '7' }));
  assert.equal(
    activityParams(read).toString(),
    `from=2026-09-10&to=${TODAY}&interval=day&scope=selected&ids=${ALPHA}%2C${BRAVO}&min_guardians=7`,
  );

  const unselected = readActivityView(new URLSearchParams({ scope: 'all', ids: ALPHA }), TODAY);
  assert.deepEqual(unselected.ids, []);
  assert.equal(activityParams(unselected).has('ids'), false);
});

test('a custody day reads out its subtotal, coverage and source', () => {
  const day = '2026-12-12';
  const measured = { day, assets: 266_730_000_000, reporting: 14, unknown: 0, observed_federations: 23, estimated: false };
  assert.equal(custodyDayText(day, measured), 'Dec 12, 2026 · 2.6673 BTC · 14 reporting · Measured');
  assert.equal(
    custodyDayText(day, { ...measured, reporting: 12, unknown: 2, estimated: true }),
    'Dec 12, 2026 · 2.6673 BTC · Partial: 12 of 14 reported · Estimated',
  );
  assert.equal(custodyDayText(day, undefined), 'Dec 12, 2026 · No snapshot');
});

test('sparse buckets fill every UTC period whatever the local time zone', () => {
  const previous = process.env.TZ;
  try {
    for (const zone of ['UTC', 'Pacific/Kiritimati', 'America/Los_Angeles']) {
      process.env.TZ = zone;
      const count = { grain: 'federation', measure: 'count' };

      const days = activityGrid(series('2026-10-30', '2026-11-02', 'day', [
        bucket('2026-10-31', 'ln', 3),
        bucket('2026-11-02', 'mint', 2),
      ]), count);
      assert.deepEqual(days.periods.map(({ key }) => key), ['2026-10-30', '2026-10-31', '2026-11-01', '2026-11-02'], zone);
      assert.deepEqual(days.series('ln'), [0, 3, 0, 0], zone);
      assert.deepEqual(days.series('mint'), [0, 0, 0, 2], zone);
      assert.deepEqual(days.series('wallet'), [0, 0, 0, 0], zone);
      assert.equal(days.totals.get('ln'), 3, zone);

      const weeks = activityGrid(series('2026-11-04', '2026-11-17', 'week', [bucket('2026-11-09', 'wallet', 5)]), count);
      assert.deepEqual(weeks.periods.map(({ key }) => key), ['2026-11-02', '2026-11-09', '2026-11-16'], zone);
      assert.deepEqual(weeks.series('wallet'), [0, 5, 0], zone);

      const months = activityGrid(series('2026-01-31', '2026-03-01', 'month', [bucket('2026-02-01', 'lnv2', 4)]), count);
      assert.deepEqual(months.periods.map(({ key }) => key), ['2026-01-01', '2026-02-01', '2026-03-01'], zone);
      assert.deepEqual(months.series('lnv2'), [0, 4, 0], zone);

      const weekdays = activityGrid(series('2026-11-01', '2026-11-30', 'weekday', [bucket('7', 'mint', 1)]), { grain: 'user', measure: 'volume' });
      assert.deepEqual(weekdays.periods.map(({ key }) => key), ['1', '2', '3', '4', '5', '6', '7'], zone);
      assert.deepEqual(weekdays.series('mint'), [0, 0, 0, 0, 0, 0, 500], zone);
    }
  } finally {
    process.env.TZ = previous;
  }
});
