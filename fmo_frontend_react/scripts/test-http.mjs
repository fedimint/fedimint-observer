import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';

const { ApiError, request, requestNoContent, requestShared, share } = await import('../src/services/http.ts');
const { federationRoute } = await import('../src/utils/federationRoute.ts');

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

function answer(status, body, headers = {}) {
  globalThis.fetch = async () => new Response(body, { status, headers });
}

const json = { 'content-type': 'application/json' };

async function failure(promise) {
  try {
    await promise;
  } catch (err) {
    return err;
  }
  assert.fail('expected the request to fail');
}

function hang() {
  globalThis.fetch = (_url, init) => new Promise((_resolve, reject) => {
    init.signal.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
  });
}

function hangingErrorBody(status) {
  globalThis.fetch = async (_url, init) => {
    const body = new ReadableStream({
      start(controller) {
        controller.enqueue(new TextEncoder().encode('{"error":'));
        init.signal.addEventListener('abort', () => controller.error(new DOMException('aborted', 'AbortError')));
      },
    });
    return new Response(body, { status, headers: json });
  };
}

function counted(status, body) {
  const calls = { count: 0 };
  globalThis.fetch = async () => {
    calls.count += 1;
    return new Response(body, { status, headers: json });
  };
  return calls;
}

test('parses JSON responses, sends PUT payloads without reading bodies, and rejects non-JSON OK answers', async () => {
  answer(200, JSON.stringify({ total: 3 }), json);
  assert.deepEqual(await request('https://api.test/x'), { total: 3 });

  let seen;
  globalThis.fetch = async (url, init) => {
    seen = { url, method: init.method, type: init.headers['Content-Type'], body: init.body };
    return new Response('not json', { status: 200 });
  };
  await requestNoContent('https://api.test/nostr', { method: 'PUT', json: { kind: 1 } });
  assert.deepEqual(seen, { url: 'https://api.test/nostr', method: 'PUT', type: 'application/json', body: '{"kind":1}' });

  answer(200, '<!doctype html><title>app</title>', { 'content-type': 'text/html', 'x-request-id': '5' });
  const badOk = await failure(request('https://api.test/x'));
  assert.equal(badOk.kind, 'invalid_response');
  assert.equal(badOk.message, 'The observer sent an answer this page could not read (ref 5)');
  assert.equal(badOk.retryable, false);
});

test('sanitizes HTTP error bodies, validates JSON errors, and adds request refs only on 5xx', async () => {
  answer(404, JSON.stringify({ error: 'Federation has no Wallet v1 module' }), { ...json, 'x-request-id': '42' });
  const rejected = await failure(request('https://api.test/x'));
  assert.ok(rejected instanceof ApiError);
  assert.equal(rejected.kind, 'http');
  assert.equal(rejected.status, 404);
  assert.equal(rejected.requestId, '42');
  assert.equal(rejected.message, 'Federation has no Wallet v1 module');
  assert.equal(rejected.retryable, false);

  answer(500, JSON.stringify({ error: 'Internal server error' }), { ...json, 'x-request-id': '7' });
  const fault = await failure(request('https://api.test/x'));
  assert.equal(fault.message, 'Internal server error (ref 7)');
  assert.equal(fault.retryable, true);

  answer(502, '<html><body><h1>502 Bad Gateway</h1></body></html>', { 'content-type': 'text/html' });
  const proxy = await failure(request('https://api.test/x'));
  assert.equal(proxy.message, 'The observer is busy or restarting, try again in a moment');
  assert.equal(proxy.retryable, true);

  answer(503, 'Server is busy', { 'content-type': 'text/plain', 'x-request-id': '9' });
  assert.equal((await failure(request('https://api.test/x'))).message, 'The observer is busy or restarting, try again in a moment (ref 9)');

  answer(504, 'Request timed out', { 'content-type': 'text/plain' });
  assert.equal((await failure(request('https://api.test/x'))).message, 'The observer did not answer in time');

  answer(400, JSON.stringify({ error: 42 }), json);
  assert.equal((await failure(request('https://api.test/x'))).message, 'The observer rejected the request (HTTP 400)');

  answer(400, JSON.stringify({ error: 'x'.repeat(301) }), json);
  assert.equal((await failure(request('https://api.test/x'))).message, 'The observer rejected the request (HTTP 400)');

  answer(429, '', json);
  const limited = await failure(request('https://api.test/x'));
  assert.equal(limited.message, 'Too many requests, try again in a moment');
  assert.equal(limited.retryable, true);
});

