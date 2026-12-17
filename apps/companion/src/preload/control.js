// Control page preload: exposes window.__herdrCompanion (contract §1.4) to the main world.
// Every call goes to the main process; results are JSON, errors {error:{code,message}}.
'use strict';
const { contextBridge, ipcRenderer } = require('electron');

const call = (op, args) => ipcRenderer.invoke('herdr-companion:control', op, args === undefined ? null : args);

contextBridge.exposeInMainWorld('__herdrCompanion', {
  nonce: () => call('nonce'),
  open: (args) => call('open', args),
  select: (viewId) => call('select', viewId),
  focus: (viewId) => call('focus', viewId),
  paint: (args) => call('paint', args), // {view_id, ms}: a hidden view paints for a capture (ms 0: let go)
  close: (viewId) => call('close', viewId),
  revive: (args) => call('revive', args), // {view_id, url?}: a crashed page loads again (a new renderer); a live one is left alone
  reviveCrashed: () => call('reviveCrashed'), // every crashed page loads its address again: [{view_id, target_id}]
  show: (args) => call('show', args),
  showRemote: (args) => call('showRemote', args), // a remote companion's: {tab_id, opened_by, token, rel, focus, title}
  views: () => call('views'),
  dialogs: () => call('dialogs'), // {seq, dialogs: [{id, view_id, target_id, type, message, default_value, queued}]}
  dialog: (args) => call('dialog', args), // {view_id, id?, accept, text?}: answers the view's shown dialog
  raise: (args) => call('raise', args), // {user}: herdr's "focus companion"
  quit: () => call('quit'), // herdr's stop of a managed companion, or a headless test run; refused otherwise
  // test hooks (HERDR_COMPANION_TEST_HOOKS=1 only; unknown_op otherwise)
  __crash: () => call('__crash'),
  __hang: () => call('__hang'),
  __layout: (args) => call('__layout', args), // {width, height}: the room for pages from now on (null: the window's); answers the views' bounds
  __crash_view: (args) => call('__crash_view', args), // {view_id}: its renderer crashes
  dock_debug: () => call('dock_debug'), // the dock's inputs, decision and window bounds
  page_menu: (args) => call('page_menu', args), // the last page context menu ({close}: closes it)
  sessions_menu: () => call('sessions_menu'), // the pill menu's items as last built
  popups: () => call('popups'), // the pages' open sign-in popups (src/popups.js)
  popup_key: (args) => call('popup_key', args), // {index, key}: an app-menu key in an open popup
  bar_debug: () => call('bar_debug'), // the bar's last layout, what the bars reported, the saved pins
  view_stack: () => call('view_stack'), // the pages bottom first: [{view_id, visible}]
  view_pixels: (args) => call('view_pixels', args), // {view_id, points}: the compositor's pixels of a view (capturePage)
  send_key: (args) => call('send_key', args), // {view_id | surface: 'bar' | 'dock', keyCode, modifiers}: a key as the keyboard sends it
  strip_preview: (args) => call('strip_preview', args), // {dock, kind, features}: the floating bar as that surface; null: its own
});
