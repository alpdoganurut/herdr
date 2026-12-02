'use strict';
// The dock's core: binding a placement to its terminal window, following moves, hiding,
// z-order upkeep and what it reports to herdr (pure: fake samples, fake clock).
const test = require('node:test');
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const { DockCore, DockController, KeyboardCarry, KeyboardMark, KEYBOARD_GRACE_MS, LEAVE_GRACE_MS, KEY_HOLD_MS, SETTLE_MS, RESETTLE_MS, FRONT_SETTLE_MS, PAIR_MS, NO_WINDOW, NOT_MAC, CONFIG_PENDING, CONFIG_FOLLOW_MS, FRONT_TIMEOUT_MS, geometryKey, activatedPid, pairStatus } = require('../src/dock/dock.js');
const { chooseTarget, anyDockPlacement } = require('../src/dock/placements.js');
const { REASONS } = require('../src/dock/geometry.js');

const GHOSTTY = 700;
// A 120x36 Ghostty window at (100, 200): frame 968x652, extent 1928x1240, cell 16x34.
const win = (num, x = 100, y = 200, extra = {}) => ({ num, pid: GHOSTTY, x, y, w: 968, h: 652, ...extra });
const placement = (id, extra = {}) => ({
  placement: {
    id,
    kind: 'side',
    tab_id: 'w1:t1',
    area: { x: 67, y: 1, width: 53, height: 35 },
    grid: { cols: 120, rows: 36 },
    cell_px: { width: 16, height: 34 },
    extent_px: { width: 1928, height: 1240 },
    pids: [4242, 4100, GHOSTTY],
    shown: true,
    ...extra,
  },
  focused: true,
  foreground: true,
  updated_unix: 10,
});

function core(platform = 'darwin', env = {}) {
  return new DockCore({ platform, scaleFor: () => 2, displayFor: () => ({ x: 0, y: 0, width: 2056, height: 1329 }), configFor: () => null, ...env });
}

const report = (d, id) => d.reports.find((r) => r.id === id);

test('one terminal window: bound at once, the dock covers the band', () => {
  const c = core();
  c.setPlacements([placement('p1')]);
  let d = c.decide(0);
  assert.equal(d.docked, true);
  assert.equal(report(d, 'p1').state, 'hidden'); // no windows seen yet
  assert.deepEqual(d.watch, { pids: [4242, 4100, GHOSTTY], wid: 0 });
  c.onSample({ t: 1, candidates: [win(11)] }, 1);
  d = c.decide(2);
  assert.equal(report(d, 'p1').state, 'covering');
  assert.equal(d.show, true);
  assert.equal(d.watch.wid, 11);
  // the band's left edge: 100 + 2 + 67 * 8; it runs to the window's right and bottom edges
  assert.deepEqual(d.rect, { x: 638, y: 247, width: 1068 - 638, height: 852 - 247 });
  assert.equal(d.raise, true); // not seen above the terminal yet
  c.dockWid = 99;
  c.onSample({ t: 3, target: win(11, 100, 200, { on: true }), above: [[7, 1, 20], [99, 5, 0]] }, 3);
  assert.equal(c.decide(4).raise, false); // directly above it
  c.onSample({ t: 5, target: win(11, 100, 200, { on: true }), above: [[99, 5, 0], [55, 9, 0]] }, 5);
  assert.equal(c.decide(6).raise, true, 'another window got between: back directly above');
});

// The dock is another app's window: while the terminal's app (or the companion) is frontmost
// and nothing else is above the terminal it sits above normal windows, so a click into the
// terminal cannot cover it; another app in front, or another window above the terminal,
// puts it back directly above the terminal at the normal level.
const SELF = 900;
const OTHER = 555;
// a Ghostty terminal (its settings say so): its window can come along
const GHOSTTY_CFG = { ghostty: true };
function covering(env = {}) {
  const c = core('darwin', { selfPid: SELF, configFor: () => GHOSTTY_CFG, ...env });
  c.setPlacements([placement('p1')]);
  c.onSample({ t: 1, candidates: [win(11)] }, 1);
  c.dockWid = 99;
  return c;
}
const at = (c, t, above) => c.onSample({ t, target: win(11, 100, 200, { on: true }), above }, t);

test('the terminal frontmost: raised; another app frontmost: normal, directly above the terminal', () => {
  const c = covering();
  at(c, 10, [[99, SELF, 0]]);
  let d = c.decide(11);
  assert.equal(report(d, 'p1').state, 'covering');
  assert.equal(d.level, 'normal', 'the frontmost app not known yet: as before');
  assert.equal(d.raise, false);
  c.setFront(GHOSTTY, 20);
  d = c.decide(21);
  assert.equal(d.level, 'raised');
  assert.equal(d.raise, false, 'raised: never ordered relative to the terminal');
  // raised, the dock is not a normal window: the above-list is empty
  at(c, 120, []);
  assert.equal(c.decide(121).level, 'raised');
  // the user clicks the dock: the companion is frontmost, still raised
  c.setFront(SELF, 200);
  at(c, 300, []);
  assert.equal(c.decide(301).level, 'raised');
  // another app comes to the front: normal at once (the sample is from before it)
  c.setFront(OTHER, 400);
  d = c.decide(401);
  assert.equal(d.level, 'normal');
  // its window above the terminal, the dock right under it: not ordered again
  at(c, 500, [[77, OTHER, 0], [99, SELF, 0]]);
  d = c.decide(501);
  assert.equal(d.level, 'normal');
  assert.equal(d.raise, false);
});

test('another normal window above the terminal keeps the dock at the normal level', () => {
  const c = covering();
  c.setFront(GHOSTTY, 0);
  at(c, 100, [[12, GHOSTTY, 0]]); // another Ghostty window in front of the bound one
  let d = c.decide(101);
  assert.equal(d.level, 'normal');
  assert.equal(d.raise, true, 'directly above the terminal, under that window');
  at(c, 200, [[12, GHOSTTY, 0], [99, SELF, 0]]);
  assert.equal(c.decide(201).raise, false);
  // that window goes: raised again
  at(c, 300, []);
  assert.equal(c.decide(301).level, 'raised');
  // windows above normal ones (menus, panels) do not count
  at(c, 400, [[5, OTHER, 25]]);
  assert.equal(c.decide(401).level, 'raised');
});

