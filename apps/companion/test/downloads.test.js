'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');
const d = require('../src/downloads.js');

// A DownloadItem as Electron hands it to will-download: records what the handler does.
class FakeItem extends EventEmitter {
  constructor({ url = 'https://files.test/a/report.pdf?token=s3cret', filename = 'report.pdf', total = 1000, mime = 'application/pdf' } = {}) {
    super();
    this.url = url;
    this.filename = filename;
    this.total = total;
    this.mime = mime;
    this.received = 0;
    this.savePath = '';
    this.calls = [];
  }
  getURL() {
    return this.url;
  }
  getFilename() {
    return this.filename;
  }
  getTotalBytes() {
    return this.total;
  }
  getReceivedBytes() {
    return this.received;
  }
  getMimeType() {
    return this.mime;
  }
  getSavePath() {
    return this.savePath;
  }
  setSavePath(p) {
    this.calls.push('setSavePath');
    this.savePath = p;
  }
  setSaveDialogOptions(o) {
    this.calls.push('setSaveDialogOptions');
    this.dialog = o;
  }
  cancel() {
    this.calls.push('cancel');
  }
  // anything that would bring a window up: a download must never call it
  focus() {
    this.calls.push('focus');
  }
  finish(state = 'completed') {
    this.emit('done', {}, state);
  }
}

function tmp() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'herdr-dl-'));
}

function book(downloads, extra = {}) {
  return new d.DownloadBook({ home: '/Users/x', downloads, log: () => {}, ...extra });
}

test('the default policy saves into the Downloads herdr folder, 2 GiB cap', () => {
  assert.deepStrictEqual(d.policyFrom(null), { mode: 'save', dir: null, maxBytes: 2 * 1024 ** 3 });
  assert.deepStrictEqual(d.policyFrom({ mode: 'ask', dir: ' ~/dl ', max_bytes: 5 }), { mode: 'ask', dir: '~/dl', maxBytes: 5 });
  assert.strictEqual(d.policyFrom({ mode: 'loud', max_bytes: -1 }).mode, 'save');
  assert.strictEqual(d.policyFrom({ max_bytes: 'x' }).maxBytes, d.DEFAULT_MAX_BYTES);
  assert.strictEqual(d.rootDir(d.policyFrom(null), { home: '/h', downloads: '/h/Downloads' }), '/h/Downloads/herdr');
  assert.strictEqual(d.rootDir(d.policyFrom({ dir: '~/x' }), { home: '/h', downloads: '/h/Downloads' }), '/h/x');
  assert.strictEqual(d.rootDir(d.policyFrom({ dir: 'relative' }), { home: '/h', downloads: '/h/Downloads' }), '/h/Downloads/herdr');
});

test('a save goes to <dir>/<tab label>/<file> with no dialog and no focus', () => {
  const root = tmp();
  const reports = [];
  const item = new FakeItem();
  const rec = book(root).handle(item, { label: 'auth fix', policy: d.policyFrom(null), report: (r) => reports.push(r) });
  const want = path.join(root, 'herdr', 'auth fix', 'report.pdf');
  assert.strictEqual(item.savePath, want);
  assert.deepStrictEqual(item.calls, ['setSavePath']); // synchronous, no dialog, no cancel, no focus
  assert.ok(fs.statSync(path.dirname(want)).isDirectory());
  assert.strictEqual(rec.path, want);
  assert.strictEqual(reports.length, 1);
  assert.strictEqual(reports[0].state, 'progressing');
  assert.strictEqual(reports[0].origin, 'https://files.test'); // never the path or the token
  item.received = 1000;
  item.emit('updated', {}, 'progressing');
  item.finish('completed');
  assert.strictEqual(reports.length, 2);
  assert.deepStrictEqual(
    { state: reports[1].state, bytes: reports[1].bytes, path: reports[1].path, filename: reports[1].filename, mime: reports[1].mime },
    { state: 'completed', bytes: 1000, path: want, filename: 'report.pdf', mime: 'application/pdf' },
  );
  assert.ok(!item.calls.includes('focus'));
});

