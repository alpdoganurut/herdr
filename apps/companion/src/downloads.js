// Page downloads (herdr+ companion): where a download goes and what herdr hears of it. No
// Electron here: views.js hands over each `will-download` DownloadItem (fakeable in tests).
//
// Policy: the lease's `downloads` {mode, dir, max_bytes} (herdr's `[browser] downloads`,
// `downloads_dir`, `downloads_max_mb`); without one (an older herdr, a remote machine's
// browser) the defaults: save, the system Downloads folder's `herdr` folder, 2 GiB.
//   save   no dialog, ever: <dir>/<the page's herdr tab label>/<file name>, a free name
//          (`name (1).ext`) when that one is taken; the window is never raised or focused
//   ask    the save dialog, starting in the system Downloads folder (the old behaviour)
//   block  every download is cancelled
// Always: only web downloads (http, https, data, blob; a local file is never copied out), a
// download over the size cap is cancelled (as soon as its size is known or it passes the
// cap), at most RATE_MAX downloads per page per RATE_WINDOW_MS (a page cannot spray files).
//
// Each download is reported (report(d)) when it starts and once when it ends:
//   {id, filename, path, origin, bytes, total, state, reason?, mime?}
// state: progressing | completed | cancelled | interrupted | blocked (never started).

'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { downloadAllowed } = require('./context-menu.js');

// The herdr feature that takes `download` reports (browser.host_report kind `download`).
const FEATURE = 'downloads';
const MODES = new Set(['save', 'ask', 'block']);
const DEFAULT_MAX_BYTES = 2 * 1024 * 1024 * 1024;
const MAX_LABEL = 60;
const MAX_NAME = 120;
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

// One path segment from untrusted text: no separators or control characters, no leading dots
// (no hidden file, never `.` or `..`), no trailing dots or spaces, at most `max` characters
// (the extension kept when a file name is cut).
function cleanSegment(text, fallback, max = MAX_LABEL, keepExt = false) {
  let s = String(text == null ? '' : text)
    .normalize('NFC')
    .replace(UNSAFE, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^[.\s]+/, '')
    .replace(/[.\s]+$/, '');
  if ([...s].length > max) {
    const chars = [...s];
    const ext = keepExt ? path.extname(s) : '';
    const keep = ext && [...ext].length < max / 2 ? [...ext].length : 0;
    s = (chars.slice(0, max - keep).join('').replace(/[.\s]+$/, '') + (keep ? ext : '')).trim();
  }
  return s || fallback;
}

// The file name a download is saved as: the last part of what the page suggested, cleaned.
function cleanFilename(name) {
  const last = String(name || '').split(/[/\\]/).pop();
  return cleanSegment(last, 'download', MAX_NAME, true);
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

// `name` in `dir`, or the first free `stem (n).ext`: never a taken path (`taken(p)`).
function uniquePath(dir, name, taken) {
  const ext = path.extname(name);
  const stem = ext ? name.slice(0, -ext.length) : name;
  const first = path.join(dir, name);
  if (!taken(first)) return first;
  for (let n = 1; n < 1000; n++) {
    const p = path.join(dir, `${stem} (${n})${ext}`);
    if (!taken(p)) return p;
  }
  return path.join(dir, `${stem} (${Date.now()})${ext}`);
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

// What to do with a new download: {action: 'cancel', state, reason} | {action: 'ask',
// defaultPath} | {action: 'save', dir, path}. `taken(p)`: the path exists or another download
// is about to write it.
function planDownload({ url, filename, totalBytes, policy, label, home, downloads, taken = () => false }) {
  if (!downloadAllowed(url)) return { action: 'cancel', state: 'blocked', reason: 'not a web download (a local file is never copied out)' };
  if (policy.mode === 'block') return { action: 'cancel', state: 'blocked', reason: 'downloads are off ([browser] downloads = "block")' };
  const total = Number(totalBytes) || 0;
  if (total > policy.maxBytes) return { action: 'cancel', state: 'cancelled', reason: tooLarge(total, policy.maxBytes) };
  const name = cleanFilename(filename);
  if (policy.mode === 'ask') return { action: 'ask', defaultPath: path.join(downloads, name) };
  const root = rootDir(policy, { home, downloads });
  const dir = path.join(root, cleanSegment(label, 'browser'));
  const p = uniquePath(dir, name, taken);
  if (!within(root, p)) return { action: 'cancel', state: 'blocked', reason: 'the file name leaves the downloads folder' };
  return { action: 'save', dir, path: p };
}

function tooLarge(bytes, cap) {
  return `larger than the ${formatBytes(cap)} cap ([browser] downloads_max_mb): ${formatBytes(bytes)}`;
}

// The downloads of this companion: each DownloadItem handled and followed to its end.
class DownloadBook {
  // deps: {home, downloads: the system Downloads folder, fs: {existsSync, mkdirSync},
  //        now: () => ms, log}
  constructor(deps = {}) {
    this.home = deps.home || '';
    this.downloads = deps.downloads || '';
    this.fs = deps.fs || fs;
    this.now = deps.now || Date.now;
    this.log = deps.log || (() => {});
    this.reserved = new Set(); // paths of downloads still writing
    this.recent = new Map(); // rate key -> start times
    this.seq = 0;
  }

  taken(p) {
    if (this.reserved.has(p)) return true;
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

  // Must run synchronously inside `will-download`: the save path is set (or the download
  // cancelled) before Electron would ask. ctx: {label, policy, rateKey, report(d)}.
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
      if (d.path) this.reserved.delete(d.path);
      this.log('download', state, d.filename, d.path || '-', reason || '');
      send({ ...d });
    };
    let plan = planDownload({ url, filename, totalBytes: total, policy, label, home: this.home, downloads: this.downloads, taken: (p) => this.taken(p) });
    if (plan.action !== 'cancel' && this.overRate(rateKey)) {
      plan = { action: 'cancel', state: 'blocked', reason: `more than ${RATE_MAX} downloads from this page within a minute` };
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
      this.reserved.add(plan.path);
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
  cleanSegment,
  cleanFilename,
  expandDir,
  rootDir,
  uniquePath,
  originOf,
  formatBytes,
  planDownload,
  DownloadBook,
};
