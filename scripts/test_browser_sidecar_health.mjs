// Sidecar health (fork): host.mjs over its JSON-lines pipe with a fake playwright-core (no
// browser): `cdp_ping` fails within its budget when the DevTools connection stops answering
// while the stdio `ping` still does (herdr's watchdog restarts the sidecar on it); a browser
// connection's close is bounded (a re-attach and a detach answer); a step of a profile's serial
// chain that never ends no longer holds the next; a crashed tab answers tab_crashed at once
// (an op running when it crashes is cut), its buffers still answer, and navigate / reload
// revive it (the companion's `revive`, a quiet re-attach: no tab is reported closed). Also the
// loopback upgrade hook (activity.mjs hookLoopbackUpgrades): a websocket handshake to
// 127.0.0.1 goes without permessage-deflate, and its receives are heard.
// Run: node scripts/test_browser_sidecar_health.mjs   (also run by
// integration::browser_assets::tests when node is on PATH)
import { hookLoopbackUpgrades, rawEvaluate } from '../src/integration/assets/browser/activity.mjs';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import net from 'node:net';
import { existsSync } from 'node:fs';
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import { join } from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

function check(cond, msg) { if (!cond) { console.error(`FAIL: ${msg}`); process.exit(1); } }
// Playwright's bundled ws (the client the sidecar's connections use, and a server for the
// fake control page); its checks are skipped without it, a failure under the fork gate
const pwDir = [process.env.HERDR_TEST_PLAYWRIGHT_CORE, fileURLToPath(new URL('../apps/companion/node_modules/playwright-core', import.meta.url))].filter(Boolean).find((dir) => existsSync(join(dir, 'package.json')));
if (!pwDir && process.env.HERDR_REQUIRE_BROWSER_TESTS === '1') check(false, 'no playwright-core (set HERDR_TEST_PLAYWRIGHT_CORE)');
const wsBundle = pwDir ? createRequire(join(pwDir, 'package.json'))('./lib/utilsBundle.js') : null;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// The loopback upgrade hook, against a local server that only records the handshake.
{
  const seen = [];
  const server = http.createServer((_req, res) => res.end('plain'));
  server.on('upgrade', (req, socket) => {
    seen.push(req.headers['sec-websocket-extensions'] || null);
    socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n');
    setTimeout(() => { socket.write(Buffer.from([0x81, 0x02, 0x68, 0x69])); socket.end(); }, 20);
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const port = server.address().port;
  const rx = [];
  const unhook = hookLoopbackUpgrades(http, (p) => rx.push(p));
  const handshake = (host) => new Promise((resolve, reject) => {
    const req = http.request({ host, port, path: '/devtools/browser/x', headers: { Connection: 'Upgrade', Upgrade: 'websocket', 'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'dGhlIHNhbXBsZSBub25jZQ==', 'Sec-WebSocket-Extensions': 'permessage-deflate; client_max_window_bits' } });
    req.on('upgrade', (_res, socket) => {
      const done = () => { socket.destroy(); resolve(); };
      socket.once('data', () => setTimeout(done, 10));
      setTimeout(done, 1000);
    });
    req.on('error', reject);
    req.end();
  });
  await handshake('127.0.0.1');
  check(seen[0] === null, `a loopback websocket handshake goes without permessage-deflate (${seen[0]})`);
  check(rx.length >= 2 && rx.every((p) => p === port), `its upgrade and its receives are heard (${JSON.stringify(rx)})`);
  // a plain request is untouched
  const plain = await new Promise((resolve) => { const req = http.request({ host: '127.0.0.1', port, path: '/x', agent: false }, (res) => { res.resume(); resolve(res.statusCode); }); req.on('error', () => resolve(null)); req.end(); });
  check(plain === 200, `a plain request goes through (${plain})`);
  unhook();
  await handshake('127.0.0.1');
  check(seen[1] === 'permessage-deflate; client_max_window_bits', `unhooked, the offer goes again (${seen[1]})`);
  server.closeAllConnections();
  server.close();
}
console.log('ok: the loopback DevTools websocket goes without permessage-deflate');

// The hook never takes the bytes that came with the 101 from ws: a server that sends the
// upgrade and a frame in one write (Playwright's ws as the client)
if (wsBundle) {
  const server = net.createServer((socket) => {
    let head = '';
    socket.on('data', (chunk) => {
      head += chunk.toString('latin1');
      if (!head.includes('\r\n\r\n')) return;
      const key = /sec-websocket-key: *([^\r\n]+)/i.exec(head)[1].trim();
      const accept = createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
      const frame = Buffer.concat([Buffer.from([0x81, 5]), Buffer.from('hello')]);
      socket.write(Buffer.concat([Buffer.from(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`), frame]));
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const rx = [];
  const unhook = hookLoopbackUpgrades(http, (p) => rx.push(p));
  const got = await new Promise((resolve) => {
    const client = new wsBundle.ws(`ws://127.0.0.1:${server.address().port}/devtools/browser/x`, [], { perMessageDeflate: { clientNoContextTakeover: true } });
    const timer = setTimeout(() => { client.terminate(); resolve(null); }, 3000);
    client.on('message', (data) => { clearTimeout(timer); client.terminate(); resolve(String(data)); });
    client.on('error', () => {});
  });
  unhook();
  server.close();
  check(got === 'hello', `the frame that came with the 101 reaches ws (${got})`);
  check(rx.length >= 1, 'and the receive is heard');
  console.log('ok: the hook keeps the bytes that came with the upgrade');
} else console.log('skip: no playwright-core for the ws head-bytes check');

// host.mjs with a fake playwright-core. `fake.*` is reached through `eval` with a `fake:`
// expression on the T-ctl page.
const FAKE_PLAYWRIGHT = `
import { EventEmitter } from 'node:events';
export const fake = { attaches: 0, wedged: false, closeHangs: false, evalHangs: false, controlCalls: [], sessionSends: [], big: 0, rendererDead: new Set(), urls: {}, slowLoad: false, blockOnCrashed: false };
const never = () => new Promise(() => {});
class Page extends EventEmitter {
  constructor(target, at) { super(); this.target = target; this.at = at; this.frame = { url: () => this.at }; this.dead = false; }
  url() { return this.at; }
  isClosed() { return false; }
  mainFrame() { return this.frame; }
  context() { return ctx; }
  async title() { if (this.dead) return never(); return 'title of ' + this.target; }
  async evaluate(fn, arg) {
    if (typeof fn === 'string' && fn.startsWith('fake:')) return (0, eval)('(fake) => (' + fn.slice(5) + ')')(fake);
    if (JSON.stringify([String(fn), arg === undefined ? null : arg]).includes('SIDE_EFFECT')) (fake.sideEffects = fake.sideEffects || []).push(this.target);
    if (this.at.startsWith('herdr-companion://control/')) { globalThis.__herdrCompanion = api; return fn(arg); }
    if (this.dead || (fake.evalHangs && this.target !== 'T-ctl')) return never();
    if (fake.big && typeof fn === 'string') return 'x'.repeat(fake.big);
    if (typeof fn === 'function' && /visibilityState/.test(String(fn))) return true;
    if (typeof fn === 'function') return { markdown: '', full_markdown: '', main_chars: 0, headings: 0, links: 0, forms: 0, text_chars: 0 };
    return 'value of ' + this.target;
  }
  async waitForLoadState() {}
  async waitForURL(match) { if (fake.slowLoad) return never(); for (let i = 0; i < 100 && !match(new URL(this.at)); i++) await sleep(10); }
  async goto(url) { if (this.dead) return never(); this.at = url; return { status: () => 200 }; }
  async reload() { if (this.dead) return never(); return { status: () => 200 }; }
  async exposeBinding() {}
}
let ctx = null;
const api = {
  nonce: () => 'n-1',
  views: () => fake.pages.map((p) => ({ view_id: 'v' + p.target, target_id: p.target })),
  dialogs: () => ({ seq: 0, dialogs: [] }),
  revive: (arg) => {
    const target = String(arg.view_id).slice(1);
    const crashed = fake.rendererDead.delete(target);
    fake.controlCalls.push(['revive', arg.view_id, arg.url, crashed]);
    if (crashed && arg.url) {
      fake.urls[target] = arg.url;
      const page = fake.pages.find((p) => p.target === target);
      if (page) page.at = arg.url;
    }
    return { ok: true, crashed };
  },
};
const TARGETS = [['T-control', 'herdr-companion://control/'], ['T-web', 'https://example.test/'], ['T-other', 'https://other.test/'], ['T-ctl', 'https://ctl.test/']];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
fake.crash = (target) => { const page = fake.pages.find((p) => p.target === target); page.dead = true; fake.rendererDead.add(target); page.emit('crash'); };
export const chromium = { async connectOverCDP(url) {
  if (fake.failConnect) throw new Error('connect refused (fake)');
  // a crashed view's page init holds the connect, unless the companion revived them first
  // (the sidecar's sweep over the fake control page's own server)
  if (fake.blockOnCrashed && fake.rendererDead.size) {
    const port = new URL(url).port;
    const swept = await fetch('http://127.0.0.1:' + port + '/swept').then((r) => r.json()).catch(() => []);
    for (const target of swept) fake.rendererDead.delete(target);
    if (fake.rendererDead.size) return never();
  }
  fake.attaches++;
  // a fresh connection: new Page objects for the same targets (a revived page answers again)
  fake.pages = TARGETS.map(([t, u]) => new Page(t, fake.urls[t] || u));
  ctx = new EventEmitter();
  ctx.pages = () => fake.pages;
  ctx.newCDPSession = async (page) => ({
    on() {}, async detach() {},
    async send(method) {
      fake.sessionSends.push(method + ' ' + page.target);
      if (method === 'Target.getTargetInfo') return { targetInfo: { targetId: page.target } };
      if (method === 'Page.getFrameTree' && fake.frameTreeHangs) return never();
      return {};
    },
  });
  const browser = new EventEmitter();
  let up = true;
  browser.contexts = () => [ctx];
  browser.isConnected = () => up;
  browser.version = () => '1';
  browser.newBrowserCDPSession = async () => ({
    async detach() {},
    async send(method) { if (method === 'Browser.getVersion' && fake.wedged) return never(); return { product: 'fake' }; },
  });
  browser.close = async () => { if (fake.closeHangs) return never(); if (up) { up = false; browser.emit('disconnected'); for (const p of fake.pages) p.emit('close'); } };
  return browser;
} };
`;

const assets = fileURLToPath(new URL('../src/integration/assets/browser/', import.meta.url));
const tmp = mkdtempSync(join(os.tmpdir(), 'herdr-sidecar-health-'));
process.on('exit', () => { try { rmSync(tmp, { recursive: true, force: true }); } catch {} });
for (const f of ['host.mjs', 'activity.mjs', 'extract.mjs', 'package.json']) cpSync(join(assets, f), join(tmp, f));
const pw = join(tmp, 'node_modules/playwright-core');
mkdirSync(pw, { recursive: true });
writeFileSync(join(pw, 'package.json'), JSON.stringify({ name: 'playwright-core', version: '0.0.0', type: 'module', main: 'index.mjs' }));
writeFileSync(join(pw, 'index.mjs'), FAKE_PLAYWRIGHT);

function startHost() {
  const child = spawn(process.execPath, ['--expose-gc', join(tmp, 'host.mjs')], { cwd: tmp, stdio: ['pipe', 'pipe', 'inherit'], env: { ...process.env, NODE_NO_WARNINGS: '1' } });
  const waiting = new Map();
  const events = [];
  let nextId = 1;
  readline.createInterface({ input: child.stdout }).on('line', (line) => {
    const msg = JSON.parse(line);
    if (msg.event) { events.push(msg); return; }
    const done = waiting.get(msg.id);
    waiting.delete(msg.id);
    if (done) done(msg);
  });
  const call = (op, fields = {}) => new Promise((resolve, reject) => {
    const id = nextId++;
    const t0 = Date.now();
    const timer = setTimeout(() => reject(new Error(`${op} never answered`)), 20000);
    waiting.set(id, (msg) => { clearTimeout(timer); msg.ms = Date.now() - t0; resolve(msg); });
    child.stdin.write(JSON.stringify({ id, op, profile: 'companion', args: {}, deadline_ms: 5000, ...fields }) + '\n');
  });
  const ended = new Promise((resolve) => child.on('exit', resolve));
  return {
    call, events,
    attach: (args = {}) => call('attach', { args: { kind: 'companion', port: 1, nonce: 'n-1', ...args } }),
    fake: async (expr) => { const r = await call('eval', { target: 'T-ctl', args: { expr: `fake:${expr}` } }); check(r.ok, `fake eval ${JSON.stringify(r)}`); return r.result.value; },
    stop: () => { child.stdin.end(); return ended; },
  };
}

// cdp_ping: answers per attached profile; a DevTools connection that stops answering fails it
// within the budget while the stdio ping still answers
{
  const host = startHost();
  const none = await host.call('cdp_ping', { profile: undefined, args: { budget_ms: 300 } });
  check(none.ok && JSON.stringify(none.result.profiles) === '{}', `no profile, nothing to ping (${JSON.stringify(none)})`);
  check((await host.attach()).ok, 'attaches');
  const ping = await host.call('ping', { profile: undefined });
  check(ping.ok && ping.result.cdp_last_rx && 'companion' in ping.result.cdp_last_rx, `ping answers cdp_last_rx per attached profile (${JSON.stringify(ping.result)})`);
  const good = await host.call('cdp_ping', { profile: undefined, args: { budget_ms: 300 } });
  check(good.ok && good.result.profiles.companion.ok === true && good.result.profiles.companion.attached === true, `a live DevTools connection answers (${JSON.stringify(good.result)})`);
  await host.fake('(fake.wedged = true)');
  const bad = await host.call('cdp_ping', { profile: undefined, args: { budget_ms: 300 } });
  const c = bad.result && bad.result.profiles.companion;
  check(bad.ok && c && c.ok === false && c.code === 'cdp_timeout' && bad.ms < 1500, `a DevTools connection that does not answer fails within the budget (${JSON.stringify(bad)})`);
  check((await host.call('ping', { profile: undefined })).ok, 'while the stdio ping still answers');
  await host.fake('(fake.wedged = false)');

  // a re-attach to another port closes the old connection: bounded when its close never ends
  await host.fake('(fake.closeHangs = true)');
  const moved = await host.attach({ port: 2 });
  check(moved.ok && moved.ms < 4000, `a re-attach whose old connection never closes answers (${moved.ms} ms)`);
  check(!host.events.some((e) => e.kind === 'closed'), `the replaced connection reports no tab closed (${JSON.stringify(host.events.filter((e) => e.kind === 'closed'))})`);
  const detached = await host.call('detach');
  check(detached.ok && detached.ms < 4000, `a detach whose close never ends answers (${detached.ms} ms)`);
  await host.stop();
}
console.log('ok: cdp_ping, bounded closes');

// crashed tabs
{
  const host = startHost();
  check((await host.attach()).ok, 'attaches');
  host.events.length = 0;
  await host.fake("(fake.crash('T-web'), 1)");
  const read = await host.call('read', { target: 'T-web' });
  check(read.error && read.error.code === 'tab_crashed' && /reload it .* or close it/.test(read.error.message) && read.ms < 1000, `an op on a crashed tab answers tab_crashed at once (${JSON.stringify(read)})`);
  for (const op of ['eval', 'screenshot', 'act', 'wait', 'scroll', 'links', 'focus', 'select', 'dialog']) {
    const r = await host.call(op, { target: 'T-web', args: { expr: '1', kind: 'click', selector: 'a', text: 'x', to: 'top' } });
    check(r.error && r.error.code === 'tab_crashed', `${op} on a crashed tab: tab_crashed (${JSON.stringify(r)})`);
  }
  const buf = await host.call('console', { target: 'T-web' });
  check(buf.ok, `its console buffer still answers (${JSON.stringify(buf.error)})`);
  check(host.events.some((e) => e.kind === 'crashed' && e.target === 'T-web'), 'herdr hears the crash at once');
  const back = await host.call('history', { target: 'T-web', args: { action: 'back' } });
  check(back.error && back.error.code === 'tab_crashed', `back on a crashed tab: tab_crashed (${JSON.stringify(back)})`);

  // an op running when its tab crashes is cut then, not at its deadline
  await host.fake('(fake.evalHangs = true)');
  const running = host.call('eval', { target: 'T-other', args: { expr: 'x' }, deadline_ms: 10000 });
  await sleep(100);
  await host.fake("(fake.crash('T-other'), 1)");
  const cut = await running;
  check(cut.error && cut.error.code === 'tab_crashed' && cut.ms < 2000, `an op running when the tab crashes answers tab_crashed then (${JSON.stringify(cut)})`);
  await host.fake('(fake.evalHangs = false)');

  // navigate revives it: the companion reloads the view, the profile attaches again quietly
  host.events.length = 0;
  const attachesBefore = await host.fake('fake.attaches');
  const nav = await host.call('navigate', { target: 'T-web', args: { url: 'https://example.test/again' } });
  check(nav.ok && nav.page.url === 'https://example.test/again', `navigate on a crashed tab revives it (${JSON.stringify(nav)})`);
  check(JSON.stringify(await host.fake('fake.controlCalls')) === JSON.stringify([['revive', 'vT-web', 'https://example.test/again', true]]), `through the companion's revive of its view, with the new address (${JSON.stringify(await host.fake('fake.controlCalls'))})`);
  check(host.events.some((e) => e.kind === 'revived' && e.target === 'T-web'), 'herdr hears it revived');
  check(await host.fake('fake.attaches') === attachesBefore + 1, 'and a fresh connection');
  check(!host.events.some((e) => e.kind === 'closed' || (e.event === 'browser' && e.kind === 'disconnected')), `no tab is reported closed, no disconnect (${JSON.stringify(host.events)})`);
  const after = await host.call('eval', { target: 'T-web', args: { expr: '1' } });
  check(after.ok, `the tab is driven again (${JSON.stringify(after)})`);
  // the other crashed tab came back with the fresh connection too (its page is a new one)
  const other = await host.call('history', { target: 'T-other', args: { action: 'reload' }, deadline_ms: 5000 });
  check(other.ok, `reload of a tab that crashed before the re-attach answers (${JSON.stringify(other)})`);
  // herdr's word that a tab crashed (the companion told it) while its page answers: a plain
  // navigate, no revive
  const alive = await host.call('navigate', { target: 'T-other', args: { url: 'https://other.test/2', crashed: true } });
  check(alive.ok && (await host.fake('fake.controlCalls.length')) === 1, `herdr's mark on a page that answers revives nothing (${JSON.stringify(alive)})`);
  // … and while it does not answer: the companion loads the new address in a new renderer,
  // no fresh connection (Playwright did not see a crash)
  await host.fake('(fake.evalHangs = true)');
  const attachesNow = await host.fake('fake.attaches');
  const told = await host.call('navigate', { target: 'T-other', args: { url: 'https://other.test/3', crashed: true } });
  await host.fake('(fake.evalHangs = false)');
  const calls = await host.fake('fake.controlCalls');
  check(told.ok && JSON.stringify(calls[1]) === JSON.stringify(['revive', 'vT-other', 'https://other.test/3', true]) && (await host.fake('fake.attaches')) === attachesNow, `navigate with herdr's mark on a dead page revives it in place (${JSON.stringify({ told, calls })})`);
  // a revive whose re-attach fails: retryable, and herdr hears the profile is not attached
  await host.fake("(fake.crash('T-web'), 1)");
  await host.fake('(fake.failConnect = true)');
  host.events.length = 0;
  const failed = await host.call('navigate', { target: 'T-web', args: { url: 'https://example.test/3' } });
  check(failed.error && failed.error.code === 'browser_host_restarted', `a failed re-attach is retryable (${JSON.stringify(failed)})`);
  check(host.events.some((e) => e.event === 'browser' && e.kind === 'detached' && e.profile === 'companion'), `herdr hears the profile is not attached (${JSON.stringify(host.events)})`);
  const gone = await host.call('read', { target: 'T-web' });
  check(gone.error && gone.error.code === 'browser_host_restarted', `ops answer retry until herdr attaches again (${JSON.stringify(gone)})`);
  check((await host.call('ping', { profile: undefined })).ok, 'the sidecar itself still answers');
  // herdr's next call attaches again (fake state lives in the module: reached after the attach)
  const reattached = await host.call('attach', { args: { kind: 'companion', port: 1, nonce: 'n-1' } });
  check(!reattached.ok, 'while the browser refuses, the attach fails');
  await host.stop();
}
console.log('ok: crashed tabs fail fast and revive');

// a revive whose navigation then times out: herdr still hears it revived (its crash mark
// goes), the op answers the timeout
{
  const host = startHost();
  check((await host.attach()).ok, 'attaches');
  await host.fake("(fake.crash('T-web'), 1)");
  await host.fake('(fake.slowLoad = true)');
  host.events.length = 0;
  const slow = await host.call('navigate', { target: 'T-web', args: { url: 'https://example.test/slow' }, deadline_ms: 9000 });
  check(slow.error && slow.error.code === 'browser_timeout', `the slow load answers browser_timeout (${JSON.stringify(slow)})`);
  check(host.events.some((e) => e.kind === 'revived' && e.target === 'T-web'), `and herdr heard it revived (${JSON.stringify(host.events)})`);
  await host.stop();
}
console.log('ok: a revive whose load times out still clears the crash');

// ops' results are not kept for the tab's life (each op's crash waiter goes with it)
{
  const host = startHost();
  check((await host.attach()).ok, 'attaches');
  const heap = () => host.fake('(globalThis.gc(), globalThis.gc(), process.memoryUsage().heapUsed)');
  await host.fake('(fake.big = 256 * 1024)');
  for (let i = 0; i < 10; i++) await host.call('eval', { target: 'T-web', args: { expr: 'big' } });
  const before = await heap();
  for (let i = 0; i < 120; i++) {
    const r = await host.call('eval', { target: 'T-web', args: { expr: 'big' } });
    check(r.ok, `eval ${i}`);
  }
  const grown = (await heap()) - before;
  check(grown < 12 * 1024 * 1024, `120 ops of 256 KiB results leave the heap flat (${Math.round(grown / 1024)} KiB grown)`);
  // ops the request's deadline answers while they still hang take their waiter off too
  await host.fake('(fake.evalHangs = true)');
  for (let i = 0; i < 20; i++) {
    const r = await host.call('eval', { target: 'T-web', args: { expr: 'x' }, deadline_ms: 200 });
    check(r.error && r.error.code === 'browser_timeout', `a hung op times out (${JSON.stringify(r)})`);
  }
  const ping = await host.call('ping', { profile: undefined });
  check(ping.ok && ping.result.crash_waiters === 0, `20 timed-out ops leave no crash waiter (${JSON.stringify(ping.result)})`);
  await host.fake('(fake.evalHangs = false)');
  await host.stop();
}
console.log('ok: no op result outlives its op');

// a second crashed view could hold the connect of a re-attach: every crashed view of the
// companion loads again first, through the control page over a raw DevTools socket
if (wsBundle) {
  let swept = [];
  const evaluated = [];
  const server = http.createServer((req, res) => {
    const port = server.address().port;
    res.setHeader('content-type', 'application/json');
    if (req.url === '/json/list') return res.end(JSON.stringify([{ url: 'herdr-companion://control/', webSocketDebuggerUrl: `ws://127.0.0.1:${port}/ctl` }]));
    if (req.url === '/swept') return res.end(JSON.stringify(swept));
    res.end('{}');
  });
  const wss = new wsBundle.wsServer({ server });
  wss.on('connection', (ws) => ws.on('message', (data) => {
    const msg = JSON.parse(String(data));
    evaluated.push(msg.params && msg.params.expression);
    swept = ['T-other'];
    ws.send(JSON.stringify({ id: msg.id, result: { result: { type: 'object', value: [{ view_id: 'vT-other', target_id: 'T-other' }] } } }));
  }));
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const port = server.address().port;
  const value = await rawEvaluate(port, 'herdr-companion://control/', '1+1', 2000);
  check(JSON.stringify(value) === JSON.stringify([{ view_id: 'vT-other', target_id: 'T-other' }]), `rawEvaluate answers the value (${JSON.stringify(value)})`);
  check(await rawEvaluate(port, 'nothing://', '1', 2000) === null, 'no such page: null');
  swept = [];
  evaluated.length = 0;
  const host = startHost();
  check((await host.attach({ port })).ok, 'attaches');
  await host.fake("(fake.crash('T-web'), fake.crash('T-other'), fake.blockOnCrashed = true, 1)");
  host.events.length = 0;
  const nav = await host.call('navigate', { target: 'T-web', args: { url: 'https://example.test/back' }, deadline_ms: 15000 });
  check(nav.ok, `the revive's re-attach is not held by the other crashed view (${JSON.stringify(nav)})`);
  check(evaluated.some((e) => /reviveCrashed/.test(e)), 'the companion was asked to revive its crashed views');
  const revived = host.events.filter((e) => e.kind === 'revived').map((e) => e.target).sort();
  check(JSON.stringify(revived) === JSON.stringify(['T-other', 'T-web']), `herdr hears both revived (${JSON.stringify(revived)})`);
  await host.stop();
  wss.close();
  server.close();
  console.log('ok: crashed views are revived before a re-attach');
} else console.log('skip: no playwright-core for the crashed-views sweep');

// Fork (browser stall signals): a page whose overlay never goes up (a frozen renderer) still
// gets the sidecar's own answer by the op's deadline, not none at all (which herdr reads as
// a stuck driver)
{
  const host = startHost();
  check((await host.attach()).ok, 'attaches');
  await host.fake('(fake.frameTreeHangs = true)');
  const frozen = await host.call('eval', { target: 'T-web', args: { expr: 'SIDE_EFFECT' }, deadline_ms: 1500, activity: { frame: true, color: '#aa6eff', linger_ms: 0 } });
  check(frozen.ms < 3000, `an op whose overlay hangs is answered by its deadline (${JSON.stringify(frozen)})`);
  check(frozen.error && frozen.error.code === 'browser_timeout' && /nothing was done/.test(frozen.error.message), `with a timeout that says nothing was done (${JSON.stringify(frozen)})`);
  await sleep(300);
  const effects = await host.fake('(fake.sideEffects || []).length');
  check(effects === 0, `the op never ran after its timeout answer (${effects} side effects)`);
  // with budget left after the capped overlay, the op still runs
  const late = await host.call('eval', { target: 'T-web', args: { expr: 'SIDE_EFFECT' }, deadline_ms: 5000, activity: { frame: true, color: '#aa6eff', linger_ms: 0 } });
  check(late.ok && late.ms >= 2900, `an op with budget left after the overlay's 3 s runs (${JSON.stringify(late)})`);
  check(await host.fake('(fake.sideEffects || []).length') === 1, 'and its side effect happens once');
  await host.fake('(fake.frameTreeHangs = false)');
  await host.stop();
}
console.log('ok: a hung overlay does not keep the sidecar from answering its deadline');

// a serial step that never ends no longer holds the next (open through the control page)
{
  const host = startHost();
  check((await host.attach()).ok, 'attaches');
  await host.fake("(globalThis.__herdrCompanion.open = () => new Promise(() => {}), 1)");
  const stuck = await host.call('open', { args: { url: 'https://a.test/' }, deadline_ms: 1200 });
  check(stuck.error && stuck.ms < 4000, `an open the companion never answers fails (${JSON.stringify(stuck)})`);
  await host.fake("(globalThis.__herdrCompanion.open = () => ({ view_id: 'vT-other', target_id: 'T-other' }), 1)");
  const next = await host.call('open', { args: { url: 'https://b.test/' }, deadline_ms: 5000 });
  check(next.ok && next.result.target === 'T-other', `the next open is not held behind it (${JSON.stringify(next)})`);
  await host.stop();
}
console.log('ok: a stuck serial step does not hold the next');