test('a taken name gets a free one, never an overwrite, also for downloads still writing', () => {
  const root = tmp();
  const dir = path.join(root, 'herdr', 'tab');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'a.txt'), 'old');
  const b = book(root);
  const one = new FakeItem({ filename: 'a.txt' });
  const two = new FakeItem({ filename: 'a.txt' });
  b.handle(one, { label: 'tab' });
  b.handle(two, { label: 'tab' });
  assert.strictEqual(one.savePath, path.join(dir, 'a (1).txt'));
  assert.strictEqual(two.savePath, path.join(dir, 'a (2).txt')); // the first is reserved while it writes
  assert.strictEqual(fs.readFileSync(path.join(dir, 'a.txt'), 'utf8'), 'old');
  one.finish('cancelled');
  const three = new FakeItem({ filename: 'a.txt' });
  b.handle(three, { label: 'tab' });
  assert.strictEqual(three.savePath, path.join(dir, 'a (1).txt')); // free again
  assert.strictEqual(d.uniquePath('/d', 'noext', (p) => p === '/d/noext'), '/d/noext (1)');
});

test('file names and labels cannot leave the folder or hide', () => {
  assert.strictEqual(d.cleanFilename('../../etc/passwd'), 'passwd');
  assert.strictEqual(d.cleanFilename('..\\..\\boot.ini'), 'boot.ini');
  assert.strictEqual(d.cleanFilename('.bashrc'), 'bashrc');
  assert.strictEqual(d.cleanFilename('..'), 'download');
  assert.strictEqual(d.cleanFilename(''), 'download');
  assert.strictEqual(d.cleanFilename('a‮fdp.exe'), 'a fdp.exe');
  assert.strictEqual(d.cleanFilename('x:y*z?.zip'), 'x y z.zip');
  const long = d.cleanFilename('n'.repeat(300) + '.tar.gz');
  assert.ok(long.endsWith('.gz') && Buffer.byteLength(long) <= d.MAX_NAME_BYTES, long);
  assert.strictEqual(d.cleanSegment('../..', 'browser'), 'browser');
  assert.strictEqual(d.cleanSegment('a/b\\c', 'browser'), 'a b c');
  assert.strictEqual(d.cleanSegment(' ✻ claude: auth ', 'browser'), '✻ claude auth');
  const root = tmp();
  const item = new FakeItem({ filename: '../../../x.sh' });
  book(root).handle(item, { label: '../../..' });
  assert.strictEqual(item.savePath, path.join(root, 'herdr', 'browser', 'x.sh'));
});

test('local files and other schemes are blocked and reported, never saved', () => {
  for (const url of ['file:///etc/passwd', 'chrome://settings', 'javascript:1', '']) {
    const reports = [];
    const item = new FakeItem({ url });
    book(tmp()).handle(item, { report: (r) => reports.push(r) });
    assert.deepStrictEqual(item.calls, ['cancel'], url);
    assert.strictEqual(reports.length, 1);
    assert.strictEqual(reports[0].state, 'blocked');
  }
  for (const url of ['data:text/plain,hi', 'blob:https://a.test/1234']) {
    const item = new FakeItem({ url });
    book(tmp()).handle(item, {});
    assert.deepStrictEqual(item.calls, ['setSavePath'], url);
  }
  assert.strictEqual(d.originOf('blob:https://a.test/1234'), 'https://a.test');
  assert.strictEqual(d.originOf('data:text/plain,hi'), 'data:');
});

