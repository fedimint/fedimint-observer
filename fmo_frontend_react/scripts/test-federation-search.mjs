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

test('normalizeSearchInput cleans whitespace and protocol schemes', () => {
  assert.equal(normalizeSearchInput('  fed1example  '), 'fed1example');
  assert.equal(normalizeSearchInput('fedimint://fed1example'), 'fed1example');
  assert.equal(normalizeSearchInput('fedimint:fed1example'), 'fed1example');
  assert.equal(normalizeSearchInput('web+fedimint://fed1example'), 'fed1example');
  assert.equal(normalizeSearchInput('web+fedimint:fed1example'), 'fed1example');
  assert.equal(normalizeSearchInput('Alpha Federation'), 'Alpha Federation');
  assert.equal(normalizeSearchInput('245806c0fa1a'), '245806c0fa1a');
});

test('isInviteCodeQuery recognizes Fedimint invite codes and ignores other queries', () => {
  assert.equal(isInviteCodeQuery('fed11qgqpyyrhwwaz7tes9cczuvpwxqyhnqvps'), true);
  assert.equal(isInviteCodeQuery('FED11QGQPYYRH...'), true);
  assert.equal(isInviteCodeQuery('fedimint://fed11qgqpy...'), true);
  assert.equal(isInviteCodeQuery('  fed11qgqpy...  '), true);

  assert.equal(isInviteCodeQuery('fedimint1qgqpyyrhwwaz'), true);
  assert.equal(isInviteCodeQuery('FEDIMINT1...'), true);
  assert.equal(isInviteCodeQuery('fedimint://fedimint...'), true);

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

  const loadingA = { query: searchKey(queryA), status: 'loading' };
  const errorA = { query: searchKey(queryA), status: 'error', message: 'not found' };
  assert.equal(lookupForInput(loadingA, queryB), null);
  assert.equal(lookupForInput(errorA, queryB), null);
  assert.equal(lookupForInput(errorA, queryA), errorA);
});

test('keepsFederationSearch keeps the search between the list and a federation only', () => {
  for (const pathname of ['/', '/federations/245806c0', '/federations/245806c0/gateways/v2']) {
    assert.equal(keepsFederationSearch(pathname), true, pathname);
  }
  for (const pathname of ['/activity', '/nostr', '/manifold/guardians', '/manifold/flip', '/federations-old']) {
    assert.equal(keepsFederationSearch(pathname), false, pathname);
  }
});

test('detail-to-list transition preserves search text and invite lookup results', () => {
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
});

test('leaving the federation section resets search text and completed, failed, or loading lookups', () => {
  const query = 'fed11_query_for_fed_a';
  const key = searchKey(query);

  for (const action of [
    { type: 'lookup_start', query: key },
    { type: 'lookup_done', query: key, federationId: '245806c0' },
    { type: 'lookup_error', query: key, message: 'not found' },
  ]) {
    let state = reduceFederationSearch(INITIAL_FEDERATION_SEARCH, { type: 'input', value: query });
    state = reduceFederationSearch(state, action);
    state = reduceFederationSearch(state, { type: 'route_change', pathname: '/activity' });
    state = reduceFederationSearch(state, { type: 'route_change', pathname: '/' });

    assert.equal(state.searchQuery, '');
    assert.equal(state.lookup, null);

    state = reduceFederationSearch(state, { type: 'input', value: query });
    assert.equal(lookupForInput(state.lookup, state.searchQuery), null);
  }
});

test('explicit clear drops both search text and any prior invite lookup', () => {
  const query = 'fed11_query_for_fed_a';
  const key = searchKey(query);
  let state = reduceFederationSearch(INITIAL_FEDERATION_SEARCH, { type: 'input', value: query });
  state = reduceFederationSearch(state, { type: 'lookup_done', query: key, federationId: '245806c0' });
  state = reduceFederationSearch(state, { type: 'input', value: '' });

  assert.equal(state.searchQuery, '');
  assert.equal(state.lookup, null);
});

test('headerSearchSeed masks raw invites on detail pages and stays empty off-section', () => {
  const invite = 'fed11qgqpyyrhwwaz7tes9cczuvpwxqyhnqvps';
  assert.equal(headerSearchSeed('/', invite), invite);
  assert.equal(headerSearchSeed('/federations/245806c0', invite), '');
  assert.equal(headerSearchSeed('/federations/245806c0/guardians', invite), '');
  assert.equal(headerSearchSeed('/federations/245806c0', 'Alpha Federation'), 'Alpha Federation');
  assert.equal(headerSearchSeed('/activity', 'Alpha Federation'), '');
  assert.equal(headerSearchSeed('/activity', invite), '');
});

test('submitting from off-section commits the new query and drops stale lookups', () => {
  const invite = 'fed11_query_for_fed_a';
  let state = reduceFederationSearch(INITIAL_FEDERATION_SEARCH, { type: 'input', value: invite });
  state = reduceFederationSearch(state, { type: 'lookup_done', query: searchKey(invite), federationId: '245806c0' });
  state = reduceFederationSearch(state, { type: 'route_change', pathname: '/activity' });
  assert.deepEqual(state, INITIAL_FEDERATION_SEARCH);

  state = reduceFederationSearch(state, { type: 'submit', value: 'Alpha Federation' });
  assert.equal(state.searchQuery, 'Alpha Federation');
  assert.equal(state.lookup, null);
});

test('observedSessionSpan shows both bounds as a UTC range with an estimate note', () => {
  const span = observedSessionSpan(1_715_375_314, 1_725_984_472);
  assert.equal(span.text, 'May 10, 2024 – Sep 10, 2024');
  assert.match(span.title, /^May 10, 2024, 21:08 UTC – Sep 10, 2024, 16:07 UTC\. /);
  assert.match(span.title, /not announced start or shutdown dates/);
});

test('observedSessionSpan reads a missing bound, or an older server omitting both, as unavailable', () => {
  assert.equal(observedSessionSpan(1_715_375_314, null).text, 'Dates unavailable');
  assert.equal(observedSessionSpan(null, null).text, 'Dates unavailable');
  assert.equal(observedSessionSpan(undefined, undefined).text, 'Dates unavailable');
  assert.doesNotMatch(observedSessionSpan(undefined, undefined).title, /UTC –/);
});

test('activeAssetsStat never shows unknown balances as zero', () => {
  const base = { federations: 3, tx_count: 1, tx_volume: 0 };
  const none = activeAssetsStat({ ...base, active_assets: null, active_assets_unknown: 2, active_assets_reporting: 0 });
  assert.equal(none.kind, 'unavailable');
  assert.match(none.title, /no active public federation has reported/);
  assert.equal(activeAssetsStat({ ...base, active_assets: null }).kind, 'unavailable');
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
});

test('activeAssetsStat shows partial coverage next to the subtotal', () => {
  const stat = activeAssetsStat({
    federations: 3,
    tx_count: 1,
    tx_volume: 0,
    active_assets: 1400,
    active_assets_unknown: 2,
    active_assets_reporting: 12,
  });
  assert.equal(stat.kind, 'held');
  assert.equal(stat.coverage, '12 of 14 active public federations counted');
  assert.match(stat.title, /active public federations on this Observer/);
  const older = activeAssetsStat({ federations: 3, tx_count: 1, tx_volume: 0, active_assets: 1400, active_assets_unknown: 2 });
  assert.equal(older.coverage, '2 missing a balance');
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
  assert.equal(
    federationRingCounts({ federations: 5, tx_count: 1, tx_volume: 0 }),
    null,
  );
});
