import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  INITIAL_FEDERATION_SEARCH,
  headerSearchSeed,
  isInviteCodeQuery,
  keepsFederationSearch,
  lookupForInput,
  normalizeSearchInput,
  observedSessionSpan,
  reduceFederationSearch,
  searchKey,
} from '../src/features/federations/lib/federationList.ts';
import { activeAssetsStat, federationRingCounts } from '../src/features/federations/lib/activeAssets.ts';

test('invite code detection strips protocol schemes and ignores names or federation IDs', () => {
  assert.equal(normalizeSearchInput('  fedimint://fed1example  '), 'fed1example');
  assert.equal(normalizeSearchInput('web+fedimint:fed1example'), 'fed1example');
  assert.equal(normalizeSearchInput('Alpha Federation'), 'Alpha Federation');

  for (const invite of [
    'fed11qgqpyyrhwwaz7tes9cczuvpwxqyhnqvps',
    'FED11QGQPYYRH...',
    'fedimint1qgqpyyrhwwaz',
    'FEDIMINT1...',
    '  fedimint://fedimint...  ',
  ]) {
    assert.equal(isInviteCodeQuery(invite), true, invite);
  }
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

test('keepsFederationSearch and headerSearchSeed scope queries to the federation section and mask invites', () => {
  for (const pathname of ['/', '/federations/245806c0', '/federations/245806c0/gateways/v2']) {
    assert.equal(keepsFederationSearch(pathname), true, pathname);
  }
  for (const pathname of ['/activity', '/nostr', '/manifold/guardians', '/manifold/flip', '/federations-old']) {
    assert.equal(keepsFederationSearch(pathname), false, pathname);
  }

  const invite = 'fed11qgqpyyrhwwaz7tes9cczuvpwxqyhnqvps';
  assert.equal(headerSearchSeed('/', invite), invite);
  assert.equal(headerSearchSeed('/federations/245806c0', invite), '');
  assert.equal(headerSearchSeed('/federations/245806c0/guardians', invite), '');
  assert.equal(headerSearchSeed('/federations/245806c0', 'Alpha Federation'), 'Alpha Federation');
  assert.equal(headerSearchSeed('/activity', 'Alpha Federation'), '');
  assert.equal(headerSearchSeed('/activity', invite), '');
});

test('federation search survives list/detail navigation and resets on clear, off-section routes, or submit', () => {
  const query = 'fed11_query_for_fed_a';
  const key = searchKey(query);
  let state = reduceFederationSearch(INITIAL_FEDERATION_SEARCH, { type: 'input', value: query });
  state = reduceFederationSearch(state, { type: 'lookup_done', query: key, federationId: '245806c0' });
  state = reduceFederationSearch(state, { type: 'route_change', pathname: '/federations/245806c0' });
  state = reduceFederationSearch(state, { type: 'route_change', pathname: '/' });
  assert.equal(state.searchQuery, query);
  assert.deepEqual(lookupForInput(state.lookup, state.searchQuery), {
    query: key,
    status: 'done',
    federationId: '245806c0',
  });

  state = reduceFederationSearch(state, { type: 'input', value: '' });
  assert.deepEqual(state, INITIAL_FEDERATION_SEARCH);

  for (const action of [
    { type: 'lookup_start', query: key },
    { type: 'lookup_done', query: key, federationId: '245806c0' },
    { type: 'lookup_error', query: key, message: 'not found' },
  ]) {
    let off = reduceFederationSearch(INITIAL_FEDERATION_SEARCH, { type: 'input', value: query });
    off = reduceFederationSearch(off, action);
    off = reduceFederationSearch(off, { type: 'route_change', pathname: '/activity' });
    assert.deepEqual(off, INITIAL_FEDERATION_SEARCH);

    off = reduceFederationSearch(off, { type: 'route_change', pathname: '/' });
    off = reduceFederationSearch(off, { type: 'input', value: query });
    assert.equal(lookupForInput(off.lookup, off.searchQuery), null);
  }

  let submitted = reduceFederationSearch(INITIAL_FEDERATION_SEARCH, { type: 'input', value: query });
  submitted = reduceFederationSearch(submitted, { type: 'lookup_done', query: key, federationId: '245806c0' });
  submitted = reduceFederationSearch(submitted, { type: 'route_change', pathname: '/activity' });
  submitted = reduceFederationSearch(submitted, { type: 'submit', value: 'Alpha Federation' });
  assert.equal(submitted.searchQuery, 'Alpha Federation');
  assert.equal(submitted.lookup, null);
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

test('activeAssetsStat and federationRingCounts track coverage without treating unknowns as zero', () => {
  const base = { federations: 3, tx_count: 1, tx_volume: 0 };
  const none = activeAssetsStat({ ...base, active_assets: null, active_assets_unknown: 2, active_assets_reporting: 0 });
  assert.equal(none.kind, 'unavailable');
  assert.match(none.title, /no active public federation has reported/);
  assert.equal(activeAssetsStat(base).kind, 'unavailable');

  assert.deepEqual(
    activeAssetsStat({ ...base, active_assets: 0, active_assets_unknown: 0, active_assets_reporting: 1 }),
    {
      kind: 'held',
      msat: 0,
      title: 'BTC reported by active public federations on this Observer. Offline and shut-down federations are left out, so this can drop without any BTC moving.',
      coverage: '1 active public federation',
    },
  );
  assert.equal(activeAssetsStat({ ...base, active_assets: 5, active_assets_unknown: 0 }).coverage, null);

  const partial = activeAssetsStat({ ...base, active_assets: 1400, active_assets_unknown: 2, active_assets_reporting: 12 });
  assert.equal(partial.kind, 'held');
  assert.equal(partial.coverage, '12 of 14 active public federations counted');
  assert.match(partial.title, /active public federations on this Observer/);
  assert.equal(activeAssetsStat({ ...base, active_assets: 1400, active_assets_unknown: 2 }).coverage, '2 missing a balance');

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