test('block cancels, ask keeps the dialog and learns the path at the end', () => {
  const reports = [];
  const blocked = new FakeItem();
  book(tmp()).handle(blocked, { policy: d.policyFrom({ mode: 'block' }), report: (r) => reports.push(r) });
  assert.deepStrictEqual(blocked.calls, ['cancel']);
  assert.match(reports[0].reason, /downloads = "block"/);
  const root = tmp();
  const asked = new FakeItem();
  const out = [];
  book(root).handle(asked, { policy: d.policyFrom({ mode: 'ask' }), report: (r) => out.push(r) });
  assert.deepStrictEqual(asked.calls, ['setSaveDialogOptions']);
  assert.strictEqual(asked.dialog.defaultPath, path.join(root, 'report.pdf'));
  asked.savePath = '/Users/x/Desktop/report.pdf';
  asked.finish('completed');
  assert.strictEqual(out[1].path, '/Users/x/Desktop/report.pdf');
  const dismissed = new FakeItem();
  const gone = [];
  book(root).handle(dismissed, { policy: d.policyFrom({ mode: 'ask' }), report: (r) => gone.push(r) });
  dismissed.finish('cancelled');
  assert.match(gone[1].reason, /save dialog was cancelled/);
});

test('the size cap cancels a known size at once and an unknown one when it passes', () => {
  const reports = [];
  const big = new FakeItem({ total: 3 * 1024 ** 3 });
  book(tmp()).handle(big, { report: (r) => reports.push(r) });
  assert.deepStrictEqual(big.calls, ['cancel']);
  assert.strictEqual(reports[0].state, 'cancelled');
  assert.match(reports[0].reason, /larger than the 2\.0 GB cap/);
  const out = [];
  const stream = new FakeItem({ total: 0 });
  book(tmp()).handle(stream, { policy: d.policyFrom({ max_bytes: 100 }), report: (r) => out.push(r) });
  assert.deepStrictEqual(stream.calls, ['setSavePath']);
  stream.received = 50;
  stream.emit('updated', {}, 'progressing');
  assert.deepStrictEqual(stream.calls, ['setSavePath']);
  stream.received = 150;
  stream.emit('updated', {}, 'progressing');
  assert.deepStrictEqual(stream.calls, ['setSavePath', 'cancel']);
  stream.finish('cancelled');
  assert.strictEqual(out[1].state, 'cancelled');
  assert.match(out[1].reason, /cap/);
});

test('a page that sprays downloads is cut off, its blocked attempts reported once per window', () => {
  let now = 1000;
  const root = tmp();
  const made = [];
  const counting = { existsSync: fs.existsSync, mkdirSync: (p, o) => made.push(p) && fs.mkdirSync(p, o) };
  const b = book(root, { now: () => now, fs: counting });
  const reports = [];
  const items = [];
  for (let i = 0; i < d.RATE_MAX + 5; i++) {
    const item = new FakeItem({ filename: `f${i}.txt` });
    items.push(item);
    b.handle(item, { rateKey: 'v1', label: 'tab', report: (r) => reports.push(r) });
  }
  const blocked = reports.filter((r) => r.state === 'blocked');
  assert.strictEqual(blocked.length, 1, 'one blocked report per window');
  assert.strictEqual(items.filter((i) => i.calls.includes('cancel')).length, 5, 'every one over the rate is cancelled');
  assert.strictEqual(made.length, d.RATE_MAX, 'a blocked one makes no folder');
  // the next window: the next blocked one says how many were not reported
  now += 61_000;
  const policy = d.policyFrom({ mode: 'block' });
  b.handle(new FakeItem(), { rateKey: 'v1', policy, report: (r) => reports.push(r) });
  assert.match(reports.at(-1).reason, /4 more blocked from this page were not reported/);
  const other = new FakeItem();
  b.handle(other, { rateKey: 'v2' });
  assert.deepStrictEqual(other.calls, ['setSavePath']); // another page is not affected
});

