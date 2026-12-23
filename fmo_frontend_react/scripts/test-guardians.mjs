import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  availabilityLevel,
  buildGuardianRows,
  connectivityIssues,
  connectivityMatrix,
  federationWarnings,
  guardianSlots,
  guardianState,
  offlinePeriods,
  reachabilitySeries,
  resilience,
} from '../src/features/guardians/lib/guardianModel.ts';
import { attention, LIVE_STALE_AFTER_MS } from '../src/features/guardians/lib/attention.ts';

const NOW = '2026-11-11T12:00:00Z';
const ago = (minutes) => new Date(Date.parse(NOW) - minutes * 60_000).toISOString();
const guardians = [0, 1, 2, 3].map((id) => ({ id, url: `wss://g${id}.example/`, name: id === 0 ? 'Alice' : null }));

const live = (overrides = {}) => ({
  generated_at: NOW,
  guardians: [0, 1, 2, 3].map((id) => ({
    guardian_id: id,
    polled_at: ago(1),
    answered_at: ago(1),
    latency_ms: 100 + id,
    session_count: 5000,
    peers_online: 3,
    peers_offline: 0,
    peers_flagged: 0,
    scheduled_shutdown: null,
    peers: [0, 1, 2, 3].filter((peer) => peer !== id).map((peer) => ({ peer_id: peer, connected: true, flagged: false, last_contribution: 4999 })),
    ...overrides[id],
  })),
});

const rows = (liveData, extra = {}) => buildGuardianRows({ guardians, health: null, live: liveData, history7d: null, seatBindings: null, ...extra });

test('a guardian is online within 5 minutes of its last answer, offline when polled but silent', () => {
  const at = (answered, polled) => guardianState({ answered_at: answered, polled_at: polled }, NOW);
  assert.equal(at(ago(4), ago(1)), 'online');
  assert.equal(at(ago(6), ago(1)), 'offline');
  assert.equal(at(null, ago(20)), 'offline');
  assert.equal(at(null, ago(40)), 'unknown');
  const slow = (polled) => guardianState({ answered_at: null, polled_at: polled, poll_interval_s: 6 * 3600 }, NOW);
  assert.equal(slow(ago(3 * 60)), 'offline');
  assert.equal(slow(ago(6 * 60 + 4)), 'offline');
  assert.equal(slow(ago(6 * 60 + 6)), 'unknown');
  assert.equal(guardianState({ answered_at: null, polled_at: ago(20), poll_interval_s: 60 }, NOW), 'offline');
  assert.equal(guardianState(undefined, NOW), 'unknown');
  assert.equal(guardianState({ answered_at: ago(1), polled_at: ago(1) }, null), 'unknown');
});

test('resilience classifies at-threshold, below-threshold, unknown, and single-guardian federations', () => {
  const atThreshold = resilience(rows(live({ 2: { answered_at: ago(30) } })), true);
  assert.deepEqual({ online: atThreshold.online, threshold: atThreshold.threshold, level: atThreshold.level, faultTolerance: atThreshold.faultTolerance }, {
    online: 3, threshold: 3, level: 'at_threshold', faultTolerance: 1,
  });

  assert.equal(resilience(rows(live({ 1: { answered_at: ago(30) }, 2: { answered_at: ago(30) } })), true).level, 'below_threshold');
  assert.equal(resilience(rows(live({ 1: { answered_at: null, polled_at: ago(50) }, 2: { answered_at: null, polled_at: ago(50) } })), true).level, 'unknown');
  assert.equal(resilience(rows(null), false).level, 'unknown');

  const single = buildGuardianRows({ guardians: [guardians[0]], health: null, live: { generated_at: NOW, guardians: [live().guardians[0]] }, history7d: null, seatBindings: null });
  assert.equal(resilience(single, true).level, 'operational');
});

