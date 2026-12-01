// Page downloads (herdr+ companion): where a download goes and what herdr hears of it. No
// Electron here: views.js hands over each `will-download` DownloadItem (fakeable in tests).
//
// Policy: the lease's `downloads` {mode, dir, max_bytes} (herdr's `[browser] downloads`,
// `downloads_dir`, `downloads_max_mb`; a remote machine's browser gets its Mac's), the last one
// kept while the link is down; without one ever (an older herdr) the defaults: save, the system
// Downloads folder's `herdr` folder, 2 GiB.
//   save   no dialog, ever: <dir>/<the page's herdr tab label>/<file name>, a free name
//          (`name (1).ext`) when that one is taken (or about to be written; compared without
//          case on macOS and Windows), names at most MAX_NAME_BYTES; the window is never raised
//          or focused
//   ask    the save dialog, starting in the system Downloads folder (the old behaviour)
//   block  every download is cancelled
// Always: only web downloads (http, https, data, blob; a local file is never copied out), a
// download over the size cap is cancelled (as soon as its size is known or it passes the
// cap), at most RATE_MAX downloads per page per RATE_WINDOW_MS (a page cannot spray files).
//
// Each download is reported (report(d)) when it starts and once when it ends:
//   {id, filename, path, origin, bytes, total, state, reason?, mime?}
// state: progressing | completed | cancelled | interrupted | blocked (never started).
// Blocked attempts are reported once per page per rate window; the next one after it says how
// many were not.

'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { downloadAllowed } = require('./context-menu.js');

