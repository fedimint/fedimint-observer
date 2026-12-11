import assert from 'node:assert/strict';
import { test } from 'node:test';
import { PageRequests } from '../src/utils/pageRequests.ts';
import { pageItems } from '../src/utils/pagination.ts';
import { initialPagedList, pagedListReducer, requestedCursors, shownPageNumber } from '../src/utils/pagedList.ts';

const deferred = () => {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
};

test('refresh racing pagination preserves the page boundary in either arrival order', async () => {
  for (const olderFirst of [false, true]) {
    const gate = new PageRequests();
    let page = Array.from({ length: 20 }, (_, i) => 100 - i);
    const origin = page;
    const refresh = deferred();
    const older = deferred();
    const refreshGeneration = gate.refresh();
    const refreshing = refresh.promise.then((next) => {
      if (gate.acceptsRefresh(refreshGeneration)) page = next;
    });
    const generation = gate.beginPage();
    assert.equal(gate.refresh(), null, 'pause starts before pagination resolves');
    const paging = older.promise.then((next) => {
      if (gate.finishPage(generation, true)) page = [...origin, ...next];
    });
    const finishRefresh = async () => { refresh.resolve(Array.from({ length: 20 }, (_, i) => 101 - i)); await refreshing; };
    const finishPage = async () => { older.resolve(Array.from({ length: 20 }, (_, i) => 80 - i)); await paging; };
    if (olderFirst) { await finishPage(); await finishRefresh(); }
    else { await finishRefresh(); await finishPage(); }
    assert.deepEqual(page, Array.from({ length: 40 }, (_, i) => 100 - i));
    assert.equal(gate.refresh(), null);
    gate.reset();
    assert.notEqual(gate.refresh(), null, 'show latest resumes refresh');
  }
});

test('failed pagination resumes refresh and invalidates the older refresh response', async () => {
  const gate = new PageRequests();
  const refreshGeneration = gate.refresh();
  const generation = gate.beginPage();
  const older = deferred();
  const paging = older.promise.catch(() => gate.finishPage(generation, false));
  older.reject(new Error('temporary failure'));
  assert.equal(await paging, true);
  assert.equal(gate.acceptsRefresh(refreshGeneration), false);
  assert.equal(gate.acceptsRefresh(gate.refresh()), true);
});

test('changing page generation discards an outstanding pagination response', () => {
  const gate = new PageRequests();
  const generation = gate.beginPage();
  gate.reset();
  const newer = gate.beginPage();
  assert.equal(gate.finishPage(generation, true), false);
  assert.equal(gate.refresh(), null);
  assert.equal(gate.finishPage(newer, false), true);
  assert.notEqual(gate.refresh(), null);
});

test('numbered pagination shows the ends and the neighbours of the current page', () => {
  assert.deepEqual(pageItems(1, 1), [1]);
  assert.deepEqual(pageItems(2, 3), [1, 2, 3]);
  assert.deepEqual(pageItems(5, 10), [1, 'gap', 4, 5, 6, 'gap', 10]);
  assert.deepEqual(pageItems(1, 10), [1, 2, 'gap', 10]);
  assert.deepEqual(pageItems(10, 10), [1, 'gap', 9, 10]);
});

const step = (state, ...actions) => actions.reduce(pagedListReducer, state);
const loaded = (state, data) => ({ type: 'loaded', key: state.key, cursors: requestedCursors(state), data });
const failed = (state) => ({ type: 'failed', key: state.key, cursors: requestedCursors(state) });

test('Next and Previous change the shown page number only once the target page loads', () => {
  let s = step(initialPagedList('q'));
  s = step(s, loaded(s, 'p1'));
  assert.equal(step(s, { type: 'previous' }), s);

  s = step(s, { type: 'next', cursor: 'c2' });
  assert.equal(shownPageNumber(s), 1);
  assert.equal(s.data, 'p1');
  assert.deepEqual(requestedCursors(s), ['c2']);
  assert.equal(step(s, { type: 'previous' }).pending, null, 'Previous on page 1 drops pending navigation');

  s = step(s, { type: 'next', cursor: 'c2' });
  s = step(s, loaded(s, 'p2'), { type: 'next', cursor: 'c3' });
  s = step(s, loaded(s, 'p3'));
  assert.equal(shownPageNumber(s), 3);

  s = step(s, { type: 'previous' });
  assert.equal(shownPageNumber(s), 3);
  assert.deepEqual(requestedCursors(s), ['c2']);
  s = step(s, loaded(s, 'p2 again'));
  assert.equal(shownPageNumber(s), 2);
});

