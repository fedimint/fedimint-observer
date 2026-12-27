import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';
import { FEDERATION_HELP } from '../src/features/help/lib/federationTopics.ts';
import { GATEWAY_HELP, GATEWAY_V2_HELP } from '../src/features/help/lib/gatewayTopics.ts';
import { GUARDIAN_HELP } from '../src/features/help/lib/guardianTopics.ts';
import { HOME_HELP } from '../src/features/help/lib/homeTopics.ts';
import { DOCS, termOf } from '../src/features/help/lib/topic.ts';
import { cardInsets, cardMaxHeight, fitsRoom, goesBeside, placeTourCard, scrollDelta, sheetMaxHeight, spotlightBox, usesSheet } from '../src/features/help/lib/tourGeometry.ts';
import { tourForPath } from '../src/features/help/lib/tourRoutes.ts';
import { keepStep, stepBeside, TOURS } from '../src/features/help/lib/tours.ts';
import { linePoints } from '../src/features/reliability/lib/chartTheme.ts';
import { figureFocus } from '../src/utils/figureFocus.ts';
import { placePopover } from '../src/utils/popoverPosition.ts';

const TOPICS = [HOME_HELP, FEDERATION_HELP, GUARDIAN_HELP, GATEWAY_HELP, GATEWAY_V2_HELP].flatMap(Object.values);
const VIEWPORT = { width: 1200, height: 800 };
const box = (left, top, width, height) => ({ left, top, width, height });