test('the terminal clicked from another app: raised at once, a later sample still decides', () => {
  const c = covering();
  c.setFront(OTHER, 0);
  at(c, 100, [[77, OTHER, 0], [99, SELF, 0]]);
  assert.equal(c.decide(101).level, 'normal');
  // the click: Ghostty comes to the front; the last sample is from before it
  c.setFront(GHOSTTY, 150);
  assert.equal(c.decide(151).level, 'raised', 'no wait for a sample: the terminal would cover the dock until then');
  at(c, 150 + FRONT_SETTLE_MS - 1, [[77, OTHER, 0]]);
  assert.equal(c.decide(150 + FRONT_SETTLE_MS).level, 'raised', 'a sample from right after the switch may predate the reorder');
  // a later sample with a window still above the terminal (another app's window kept in front)
  at(c, 300, [[77, OTHER, 0]]);
  const d = c.decide(301);
  assert.equal(d.level, 'normal');
  assert.equal(d.raise, true);
});

test('clicks into the terminal: the dock stays shown at one level, never hidden or reordered', () => {
  const c = covering();
  c.setFront(GHOSTTY, 0);
  const seen = [];
  for (let i = 1; i <= 20; i++) {
    // each click re-activates Ghostty (no change) and the samples see nothing above it
    if (i % 4 === 0) c.setFront(GHOSTTY, i * 100);
    at(c, i * 100 + 10, []);
    const d = c.decide(i * 100 + 20);
    seen.push([d.show, d.level, d.raise, report(d, 'p1').state]);
  }
  assert.ok(seen.every(([show, level, raise, state]) => show && level === 'raised' && !raise && state === 'covering'), JSON.stringify(seen));
});

// The user brings the companion to the front while another app's window is above the
// terminal: the terminal's window is asked to come along (once per activation), and the dock
// stays raised meanwhile instead of dropping back under that window.
test('the companion activated over another app: the terminal comes along, the dock stays raised', () => {
  const c = covering();
  c.setFront(OTHER, 0);
  at(c, 100, [[77, OTHER, 0], [99, SELF, 0]]); // the other app's window above the dock and terminal
  let d = c.decide(101);
  assert.equal(d.level, 'normal');
  assert.equal(d.pair, null, 'another app in front: nothing to bring');
  // the user clicks into the dock: the companion is frontmost, the order is from before
  c.setFront(SELF, 200);
  at(c, 210, [[99, SELF, 0], [77, OTHER, 0]]);
  d = c.decide(211);
  assert.deepEqual(d.pair, { pid: GHOSTTY, rank: 1, onscreen: 1 });
  assert.equal(d.level, 'raised', 'not dropped back under the other window');
  assert.equal(d.raise, false);
  d = c.decide(212);
  assert.equal(d.pair, null, 'once per activation');
  assert.equal(d.level, 'raised');
  // the terminal came along: nothing else above it
  at(c, 300, [[99, SELF, 0]]);
  d = c.decide(301);
  assert.equal(d.level, 'raised');
  assert.equal(d.pair, null);
  // a later activation asks again; one that did not bring it ends at the normal level
  c.setFront(OTHER, 400);
  at(c, 410, [[77, OTHER, 0], [99, SELF, 0]]);
  c.setFront(SELF, 500);
  assert.ok(c.decide(501).pair);
  at(c, 500 + PAIR_MS + 10, [[99, SELF, 0], [77, OTHER, 0]]);
  d = c.decide(500 + PAIR_MS + 11);
  assert.equal(d.level, 'normal', 'the ask failed: back directly above the terminal, under the others');
  assert.equal(d.raise, true);
});

test('no pairing for the terminal frontmost, nothing above it, or the terminal app refusing', () => {
  const c = covering();
  c.setFront(GHOSTTY, 0);
  at(c, 100, [[12, GHOSTTY, 0]]); // another Ghostty window above: Ghostty is frontmost, not us
  assert.equal(c.decide(101).pair, null);
  c.setFront(SELF, 200);
  at(c, 210, [[99, SELF, 0]]); // the dock was raised over its terminal: the user clicked it
  assert.equal(c.decide(211).pair, null, 'already together');
  c.pairOff = true;
  c.setFront(OTHER, 300);
  c.setFront(SELF, 400);
  at(c, 410, [[99, SELF, 0], [77, OTHER, 0]]);
  assert.equal(c.decide(411).pair, null);
  // an ask that took the terminal's window off screen (it reached another window): never again
  const c3 = covering();
  c3.setFront(OTHER, 0);
  c3.setFront(SELF, 100);
  at(c3, 110, [[99, SELF, 0], [77, OTHER, 0]]);
  assert.ok(c3.decide(111).pair);
  c3.onSample({ t: 200, wid: 11, target: win(11, 100, 200, { on: false }), above: [] }, 200);
  assert.equal(c3.pairOff, true);
  assert.equal(c3.pairMissed, true);
  // a sibling window of the same app above it now: rank 2 of 2
  const c2 = covering();
  c2.decide(1); // bound to 11 (the client's focus answered)
  c2.onSample({ t: 2, candidates: [win(12, 400, 300), win(11)] }, 2);
  c2.decide(3);
  assert.equal(c2.bound.wid, 11);
  c2.setFront(SELF, 10);
  at(c2, 20, [[99, SELF, 0], [77, OTHER, 0], [12, GHOSTTY, 0]]);
  assert.deepEqual(c2.decide(21).pair, { pid: GHOSTTY, rank: 2, onscreen: 2 });
  // the rank is from the sample of the moment, not the older candidate list: the sibling
  // went behind since (the list still has it in front)
  const c4 = covering();
  c4.decide(1);
  c4.onSample({ t: 2, candidates: [win(12, 400, 300), win(11)] }, 2);
  c4.decide(3);
  c4.setFront(SELF, 10);
  at(c4, 20, [[99, SELF, 0], [77, OTHER, 0]]);
  assert.deepEqual(c4.decide(21).pair, { pid: GHOSTTY, rank: 1, onscreen: 2 });
});

test('another terminal than Ghostty: its window is never asked for, and the dock is not held raised', () => {
  for (const cfg of [{ symmetric: true, sources: [], ghostty: false }, CONFIG_PENDING]) {
    const c = covering({ configFor: () => cfg });
    c.setFront(OTHER, 0);
    c.setFront(SELF, 100);
    at(c, 110, [[99, SELF, 0], [77, OTHER, 0]]);
    const d = c.decide(111);
    if (cfg === CONFIG_PENDING) continue; // the settings still being read: no show, no ask
    assert.equal(d.pair, null);
    assert.equal(c.pairAt, 0);
    // past the activation's settle: back under the other window at once
    at(c, 100 + FRONT_SETTLE_MS + 10, [[99, SELF, 0], [77, OTHER, 0]]);
    assert.equal(c.decide(100 + FRONT_SETTLE_MS + 11).level, 'normal');
  }
});