test('the policy is checked before anything on disk', () => {
  const touched = [];
  const spy = { existsSync: (p) => touched.push(p) && false, mkdirSync: (p) => touched.push(p) };
  for (const [policy, total] of [[d.policyFrom({ mode: 'block' }), 1], [d.policyFrom({ max_bytes: 10 }), 50]]) {
    const item = new FakeItem({ total });
    book('/nowhere', { fs: spy }).handle(item, { policy });
    assert.deepStrictEqual(item.calls, ['cancel']);
  }
  const local = new FakeItem({ url: 'file:///etc/passwd' });
  book('/nowhere', { fs: spy }).handle(local, {});
  assert.deepStrictEqual(touched, []);
});

test('names stay within the byte limit with their suffix and extension', () => {
  const wide = '日本語'.repeat(40) + '.pdf'; // 3 bytes a character
  const name = d.cleanFilename(wide);
  assert.ok(name.endsWith('.pdf') && Buffer.byteLength(name) <= d.MAX_NAME_BYTES, name);
  const root = tmp();
  const dir = path.join(root, 'herdr', 'tab');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, name), 'x');
  const item = new FakeItem({ filename: wide });
  book(root).handle(item, { label: 'tab' });
  const saved = path.basename(item.savePath);
  assert.ok(saved.endsWith(' (1).pdf') && Buffer.byteLength(saved) <= d.MAX_NAME_BYTES, saved);
});

test('with no free name the download is cancelled, never overwriting', () => {
  const out = [];
  const item = new FakeItem({ filename: 'a.txt' });
  book('/x', { fs: { existsSync: () => true, mkdirSync: () => {} } }).handle(item, { report: (r) => out.push(r) });
  assert.deepStrictEqual(item.calls, ['cancel']);
  assert.match(out[0].reason, /no free file name/);
});

test('a name that differs only in case is the same file on macOS and Windows', () => {
  const root = tmp();
  const folded = book(root, { foldCase: true, fs: { existsSync: () => false, mkdirSync: () => {} } });
  const one = new FakeItem({ filename: 'Report.pdf' });
  const two = new FakeItem({ filename: 'report.PDF' });
  folded.handle(one, { label: 'tab' });
  folded.handle(two, { label: 'tab' });
  assert.strictEqual(path.basename(two.savePath), 'report (1).PDF');
  const exact = book(root, { foldCase: false, fs: { existsSync: () => false, mkdirSync: () => {} } });
  const three = new FakeItem({ filename: 'Report.pdf' });
  const four = new FakeItem({ filename: 'report.PDF' });
  exact.handle(three, { label: 'tab' });
  exact.handle(four, { label: 'tab' });
  assert.strictEqual(path.basename(four.savePath), 'report.PDF');
});

test('an interrupted download says so', () => {
  const out = [];
  const item = new FakeItem();
  book(tmp()).handle(item, { report: (r) => out.push(r) });
  item.finish('interrupted');
  assert.strictEqual(out[1].state, 'interrupted');
});

test('a folder that cannot be made blocks the download instead of asking', () => {
  const out = [];
  const item = new FakeItem();
  const failing = {
    existsSync: () => false,
    mkdirSync: () => {
      throw Object.assign(new Error('no'), { code: 'EACCES' });
    },
  };
  book('/nowhere', { fs: failing }).handle(item, { report: (r) => out.push(r) });
  assert.deepStrictEqual(item.calls, ['cancel']);
  assert.match(out[0].reason, /EACCES/);
});

test('views.js hands every session download over synchronously, never the dialog', () => {
  const src = fs.readFileSync(path.join(__dirname, '..', 'src', 'views.js'), 'utf8');
  const guard = src.slice(src.indexOf('function guardDownloads'), src.indexOf('function within'));
  assert.ok(!/setSaveDialogOptions|await|setTimeout|focus|show\(/.test(guard), guard);
  assert.strictEqual((src.match(/guardDownloads\(ses\)/g) || []).length, 0); // every session gets the handler
  const handler = src.slice(src.indexOf('  handleDownload(item, wc)'), src.indexOf('  ownerViewId(wc)'));
  assert.ok(!/focus|show\(|raise|moveTop/.test(handler), handler);
});
