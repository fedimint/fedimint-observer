import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { createElement as h } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { MemoryRouter } from 'react-router-dom';
import { createServer } from 'vite';

let vite;
const load = (path) => vite.ssrLoadModule(`/src/${path}`);
const render = (...children) => renderToStaticMarkup(h(MemoryRouter, null, ...children));
const anchors = (html, name) => html.split(`data-tour="${name}"`).length - 1;
const EMPTY_DAYS = Array.from({ length: 14 }, () => ({ num_transactions: 0, amount_transferred: 0 }));

const lightTheme = {
  name: 'light-theme',
  enforce: 'pre',
  load: (id) => (id.endsWith('/hooks/useTheme.tsx') ? 'export const useTheme = () => ({ isDark: false });' : null),
};

before(async () => {
  vite = await createServer({
    configFile: false,
    appType: 'custom',
    plugins: [lightTheme],
    logLevel: 'error',
    esbuild: { jsx: 'automatic' },
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, hmr: false, ws: false, watch: null },
  });
});
after(() => vite.close());

function assertPointsAtReadyRow(row, placeholder, ready, names) {
  for (const name of names) {
    assert.equal(anchors(render(row(placeholder)), name), 0, `${name}: no ready row`);
    const html = render(row(placeholder), row(ready));
    assert.equal(anchors(html, name), 1, `${name}: placeholder, then a ready row`);
    assert.ok(html.indexOf(`data-tour="${name}"`) >= render(row(placeholder)).length, `${name}: on the ready row`);
  }
}

test('v2 gateway steps skip a gateway still waiting for its identity', async () => {
  const { GatewayV2Row } = await load('features/gateways-v2/components/GatewayV2Row.tsx');
  const fee = { base: 0, parts_per_million: 0 };
  const waiting = {
    api_endpoint: 'https://one.example', status: 'unknown', routing_info: null, latency_ms: null, probed_at: null,
    samples: 0, online_samples: 0, availability: [], attribution: null, contested_keys: 0,
    activity: { incoming_contracts: 0, outgoing_contracts: 0, outgoing_claimed: 0, outgoing_refunded: 0, outgoing_cancelled: 0 },
  };
  const ready = {
    ...waiting, api_endpoint: 'https://two.example', status: 'offline', samples: 4,
    routing_info: { lightning_public_key: '02'.repeat(33), module_public_key: '03'.repeat(33), send_fee_default: fee, receive_fee: fee },
  };
  const row = (gateway) => h(GatewayV2Row, { key: gateway.api_endpoint, gateway, timeWindow: '7d', onSelect() {} });
  assertPointsAtReadyRow(row, waiting, ready, ['gateways-v2-availability', 'gateways-v2-fees', 'gateways-v2-contracts']);
});

test('gateway steps skip a gateway without polls or recorded activity, and keep a measured zero', async () => {
  const { GatewayTableRow } = await load('features/gateways/components/GatewayTableRow.tsx');
  const quiet = {
    gateway_id: 'a'.repeat(66), node_pub_key: 'b'.repeat(66), lightning_alias: '', status: 'unknown', lastSeenDate: null, vetted: false,
    coveragePct: 0, estimatedUptimePct: 0, estimatedOnlineMinutes: 0, estimatedOfflineMinutes: 0, estimatedUnknownMinutes: 0,
    realActivityScore: null, fundCountWindow: 0, settleCountWindow: 0, cancelCountWindow: 0, totalVolumeMsatWindow: 0,
  };
  const measured = { ...quiet, gateway_id: 'c'.repeat(66), coveragePct: 50, realActivityScore: 0 };
  const row = (gateway) => h(GatewayTableRow, {
    key: gateway.gateway_id, gateway, strip: [], now: 0, dataWindow: '7d', windowMinutes: 10080, metricsWindow: '7d', onSelect() {},
  });
  assertPointsAtReadyRow(row, quiet, measured, ['gateways-availability', 'gateways-activity']);
});

test('the assets step skips a federation awaiting its balance, and keeps a zero balance', async () => {
  const { FederationRow } = await load('features/federations/components/FederationRow.tsx');
  const awaiting = { id: 'one', name: 'One', totalAssets: null, secondaryColumn: 'assets', health: 'online', activityData: EMPTY_DAYS };
  const row = (federation) => h(FederationRow, { key: federation.id, ...federation });
  assertPointsAtReadyRow(row, awaiting, { ...awaiting, id: 'two', totalAssets: 0 }, ['home-assets']);
  const shutDown = render(row({ ...awaiting, totalAssets: 0, secondaryColumn: 'operational' }));
  assert.equal(anchors(shutDown, 'home-assets') + anchors(shutDown, 'home-activity'), 0);
});

test('the home totals steps skip an unavailable figure, and keep a measured zero', async () => {
  const { Totals } = await load('features/federations/components/Totals.tsx');
  const names = ['home-federations', 'home-custody', 'home-weekly', 'home-lifetime'];
  const shown = (data) => {
    const html = render(h(Totals, { data, loading: data === null, failed: false }));
    return names.filter((name) => anchors(html, name) === 1);
  };
  const totals = { federations: 0, tx_volume: 0, tx_count: 0 };
  assert.deepEqual(shown(null), []);
  assert.deepEqual(shown(totals), ['home-federations', 'home-lifetime']);
  assert.deepEqual(shown({ ...totals, active_assets: 0, recent_activity: EMPTY_DAYS }), names);
});