test('an ask that did not bring the terminal ends the raised hold at once; a refusal ends the asks', () => {
  for (const status of ['skipped', 'failed', 'denied']) {
    const c = covering();
    c.setFront(OTHER, 0);
    c.setFront(SELF, 100);
    at(c, 110, [[99, SELF, 0], [77, OTHER, 0]]);
    assert.ok(c.decide(111).pair);
    at(c, 100 + FRONT_SETTLE_MS + 10, [[99, SELF, 0], [77, OTHER, 0]]);
    assert.equal(c.decide(100 + FRONT_SETTLE_MS + 11).level, 'raised', 'held while the ask runs');
    c.pairDone(status);
    const d = c.decide(100 + FRONT_SETTLE_MS + 12);
    assert.equal(d.level, 'normal', `${status}: back directly above the terminal, under the others`);
    assert.equal(d.raise, true);
    assert.equal(c.pairOff, status === 'denied');
  }
  // 'ok' keeps the hold while the order catches up
  const c = covering();
  c.setFront(SELF, 100);
  at(c, 110, [[99, SELF, 0], [77, OTHER, 0]]);
  assert.ok(c.decide(111).pair);
  c.pairDone('ok');
  at(c, 100 + FRONT_SETTLE_MS + 10, [[99, SELF, 0], [77, OTHER, 0]]);
  assert.equal(c.decide(100 + FRONT_SETTLE_MS + 11).level, 'raised');
});

test("front.jxa.js's exit as the ask's status; the first ask may wait for the Automation prompt", () => {
  assert.equal(pairStatus(null), 'ok');
  assert.equal(pairStatus(Object.assign(new Error('x'), { code: 4 })), 'skipped');
  assert.equal(pairStatus(Object.assign(new Error('x'), { code: 5 })), 'denied');
  assert.equal(pairStatus(Object.assign(new Error('x'), { code: 1 })), 'failed');
  assert.equal(pairStatus(Object.assign(new Error('x'), { code: 2 })), 'failed', 'a usage error');
  assert.equal(pairStatus(Object.assign(new Error('x'), { code: null, signal: 'SIGSEGV' })), 'failed');
  assert.equal(pairStatus(Object.assign(new Error('x'), { code: null, killed: true, signal: 'SIGTERM' })), 'failed', 'the timeout');
  assert.equal(pairStatus(Object.assign(new Error('spawn'), { code: 'ENOENT' })), 'failed');
  assert.ok(FRONT_TIMEOUT_MS >= 30000);
});

test('the pid of a workspace activation notice', () => {
  assert.equal(activatedPid({ NSWorkspaceApplicationKey: '<NSRunningApplication: 0x1240002c8d0 (com.mitchellh.ghostty - 659) LSASN:{hi=0x0;lo=0xf047038}>' }), 659);
  assert.equal(activatedPid({ NSWorkspaceApplicationKey: '<NSRunningApplication: 0x1 (com.github.Electron - 94763)>' }), 94763);
  assert.equal(activatedPid({}), null);
  assert.equal(activatedPid(null), null);
  assert.equal(activatedPid({ NSWorkspaceApplicationKey: 'garbage' }), null);
});

// The adapter: one level change per decision change, the drop back to normal ordered
// directly above the terminal in the same step, nothing hidden or shown again.
test('the controller changes the level only when it changes, and orders the dock on the way down', () => {
  const feed = Object.assign(new EventEmitter(), { report() {} });
  const probe = Object.assign(new EventEmitter(), { watch() {}, stop() {}, fakeFile: null });
  const calls = [];
  const dockWin = {
    getBounds: () => ({ x: 1, y: 2, width: 3, height: 4 }),
    setBounds() {},
    showInactive: () => calls.push('show'),
    hide: () => calls.push('hide'),
    setAlwaysOnTop: (on, level, rel) => calls.push(on ? `level ${level}+${rel}` : 'level normal'),
    moveAbove: (id) => calls.push(`above ${id}`),
    getMediaSourceId: () => 'window:99:0',
    setVisibleOnAllWorkspaces: () => calls.push('spaces'),
  };
  const host = { dockWindow: () => dockWin, dockShowsTab() {}, enterDocked() {}, leaveDocked() {}, layout() {} };
  let sub = null;
  const electron = {
    screen: { getDisplayMatching: () => ({ scaleFactor: 2, bounds: { x: 0, y: 0, width: 100, height: 100 } }) },
    app: {},
    systemPreferences: {
      subscribeWorkspaceNotification: (name, cb) => ((sub = { name, cb }), 7),
      unsubscribeWorkspaceNotification: (id) => calls.push(`unsub ${id}`),
    },
  };
  const ctl = new DockController({ host, feed, probe, headless: false, platform: 'darwin', electron, readFront: () => {}, selfPid: SELF });
  assert.equal(sub.name, 'NSWorkspaceDidActivateApplicationNotification');
  ctl.docked = true; // entered (enter() touches the app's Dock icon)
  const rect = { x: 1, y: 2, width: 3, height: 4 };
  let next = { docked: true, show: true, rect, fullScreen: false, level: 'normal', raise: true, watch: {}, reports: [] };
  ctl.core = { decide: () => next, setPlacements() {}, onSample() {}, setFront(pid) { this.front = pid; }, bound: { wid: 11 }, dockWid: null };
  ctl.apply();
  assert.deepEqual(calls, ['show', 'above window:11:0']);
  calls.length = 0;
  // Ghostty frontmost (the notice): raised, nothing else
  next = { ...next, level: 'raised', raise: false };
  sub.cb('NSWorkspaceDidActivateApplicationNotification', { NSWorkspaceApplicationKey: '<NSRunningApplication: 0x1 (com.mitchellh.ghostty - 700)>' });
  assert.equal(ctl.core.front, 700);
  assert.deepEqual(calls, ['level normal+1']);
  calls.length = 0;
  for (let i = 0; i < 10; i++) ctl.apply(); // clicks, samples
  ctl.onBlur();
  assert.deepEqual(calls, [], 'no level change, no reorder, no hide/show');
  // another app: normal, then directly above the terminal in the same step
  next = { ...next, level: 'normal', raise: false };
  ctl.apply();
  assert.deepEqual(calls, ['level normal', 'above window:11:0']);
  calls.length = 0;
  ctl.apply();
  assert.deepEqual(calls, []);
  ctl.stop();
  assert.deepEqual(calls, ['unsub 7']);
});

