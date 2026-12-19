import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  buildUptimeStrip,
  formatCompactDuration,
  getGatewayStatus,
  toGatewayRow,
} from '../src/features/gateways/lib/gatewayRows.ts';
import { liveLookupGate, mergeGatewayData, selectGatewayData } from '../src/features/gateways/lib/gatewaySelection.ts';
import { gatewayViewFrom } from '../src/features/gateways/lib/gatewayView.ts';
import { request, share } from '../src/services/http.ts';

const NOW = Date.parse('2026-01-15T12:00:00Z');
const minutesAgo = (minutes) => new Date(NOW - minutes * 60_000);
const gateway = (id, extra = {}) => ({
  gateway_id: id,
  node_pub_key: `node-${id}`,
  lightning_alias: `alias-${id}`,
  api_endpoint: `https://${id}.example`,
  vetted: false,
  ...extra,
});
const sources = (extra) => ({
  observed: null,
  observedError: null,
  live: { status: 'skipped' },
  federationFailed: false,
  federationOffline: false,
  dataWindow: '7d',
  ...extra,
});

test('gateway status, uptime strips, and activity scoring follow recency and poll history', () => {
  assert.equal(getGatewayStatus(null, NOW), 'unknown');
  assert.equal(getGatewayStatus(minutesAgo(15), NOW), 'online', 'three missed polls still count as online');
  assert.equal(getGatewayStatus(minutesAgo(16), NOW), 'degraded');
  assert.equal(getGatewayStatus(minutesAgo(31), NOW), 'offline');
  assert.equal(getGatewayStatus(minutesAgo(7 * 24 * 60 + 1), NOW), 'retired', 'gone for over a week');

  for (const [minutes, expected] of [
    [0, '0m'],
    [-5, '0m'],
    [45, '45m'],
    [90, '2h'],
    [36 * 60, '2d'],
  ]) {
    assert.equal(formatCompactDuration(minutes), expected, `${minutes}m`);
  }

  const buckets = Array.from({ length: 30 }, (_, index) => ({
    total_samples: index === 0 ? 0 : 4,
    seen_samples: index === 1 ? 0 : index === 2 ? 2 : 4,
  }));
  const strip = buildUptimeStrip(gateway('a', { uptime_window: { buckets } }));
  assert.deepEqual(strip.slice(0, 4), ['unknown', 'offline', 'degraded', 'online']);
  assert.deepEqual(buildUptimeStrip(gateway('b')), Array(30).fill('unknown'));

  const row = toGatewayRow(gateway('a', { last_seen: minutesAgo(5).toISOString() }), NOW, 1440);
  assert.equal(row.status, 'online');
  assert.equal(row.realActivityScore, null);
  assert.equal(row.estimatedUnknownMinutes, 1440);
  const active = toGatewayRow(gateway('b', { activity_window: { fund_count: 2, settle_count: 1, cancel_count: 0, total_volume_msat: 0 } }), NOW, 1440);
  assert.equal(active.realActivityScore, 5, 'funds + 3 × settles');
});

test('merging refreshes live details for recorded rows without dropping recorded timing or uptime stats', () => {
  const recorded = {
    status: 'online',
    last_seen: 'recorded',
    coverage_pct: 36.8,
    estimated_uptime_pct: 100,
    estimated_online_minutes: 530,
    estimated_offline_minutes: 0,
    estimated_unknown_minutes: 910,
    uptime_window: { sample_count: 106, seen_samples: 106, online_minutes: 530, offline_minutes: 0, uptime_pct: 100, buckets: [] },
  };
  const live = [gateway('a', { lightning_alias: 'live-a', last_seen: 'live' }), gateway('z', { lightning_alias: 'live-only' })];
  const merged = mergeGatewayData([gateway('a', recorded), gateway('b')], live);

  assert.deepEqual(merged.map((row) => row.gateway_id), ['a', 'b']);
  assert.equal(merged[0].lightning_alias, 'live-a');
  for (const [key, value] of Object.entries(recorded)) assert.deepEqual(merged[0][key], value, key);
  const row = toGatewayRow(merged[0], NOW, 1440);
  assert.equal(row.coveragePct, 36.8);
  assert.equal(row.estimatedUnknownMinutes, 910);

  assert.deepEqual(mergeGatewayData([], live).map((r) => r.gateway_id), ['a', 'z']);
  assert.deepEqual(mergeGatewayData([], live, false), []);
});