test('the reliability steps need polls, and the latency step a timed answer from the selected guardian', async () => {
  const { ReliabilityPanels } = await load('features/reliability/components/ReliabilityPanels.tsx');
  const start = '2026-12-23T00:00:00Z';
  const bucket = (online) => ({
    start, samples: 60, online_samples: online, polled_s: 3600, online_s: online * 60, avg_latency_ms: online ? 120 : null,
  });
  const names = ['reliability-reachability', 'reliability-offline', 'reliability-latency'];
  const shown = (guardians, ids) => {
    const data = guardians && { window: '24h', start, generated_at: start, bucket_seconds: 3600, bucket_count: 24, guardians };
    const html = render(h(ReliabilityPanels, {
      history: { data, failed: false, switching: false, reload() {} }, window: '24h',
      rows: ids.map((id) => ({ id, configName: null })), resilience: { total: 2, threshold: 2 },
    }));
    assert.equal(html.includes('No timed answers'), Boolean(data) && data.guardians.find((guardian) => guardian.guardian_id === ids[0]).buckets.every((slot) => slot.avg_latency_ms === null));
    const present = names.filter((name) => anchors(html, name) === 1);
    if (present.length) assert.equal(html.split('data-tour-figure').length - 1, present.length);
    return present;
  };
  const guardians = [{ guardian_id: 0, buckets: [bucket(0)] }, { guardian_id: 1, buckets: [bucket(60)] }];
  assert.deepEqual(shown(null, [0, 1]), []);
  assert.deepEqual(shown([{ guardian_id: 0, buckets: [] }], [0]), []);
  assert.deepEqual(shown(guardians, [0, 1]), names.slice(0, 2));
  assert.deepEqual(shown(guardians, [1, 0]), names);
});

test('the wallet steps need a shown balance and listed operations', async () => {
  const { WalletV2Assets } = await load('features/wallet-v2/components/WalletV2Assets.tsx');
  const names = ['wallet-balance', 'wallet-history', 'wallet-operations'];
  const shown = (props) => {
    const html = render(h(WalletV2Assets, { balance: 0, transactions: [], loaded: true, error: null, ...props }));
    return names.filter((name) => anchors(html, name) === 1);
  };
  assert.deepEqual(shown({ loaded: false }), []);
  assert.deepEqual(shown({}), names.slice(0, 1));
  const operation = { index: 1, txid: 'aa', input_msat: 0, output_msat: 1000, created: 100, fee_msat: 0, vbytes: 100 };
  assert.deepEqual(shown({ transactions: [operation] }), names);
  assert.deepEqual(shown({ transactions: [operation], balance: null }), names.slice(1));
});

function assertHelpInReach(html, label, from = 0) {
  const help = html.indexOf(`aria-label="Help: ${label}"`, from);
  assert.ok(help > 0, `${label}: rendered`);
  const open = [];
  for (const [tag, name] of html.slice(0, help).matchAll(/<\/?([a-z0-9]+)[^>]*>/g)) {
    if (tag.startsWith('</')) open.pop();
    else if (!['br', 'img', 'input'].includes(name)) open.push(tag);
  }
  for (const tag of open) assert.doesNotMatch(tag, /class="(?:[^"]* )?hidden[ "]/, `${label}: ${tag}`);
  for (const tag of open) assert.doesNotMatch(tag, /^<(?:a|button)[ >]/, `${label}: ${tag}`);
  return help;
}

test('the markup of the shut-down list has its column help outside the row links and under no hidden class', async () => {
  const { FederationList } = await load('features/federations/components/FederationList.tsx');
  const federation = { id: 'one', name: 'One', deposits: 0, health: 'offline', last_7d_activity: EMPTY_DAYS };
  const html = render(h(FederationList, {
    federations: [federation], loading: null, failed: false, emptyText: '', scale: {}, secondaryColumn: 'operational',
  }));
  for (const label of ['Name', 'Observed session dates']) assert.ok(assertHelpInReach(html, label) < html.indexOf('<a '));
});

test('the markup of the home page has help for reading the active and the offline list, outside the offline toggle', async () => {
  const { Home } = await load('pages/Home.tsx');
  const { FederationSearchProvider } = await load('features/federations/components/FederationSearchProvider.tsx');
  const html = render(h(FederationSearchProvider, null, h(Home)));
  assert.ok(assertHelpInReach(html, 'Reading the list') < html.indexOf('Offline Public Federations'));
  const offline = assertHelpInReach(html, 'Reading the list', html.indexOf('Offline Public Federations'));
  assert.ok(offline < html.indexOf('id="offline-federations"'));
});

test('the invite step frames the QR code with the invite, and the invite alone on a short screen', async () => {
  const { InviteCode } = await load('features/federation/components/InviteCode.tsx');
  const html = render(h(InviteCode, { invite: 'fed11example' }));
  const [step, code, figure, invite] = ['data-tour="fed-invite"', '<svg', 'data-tour-figure', 'fed11example'].map((part) => html.indexOf(part));
  assert.ok(step >= 0 && step < code && code < figure && figure < invite, html);
});