test('the controller asks for the terminal window once per pairing; a refusal stops the asks', () => {
  const feed = Object.assign(new EventEmitter(), { report() {} });
  const probe = Object.assign(new EventEmitter(), { watch() {}, stop() {}, fakeFile: null });
  const host = { dockWindow: () => null, dockShowsTab() {}, enterDocked() {}, leaveDocked() {}, layout() {} };
  const electron = { screen: { getDisplayMatching: () => ({ scaleFactor: 2, bounds: { x: 0, y: 0, width: 100, height: 100 } }) }, app: {} };
  const asks = [];
  const ctl = new DockController({ host, feed, probe, headless: true, platform: 'darwin', electron, orderFront: (pair, done) => asks.push({ pair, done }) });
  ctl.docked = true;
  let next = { docked: true, watch: {}, reports: [], pair: { pid: 700, rank: 1, onscreen: 1 } };
  ctl.core = { decide: () => next, setPlacements() {}, onSample() {}, pairDone: DockCore.prototype.pairDone, bound: null, dockWid: null, pairOff: false, pairAt: 0 };
  ctl.apply();
  assert.equal(asks.length, 1);
  assert.deepEqual(asks[0].pair, { pid: 700, rank: 1, onscreen: 1 });
  // a skip or failure: the hold ends, later activations still ask
  ctl.core.pairAt = 5;
  asks[0].done('skipped', 'ghostty has 3 windows, 2 on screen');
  assert.equal(ctl.core.pairAt, 0);
  assert.equal(ctl.core.pairOff, false);
  assert.equal(asks.length, 2, 'decided again (the fake decision still pairs)');
  ctl.core.pairAt = 5;
  asks[1].done('failed', '');
  assert.equal(ctl.core.pairAt, 0);
  assert.equal(ctl.core.pairOff, false);
  next = { ...next, pair: null };
  asks[2].done('denied', 'not allowed');
  assert.equal(ctl.core.pairOff, true);
  assert.equal(asks.length, 3, 'decided again, nothing asked');
  ctl.stop();
});

test('a move hides the dock until the window settles; off screen hides it', () => {
  const c = core();
  c.setPlacements([placement('p1')]);
  c.onSample({ t: 0, candidates: [win(11)] }, 0);
  assert.equal(c.decide(1).show, true);
  assert.equal(c.decide(1).recheckAt, null, 'settled: nothing to wait for');
  c.onSample({ t: 100, target: win(11, 140, 210, { on: true }), above: [] }, 100);
  let d = c.decide(110);
  assert.equal(d.show, false);
  assert.equal(report(d, 'p1').state, 'moving');
  assert.equal(d.recheckAt, 100 + SETTLE_MS, 'decided again once it settled, sample or not');
  d = c.decide(100 + SETTLE_MS + 1);
  assert.equal(d.show, true);
  assert.equal(d.recheckAt, null);
  assert.equal(d.rect.x, 638 + 40);
  c.onSample({ t: 400, target: win(11, 140, 210, { on: false }), above: [] }, 400);
  d = c.decide(401);
  assert.equal(d.show, false);
  assert.equal(report(d, 'p1').state, 'hidden');
});

// Ghostty's native tabs are windows of their own at the same frame; only the selected tab's
// is on screen. Another tab selected: the bound window goes off screen (the probe still finds
// it), the dock hides and stays bound (not rebound to the sibling, which is the only on-screen
// candidate); the tab selected again: covering, raised again with Ghostty frontmost. A click
// into the terminal meanwhile does not take it off the raised level.
test('another Ghostty tab selected: hidden while its window is off screen, back when selected again', () => {
  const c = covering();
  c.setFront(GHOSTTY, 0);
  const tab = (t, on) => c.onSample({ t, wid: 11, target: win(11, 100, 200, { on }), above: [], ...(t % 500 === 0 ? { candidates: on ? [win(11)] : [win(12)] } : {}) }, t);
  tab(100, true);
  let d = c.decide(101);
  assert.equal(report(d, 'p1').state, 'covering');
  assert.equal(d.level, 'raised');
  // tab 2 selected: window 11 off screen, its sibling 12 (same frame) the only candidate
  for (const t of [200, 300, 400, 500, 600]) {
    tab(t, false);
    d = c.decide(t + 1);
    assert.equal(d.show, false, `t=${t}`);
    assert.equal(report(d, 'p1').state, 'hidden');
    assert.equal(c.bound.wid, 11, 'still bound to its own tab');
  }
  // back on tab 1
  tab(1000, true);
  d = c.decide(1001);
  assert.equal(report(d, 'p1').state, 'covering');
  assert.equal(d.show, true);
  assert.equal(d.level, 'raised');
  assert.equal(c.bound.wid, 11);
  // clicks into the terminal: stays raised, shown
  for (let i = 1; i <= 5; i++) {
    c.setFront(GHOSTTY, 1000 + i * 100);
    tab(1000 + i * 100 + 10, true);
    d = c.decide(1000 + i * 100 + 20);
    assert.ok(d.show && d.level === 'raised' && !d.raise, JSON.stringify(d.reports));
  }
});

test('the probe down or the window gone: hidden, never shown where the window was', () => {
  const c = covering();
  c.setFront(GHOSTTY, 0);
  at(c, 100, []);
  assert.equal(c.decide(101).show, true);
  // the probe died: no samples until it is back
  c.onSample({ t: 200, lost: true }, 200);
  let d = c.decide(201);
  assert.equal(d.show, false);
  assert.equal(report(d, 'p1').state, 'hidden');
  at(c, 300, []);
  assert.equal(c.decide(301).show, true, 'back with the next sample');
  // the probe watching window 11 says it is gone: not shown at its last frame
  c.onSample({ t: 400, wid: 11, target: null, above: [] }, 400);
  d = c.decide(401);
  assert.equal(d.show, false);
  assert.notEqual(report(d, 'p1').state, 'covering');
  // a sample of a probe still watching another window (wid 0, just restarted) does not count
  const c2 = covering();
  c2.onSample({ t: 10, wid: 0, candidates: [win(11)] }, 10);
  assert.equal(c2.decide(11).show, true);
});

test('several same-size windows: unbound until the client focuses or the user clicks', () => {
  const c = core();
  const p = placement('p1');
  p.focused = false;
  c.setPlacements([p]);
  c.onSample({ t: 0, candidates: [win(21, 300, 100), win(22, 100, 200)] }, 0);
  let d = c.decide(1);
  assert.equal(report(d, 'p1').state, 'unbound');
  assert.equal(d.show, false);
  // the client's terminal gets the focus: the frontmost window of the next list is it
  c.setPlacements([{ ...p, focused: true }]);
  c.onSample({ t: 2, candidates: [win(21, 300, 100), win(22, 100, 200)] }, 2);
  d = c.decide(3);
  assert.equal(report(d, 'p1').state, 'covering');
  assert.equal(c.bound.wid, 21);
  // a nudge (the user clicked the placeholder): the list from before it keeps the binding
  c.setPlacements([placement('p1', { nudge: 1 })]);
  c.decide(4);
  assert.equal(c.bound.wid, 21);
  // the next list has the clicked window in front: bound to it
  c.onSample({ t: 5, candidates: [win(22, 100, 200), win(21, 300, 100)] }, 5);
  d = c.decide(6);
  assert.equal(c.bound.wid, 22);
  assert.equal(report(d, 'p1').state, 'covering');
  // answered: later lists keep it, whatever their order
  c.onSample({ t: 7, candidates: [win(21, 300, 100), win(22, 100, 200)] }, 7);
  c.decide(8);
  assert.equal(c.bound.wid, 22);
});

