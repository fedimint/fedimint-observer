import assert from 'node:assert/strict';
import { test } from 'node:test';

const { formatSats, httpsLink, isConfirmed, signerNames, signerSummary } = await import('../src/utils/closure.ts');

test('a closure statement is confirmed once the threshold of guardians signed it', () => {
  assert.equal(isConfirmed({ signers: [0, 2, 3], threshold: 3 }), true);
  assert.equal(isConfirmed({ signers: [0, 2], threshold: 3 }), false);
  assert.equal(isConfirmed({ signers: [0], threshold: 1 }), true);

  assert.equal(signerSummary({ signers: [0, 2, 3], total: 4 }), 'Signed by 3 of 4 guardians');
  assert.equal(signerNames([0, 2, 3]), 'Guardians 0, 2, 3');
  assert.equal(signerNames([1]), 'Guardian 1');
});

test('only plain https links from a closure statement are opened', () => {
  assert.equal(httpsLink('https://example.org/receipt'), 'https://example.org/receipt');
  assert.equal(httpsLink('http://example.org/receipt'), null);
  assert.equal(httpsLink('javascript:alert(1)'), null);
  assert.equal(httpsLink('https://user:pass@example.org/'), null);
  assert.equal(httpsLink('example.org'), null);
  assert.equal(httpsLink(''), null);
  assert.equal(httpsLink(null), null);
});

test('donation amounts are written out in sats', () => {
  assert.equal(formatSats(1_250_000), '1,250,000 sats');
  assert.equal(formatSats(1), '1 sat');
  assert.equal(formatSats(0), '0 sats');
});