test('every help topic is complete, static text that never tells people to hover', () => {
  for (const topic of TOPICS) {
    const texts = [...topic.body, ...(topic.terms ?? []).map((term) => term.text)];
    assert.ok(topic.title.length > 0 && topic.body.length > 0, topic.title);
    for (const text of texts) {
      assert.match(text, /^["A-Z]/, `${topic.title}: ${text}`);
      assert.match(text, /[.?]$/, `${topic.title}: ${text}`);
      assert.doesNotMatch(text, /\bhover/i, `${topic.title}: ${text}`);
    }
    for (const term of topic.terms ?? []) assert.ok(term.term.length > 0, topic.title);
    assert.equal(new Set((topic.terms ?? []).map((term) => term.term)).size, (topic.terms ?? []).length, topic.title);
  }
});

test('help links are the known fedimint.org pages over https', () => {
  const known = new Set(Object.values(DOCS).map((link) => link.href));
  for (const { href } of Object.values(DOCS)) assert.match(href, /^https:\/\/fedimint\.org\/[a-z/-]+$/);
  for (const topic of TOPICS) if (topic.link) assert.ok(known.has(topic.link.href), topic.title);
});

test('termOf reuses a topic\'s first paragraph under its own or a given name', () => {
  assert.deepEqual(termOf(GUARDIAN_HELP.latency), { term: 'Latency', text: GUARDIAN_HELP.latency.body[0] });
  assert.equal(termOf(GATEWAY_HELP.trust, 'Vetted').term, 'Vetted');
  assert.ok(GUARDIAN_HELP.table.terms.some((term) => term.text === GUARDIAN_HELP.session.body[0]));
});

test('each tour uses registered topics and names each target only once', () => {
  for (const [id, steps] of Object.entries(TOURS)) {
    assert.ok(steps.length >= 4, id);
    assert.equal(new Set(steps.map((step) => step.target)).size, steps.length, id);
    for (const step of steps) {
      assert.ok(TOPICS.includes(step.topic), `${id}: ${step.target}`);
      assert.match(step.target, /^[a-z0-9-]+$/);
    }
  }
});

const COMPONENTS = readdirSync('src', { recursive: true })
  .filter((file) => file.endsWith('.tsx') && !file.includes('features/help/'))
  .map((file) => [file, readFileSync(`src/${file}`, 'utf8')]);

/** A JSX tag's name and props, without what is nested inside their braces */
function ownProps(tag) {
  let depth = 0;
  let props = '';
  for (const char of tag) {
    if (char === '}') depth -= 1;
    if (depth === 0) props += char;
    if (char === '{') depth += 1;
    if (char === '>' && depth === 0) break;
  }
  return props;
}

test('every metric tile and titled card on the home, federation and gateway pages has help, and every topic is used', () => {
  const missing = COMPONENTS.filter(([file]) => !/manifold/i.test(file)).flatMap(([file, source]) =>
    source.split(/<(?=(?:StatTile|Kpi|CardHeader)\s)/).slice(1)
      .map(ownProps)
      .filter((props) => !/\shelp=/.test(props) && !props.includes('title="Federation"'))
      .map((props) => `${file}: ${props}`));
  assert.deepEqual(missing, []);
  const source = COMPONENTS.map(([, text]) => text).join('\n');
  for (const [group, topics] of Object.entries({ HOME_HELP, FEDERATION_HELP, GUARDIAN_HELP, GATEWAY_HELP, GATEWAY_V2_HELP })) {
    for (const key of Object.keys(topics)) assert.match(source, new RegExp(`\\b${group}\\.${key}\\b`), `${group}.${key}`);
  }
});

test('each tour target is named in exactly one component\'s source', () => {
  const source = COMPONENTS.map(([, text]) => text).join('\n');
  for (const { target } of Object.values(TOURS).flat()) assert.equal(source.split(`'${target}'`).length + source.split(`"${target}"`).length - 2, 1, target);
});

test('a tour keeps its step while other steps come and go, and moves on in order when it loses it', () => {
  const [a, b, c, d] = ['a', 'b', 'c', 'd'].map((target) => ({ target, topic: HOME_HELP.name }));
  const order = [a, b, c, d];
  assert.equal(keepStep(order, [a, b, c], c), c);
  assert.equal(keepStep(order, [c], c), c);
  assert.equal(keepStep(order, [c, d], b), c);
  assert.equal(keepStep(order, [a, b], d), b);
  assert.equal(keepStep(order, [b, d], undefined), b);
  assert.equal(keepStep(order, [], a), undefined);
  assert.equal(stepBeside(order, [a, b, c, d], b, 1), c);
  assert.equal(stepBeside(order, [a, b, d], b, 1), d);
  assert.equal(stepBeside(order, [a, b], b, 1), undefined);
  assert.equal(stepBeside(order, [a, c, d], c, -1), a);
});

test('narrow screens get a sheet, and it leaves a band of the page visible under the header', () => {
  assert.deepEqual([[375, 667], [639, 360], [640, 360], [1280, 900]].map(([width, height]) => usesSheet({ width, height })), [true, true, false, false]);
  for (const height of [320, 480, 568, 667, 900]) {
    const sheet = sheetMaxHeight(height, 56);
    assert.ok(sheet >= 176 && height - 12 - sheet - 56 >= 70, `${height}: ${sheet}`);
  }
});

test('tourForPath offers a tour on the home, federation and gateway pages only', () => {
  assert.equal(tourForPath('/'), 'home');
  assert.equal(tourForPath('/federations/abc'), 'federation');
  assert.equal(tourForPath('/federations/abc/'), 'federation');
  assert.equal(tourForPath('/federations/abc/guardians'), 'federation');
  assert.equal(tourForPath('/federations/abc/Reliability'), 'federation');
  assert.equal(tourForPath('/federations/abc/gateways'), 'gateways');
  assert.equal(tourForPath('/federations/abc/gateways/v2'), 'gatewaysV2');
  for (const path of ['/activity', '/nostr', '/manifold/guardians', '/federations', '/federations/abc/unknown', '/federations/abc/gateways/v3']) {
    assert.equal(tourForPath(path), null, path);
  }
});

test('placePopover opens below, flips above when only that fits, and stays inside the viewport', () => {
  const size = { width: 280, height: 120 };
  assert.deepEqual(placePopover(box(590, 100, 20, 20), size, VIEWPORT), { left: 460, top: 128, side: 'bottom', arrow: 140, maxHeight: 660 });

  const above = placePopover(box(590, 760, 20, 20), size, VIEWPORT);
  assert.equal(above.side, 'top');
  assert.equal(above.top, 760 - 8 - 120);

  const leftEdge = placePopover(box(4, 100, 20, 20), size, VIEWPORT);
  assert.equal(leftEdge.left, 12);
  assert.equal(leftEdge.arrow, 14);
  const rightEdge = placePopover(box(1170, 100, 20, 20), size, VIEWPORT);
  assert.equal(rightEdge.left, 1200 - 12 - 280);
  assert.equal(rightEdge.arrow, 280 - 14);

  const cramped = placePopover(box(100, 60, 20, 20), { width: 280, height: 400 }, { width: 320, height: 300 });
  assert.equal(cramped.side, 'bottom');
  assert.equal(cramped.left, 12);
  assert.ok(placePopover(box(100, 200, 20, 20), { width: 280, height: 400 }, { width: 320, height: 300 }).top >= 12);
});

test('placePopover fits a short screen: it stays on screen and scrolls past the height it is given', () => {
  const popover = { width: 280, height: 400 };
  for (const viewport of [{ width: 740, height: 360 }, { width: 320, height: 256 }, { width: 640, height: 140 }]) {
    for (let top = 0; top <= viewport.height - 20; top += 5) {
      const placed = placePopover(box(100, top, 20, 20), popover, viewport);
      const height = Math.min(popover.height, placed.maxHeight);
      assert.ok(placed.top >= 12, `${viewport.height}/${top}: top ${placed.top}`);
      assert.ok(placed.top + height <= viewport.height - 12, `${viewport.height}/${top}: bottom ${placed.top + height}`);
      assert.ok(height >= Math.min(160, viewport.height - 24), `${viewport.height}/${top}: height ${height}`);
    }
  }
});

test('placeTourCard fits a short screen whichever side it picks', () => {
  const card = { width: 352, height: 420 };
  for (const viewport of [{ width: 844, height: 390 }, { width: 740, height: 360 }, { width: 700, height: 200 }]) {
    for (const target of [box(20, 80, 300, 60), box(420, 80, 300, 60), box(0, 64, viewport.width, 300), box(20, 80, 100, 900)]) {
      const placed = placeTourCard(target, card, viewport, 64);
      const height = Math.min(card.height, placed.maxHeight);
      assert.ok(placed.top >= 12, `${viewport.height} ${placed.side}: top ${placed.top}`);
      assert.ok(placed.top + height <= viewport.height - 12, `${viewport.height} ${placed.side}: bottom ${placed.top + height}`);
      assert.ok(height >= Math.min(240, viewport.height - 24), `${viewport.height} ${placed.side}: height ${height}`);
    }
  }
});

test('placeTourCard tries below, above, right and left of the target before the corner', () => {
  const card = { width: 330, height: 220 };
  assert.deepEqual(placeTourCard(box(400, 100, 300, 80), card, VIEWPORT), { left: 385, arrow: 165, top: 194, side: 'bottom', maxHeight: 776 });
  assert.equal(placeTourCard(box(400, 600, 300, 150), card, VIEWPORT).side, 'top');
  assert.equal(placeTourCard(box(100, 100, 300, 690), card, VIEWPORT, 64).side, 'right');
  assert.equal(placeTourCard(box(800, 100, 390, 690), card, VIEWPORT, 64).side, 'left');
  assert.deepEqual(placeTourCard(box(0, 64, 1200, 736), card, VIEWPORT, 64), { left: 858, top: 568, side: 'corner', arrow: null, maxHeight: 712 });

  const edge = placeTourCard(box(0, 100, 40, 40), card, VIEWPORT);
  assert.equal(edge.left, 12);
  assert.equal(edge.arrow, 18);
  const beside = placeTourCard(box(100, 70, 300, 720), card, VIEWPORT, 64);
  assert.equal(beside.top, 320);
  assert.ok(placeTourCard(box(100, 70, 300, 720), card, VIEWPORT, 400).top >= 412);
});

test('scrollDelta leaves a visible target alone, centres a hidden one and top-aligns a tall one', () => {
  const insets = { top: 80, bottom: 16 };
  assert.equal(scrollDelta(box(0, 100, 300, 200), 800, insets), 0);
  assert.equal(scrollDelta(box(0, 900, 300, 200), 800, insets), 900 - (80 + (704 - 200) / 2));
  assert.equal(scrollDelta(box(0, 20, 300, 200), 800, insets), 20 - 332);
  assert.equal(scrollDelta(box(0, 500, 300, 900), 800, insets), 420);
  assert.equal(scrollDelta(box(0, 500, 300, 904), 800, insets, 0.5), 520);
  assert.equal(scrollDelta(box(0, 300, 300, 200), 800, { top: 72, bottom: 400 }), 300 - (72 + (328 - 200) / 2));
});

test('goesBeside puts the card beside a target that leaves room, or that is too tall for a short screen', () => {
  const beside = (target, smallest, width, height) => goesBeside(target, smallest, 330, { width, height }, height - 106);
  assert.equal(beside(box(362, 0, 500, 250), box(362, 0, 500, 250), 862, 700), true);
  assert.equal(beside(box(361, 0, 500, 250), box(361, 0, 500, 250), 861, 700), false);
  assert.equal(beside(box(20, 0, 500, 250), box(20, 0, 500, 250), 882, 700), true);
  assert.equal(beside(box(20, 0, 700, 900), box(20, 0, 700, 900), 740, 480), false);
  assert.equal(beside(box(20, 0, 700, 250), box(20, 100, 700, 78), 740, 360), false);
  assert.equal(beside(box(20, 0, 700, 250), box(20, 100, 700, 79), 740, 360), true);
});

test('cardInsets keeps the card off the side of the target that shows more', () => {
  const card = { width: 330, height: 200 };
  assert.deepEqual(cardInsets(box(20, 0, 700, 90), card, 740, false), { bottom: 226 });
  assert.deepEqual(cardInsets(box(20, 0, 300, 90), card, 740, true), {});
  assert.deepEqual(cardInsets(box(20, 0, 700, 90), card, 740, true), { right: 356 });
  assert.deepEqual(cardInsets(box(330, 0, 300, 90), card, 660, true), { left: 356 });
});

test('cardMaxHeight gives the card what the target leaves free, or half of the room', () => {
  assert.equal(cardMaxHeight(600, 100), 500);
  assert.equal(cardMaxHeight(600, 450), 300);
  assert.equal(cardMaxHeight(300, 450), 176);
});

test('the step card never covers the spotlight, whatever the screen, the target and the scroll position', () => {
  const headerBottom = 56;
  for (const viewport of [[640, 360], [740, 360], [844, 390], [640, 480], [768, 600], [1024, 680], [1440, 900]].map(([width, height]) => ({ width, height }))) {
    const room = viewport.height - headerBottom - 48;
    for (const [left, width] of [[16, viewport.width - 32], [16, 280], [viewport.width - 296, 280], [250, 290], [-40, viewport.width + 200]]) {
      for (const height of [30, 110, 240, 480, 2000]) {
        for (const text of [150, 320, 700]) {
          for (let top = -height - 50; top <= viewport.height + 50; top += 35) {
            const target = box(left, top, width, height);
            const beside = goesBeside(target, target, 330, viewport, room);
            const card = { width: beside ? 330 : 600, height: beside ? text : Math.min(text, cardMaxHeight(room, height)) };
            const spot = spotlightBox(target, viewport, { top: headerBottom, ...cardInsets(target, card, viewport.width, beside) });
            const placed = placeTourCard(spot, card, viewport, headerBottom);
            const cardHeight = Math.min(card.height, placed.maxHeight);
            const apart = placed.left >= spot.left + spot.width || placed.left + card.width <= spot.left
              || placed.top >= spot.top + spot.height || placed.top + cardHeight <= spot.top;
            const inside = placed.left >= 12 && placed.left + card.width <= viewport.width - 12 && placed.top >= 12 && placed.top + cardHeight <= viewport.height - 12;
            const shown = spot.width >= Math.min(width, 180);
            assert.ok(apart && inside && shown && placed.side !== 'corner', JSON.stringify({ viewport, target, card, spot, placed }));
          }
        }
      }
    }
  }
});

test('fitsRoom tells a card that shows whole from one whose figure needs the spotlight', () => {
  const sheet = { top: 72, bottom: 188 };
  assert.equal(fitsRoom(box(0, 900, 300, 60), 320, sheet), true);
  assert.equal(fitsRoom(box(0, 0, 300, 61), 320, sheet), false);
  assert.equal(fitsRoom(box(0, 0, 300, 400), 900, { top: 72, bottom: 16 }), true);
});

test('spotlightBox pads the target and stays between the insets', () => {
  assert.deepEqual(spotlightBox(box(100, 100, 200, 50), VIEWPORT), box(94, 94, 212, 62));
  assert.deepEqual(spotlightBox(box(-20, -10, 2000, 100), VIEWPORT), box(0, 0, 1200, 96));
  assert.deepEqual(spotlightBox(box(100, 900, 200, 50), VIEWPORT), box(94, 800, 212, 0));
  assert.deepEqual(spotlightBox(box(100, -200, 200, 400), VIEWPORT, { top: 56 }), box(94, 56, 212, 150));
  assert.deepEqual(spotlightBox(box(100, 100, 900, 600), VIEWPORT, { bottom: 300, right: 400 }), box(94, 94, 706, 406));
  assert.deepEqual(spotlightBox(box(100, 100, 900, 600), VIEWPORT, { left: 400 }), box(400, 94, 606, 612));
});

test('figureFocus shows the typical measurement, not a lone peak or a gap', () => {
  const plot = { top: 12, height: 160, of: 200 };
  assert.equal(figureFocus([null, 20, 20, 20, null, 1000], 1000, plot), 0.844);
  assert.equal(figureFocus([100, 100], 100, plot), 0.06);
  assert.equal(figureFocus([0, 0], 0, plot), 0.86);
  assert.equal(figureFocus([null], 100, plot), 0);
});

test('linePoints marks only a measurement that stands alone between gaps', () => {
  const dot = (value) => ({ value, itemStyle: { opacity: 1 } });
  assert.deepEqual(linePoints([5, null, 7, 8, null, 9]), [dot(5), null, 7, 8, null, dot(9)]);
});