test('a focus flip binds from a window list newer than the flip, not the one from before the click', () => {
  const c = core();
  const p = { ...placement('p1'), focused: false };
  c.setPlacements([p]);
  // two same-size windows of the one Ghostty process; 21 is in front, herdr runs in 22
  c.onSample({ t: 0, candidates: [win(21, 300, 100), win(22, 100, 200)] }, 0);
  assert.equal(report(c.decide(1), 'p1').state, 'unbound');
  // the user clicks 22: herdr says focused before the probe's next list
  c.setPlacements([{ ...p, focused: true }]);
  let d = c.decide(2);
  assert.equal(c.bound, null, 'the list from before the click does not bind');
  assert.equal(report(d, 'p1').state, 'hidden', 'calm while it waits, not "click here"');
  c.onSample({ t: 3, target: null }, 3); // a sample without a list changes nothing
  assert.equal(c.decide(4).show, false);
  c.onSample({ t: 5, candidates: [win(22, 100, 200), win(21, 300, 100)] }, 5);
  d = c.decide(6);
  assert.equal(c.bound.wid, 22);
  assert.equal(report(d, 'p1').state, 'covering');
  // bound to 22, the focus goes and comes back (another app, then 22 again): until a newer
  // list arrives the binding stays
  c.setPlacements([{ ...p, focused: false }]);
  c.decide(7);
  c.setPlacements([{ ...p, focused: true }]);
  c.decide(8);
  assert.equal(c.bound.wid, 22);
});

test('no window of the client on screen (tmux, ssh), no pixels, not macOS: unsupported with the reason', () => {
  const c = core();
  c.setPlacements([placement('p1', { pids: [4242] })]);
  c.onSample({ t: 0, candidates: [] }, 0);
  assert.deepEqual(report(c.decide(1), 'p1'), { id: 'p1', state: 'unsupported', reason: NO_WINDOW });
  const px = core();
  px.setPlacements([placement('p2', { extent_px: { width: 0, height: 0 } })]);
  assert.equal(report(px.decide(0), 'p2').state, 'unsupported');
  const linux = core('linux');
  linux.setPlacements([placement('p3')]);
  assert.deepEqual(report(linux.decide(0), 'p3'), { id: 'p3', state: 'unsupported', reason: NOT_MAC });
});

test('a window whose size does not match the client is not taken for it', () => {
  const c = core();
  c.setPlacements([placement('p1')]);
  // the client's terminal is a split of a wider window: no fit
  c.onSample({ t: 0, candidates: [{ ...win(31), w: 1936 }] }, 0);
  const d = c.decide(1);
  assert.equal(report(d, 'p1').state, 'unsupported');
  assert.match(report(d, 'p1').reason, /Ghostty splits/);
});

test('an unshown placement keeps docked mode; another client is elsewhere', () => {
  const c = core();
  c.setPlacements([placement('p1', { shown: false })]);
  let d = c.decide(0);
  assert.equal(d.docked, true);
  assert.equal(d.show, false);
  assert.deepEqual(report(d, 'p1'), { id: 'p1', state: 'hidden' });
  const fg = placement('p1');
  const other = { ...placement('p2'), foreground: false, focused: false, updated_unix: 20 };
  c.setPlacements([fg, other]);
  c.onSample({ t: 1, candidates: [win(11)] }, 1);
  d = c.decide(2);
  assert.equal(report(d, 'p1').state, 'covering');
  assert.equal(report(d, 'p2').state, 'elsewhere');
  c.setPlacements([]);
  assert.equal(c.decide(3).docked, false);
});

test('the target: the foreground client, else a focused one, else the newest', () => {
  const a = { ...placement('a'), foreground: false, focused: false, updated_unix: 5 };
  const b = { ...placement('b'), foreground: false, focused: true, updated_unix: 1 };
  const c = { ...placement('c'), foreground: true, focused: false, updated_unix: 2 };
  assert.equal(chooseTarget([a, b, c]).placement.id, 'c');
  assert.equal(chooseTarget([a, b]).placement.id, 'b');
  assert.equal(chooseTarget([a, { ...a, placement: { ...a.placement, id: 'd' }, updated_unix: 9 }]).placement.id, 'd');
  assert.equal(chooseTarget([{ ...a, placement: { ...a.placement, shown: false } }]), null);
  assert.equal(anyDockPlacement([{ ...a, placement: { ...a.placement, shown: false } }]), true);
  assert.equal(anyDockPlacement([{ ...a, placement: { ...a.placement, kind: 'unknown' } }]), false);
});

test('full screen: a frame equal to its display', () => {
  const c = new DockCore({ platform: 'darwin', scaleFor: () => 2, displayFor: () => ({ x: 0, y: 0, width: 968, height: 652 }), configFor: () => null });
  c.setPlacements([placement('p1')]);
  c.onSample({ t: 0, candidates: [win(11, 0, 0)] }, 0);
  assert.equal(c.decide(1).fullScreen, true);
});

test('while the terminal settings are read the dock waits calmly; a split reason waits for a re-read', () => {
  let cfg = CONFIG_PENDING;
  const suspects = [];
  let rereading = false;
  const c = core('darwin', {
    configFor: () => cfg,
    configSuspect: (pid, updated) => {
      suspects.push([pid, updated]);
      return rereading;
    },
  });
  c.setPlacements([placement('p1')]);
  c.onSample({ t: 0, candidates: [win(11)] }, 0);
  let d = c.decide(1);
  assert.equal(report(d, 'p1').state, 'hidden', 'not unsupported before the settings are known');
  assert.equal(c.bound, null);
  cfg = null; // read: the defaults
  d = c.decide(2);
  assert.equal(report(d, 'p1').state, 'covering');
  // the padding changed under it (the extent no longer matches): a re-read runs -> moving
  const wider = placement('p1', { extent_px: { width: 1928 - 40, height: 1240 } });
  wider.updated_unix = 20;
  c.setPlacements([wider]);
  rereading = true;
  d = c.decide(3);
  assert.equal(report(d, 'p1').state, 'moving');
  assert.deepEqual(suspects.at(-1), [GHOSTTY, 20]);
  // nothing to re-read (or the read agrees): the reason
  rereading = false;
  d = c.decide(4);
  assert.deepEqual(report(d, 'p1'), { id: 'p1', state: 'unsupported', reason: REASONS.split });
});