// The herdr feature that takes `download` reports (browser.host_report kind `download`).
const FEATURE = 'downloads';
const MODES = new Set(['save', 'ask', 'block']);
const DEFAULT_MAX_BYTES = 2 * 1024 * 1024 * 1024;
const MAX_LABEL = 60;
// a saved file name's longest, in UTF-8 bytes (file systems count bytes; 255 is the usual
// limit), with its ` (n)` suffix and its extension
const MAX_NAME_BYTES = 200;
const RATE_MAX = 10;
const RATE_WINDOW_MS = 60_000;
// characters no file or folder name gets: separators, the ones Windows and Finder trip on,
// control characters, bidi overrides (a name that reads as another extension)
const UNSAFE = /[\u0000-\u001f\u007f-\u009f/\\:*?"<>|‪-‮⁦-⁩]/g;

// The lease's policy, every field checked; anything missing or odd is the default.
function policyFrom(raw) {
  const p = raw && typeof raw === 'object' ? raw : {};
  const mode = MODES.has(p.mode) ? p.mode : 'save';
  const dir = typeof p.dir === 'string' && p.dir.trim() ? p.dir.trim() : null;
  const max = Number(p.max_bytes);
  return { mode, dir, maxBytes: Number.isFinite(max) && max > 0 ? Math.floor(max) : DEFAULT_MAX_BYTES };
}

// Untrusted text as a name: no separators or control characters, no leading dots (no hidden
// file, never `.` or `..`), no trailing dots or spaces.
function cleanText(text) {
  return String(text == null ? '' : text)
    .normalize('NFC')
    .replace(UNSAFE, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^[.\s]+/, '')
    .replace(/[.\s]+$/, '');
}

// One folder name from untrusted text, at most `max` characters.
function cleanSegment(text, fallback, max = MAX_LABEL) {
  const s = [...cleanText(text)].slice(0, max).join('').replace(/[.\s]+$/, '');
  return s || fallback;
}

const byteLength = (s) => Buffer.byteLength(s, 'utf8');

// `stem + suffix + ext` within MAX_NAME_BYTES: the stem is cut (whole characters), the
// extension kept unless it is half the limit or more.
function fitName(stem, ext, suffix = '', maxBytes = MAX_NAME_BYTES) {
  let e = ext;
  if (byteLength(e) * 2 >= maxBytes) e = '';
  let chars = [...stem];
  while (chars.length && byteLength(chars.join('') + suffix + e) > maxBytes) chars.pop();
  const cut = chars.join('').replace(/[.\s]+$/, '');
  return (cut || 'download') + suffix + e;
}

// A name's stem and extension (`.tar.gz` counts as `.gz`; a dot file has none).
function splitName(name) {
  const ext = path.extname(name);
  return { stem: ext ? name.slice(0, -ext.length) : name, ext };
}

// The file name a download is saved as: the last part of what the page suggested, cleaned and
// within MAX_NAME_BYTES.
function cleanFilename(name) {
  const last = cleanText(String(name || '').split(/[/\\]/).pop());
  if (!last) return 'download';
  const { stem, ext } = splitName(last);
  return fitName(stem, ext);
}

// `~` / `~/x` from the home folder; anything else must be absolute (null: not usable).
function expandDir(dir, home) {
  if (!dir) return null;
  let d = dir;
  if (d === '~') d = home;
  else if (d.startsWith('~/')) d = path.join(home, d.slice(2));
  return path.isAbsolute(d) ? path.resolve(d) : null;
}

// The folder downloads go to: the policy's, else <downloads>/herdr.
function rootDir(policy, { home, downloads }) {
  return expandDir(policy.dir, home) || path.join(downloads, 'herdr');
}

function within(root, p) {
  const r = root.endsWith(path.sep) ? root : root + path.sep;
  return p.startsWith(r);
}

// `name` in `dir`, or the first free `stem (n).ext` (within MAX_NAME_BYTES too): never a taken
// path (`taken(p)`); null when none is free.
function uniquePath(dir, name, taken, now = Date.now) {
  const { stem, ext } = splitName(name);
  const first = path.join(dir, name);
  if (!taken(first)) return first;
  for (let n = 1; n < 1000; n++) {
    const p = path.join(dir, fitName(stem, ext, ` (${n})`));
    if (!taken(p)) return p;
  }
  const last = path.join(dir, fitName(stem, ext, ` (${now()})`));
  return taken(last) ? null : last;
}

// Where a download comes from, without its path or query (they may carry tokens).
function originOf(url) {
  const u = String(url || '');
  if (/^data:/i.test(u)) return 'data:';
  try {
    const o = new URL(u).origin;
    return o && o !== 'null' ? o : '';
  } catch {
    return '';
  }
}

function formatBytes(n) {
  const v = Number(n) || 0;
  if (v < 1024) return `${v} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let x = v;
  let i = -1;
  do {
    x /= 1024;
    i++;
  } while (x >= 1024 && i < units.length - 1);
  return `${x < 10 ? x.toFixed(1) : Math.round(x)} ${units[i]}`;
}

// Whether a new download may go at all (nothing on disk is looked at): null, or the
// {action: 'cancel', state, reason} that stops it.
function gateDownload({ url, totalBytes, policy }) {
  if (!downloadAllowed(url)) return { action: 'cancel', state: 'blocked', reason: 'not a web download (a local file is never copied out)' };
  if (policy.mode === 'block') return { action: 'cancel', state: 'blocked', reason: 'downloads are off ([browser] downloads = "block")' };
  const total = Number(totalBytes) || 0;
  if (total > policy.maxBytes) return { action: 'cancel', state: 'cancelled', reason: tooLarge(total, policy.maxBytes) };
  return null;
}

// Where an allowed download goes: {action: 'ask', defaultPath} | {action: 'save', dir, path} |
// a cancel. `taken(p)`: the path exists or another download is about to write it.
function placeDownload({ filename, policy, label, home, downloads, taken = () => false, now = Date.now }) {
  const name = cleanFilename(filename);
  if (policy.mode === 'ask') return { action: 'ask', defaultPath: path.join(downloads, name) };
  const root = rootDir(policy, { home, downloads });
  const dir = path.join(root, cleanSegment(label, 'browser'));
  const p = uniquePath(dir, name, taken, now);
  if (!p) return { action: 'cancel', state: 'blocked', reason: `no free file name for ${name} in ${dir}` };
  if (!within(root, p)) return { action: 'cancel', state: 'blocked', reason: 'the file name leaves the downloads folder' };
  return { action: 'save', dir, path: p };
}

// What to do with a new download: the gate, then the place.
function planDownload(args) {
  return gateDownload(args) || placeDownload(args);
}

function tooLarge(bytes, cap) {
  return `larger than the ${formatBytes(cap)} cap ([browser] downloads_max_mb): ${formatBytes(bytes)}`;
}

// The downloads of this companion: each DownloadItem handled and followed to its end.
class DownloadBook {
  // deps: {home, downloads: the system Downloads folder, fs: {existsSync, mkdirSync},
  //        now: () => ms, log, foldCase: names differ only in case are one file (default: on
  //        macOS and Windows, whose usual file systems ignore case)}
  constructor(deps = {}) {
    this.home = deps.home || '';
    this.downloads = deps.downloads || '';
    this.fs = deps.fs || fs;
    this.now = deps.now || Date.now;
    this.log = deps.log || (() => {});
    this.foldCase = deps.foldCase !== undefined ? !!deps.foldCase : process.platform === 'darwin' || process.platform === 'win32';
    this.reserved = new Set(); // keys (pathKey) of downloads still writing
    this.recent = new Map(); // rate key -> start times
    this.blocked = new Map(); // rate key -> {at, suppressed}: the blocked report of the window
    this.seq = 0;
  }

  pathKey(p) {
    return this.foldCase ? p.toLowerCase() : p;
  }

  taken(p) {
    if (this.reserved.has(this.pathKey(p))) return true;
    try {
      return this.fs.existsSync(p);
    } catch {
      return true;
    }
  }

  overRate(key) {
    const now = this.now();
    const times = (this.recent.get(key) || []).filter((t) => now - t < RATE_WINDOW_MS);
    if (times.length >= RATE_MAX) {
      this.recent.set(key, times);
      return true;
    }
    times.push(now);
    this.recent.set(key, times);
    if (this.recent.size > 200) this.recent.delete(this.recent.keys().next().value);
    return false;
  }

  // A blocked attempt is reported once per page per rate window: the others are counted and
  // the count rides on the page's next blocked report. True: report this one.
  reportBlocked(key, d) {
    const now = this.now();
    const was = this.blocked.get(key);
    if (was && now - was.at < RATE_WINDOW_MS) {
      was.suppressed += 1;
      return false;
    }
    if (was && was.suppressed) d.reason = `${d.reason || 'blocked'}; ${was.suppressed} more blocked from this page were not reported`;
    this.blocked.set(key, { at: now, suppressed: 0 });
    if (this.blocked.size > 200) this.blocked.delete(this.blocked.keys().next().value);
    return true;
  }

  // Must run synchronously inside `will-download`: the save path is set (or the download
  // cancelled) before Electron would ask. ctx: {label, policy, rateKey, report(d)}. The policy
  // and the rate are checked before anything on disk is looked at or made.
  handle(item, { label = 'browser', policy = policyFrom(null), rateKey = '', report = () => {} } = {}) {
    const url = item.getURL();
    const filename = cleanFilename(item.getFilename());
    const total = Number(item.getTotalBytes()) || 0;
    const d = {
      id: `d${++this.seq}-${this.now().toString(36)}`,
      filename,
      path: '',
      origin: originOf(url),
      bytes: 0,
      total,
      state: 'progressing',
    };
    try {
      const mime = item.getMimeType && item.getMimeType();
      if (mime) d.mime = String(mime).slice(0, 100);
    } catch {}
    const send = (x) => {
      try {
        report(x);
      } catch (e) {
        this.log('download report failed:', e && e.message);
      }
    };
    const end = (state, reason) => {
      d.state = state;
      if (reason) d.reason = reason;
      if (d.path) this.reserved.delete(this.pathKey(d.path));
      this.log('download', state, d.filename, d.path || '-', reason || '');
      if (state === 'blocked' && !this.reportBlocked(rateKey, d)) return;
      send({ ...d });
    };
    let plan = gateDownload({ url, totalBytes: total, policy });
    if (!plan && this.overRate(rateKey)) {
      plan = { action: 'cancel', state: 'blocked', reason: `more than ${RATE_MAX} downloads from this page within a minute` };
    }
    if (!plan) {
      plan = placeDownload({ filename, policy, label, home: this.home, downloads: this.downloads, taken: (p) => this.taken(p), now: this.now });
    }
    if (plan.action === 'save') {
      try {
        this.fs.mkdirSync(plan.dir, { recursive: true });
      } catch (e) {
        plan = { action: 'cancel', state: 'blocked', reason: `the folder could not be made: ${(e && e.code) || e}` };
      }
    }
    if (plan.action === 'cancel') {
      try {
        item.cancel();
      } catch {}
      end(plan.state, plan.reason);
      return d;
    }
    if (plan.action === 'save') {
      item.setSavePath(plan.path);
      d.path = plan.path;
      this.reserved.add(this.pathKey(plan.path));
    } else {
      try {
        item.setSaveDialogOptions({ defaultPath: plan.defaultPath });
      } catch {}
    }
    let capped = null;
    item.on('updated', () => {
      const got = Number(item.getReceivedBytes()) || 0;
      d.bytes = got;
      const t = Number(item.getTotalBytes()) || 0;
      if (t) d.total = t;
      if (!capped && Math.max(got, t) > policy.maxBytes) {
        capped = tooLarge(Math.max(got, t), policy.maxBytes);
        try {
          item.cancel();
        } catch {}
      }
    });
    item.once('done', (_e, state) => {
      d.bytes = Number(item.getReceivedBytes()) || d.bytes;
      if (!d.path) {
        try {
          d.path = item.getSavePath() || '';
        } catch {}
      }
      if (capped) return end('cancelled', capped);
      if (state === 'completed') return end('completed');
      if (state === 'interrupted') return end('interrupted', 'the download was interrupted');
      return end('cancelled', plan.action === 'ask' && !d.path ? 'the save dialog was cancelled' : 'the download was cancelled');
    });
    send({ ...d });
    return d;
  }
}

module.exports = {
  FEATURE,
  DEFAULT_MAX_BYTES,
  RATE_MAX,
  policyFrom,
  MAX_NAME_BYTES,
  cleanSegment,
  cleanFilename,
  fitName,
  expandDir,
  rootDir,
  uniquePath,
  originOf,
  formatBytes,
  gateDownload,
  placeDownload,
  planDownload,
  DownloadBook,
};