test('warnings escalate below threshold, speak for the observer, and combine observer with peer evidence', () => {
  const atThreshold = rows(live({ 2: { answered_at: ago(30) } }));
  const atWarnings = federationWarnings(atThreshold, resilience(atThreshold, true), []);
  assert.equal(atWarnings[0].id, 'at-threshold');
  assert.equal(atWarnings[0].tone, 'warn');
  assert.ok(atWarnings.some((w) => w.id === 'offline-2' && w.tone === 'warn'));
  assert.ok(!atWarnings.some((w) => w.tone === 'crit'));

  const below = rows(live({ 1: { answered_at: ago(30) }, 2: { answered_at: ago(30) } }));
  const belowWarnings = federationWarnings(below, resilience(below, true), []);
  assert.equal(belowWarnings[0].tone, 'crit');
  assert.match(belowWarnings[0].message, /answer the observer/);
  assert.match(belowWarnings[0].message, /may/);
  assert.doesNotMatch(belowWarnings[0].message, /cannot process transactions until/);
  assert.ok(belowWarnings.filter((w) => w.id.startsWith('offline-')).every((w) => w.tone === 'crit'));

  const warningsFor = (data) => federationWarnings(data, resilience(data, true), connectivityIssues(data, connectivityMatrix(data)));
  const flagFrom = (target) => (id) => ({ peers: live().guardians[id].peers.map((p) => (p.peer_id === target ? { ...p, connected: false, flagged: true } : p)) });

  const confirmed = warningsFor(rows(live({ 3: { answered_at: ago(30) }, 0: flagFrom(3)(0), 1: flagFrom(3)(1), 2: flagFrom(3)(2) }))).filter((w) => w.guardianId === 3);
  assert.equal(confirmed.length, 1);
  assert.equal(confirmed[0].id, 'offline-3');
  assert.match(confirmed[0].message, /is down: it does not answer the observer, and 3 of 3 reporting guardians flag it/);

  const pathOnly = warningsFor(rows(live({ 3: { answered_at: ago(30) } }))).filter((w) => w.guardianId === 3);
  assert.equal(pathOnly.length, 1);
  assert.match(pathOnly[0].message, /all 3 reporting guardians still connect to it, so the fault may be between the observer/);

  const peersOnly = warningsFor(rows(live({ 0: flagFrom(3)(0) }))).filter((w) => w.guardianId === 3);
  assert.deepEqual(peersOnly.map((w) => w.id), ['p2p-3-flagged']);
  assert.match(peersOnly[0].message, /answers the observer, but 1 of 3 reporting guardians flag it/);
});

test('buildGuardianRows attaches verified Manifold bindings and measures session lag against online peers', () => {
  const data = rows(live({ 1: { session_count: 4997 }, 3: { answered_at: ago(30), session_count: 9999 } }));
  assert.equal(data[1].sessionLag, 3);
  assert.equal(data[0].sessionLag, 0);
  assert.equal(data[3].sessionCount, null);
  assert.ok(data[1].warnings.some((w) => w.id === 'lag-1'));

  const binding = { peer_id: 2, fman_pubkey: 'ab'.repeat(32), display_name: 'blissful-chiffchaff', guardian_identity: '02', guardian_fee_pubkey: '03', issued_at: 1 };
  const verified = rows(live(), { seatBindings: { has_meta_module: true, observed_at: NOW, status: 'verified', error: null, bindings: [binding], distinct_guardians: 1 } });
  assert.equal(verified[2].binding?.display_name, 'blissful-chiffchaff');
  assert.equal(verified[0].binding, null);
  const invalid = rows(live(), { seatBindings: { has_meta_module: true, observed_at: NOW, status: 'invalid', error: 'x', bindings: [binding], distinct_guardians: 1 } });
  assert.equal(invalid[2].binding, null);
});

test('peer views reveal flags, splits and guardians isolated from their peers', () => {
  const disconnectedFrom = (target) => (id) => ({ peers: live().guardians[id].peers.map((p) => (p.peer_id === target ? { ...p, connected: false } : p)) });
  const isolated = rows(live({ 0: disconnectedFrom(3)(0), 1: disconnectedFrom(3)(1), 2: disconnectedFrom(3)(2) }));
  const matrix = connectivityMatrix(isolated);
  assert.equal(matrix.cell(0, 3), 'disconnected');
  assert.equal(matrix.cell(3, 3), 'self');
  assert.deepEqual(connectivityIssues(isolated, matrix).map((i) => [i.peerId, i.kind]), [[3, 'isolated']]);

  const split = rows(live({ 0: disconnectedFrom(1)(0) }));
  assert.deepEqual(connectivityIssues(split, connectivityMatrix(split)).map((i) => [i.peerId, i.kind]), [[1, 'split']]);

  const flagged = rows(live({ 2: { peers: live().guardians[2].peers.map((p) => (p.peer_id === 0 ? { ...p, flagged: true } : p)) } }));
  assert.deepEqual(connectivityIssues(flagged, connectivityMatrix(flagged)).map((i) => [i.peerId, i.kind]), [[0, 'flagged']]);

  // Offline guardians do not report
  const quiet = rows(live({ 0: { answered_at: ago(30) } }));
  assert.ok(!connectivityMatrix(quiet).reporters.includes(0));
});