test('a geometry that does not fit right after a move stays moving until RESETTLE_MS', () => {
  const c = core();
  c.setPlacements([placement('p1')]);
  c.onSample({ t: 0, candidates: [win(11)] }, 0);
  c.decide(1);
  // the window grew; herdr's placement still describes the old size
  c.onSample({ t: 100, target: win(11, 100, 200, { w: 1200, on: true }), above: [] }, 100);
  let d = c.decide(100 + SETTLE_MS + 1);
  assert.equal(report(d, 'p1').state, 'moving');
  assert.equal(d.recheckAt, 100 + RESETTLE_MS);
  d = c.decide(100 + RESETTLE_MS);
  assert.equal(report(d, 'p1').state, 'unsupported');
  assert.equal(d.recheckAt, null);
});

// The Electron side with stand-ins: a decision while the window settles arms one timer; no
// periodic decisions otherwise, none after stop().
test('the controller decides again once a moving window settled, and only then', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1000 });
  const feed = Object.assign(new EventEmitter(), { report() {} });
  const probe = Object.assign(new EventEmitter(), { watch() {}, stop() {}, fakeFile: null });
  const host = { dockWindow: () => null, dockShowsTab() {}, enterDocked() {}, leaveDocked() {}, layout() {} };
  const electron = { screen: { getDisplayMatching: () => ({ scaleFactor: 2, bounds: { x: 0, y: 0, width: 100, height: 100 } }) }, app: {} };
  const ctl = new DockController({ host, feed, probe, headless: true, platform: 'darwin', electron });
  let decisions = 0;
  let next = { docked: true, watch: {}, reports: [], recheckAt: 1000 + SETTLE_MS };
  ctl.core = { decide: () => ((decisions += 1), next), setPlacements() {}, onSample() {}, bound: null, dockWid: null };
  ctl.apply();
  assert.equal(decisions, 1);
  next = { docked: true, watch: {}, reports: [], recheckAt: null };
  t.mock.timers.tick(SETTLE_MS - 1);
  assert.equal(decisions, 1);
  t.mock.timers.tick(1);
  assert.equal(decisions, 2, 'once it settled');
  t.mock.timers.tick(60000);
  assert.equal(decisions, 2, 'nothing periodic while it rests');
  next = { docked: true, watch: {}, reports: [], recheckAt: 70000 };
  ctl.apply();
  ctl.stop();
  t.mock.timers.tick(60000);
  assert.equal(decisions, 3, 'stop() cancels the settle timer');
  feed.emit('placements', []);
  probe.emit('sample', {});
  assert.equal(decisions, 3, 'and nothing decides after stop()');
});

// A changed vertical padding (a Ghostty config reload) changes the extent but can still give
// a valid rect, only a wrong one: the settings are read again whenever the placement's
// extent or cell size is not the one they were read for, one read per change, at most once
// a second, the old settings serving until the read lands.
test('the terminal settings are read again when the extent or cell size changes', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 10000 });
  const asked = [];
  const c = core('darwin', {
    configFor: (pid, key) => {
      asked.push([pid, key]);
      return null;
    },
  });
  c.setPlacements([placement('p1')]);
  c.onSample({ t: 0, candidates: [win(11)] }, 0);
  c.decide(1);
  assert.deepEqual(asked.at(-1), [GHOSTTY, '1928x1240/16x34'], 'the core asks with the extent and cell size');
  c.setPlacements([placement('p1', { extent_px: { width: 1928, height: 1224 } })]);
  c.decide(2);
  assert.deepEqual(asked.at(-1), [GHOSTTY, '1928x1224/16x34']);
  assert.equal(geometryKey({ extent_px: { width: 1, height: 2 }, cell_px: { width: 3, height: 4 } }), '1x2/3x4');

  // the controller: one read per change, at most every CONFIG_FOLLOW_MS
  const reads = [];
  const feed = Object.assign(new EventEmitter(), { report() {} });
  const probe = Object.assign(new EventEmitter(), { watch() {}, stop() {}, fakeFile: null });
  const host = { dockWindow: () => null, dockShowsTab() {}, enterDocked() {}, leaveDocked() {}, layout() {} };
  const electron = { screen: { getDisplayMatching: () => ({ scaleFactor: 2, bounds: { x: 0, y: 0, width: 100, height: 100 } }) }, app: {} };
  const ctl = new DockController({ host, feed, probe, headless: true, platform: 'darwin', electron, readSettings: (pid, fake, done) => reads.push(done) });
  let decisions = 0;
  ctl.apply = () => {
    decisions += 1;
  };
  assert.equal(ctl.configFor(GHOSTTY, 'A'), CONFIG_PENDING);
  assert.equal(reads.length, 1);
  ctl.configFor(GHOSTTY, 'A');
  assert.equal(reads.length, 1, 'one read at a time');
  reads[0]({ paddingY: [2, 2] });
  assert.equal(decisions, 1, 'a landed read decides again');
  assert.deepEqual(ctl.configFor(GHOSTTY, 'A').paddingY, [2, 2]);
  assert.equal(reads.length, 1, 'the extent they were read for: no read');
  // padding-y 2 -> 10, reloaded a while later: read again at once, the old ones meanwhile
  t.mock.timers.tick(5000);
  assert.deepEqual(ctl.configFor(GHOSTTY, 'B').paddingY, [2, 2]);
  assert.equal(reads.length, 2);
  ctl.configFor(GHOSTTY, 'B');
  assert.equal(reads.length, 2, 'one read per change');
  reads[1]({ paddingY: [10, 10] });
  assert.deepEqual(ctl.configFor(GHOSTTY, 'B').paddingY, [10, 10]);
  assert.equal(reads.length, 2);
  // a split reason's re-read counts for the extent of that moment (no second read after it)
  t.mock.timers.tick(CONFIG_FOLLOW_MS);
  ctl.configFor(GHOSTTY, 'C');
  assert.equal(reads.length, 3);
  ctl.readConfig(GHOSTTY);
  assert.equal(reads.length, 3, 'already reading');
  reads[2]({ paddingY: [10, 10] });
  ctl.configFor(GHOSTTY, 'C');
  assert.equal(reads.length, 3);
  // changes within a second of a read: none now, one once the second is over (it decides
  // again and asks with the extent of then)
  ctl.configFor(GHOSTTY, 'D');
  ctl.configFor(GHOSTTY, 'E');
  assert.equal(reads.length, 3);
  const before = decisions;
  t.mock.timers.tick(CONFIG_FOLLOW_MS);
  assert.equal(decisions, before + 1);
  ctl.configFor(GHOSTTY, 'E');
  assert.equal(reads.length, 4);
  reads[3]({ paddingY: [10, 10] });
  // stop() drops a waiting re-read
  ctl.configFor(GHOSTTY, 'F');
  const stopped = decisions;
  ctl.stop();
  t.mock.timers.tick(10 * CONFIG_FOLLOW_MS);
  assert.equal(decisions, stopped);
});

