'use strict';
// A page view never gets an empty or tiny area (src/page-bounds.js).
const test = require('node:test');
const assert = require('node:assert/strict');
const { pageBounds, usableArea, emptyArea, DEFAULT_PAGE_BOUNDS, MIN_PAGE_WIDTH, MIN_PAGE_HEIGHT } = require('../src/page-bounds.js');

test('no area yet: the default size, never 0x0', () => {
  assert.deepEqual(pageBounds(null, null), { x: 0, y: 0, width: 1280, height: 800 });
  assert.deepEqual(pageBounds(undefined, undefined), { ...DEFAULT_PAGE_BOUNDS });
});

test('an empty area keeps the last usable size, at the asked origin', () => {
  const last = { x: 0, y: 40, width: 1440, height: 860 };
  // the reproduced crashes: 0x0, 1280x0 (and a height of 0 under a bar)
  assert.deepEqual(pageBounds({ x: 0, y: 0, width: 0, height: 0 }, last), { x: 0, y: 0, width: 1440, height: 860 });
  assert.deepEqual(pageBounds({ x: 0, y: 52, width: 1280, height: 0 }, last), { x: 0, y: 52, width: 1440, height: 860 });
  assert.deepEqual(pageBounds({ x: 0, y: 0, width: -5, height: 300 }, null), { x: 0, y: 0, width: 1280, height: 800 });
  assert.deepEqual(pageBounds({ x: 0, y: 0, width: NaN, height: 300 }, null), { x: 0, y: 0, width: 1280, height: 800 });
  // a remembered size that is itself unusable is never used
  assert.deepEqual(pageBounds({ x: 0, y: 0, width: 0, height: 0 }, { x: 0, y: 0, width: 1, height: 900 }), { x: 0, y: 0, width: 1280, height: 800 });
});

test('a small but real area is raised to the minimum on each side', () => {
  // the reproduced 1x900
  assert.deepEqual(pageBounds({ x: 0, y: 0, width: 1, height: 900 }, null), { x: 0, y: 0, width: MIN_PAGE_WIDTH, height: 900 });
  assert.deepEqual(pageBounds({ x: 3, y: 4, width: 600, height: 12 }, null), { x: 3, y: 4, width: 600, height: MIN_PAGE_HEIGHT });
});

test('a usable area is used as it is (rounded)', () => {
  assert.deepEqual(pageBounds({ x: 0, y: 52.4, width: 1200.6, height: 748 }, null), { x: 0, y: 52, width: 1201, height: 748 });
  assert.deepEqual(pageBounds({ x: 0, y: 0, width: MIN_PAGE_WIDTH, height: MIN_PAGE_HEIGHT }, null), { x: 0, y: 0, width: MIN_PAGE_WIDTH, height: MIN_PAGE_HEIGHT });
});

test('usable and empty areas', () => {
  assert.equal(usableArea({ x: 0, y: 0, width: 1280, height: 800 }), true);
  assert.equal(usableArea({ x: 0, y: 0, width: 319, height: 800 }), false);
  assert.equal(usableArea(null), false);
  assert.equal(emptyArea({ x: 0, y: 0, width: 1280, height: 0 }), true);
  assert.equal(emptyArea({ x: 0, y: 0, width: 1, height: 1 }), false);
});