test('maps network errors, timeouts (including stream reads), and broken error streams to safe errors', async () => {
  globalThis.fetch = async () => {
    throw new TypeError('Failed to fetch');
  };
  const netErr = await failure(request('https://api.test/x'));
  assert.equal(netErr.kind, 'network');
  assert.equal(netErr.message, 'Could not reach the observer');
  assert.equal(netErr.status, null);
  assert.equal(netErr.retryable, true);

  hang();
  const headerTimeout = await failure(request('https://api.test/x', { timeoutMs: 10 }));
  assert.equal(headerTimeout.kind, 'timeout');
  assert.equal(headerTimeout.message, 'The observer did not answer in time');
  assert.equal(headerTimeout.retryable, true);

  globalThis.fetch = async (_url, init) => {
    const body = new ReadableStream({
      start(controller) {
        controller.enqueue(new TextEncoder().encode('{"partial":'));
        init.signal.addEventListener('abort', () => controller.error(new DOMException('aborted', 'AbortError')));
      },
    });
    return new Response(body, { status: 200, headers: json });
  };
  assert.equal((await failure(request('https://api.test/x', { timeoutMs: 10 }))).kind, 'timeout');

  hangingErrorBody(500);
  assert.equal((await failure(request('https://api.test/x', { timeoutMs: 10 }))).kind, 'timeout');

  globalThis.fetch = async () => {
    const body = new ReadableStream({ start(controller) { controller.error(new TypeError('connection reset')); } });
    return new Response(body, { status: 503, headers: json });
  };
  const brokenErr = await failure(request('https://api.test/x'));
  assert.equal(brokenErr.kind, 'http');
  assert.equal(brokenErr.message, 'The observer is busy or restarting, try again in a moment');
});

test('preserves caller AbortError cancellations before fetch, in flight, and while reading an error body', async () => {
  hang();
  const controller = new AbortController();
  const pending = request('https://api.test/x', { signal: controller.signal });
  controller.abort();
  const inFlight = await failure(pending);
  assert.ok(!(inFlight instanceof ApiError));
  assert.equal(inFlight.name, 'AbortError');

  let sent = false;
  globalThis.fetch = async () => {
    sent = true;
    return new Response('{}');
  };
  assert.equal((await failure(request('https://api.test/x', { signal: controller.signal }))).name, 'AbortError');
  assert.equal(sent, false);

  hangingErrorBody(500);
  const bodyCancelController = new AbortController();
  const errBodyPending = request('https://api.test/x', { signal: bodyCancelController.signal });
  setTimeout(() => bodyCancelController.abort(), 10);
  const bodyAbort = await failure(errBodyPending);
  assert.ok(!(bodyAbort instanceof ApiError));
  assert.equal(bodyAbort.name, 'AbortError');
});

test('shared GETs deduplicate live requests, evict failures, and expire after TTL', async () => {
  const sharedCalls = counted(200, JSON.stringify({ id: 1 }));
  share('https://api.test/shared', 10_000);
  assert.deepEqual(await request('https://api.test/shared'), { id: 1 });
  assert.deepEqual(await requestShared('https://api.test/shared', 10_000), { id: 1 });
  assert.equal(sharedCalls.count, 1);
  await request('https://api.test/other');
  assert.equal(sharedCalls.count, 2);

  const failingCalls = counted(503, 'busy');
  await failure(share('https://api.test/failing', 10_000));
  await failure(request('https://api.test/failing'));
  assert.equal(failingCalls.count, 2);

  const expiringCalls = counted(200, '{}');
  await share('https://api.test/expiring', 0);
  await request('https://api.test/expiring');
  assert.equal(expiringCalls.count, 2);
});

test('aborting one shared reader keeps the response for others, and fresh bypasses cache', async () => {
  const calls = counted(200, JSON.stringify({ id: 2 }));
  const controller = new AbortController();
  const aborted = requestShared('https://api.test/readers', 10_000, controller.signal);
  controller.abort();
  await failure(aborted);
  assert.deepEqual(await requestShared('https://api.test/readers', 10_000), { id: 2 });
  assert.deepEqual(await request('https://api.test/readers'), { id: 2 });
  assert.equal(calls.count, 1);

  const answers = [{ health: 'offline' }, { health: 'online' }];
  let recheckCalls = 0;
  globalThis.fetch = async () => new Response(JSON.stringify(answers[recheckCalls++]), { status: 200, headers: json });
  await share('https://api.test/recheck', 10_000);
  assert.deepEqual(await request('https://api.test/recheck', { fresh: true }), { health: 'online' });
  assert.equal(recheckCalls, 2);
  assert.deepEqual(await request('https://api.test/recheck'), { health: 'offline' });
  assert.equal(recheckCalls, 2);
});

test('a federation path is read for prefetching, and an undecodable id is skipped', () => {
  assert.deepEqual(federationRoute('/federations/abc%20def/Gateways/'), { id: 'abc def', tab: 'gateways' });
  assert.deepEqual(federationRoute('/federations/abc'), { id: 'abc', tab: '' });
  assert.equal(federationRoute('/federations/%E0%A4%A'), null);
  assert.equal(federationRoute('/manifold/guardians'), null);
});
