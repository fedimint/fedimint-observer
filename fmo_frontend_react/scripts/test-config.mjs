import assert from 'node:assert/strict';
import { test } from 'node:test';
import { configSource, instancesOf, kindsByInstance, parseConfig } from '../src/utils/config.ts';

test('parseConfig reads wallet v2 without v1 finality, keeps v1 in mixed federations, and handles missing wallets', () => {
  const v2Only = parseConfig({ modules: { 3: { kind: 'walletv2', network: 'signet' } } });
  assert.equal(v2Only.network, 'signet');
  assert.equal(v2Only.confirmationsRequired, 0);

  const mixed = parseConfig({ modules: {
    0: { kind: 'wallet', network: 'bitcoin', finality_delay: 9 },
    3: { kind: 'walletv2', network: 'bitcoin' },
  } });
  assert.equal(mixed.network, 'bitcoin');
  assert.equal(mixed.confirmationsRequired, 10);

  assert.equal(parseConfig({ modules: {} }).network, 'unknown');
});

test('module instances are found by kind, from the summary outline or the config alike', () => {
  const kinds = kindsByInstance({ 0: { kind: 'ln' }, 1: { kind: 'lnv2' }, 4: { kind: 'lnv2' }, 5: {} });
  assert.deepEqual(kinds, { 0: 'ln', 1: 'lnv2', 4: 'lnv2', 5: 'unknown' });
  assert.deepEqual(instancesOf(kinds, 'lnv2'), [1, 4]);
  assert.deepEqual(instancesOf({ 2: 'walletv2' }, 'walletv2'), [2]);
  assert.deepEqual(instancesOf(kindsByInstance(undefined), 'lnv2'), []);
});

test('a failed stored config falls back to the invite only when there is one, and each Retry tries the stored one first', () => {
  const shown = (storedAttempt) => configSource(storedAttempt === 'failed', 'fed1invite');
  const storedAttempts = ['loading', 'failed', 'loading', 'failed', 'loading', 'loaded'];
  assert.deepEqual(storedAttempts.map(shown), ['stored', 'invite', 'stored', 'invite', 'stored', 'stored']);
  assert.equal(configSource(true, undefined), 'stored');
});