test('gateway selection picks the right warning and fallback across normal, empty, and failed states', () => {
  const normal = selectGatewayData(sources({ observed: [gateway('a')] }));
  assert.equal(normal.warning, null);
  assert.equal(normal.retry, false);

  const narrowed = selectGatewayData(sources({ observed: [], live: { status: 'done', gateways: [gateway('z')], error: null }, listNarrowed: true }));
  assert.deepEqual(narrowed.gateways, []);
  assert.equal(narrowed.warning, null);

  assert.equal(selectGatewayData(sources({ observed: [], live: { status: 'pending' } })).warning.title, 'Checking for gateways');
  assert.equal(selectGatewayData(sources({ observed: [] })).warning.title, 'No gateways');
  assert.equal(selectGatewayData(sources({ observed: [], federationOffline: true })).warning.title, 'Federation offline');

  const liveFallback = selectGatewayData(sources({
    observedError: { window: '7d', message: 'boom', network: false },
    live: { status: 'done', gateways: [gateway('a')], error: null },
  }));
  assert.equal(liveFallback.warning.title, 'Gateway history unavailable');
  assert.equal(liveFallback.gateways.length, 1);
  assert.equal(liveFallback.retry, true);

  const netError = selectGatewayData(sources({ observedError: { window: '7d', message: 'Failed to fetch', network: true } }));
  assert.equal(netError.warning.level, 'error');
  assert.equal(netError.warning.message, 'Check your connection and try again.');
});

test('offline summaries wait for a fresh recheck before running or skipping the live registry lookup', async () => {
  assert.equal(liveLookupGate('online', { health: undefined, loading: true }), 'run');
  assert.equal(liveLookupGate('degraded', { health: undefined, loading: true }), 'run');
  assert.equal(liveLookupGate('offline', { health: 'offline', loading: false }), 'offline');
  assert.equal(liveLookupGate('offline', { health: undefined, loading: false }), 'offline');

  const realFetch = globalThis.fetch;
  const answers = [{ health: 'offline' }, { health: 'online' }];
  let calls = 0;
  globalThis.fetch = async () => new Response(JSON.stringify(answers[calls++]), { status: 200, headers: { 'content-type': 'application/json' } });
  try {
    const url = 'https://api.test/federations/abc/summary';
    share(url, 10_000);
    const prefetched = await request(url);
    assert.equal(liveLookupGate(prefetched.health, { health: undefined, loading: true }), 'wait');
    const recheck = await request(url, { fresh: true });
    assert.equal(liveLookupGate(prefetched.health, { health: recheck.health, loading: false }), 'run');
    assert.equal(calls, 2);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('the gateway view comes from the address bar, then the stored window, then the defaults', () => {
  const view = (search, stored = null) => gatewayViewFrom(new URLSearchParams(search), stored);
  assert.deepEqual(view(''), { timeWindow: '7d', filter: 'all', sort: 'freshness', direction: 'desc' });
  assert.equal(view('', '30d').timeWindow, '30d');
  assert.equal(view('?window=24h', '30d').timeWindow, '24h');
  assert.deepEqual(view('?window=1y&status=bogus&sort=uptime&dir=up', '90d'), {
    timeWindow: '90d', filter: 'all', sort: 'uptime', direction: 'desc',
  });
  assert.deepEqual(view('?status=offline&sort=status&dir=asc'), { timeWindow: '7d', filter: 'offline', sort: 'status', direction: 'asc' });
});