// Fork (dock sync): herdr's board can flip fast (tab switches, machine round trips). The
// dock's decision depends only on the latest list and what the probe sees, never on the lists
// before it: after every list it matches a fresh core given only that list, and with no
// shown placement nothing is shown.
test('rapid placement flips: the dock follows the latest list only', () => {
  let seed = 7;
  const rand = (n) => {
    seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
    return (seed >>> 8) % n;
  };
  const sample = (c, t) => c.onSample({ t, candidates: [win(11)] }, t);
  const c = core();
  c.setPlacements([placement('p1')]);
  sample(c, 1);
  c.decide(2);
  for (let i = 0; i < 100; i++) {
    const t = 10 + i * 10;
    const list = rand(4) === 0
      ? []
      : [placement('p1', {
        shown: rand(3) !== 0,
        kind: rand(4) === 0 ? 'full' : 'side',
        tab_id: `w1:t${rand(3)}`,
        area: { x: 60 + rand(8), y: 1, width: 50 + rand(6), height: 35 },
      })];
    c.setPlacements(list);
    sample(c, t);
    const d = c.decide(t + 1);
    const fresh = core();
    fresh.setPlacements(list);
    sample(fresh, t);
    const want = fresh.decide(t + 1);
    assert.equal(d.show, want.show, `list ${i}`);
    if (want.show) assert.deepEqual(d.rect, want.rect, `list ${i}`);
    if (!list.some((p) => p.placement.shown)) assert.equal(d.show, false, `list ${i}: nothing shown`);
  }
});

// The keyboard across a moment without a dock (the browser key in the dock changes the
// placement's kind; herdr publishes it hidden first): held when it hid, it is taken again by
// a dock shown within the grace, or goes back to the terminal once; never otherwise.
test('the keyboard carry: taken once within the grace, else expired once; a hide that did not hold it keeps it', () => {
  const k = new KeyboardCarry();
  assert.equal(k.take(0), false, 'nothing held: a show never takes the keyboard');
  k.hid(false, 0);
  assert.equal(k.armed(1), false);
  k.hid(true, 100);
  k.hid(false, 150); // the same change hides again (leave() after apply()): still carried
  assert.equal(k.armed(150), true);
  assert.equal(k.expire(100 + KEYBOARD_GRACE_MS - 1), false);
  assert.equal(k.take(100 + KEYBOARD_GRACE_MS - 1), true);
  assert.equal(k.take(100 + KEYBOARD_GRACE_MS - 1), false, 'once');
  k.hid(true, 0);
  assert.equal(k.take(KEYBOARD_GRACE_MS), false, 'a show after the grace does not take it');
  k.hid(true, 0);
  assert.equal(k.expire(KEYBOARD_GRACE_MS), true);
  assert.equal(k.expire(KEYBOARD_GRACE_MS + 1), false, 'returned once');
  assert.equal(k.take(KEYBOARD_GRACE_MS + 1), false, 'and a later show does not take it');
  k.hid(true, 0);
  k.drop();
  assert.equal(k.armed(1), false);
  assert.equal(k.expire(KEYBOARD_GRACE_MS), false);
});

function keyboardRig(t, { holds = {} } = {}) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1000 });
  const feed = Object.assign(new EventEmitter(), { report() {} });
  const probe = Object.assign(new EventEmitter(), { watch() {}, stop() {}, fakeFile: null });
  const calls = [];
  const dockWin = {
    getBounds: () => ({ x: 1, y: 2, width: 3, height: 4 }),
    setBounds() {},
    showInactive: () => calls.push('show inactive'),
    hide: () => calls.push('hide'),
    setAlwaysOnTop() {},
    moveAbove() {},
    getMediaSourceId: () => 'window:99:0',
    setVisibleOnAllWorkspaces() {},
    isVisible: () => false,
  };
  const host = {
    dockWindow: () => dockWin,
    dockShowsTab() {},
    enterDocked: () => calls.push('enter'),
    leaveDocked: () => calls.push('leave'),
    layout() {},
    holdsKeyboard: (which) => !!holds[which],
    dockTakesKeyboard: (w) => calls.push(w === dockWin ? 'take' : 'take ?'),
    returnKeyboard: () => calls.push('return'),
  };
  let sub = null;
  const electron = {
    screen: { getDisplayMatching: () => ({ scaleFactor: 2, bounds: { x: 0, y: 0, width: 100, height: 100 } }) },
    app: {},
    systemPreferences: { subscribeWorkspaceNotification: (name, cb) => ((sub = cb), 1), unsubscribeWorkspaceNotification() {} },
  };
  const ctl = new DockController({ host, feed, probe, headless: false, platform: 'darwin', electron, readFront: () => {}, selfPid: SELF });
  ctl.accessory = true; // enter() leaves the app's Dock icon alone
  const rect = { x: 1, y: 2, width: 3, height: 4 };
  const target = { placement: { id: 'p1', kind: 'side', tab_id: 't1' } };
  const covering = { docked: true, show: true, rect, fullScreen: false, level: 'raised', raise: false, target, tabId: null, watch: {}, reports: [] };
  const gap = { docked: true, show: false, rect: null, target: null, watch: {}, reports: [] }; // the kind changing: no placement shown
  const none = { docked: false, show: false, rect: null, target: null, watch: {}, reports: [] };
  const state = { next: covering };
  ctl.core = { decide: () => state.next, setPlacements() {}, onSample() {}, setFront(pid) { this.front = pid; }, bound: { wid: 11 }, dockWid: null };
  const front = (pid) => sub(null, { NSWorkspaceApplicationKey: `<NSRunningApplication: 0x1 (app - ${pid})>` });
  const step = (next) => {
    state.next = next;
    ctl.apply();
  };
  return { ctl, calls, holds, step, front, covering, gap, none, tick: (ms) => t.mock.timers.tick(ms) };
}

test('docked to Browser view with the keyboard in the dock: the dock comes back with it', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  assert.deepEqual(r.calls, ['enter', 'show inactive'], 'first shown: never the keyboard');
  r.calls.length = 0;
  r.step(r.gap); // herdr's changed kind, hidden first
  r.holds.dock = false; // the hide took the window's focus
  r.tick(100);
  r.step({ ...r.covering, target: { placement: { id: 'p1', kind: 'full', tab_id: 't1' } } });
  assert.deepEqual(r.calls, ['hide', 'take']);
  assert.equal(r.ctl.debug().keyboard.taken, 1);
  r.calls.length = 0;
  r.tick(KEYBOARD_GRACE_MS * 2);
  assert.deepEqual(r.calls, [], 'no return once taken');
  r.ctl.stop();
});