test('failed Next lets Next or Retry re-request that page while refresh reloads the shown page', () => {
  let s = step(initialPagedList('q'));
  s = step(s, loaded(s, 'p1'), { type: 'next', cursor: 'c2' });
  const firstAttempt = s.attempt;
  s = step(s, failed(s));
  assert.equal(shownPageNumber(s), 1);
  assert.equal(s.pending, null);
  assert.equal(s.attempt, firstAttempt);

  s = step(s, { type: 'refresh' });
  assert.deepEqual(requestedCursors(s), []);
  s = step(s, loaded(s, 'p1 refreshed'));
  assert.equal(s.data, 'p1 refreshed');
  assert.equal(shownPageNumber(s), 1);

  s = step(s, { type: 'next', cursor: 'c2' });
  const failedAttempt = s.attempt;
  s = step(s, failed(s), { type: 'next', cursor: 'c2' });
  assert.deepEqual(requestedCursors(s), ['c2']);
  assert.notEqual(s.attempt, failedAttempt);

  s = step(s, failed(s), { type: 'retry' });
  assert.deepEqual(requestedCursors(s), ['c2']);
  assert.deepEqual(s.pending, ['c2']);
  s = step(s, loaded(s, 'p2'));
  assert.equal(shownPageNumber(s), 2);

  s = step(s, { type: 'next', cursor: 'c3' });
  s = step(s, failed(s), { type: 'refresh' });
  assert.deepEqual(requestedCursors(s), ['c2']);
  s = step(s, loaded(s, 'p2 refreshed'));
  assert.equal(shownPageNumber(s), 2);
});

test('refresh replaces the shown page in place and ignores a failed refresh', () => {
  let s = step(initialPagedList('q'));
  s = step(s, loaded(s, 'p1'), { type: 'next', cursor: 'c2' });
  s = step(s, loaded(s, 'p2'));
  const before = requestedCursors(s);
  s = step(s, loaded(s, 'p2 refreshed'));
  assert.equal(s.data, 'p2 refreshed');
  assert.equal(shownPageNumber(s), 2);
  assert.equal(requestedCursors(s), before);

  s = step(s, { type: 'refresh' });
  assert.equal(step(s, failed(s)), s);
});

test('query changes return to page 1 and stale loaded or failed responses are ignored', () => {
  let s = step(initialPagedList('q1'));
  s = step(s, loaded(s, 'q1 p1'), { type: 'next', cursor: 'c2' });
  const staleLoaded = loaded(s, 'q1 p2');
  const staleFailed = failed(s);

  s = step(s, { type: 'previous' });
  s = step(s, staleLoaded);
  assert.equal(shownPageNumber(s), 1);
  assert.equal(s.data, 'q1 p1');

  s = step(s, { type: 'next', cursor: 'c2' });
  const fromOldQuery = loaded(s, 'q1 p2');
  s = step(s, { type: 'query', key: 'q2' });
  assert.equal(shownPageNumber(s), 1);
  assert.deepEqual(requestedCursors(s), []);
  assert.equal(step(s, fromOldQuery), s);
  assert.equal(step(s, staleFailed), s);
  s = step(s, loaded(s, 'q2 p1'), { type: 'next', cursor: 'c2' });
  assert.deepEqual(s.pending, ['c2']);
  assert.equal(step(s, staleFailed), s);
  s = step(s, loaded(s, 'q2 p2'));
  assert.equal(s.data, 'q2 p2');
  assert.equal(shownPageNumber(s), 2);
});
