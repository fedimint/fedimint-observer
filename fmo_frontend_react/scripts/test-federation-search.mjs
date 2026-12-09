import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  isInviteCodeQuery,
  lookupForInput,
  normalizeSearchInput,
  observedSessionSpan,
  searchKey,
} from '../src/features/federations/lib/federationList.ts';
import { activeAssetsStat, federationRingCounts } from '../src/features/federations/lib/activeAssets.ts';

test('invite code detection strips protocol schemes and ignores names or federation IDs', () => {
  assert.equal(normalizeSearchInput('  fedimint://fed1example  '), 'fed1example');
  assert.equal(normalizeSearchInput('web+fedimint:fed1example'), 'fed1example');
  assert.equal(normalizeSearchInput('Alpha Federation'), 'Alpha Federation');

  assert.equal(isInviteCodeQuery('fed11qgqpyyrhwwaz7tes9cczuvpwxqyhnqvps'), true);
  assert.equal(isInviteCodeQuery('  fedimint://fedimint...  '), true);
  assert.equal(isInviteCodeQuery('Mutiny Federation'), false);
  assert.equal(isInviteCodeQuery('fed'), false);
  assert.equal(isInviteCodeQuery('245806c0fa1a9412e8477ee3a4a7536d5b00c3c52a921d7b3da27d2c3df440e8'), false);
});

test('lookupForInput returns a lookup only for the query that started it', () => {
  const queryA = 'fed11_query_for_fed_a';
  const queryB = 'fed11_query_for_fed_b';
  const doneA = { query: searchKey(queryA), status: 'done', federationId: '245806c0fa1a9412e8477ee3a4a7536d5b00c3c52a921d7b3da27d2c3df440e8' };

  assert.equal(lookupForInput(null, queryA), null);
  assert.equal(lookupForInput(doneA, queryB), null);
  assert.equal(lookupForInput(doneA, ''), null);
  assert.equal(lookupForInput(doneA, queryA), doneA);
  assert.equal(lookupForInput(doneA, `  fedimint://${queryA.toUpperCase()} `), doneA);

  const errorA = { query: searchKey(queryA), status: 'error', message: 'not found' };
  assert.equal(lookupForInput(errorA, queryB), null);
  assert.equal(lookupForInput(errorA, queryA), errorA);
});

test('observedSessionSpan shows both UTC bounds or falls back to unavailable', () => {
  const span = observedSessionSpan(1_715_375_314, 1_725_984_472);
  assert.equal(span.text, 'May 10, 2024 – Sep 10, 2024');
  assert.match(span.title, /^May 10, 2024, 21:08 UTC – Sep 10, 2024, 16:07 UTC\. /);
  assert.match(span.title, /not announced start or shutdown dates/);

  assert.equal(observedSessionSpan(1_715_375_314, null).text, 'Dates unavailable');
  assert.equal(observedSessionSpan(undefined, undefined).text, 'Dates unavailable');
  assert.doesNotMatch(observedSessionSpan(undefined, undefined).title, /UTC –/);
});

test('activeAssetsStat never reports unknown balances as zero and notes partial coverage', () => {
  const base = { federations: 3, tx_count: 1, tx_volume: 0 };
  const none = activeAssetsStat({ ...base, active_assets: null, active_assets_unknown: 2, active_assets_reporting: 0 });
  assert.equal(none.kind, 'unavailable');
  assert.match(none.title, /no active federation has reported/);
  assert.equal(activeAssetsStat(base).kind, 'unavailable');

  assert.deepEqual(
    activeAssetsStat({ ...base, active_assets: 0, active_assets_unknown: 0, active_assets_reporting: 1 }),
    {
      kind: 'held',
      msat: 0,
      title: 'The balances reported by the active public federations listed on this Observer. Offline and shut-down federations are left out, so a federation going offline lowers this total without any BTC leaving it.',
      coverage: '1 active federation',
    },
  );
  assert.equal(activeAssetsStat({ ...base, active_assets: 5, active_assets_unknown: 0 }).coverage, null);

  const partial = activeAssetsStat({ ...base, active_assets: 1400, active_assets_unknown: 2, active_assets_reporting: 12 });
  assert.equal(partial.kind, 'held');
  assert.equal(partial.coverage, '12 of 14 active public federations counted');
  assert.match(partial.title, /active public federations listed on this Observer/);
  assert.equal(activeAssetsStat({ ...base, active_assets: 1400, active_assets_unknown: 2 }).coverage, '2 missing a balance');
});

test('federationRingCounts uses one totals snapshot and omits missing or zero totals', () => {
  assert.deepEqual(
    federationRingCounts({ federations: 5, tx_count: 1, tx_volume: 0, active_federations: 5, offline_federations: 2 }),
    { active: 5, offline: 2, total: 7 },
  );
  assert.equal(
    federationRingCounts({ federations: 0, tx_count: 0, tx_volume: 0, active_federations: 0, offline_federations: 0 }),
    null,
  );
  assert.equal(federationRingCounts({ federations: 5, tx_count: 1, tx_volume: 0 }), null);
});