const history = {
  window: '24h',
  bucket_seconds: 3600,
  start: '2026-11-11T06:00:00Z',
  bucket_count: 6,
  generated_at: NOW,
  guardians: [
    { guardian_id: 0, uptime_pct: 100, avg_latency_ms: 100, last_online_hour: null, buckets: [0, 1, 2, 3, 4, 5].map((h) => ({ start: `2026-11-11T${String(6 + h).padStart(2, '0')}:00:00Z`, samples: 60, online_samples: 60, polled_s: 3600, online_s: 3600, avg_latency_ms: 100 + h * 10 })) },
    { guardian_id: 1, uptime_pct: 40, avg_latency_ms: 90, last_online_hour: null, buckets: [0, 1, 2, 3, 4].map((h) => ({ start: `2026-11-11T${String(6 + h).padStart(2, '0')}:00:00Z`, samples: 60, online_samples: h >= 2 ? 0 : 60, polled_s: 3600, online_s: h >= 2 ? 0 : 3600, avg_latency_ms: h >= 2 ? null : 90 })) },
  ],
};

test('history slots fill unpolled buckets, merge groups, find offline runs, sum reachability, and grade availability', () => {
  const slots = guardianSlots(history, 1);
  assert.equal(slots.length, 6);
  assert.equal(slots[5].polledS, 0);
  const merged = guardianSlots(history, 0, 4);
  assert.equal(merged.length, 2);
  assert.equal(merged[0].polledS, 4 * 3600);
  assert.equal(merged[1].end - merged[1].start, 2 * 3600_000);
  assert.equal(merged[0].latencyMs, 115);
  assert.equal(guardianSlots(history, 7).every((slot) => slot.polledS === 0), true);

  const series = reachabilitySeries(history, [0, 1]);
  assert.equal(series[0].answering, 2);
  assert.equal(series[3].answering, 1);
  assert.equal(series[5].answering, 1);
  assert.equal(series[5].polledGuardians, 1);

  const levels = [null, 0, 0.1, 89.9, 90, 97.9, 98, 100].map(availabilityLevel);
  assert.deepEqual(levels, ['none', 'down', 'major', 'major', 'minor', 'minor', 'ok', 'ok']);

  const periods = offlinePeriods(history, 1, 2);
  assert.equal(periods.length, 1);
  assert.equal(new Date(periods[0].start).toISOString(), '2026-11-11T08:00:00.000Z');
  assert.equal(new Date(periods[0].end).toISOString(), '2026-11-11T11:00:00.000Z');
  assert.equal(periods[0].ongoing, false);
  assert.deepEqual(offlinePeriods(history, 1, 4), []);
  assert.deepEqual(offlinePeriods(history, 0, 1), []);
});

test('attention clears only on complete, fresh live status and notes incomplete evidence on warnings', () => {
  const data = rows(live());
  const res = resilience(data, true);
  const now = Date.parse(NOW);
  const base = { warnings: [], res, liveGeneratedAt: NOW, liveFailed: false, now };
  assert.equal(attention(base).kind, 'clear');

  const failed = attention({ ...base, liveGeneratedAt: null, liveFailed: true });
  assert.equal(failed.kind, 'unknown');
  assert.match(failed.message, /could not be loaded/);
  assert.equal(attention({ ...base, liveGeneratedAt: null }).kind, 'unknown');

  const stale = attention({ ...base, now: now + LIVE_STALE_AFTER_MS + 60_000 });
  assert.equal(stale.kind, 'unknown');
  assert.match(stale.message, /minutes old/);

  const partialRes = resilience(rows(live({ 1: { answered_at: null, polled_at: null } })), true);
  assert.equal(attention({ ...base, res: partialRes }).kind, 'unknown');

  const offlineData = rows(live({ 2: { answered_at: ago(30) } }));
  const offlineRes = resilience(offlineData, true);
  const warnings = federationWarnings(offlineData, offlineRes, []);
  assert.equal(attention({ warnings, res: offlineRes, liveGeneratedAt: NOW, liveFailed: false, now }).note, null);
  const staleWarn = attention({ warnings, res: offlineRes, liveGeneratedAt: NOW, liveFailed: true, now: now + LIVE_STALE_AFTER_MS + 60_000 });
  assert.equal(staleWarn.kind, 'warnings');
  assert.match(staleWarn.note, /minutes old/);
});