test('the keyboard in the terminal (herdr\'s own key): the dock comes back without it', (t) => {
  const r = keyboardRig(t);
  r.step(r.covering);
  r.calls.length = 0;
  r.step(r.gap);
  r.step(r.covering);
  r.tick(KEYBOARD_GRACE_MS * 2);
  assert.deepEqual(r.calls, ['hide', 'show inactive']);
  assert.equal(r.ctl.debug().keyboard.taken, 0);
  assert.equal(r.ctl.debug().keyboard.returned, 0);
  r.ctl.stop();
});

test('a dock hidden with a placement still shown (moving, off screen) carries nothing', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  r.calls.length = 0;
  r.step({ ...r.covering, show: false, rect: null }); // the target is there: moving, another Space
  r.tick(KEYBOARD_GRACE_MS * 2);
  r.step(r.covering);
  assert.deepEqual(r.calls, ['hide', 'show inactive'], 'no return, no take');
  r.ctl.stop();
});

test('Browser view to none with the keyboard in the dock: it goes back to the terminal once', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  r.calls.length = 0;
  r.step(r.none);
  r.holds.dock = false;
  assert.deepEqual(r.calls, ['hide', 'leave']);
  r.tick(LEAVE_GRACE_MS - 1);
  assert.deepEqual(r.calls, ['hide', 'leave'], 'a dock may still come back');
  r.tick(1);
  assert.deepEqual(r.calls, ['hide', 'leave', 'return']);
  assert.equal(r.ctl.debug().keyboard.last, 'return');
  r.tick(KEYBOARD_GRACE_MS * 2);
  r.step(r.covering);
  assert.deepEqual(r.calls, ['hide', 'leave', 'return', 'enter', 'show inactive'], 'once; a later dock does not take it');
  r.ctl.stop();
});

test('a hide in the gap, then docking ends: the carry survives the second hide', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  r.calls.length = 0;
  r.step(r.gap);
  r.holds.dock = false;
  r.step(r.none); // leave() with the dock already hidden: not held, the carry stays
  r.tick(KEYBOARD_GRACE_MS);
  assert.deepEqual(r.calls, ['hide', 'hide', 'leave', 'return']);
  r.ctl.stop();
});

test('the user focuses the restored floating window during the leave grace: no return', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  r.calls.length = 0;
  r.step(r.none); // Browser view to none: the floating window comes back
  r.holds.dock = false;
  r.tick(LEAVE_GRACE_MS - 50);
  r.ctl.userFocused(); // the user clicks it
  assert.equal(r.ctl.debug().keyboard.last, 'dropped');
  r.tick(KEYBOARD_GRACE_MS * 2);
  assert.deepEqual(r.calls, ['hide', 'leave'], 'no return');
  r.step(r.covering);
  assert.deepEqual(r.calls, ['hide', 'leave', 'enter', 'show inactive'], 'and no take');
  r.ctl.userFocused(); // nothing waiting: nothing changes
  assert.equal(r.ctl.debug().keyboard.last, 'inactive');
  r.ctl.stop();
});

test('the user focuses a window during the kind change: the dock comes back without taking it', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  r.calls.length = 0;
  r.step(r.gap);
  r.holds.dock = false;
  r.ctl.userFocused();
  r.step(r.covering);
  r.tick(KEYBOARD_GRACE_MS * 2);
  assert.deepEqual(r.calls, ['hide', 'show inactive']);
  r.ctl.stop();
});

test('another app activated during the grace: no take, no return', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  r.calls.length = 0;
  r.step(r.gap);
  r.holds.dock = false;
  r.front(SELF); // the companion itself: still carried
  assert.equal(r.ctl.debug().keyboard.carrying, true);
  r.front(OTHER); // the user clicked the terminal
  assert.equal(r.ctl.debug().keyboard.last, 'dropped');
  r.step(r.covering);
  r.tick(KEYBOARD_GRACE_MS * 2);
  assert.deepEqual(r.calls, ['hide', 'show inactive']);
  r.step(r.none);
  r.tick(KEYBOARD_GRACE_MS * 2);
  assert.ok(!r.calls.includes('return'));
  r.ctl.stop();
});

test('floating window to docked with its keyboard: the dock takes it; without: inactive', (t) => {
  const r = keyboardRig(t, { holds: { win: true } });
  r.step(r.covering);
  assert.deepEqual(r.calls, ['enter', 'take']);
  r.calls.length = 0;
  r.holds.win = false;
  r.step(r.none);
  r.step(r.covering);
  assert.deepEqual(r.calls, ['hide', 'leave', 'enter', 'show inactive']);
  r.ctl.stop();
});

test('floating window to docked, the dock never shows (unsupported): the keyboard goes back', (t) => {
  const r = keyboardRig(t, { holds: { win: true } });
  r.step({ ...r.covering, show: false, rect: null });
  r.tick(KEYBOARD_GRACE_MS);
  assert.deepEqual(r.calls, ['enter', 'return']);
  r.ctl.stop();
  r.tick(KEYBOARD_GRACE_MS);
});

test('stop() cancels a running grace', (t) => {
  const r = keyboardRig(t, { holds: { dock: true } });
  r.step(r.covering);
  r.step(r.none);
  r.ctl.stop();
  r.tick(KEYBOARD_GRACE_MS * 2);
  assert.ok(!r.calls.includes('return'));
});

test('the browser key marks its window as having the keyboard until it blurs or KEY_HOLD_MS passed', () => {
  const m = new KeyboardMark();
  assert.equal(m.holds('dock', 0), false);
  m.mark('dock', 100);
  assert.equal(m.holds('dock', 100 + KEY_HOLD_MS - 1), true);
  assert.equal(m.holds('win', 101), false);
  assert.equal(m.holds('dock', 100 + KEY_HOLD_MS), false, 'a stale mark never counts');
  m.mark('dock', 200);
  m.blur('win');
  assert.equal(m.holds('dock', 201), true, "another window's blur leaves it");
  m.blur('dock'); // the user clicked the terminal: herdr's own key there carries nothing
  assert.equal(m.holds('dock', 202), false);
  m.mark('win', 300);
  assert.equal(m.holds('win', 301), true);
});

test('enter() asks about the floating window before docking changes anything', (t) => {
  const r = keyboardRig(t, { holds: { win: true } });
  const enter = r.ctl.host.enterDocked;
  r.ctl.host.enterDocked = () => {
    r.holds.win = false; // hiding the floating window takes its focus
    enter();
  };
  r.step(r.covering);
  assert.deepEqual(r.calls, ['enter', 'take']);
  r.ctl.stop();
});
