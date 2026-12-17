# herdr+ configuration guide

What you can turn on or off in herdr+, what it starts as, and where to change it.

- **Config file:** `~/.config/herdr/config.toml` (`$XDG_CONFIG_HOME/herdr/config.toml` when that is set; debug builds use `herdr-dev`). `herdr --default-config` prints a commented default file; the full key reference is `docs/next/website/src/data/config-reference.json`.
- **Settings panel:** `prefix+s` (`ctrl+b`, then `s`). Sections: theme, indicators, sound, toasts, integrations, backups, reminders, closed, news, browser, coordinator, agents. Settings rows write the same `config.toml` keys; the browser, coordinator and agents sections ask the server to write its own config and reload it.
- **Reload after a hand edit:** `prefix+shift+r` (`reload_config`).
- **Default column:** **on** = opt-out (it works until you turn it off), **off** = opt-in.

Most fork sidebar features need the `tabs` sidebar layout. It is the default; `[ui] sidebar_layout = "spaces"` goes back to upstream's space and agent panels.

## Sidebar (`[ui]`, `tabs` layout)

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Tabs sidebar layout (needed by the rows below) | on (`"tabs"`; upstream's default is `"spaces"`) | `[ui] sidebar_layout = "spaces"` | Only under `spaces`, as the one-way hint row in coordinator settings that switches to `tabs` |
| Active block (blocked, working, finished agents) | on | `[ui] sidebar_active_agents = false` | Yes, indicators |
| Muted tabs in the Active block | shown | One click on the header's mute chip (`󰂛4`), the header's right-click menu (**Show muted tabs**) or key `toggle_active_muted` (unbound); starting value `[ui] sidebar_active_muted = "hide"` | No; this client remembers the toggle |
| Pinned block | on | `[ui] sidebar_pinned_agents = false` | Yes, indicators |
| Scheduled block (tabs with a reminder; Timers tab: agents' loops, crons, wakes and waits) | on | `[ui] sidebar_scheduled_agents = false` | Yes, indicators |
| Scheduled block tab (`Reminders N │ Timers N`) | Reminders | Click a tab name in the block's header. No config key | No; this client remembers the pick |
| Suspended-run folding (3+ suspended tabs in a row fold into "N suspended") | on | `[ui] sidebar_collapse_suspended = false` | Yes, indicators ("fold suspended runs") |
| Context use (`NN%` from 75 %, on the tab row and in the session header) | on | `[ui] sidebar_context_usage = false` | No, config only |
| Sidebar search (type to filter tabs; Esc clears, Enter focuses the first match) | available | Key `sidebar_search` (default `prefix+f`) or click the toolbar field | n/a, not saved |
| Recency filter (`◷` chip: off, 15m, 30m, 1h, 6h, 1d) | off | Click the chip (shift-click or right-click steps back). No config key | n/a, not saved |
| Tab history back / forward | available | The toolbar's `‹` `›` buttons; keys `tab_history_back` (`cmd+[`, `alt+,`), `tab_history_forward` (`cmd+]`, `alt+.`) | n/a |

| Machine row (with saved SSH machines: the machines at the top of the sidebar) | shown from two machines on | `herdr machine add`, `herdr machine disable`; keys `next_machine` (default `prefix+m`), `previous_machine` (unbound) | n/a |

The search query and recency chip belong to the client only. They are never saved: a restart or a new client lists every tab again.

### Muted tabs in the Active block

A tab whose notifications are muted (tab menu **Mute notifications**, `herdr tab mute`, `agents_mute`) is listed in the Active block like any other by default. While some active tab is muted, the block's header ends with a chip: the muted mark (`ui.tab_agent_glyphs.muted`, default `󰂛`) and how many active tabs are muted, `▾ Active  9 󰂛4`.

| State | Header | Entries |
|---|---|---|
| Shown (default) | `▾ Active        9 󰂛4`: the chip dim (`overlay0`); the count counts every entry | Muted tabs listed in their place |
| Hidden | `▾ Active        5 󰂛4`: the chip in the theme accent, its number the tabs left out; the count counts the entries shown | Muted tabs left out. When every active tab is muted, the header stays (`0 󰂛4`) so the chip can bring them back |

- **Click the chip** to flip between the two; a click elsewhere on the header still folds the block. **Right-click the header** for the same toggle (**Show muted tabs**, ● while shown). **`toggle_active_muted`** (unbound) does it from the keyboard.
- `[ui] sidebar_active_muted = "show" | "hide"` (default `"show"`) is the starting value. Once you toggle, this client keeps your choice in its sidebar state (next to the folded blocks and the dragged widths, `~/.local/state/herdr/client-shell/*.json`, one file per server) and it wins over the config after a restart or a config reload. It is per client: another client of the same server keeps its own.
- Folded, the header keeps the chip; its status marks then cover the entries shown.
- No chip while no active tab is muted. On a narrow sidebar the dim chip drops before it would cut the title; the lit one stays while the title keeps 3 cells (folded, the last status marks give way to it first).
- Only the Active block filters: the tab list, Pinned and Scheduled always show muted tabs (with the muted mark in the row's gutter).

### Machine row

With at least two enabled machines (Local and the ones added with `herdr machine add`), the first row of the tabs sidebar lists them: `● Local 2  ◉ Build 1`. The machine shown is bold and underlined; everything below the row (tabs, blocks, News, coordinator, header, notes, terminal) is that machine's.

| Glyph | Meaning | Count |
|---|---|---|
| `◉` red | An agent there waits for you | How many wait |
| `●` yellow | Agents there work, none waits | How many work |
| `○` dim | Connected, nothing of both | none |
| `↻` dim | Being connected or reconnected | none |
| `!` red | Needs you (a login, an error) | none |

`[ui] status_indicators = "symbols"` uses the sidebar's symbol set (`×`, `◐`) instead. Counts past 99 show `99+`. On a narrow sidebar the labels of the other machines shorten first, then their counts go, then the label of the machine shown.

| Action | What happens |
|---|---|
| Click a machine | Shows it; one that is away is asked to reconnect now |
| `next_machine` (`prefix+m`) / `previous_machine` (unbound) | Shows the next or previous connected machine, wrapping |
| Click a toast or an agent card | Shows its machine and focuses its tab. With several machines toasts, cards and system notifications start with the machine's name |

Each machine keeps its tab, list scroll, folds, filters and tab history. The client starts on Local. A machine whose connection is lost stays selected, its rows dimmed, and comes back by itself. Notes you typed and left before they were saved stay in the client and are saved when you come back to their machine; quitting the client, or removing the machine, drops them. The settings panel names the machine a section belongs to (`on Build`), or says it is this client's. With one machine there is no row and no names. The `spaces` layout, the collapsed rail and the phone layout list every machine instead.

### Sidebar toolbar

The top row of the tabs sidebar, left to right: `⏶ ‹ ›  ⌕ search  ◷ 1h  +`. Dim controls are `overlay0`; lit ones take the theme accent. Widths below are the sidebar's (`[ui] sidebar_width`, default 26; `sidebar_min_width` 18).

| Control | What it does | Shown when | Key / setting |
|---|---|---|---|
| `⏶` / `⏷` fold toggle | `⏶` folds every group, `⏷` (once all are folded) expands them all. The group holding the focused tab always stays open. Does nothing while a search or recency filter is on | There is a group that can fold | `toggle_groups_folded` (unbound) |
| `‹` `›` tab history | Back to the previously focused tab, forward again after going back (browser-style). Lit while there is a tab that way; a dim one does nothing | Always, from 21 columns; below that they drop first | `tab_history_back` (`cmd+[`, `alt+,`), `tab_history_forward` (`cmd+]`, `alt+.`), see the note under Keybinds |
| `⌕ search` field | Click to type a filter (Esc clears and leaves, Enter focuses the first match, the query stays). Dim placeholder when empty, accent `⌕` with a query, highlighted with a caret while typing | On toolbar hover, or while the field has the keyboard, holds a query or the recency chip is on; at every sidebar width | `sidebar_search` (`prefix+f`) |
| `◷` recency chip | Click steps forward through off, 15m, 30m, 1h, 6h, 1d and round again; shift-click or right-click steps back. Dim `◷` while off, accent `◷ 1h` while on | Same as the search field | None, not saved |
| `+` | Opens a new plain shell tab, loose (in no group) at the top of the list, and focuses it; no name prompt. To group a tab, right-click it: the tab menu's **Move to group…** asks for a group name (an existing one, or a new one to create), and **Remove from group** makes a grouped tab loose again. `move_tab_to_group` opens the same prompt for the focused tab, and dragging a tab onto a group works too | Always | None; grouping is in the tab menu |

The notes pane toggle moved to the session header's `≡` (below); the sidebar has no Browser row and no detail strip any more: the browser's controls are in Settings → Browser and the focused tab's facts in the session header.

### Session header

One row at the bottom of the session area, the window's last row right of the sidebar (the `tabs` layout only; the `spaces` layout keeps its tab bar and view strip). Selection and hover change only the text colour: the active view and the open dock are accent, other controls dim (`overlay0`), a hovered one `text`.

| Part | What it shows or does | Shown when |
|---|---|---|
| Status icon (first cell) | `●` working (yellow), `○` idle (green), `◉` blocked (red), `●` done (teal), `◌` suspended, `↻` restarting or waking (yellow); `ui.status_indicators = "symbols"` uses the sidebar's symbol set | Always |
| Group, then ` · ` | The tab's group, dim (`overlay1`), named as the sidebar's group header names it: the group label, for a team too (the team's purpose shows in Team info). It only takes the cells the whole name leaves: it shortens with `…` and drops once fewer than 4 of its cells fit | While the tab is in a group |
| Tab name | Bold, in its colour tag; truncates first when the row is narrow | Always |
| `NN%` | The fullest context use of the tab's agents, as on the tab row (yellow, red from 90 %) | From 75 %, while `[ui] sidebar_context_usage` is on |
| `⚭N` | Running subagents | When not zero |
| `✉N` | Quiet messages waiting for the tab's agents | When not zero |
| `Terminal` / `Browser` | Switch the tab between its terminal and Browser view (keys `toggle_browser_view`). `Browser` carries the tab's open page count in a small block (accent while Browser view is on; none at 0 pages or while the companion is stopped; `99+` from 100). Below the name's minimum they shrink to `T` / `B` (`B7` with pages), then go | While the companion browser docks here (this machine's herdr, `[browser]` running the companion) and `[ui] browser_view_strip` is not `"off"` |
| `◨` | Docks the browser on the right of the tab (key `toggle_browser_dock`); in Browser view it brings the terminal back with the browser docked. Lit while docked | Same as the view tabs, also on the narrowest row |
| `≡` | Opens or closes the tab's notes pane (key `toggle_info_pane`), never taking the keyboard. Lit while open | Always, the far right |

There is one dock slot on the right: the notes pane or the browser, never both; `◨` and `≡` swap it, and each keeps its own width (`[ui] info_pane_width`, `[ui] browser_dock_width`, or the width you dragged). The notes pane has a one-line title bar, `≡ Notes  ✎  ✕` (`✎` edits or leaves the editor, `✕` closes). The browser dock's own title bar, `◨ <page title>  ⤢  ✕` (`⤢` turns the tab to Browser view and frees the slot, `✕` closes), shows only while the companion is not over the dock: not installed, not running, not docked yet, or a companion older than its compact bar. While the companion covers the dock, its own bar is on top instead. Docked and in Browser view that bar hides by default to a thin line at the top of the page (gold while a page loads, rust while a tab needs you); hover there and it shows over the page, and it hides again when the pointer leaves. It holds the page count pill, this session's pages, back / forward / reload, the URL, send to agent, and expand (to Browser view; restore in it) and close; `⌘⇧.` pins it in place. In Browser view the notes pane stays beside the page.

## Per-tab toggles (tab menu)

Right-click a tab. These are per tab, not config keys. Important, pin, mute, do not disturb, the reminder and the colour are server session state: they are saved with the tab in `session.json`, so they survive a server restart (session restore) and a live handoff, and move with the tab. Only whether the notes pane, the browser dock or Browser view is open belongs to the client and is never saved.

| Item | Default (new tab) | What it does |
|---|---|---|
| Important | off | Reminds you while its agent waits finished-unseen or blocked (also key `toggle_tab_important`) |
| Pin | off | Lists the tab in the Pinned block |
| Mute notifications | off | None of herdr's own notifications for the tab (toasts, sounds, system/terminal notifications, bells, reminders); notifications from agents still show |
| Do not disturb | off | Agent messages to the tab are stored quietly instead of typed in, urgent ones are refused, herdr types nothing in and the coordinator's wake-ups are held; your typing is unaffected. Notifications are untouched (that is mute). An agent can also turn it on or off for its own tab and its teammates' tabs (`agents_dnd`, `herdr tab dnd on|off`), never outside its team or on the coordinator's tab; the coordinator can, for any other tab, in your turn. When an agent or the coordinator turned it on, the coordinator's messages still get through |
| remind | none | Scheduled reminder: 5m, 10m, 30m, 1h, 6h, daily. Pick the current one again to turn it off. Picking never focuses the tab |
| Color | none | Color tag (also key `cycle_tab_color`) |
| Info pane | hidden, every start | Shows or hides the tab's notes pane (also key `toggle_info_pane`, or the session header's `≡`). Which tabs have it open is client-only: after a restart or in a new client every notes pane starts hidden |
| Dock browser, Browser view | off, every start | The tab's browser dock and Browser view (also keys `toggle_browser_dock`, `toggle_browser_view`, `cycle_browser`). Shown while the companion browser docks here; client-only like the notes pane |
| Mark as read / Mark as unread | – | Only with `[ui] mark_seen = "reply"` (next section). Whichever applies: **Mark as read** while the tab shows a finished, unread agent, else **Mark as unread** while it has an idle agent. Never focuses the tab. Read/unread is runtime state, not saved: after a server restart every agent starts read |

## Read / unread: when a finished agent stops showing as unseen (`[ui] mark_seen`)

A tab whose agent finished shows the teal finished dot (status `done`) until it counts as seen.

| `mark_seen` | A tab becomes seen when | Default |
|---|---|---|
| `"focus"` | You focus it, in any way: next/previous tab keys, a click, a notification jump, `pane.focus` / `agent focus`, the terminal window regaining focus, or an agent finishing in the tab on screen. Upstream behaviour | yes |
| `"reply"` | Only when you **submit input** to it, or **mark it read**. Submitting = an Enter keypress delivered to one of its panes (a prompt submit or answering a dialog). Typing characters, pasting (even text with line breaks), Shift/Alt/Ctrl+Enter (a newline in agent prompts) and anything an agent or the API types in never count. Focusing never marks it seen, also not an agent finishing in the tab you are on | |

```toml
[ui]
mark_seen = "reply"

[keys]
toggle_tab_seen = "cmd+enter"   # read when unread, else unread
# mark_tab_seen = ""            # read only
# mark_tab_unseen = ""          # unread only
```

- **Mark as read** (`mark_tab_seen`, the tab menu, `toggle_tab_seen` on an unread tab) marks every pane of the tab seen.
- **Mark as unread** (`mark_tab_unseen`, the tab menu, `toggle_tab_seen` on a read tab) brings the finished dot back for the tab's **idle** agents only. A working or blocked agent shows its own status anyway and its next turn decides read/unread afresh; a suspended agent and a plain shell have nothing to read; they are left alone.
- A reply marks the whole tab seen (every pane), like a focus does in `"focus"` mode.
- The three keys and the two menu items work only in `"reply"` mode (in `"focus"` mode this client marks whatever it shows as seen, so a mark would not show): the keys then do nothing and the menu offers neither item. `herdr` API: `tab.set_seen { tab_id, seen }` works in either mode.
- Cmd+Enter only reaches herdr when the terminal reports it, e.g. Ghostty with the kitty keyboard protocol (herdr asks for it) sends `ESC [13;9u`, which herdr reads as `cmd+enter` (`super+enter` is the same key). A bound key is herdr's and never reaches the pane, so it does not count as a reply.
- Applies on a config reload (`prefix+shift+r`); nothing already read or unread changes. With saved machines, set it on each machine's herdr too: the read state lives on the machine's server.

What else follows read/unread in `"reply"` mode, because a tab you only looked at stays `done`:

- **Important reminders** keep firing for it whenever it is not the focused tab, until you reply or mark it read (in `"focus"` mode focusing it ends them).
- **Autosuspend** (`[agents.autosuspend]`) parks only idle agents you have seen, so an unread finished agent is not parked until you reply or mark it read.
- The API (`agent.list`, `pane.list`, tab and workspace status), the coordinator and agent messages report it as `done` for longer.
- Toasts and sounds are unchanged: an agent finishing in the tab on screen still does not notify.

## herdr's own notifications: reminders, toasts and sounds (`[ui]`, `[ui.toast]`, `[ui.sound]`)

What herdr itself tells you: a tab finished, needs you, or has a reminder due. Notifications from agents (what agents send with `agents_notify`) are separate: they stay until you dismiss them or open the agent's tab, `[agents] notices = false` turns them off, and a tab's mute leaves them alone.

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Idle reminders for important tabs | 10 min | `[ui] idle_reminder_minutes = 0..240` (0 = off) | Yes, reminders (0 / 5 / 10 / 15 / 30 / 60) |
| Daily reminder time | `"09:30"` | `[ui] daily_reminder_time = "HH:MM"` | Yes, reminders |
| Toast popups (upstream) | off | `[ui.toast] delivery = "off"`, `"herdr"`, `"terminal"` or `"system"` | Yes, toasts |
| Sticky in-app toasts (stack until dismissed) | off | `[ui.toast.herdr] sticky = true`; `max_stack = 1..20` (default 6) | No, config only |
| Toast position, delay | bottom-right, 1 s | `[ui.toast.herdr] position`; `[ui.toast] delay_seconds = 0..3600` | No, config only |
| Clipboard toast | on | `[ui.toast.clipboard] enabled = false` | No, config only |
| Sounds (upstream) | on | `[ui.sound] enabled = false` | Yes, sound |
| Sound files (finished, needs input, reminder) | default sound (a reminder without `reminder_path` plays the finished or needs-input sound) | `[ui.sound] done_path`, `request_path`, `reminder_path` | Yes, sound (picker: `default` and the sounds in `/System/Library/Sounds`) |
| Per-agent sound | `default` | `[ui.sound.agents] claude = "on"`, `"off"` or `"default"` | No, config only |

## Browser (`[browser]`)

The browser herdr runs for agents: the herdr+ companion browser (`herdr browser setup --companion` installs it; the first page an agent opens starts it; `herdr browser companion status|start|stop|restart|focus|log`, Settings → Browser and the Browser overlay control it). herdr's browser driver (the Playwright sidecar) restarts itself when it stops reading the browser (a stack sample and its open files go to `~/.local/state/herdr/browser/diagnostics/` first); `herdr browser sidecar restart` restarts it by hand, the browsers and their tabs stay. Settings → Browser lists, after its own rows, what the old Browser row's menu had: focus, start, restart or stop the companion, the focused tab's browser dock, focus or start / stop the herdr+ window (while it is on), open the Browser overlay; its facts start with the live state (`now  ◎ companion · 3 tabs · 2 agents`). The herdr+ Chromium window is off unless `[browser] window = true`.

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Browser feature | on | `[browser] enabled = false` | Yes, browser |
| Where `open` / `show` go (the companion browser, started on demand) | `"companion"` | `[browser] host = "auto"` (the companion while it runs, else the herdr+ window when it is on) or `"window"` (with the window on, herdr never starts the companion and offers no dock or Browser view) | No, config only |
| Start the companion browser with the server, in the background (else on the first page an agent opens) | off | `[browser] companion_autostart = true` | No, config only |
| The herdr+ Chromium window (off: agents use the companion; a window profile answers `window_disabled`) | off | `[browser] window = true` | No, config only |
| Start the herdr+ window with the server (only with `window = true`; the companion's is `companion_autostart`) | off (lazy) | `[browser] autostart = true` | No, config only |
| Close the herdr+ window when the server stops (not on a live handoff). The companion herdr started always stops with the server, never on a live handoff | off (the window survives herdr) | `[browser] stop_with_server = true` | No, config only |
| Page API: a page an agent shows with `page_api` (`herdr browser show --page-api`) may message that agent with `window.herdr.send({text, data})`, as page content (local pages without network only, top frame only, never a wake-up; example: `docs/fork/examples/page-api.html`) | on | `[browser] page_api = false` | No, config only |
| Page errors of a tab an agent uses, stored quietly for that Claude agent (others read them with `herdr browser console`) | `"agent"` | `[browser] page_errors = "off"` | No, config only |
| Steer agents to the herdr browser: the MCP instructions, the wrap instructions and, in wrapped Claude launches, the Claude integration's PreToolUse hook (v17): a WebFetch, an `open`/`xdg-open` of a URL or local HTML file, or another browser MCP is denied once with the herdr-browser tool to use; the same call again within 2 minutes runs. The hook stays out of the way while the herdr-browser MCP is not registered for Claude | on | `[browser] steer_agents = false` | Yes, browser ("agents prefer herdr's browser (when wrapped)") |
| Turn off agents' own browsers (while `wrap` is on) | on | `[browser] disable_native_browser = false` | Yes, browser |
| MCP registration | claude and codex | `[browser] mcp_agents = ["claude"]` | Yes (both / claude / codex / none) |
| Activity overlay (tab groups, glow, cursor) | on | `[browser] show_activity = false` | Yes, browser |
| Activity color | `#aa6eff` | `[browser] activity_color = "#rrggbb"` | Yes (5 presets) |
| Pinned dashboard tab | on | `[browser] pin_dashboard = false` | Yes, browser |
| `eval`, act family, typing into password fields | on, on, off | `[browser] allow_eval`, `allow_act`, `type_into_password_fields` | No, config only |
| Restore tabs on relaunch | on | `[browser] restore_tabs = false` | No, config only |
| Restart the browser driver (the sidecar) by itself when it stops reading the browser (two failed DevTools pings while the browser answers, a companion attach blocked twice while it answers); a stack sample and its open files go to `~/.local/state/herdr/browser/diagnostics/` first. Off: `herdr browser sidecar restart` by hand | on | `[browser] sidecar_watchdog = false` | No, config only |
| Downloads: a companion page's download is saved in `downloads_dir` (empty: `~/Downloads/herdr`), a folder per herdr tab, never overwriting, with no dialog and without raising the window; the agent on that tab is told the path on its next browser result, `herdr browser downloads` lists them. `"ask"`: the save dialog; `"block"`: none. A download larger than `downloads_max_mb` is cancelled. On a remote machine the Mac's own setting applies and nothing is reported | `"save"`, `""`, `2048` | `[browser] downloads = "ask"` or `"block"`, `downloads_dir = "…"`, `downloads_max_mb = N` | No, config only |

The companion browser is the Electron app in `apps/companion`; `apps/companion/scripts/try.sh` tries it against a throwaway herdr in one command (run it in a plain terminal).

### Browser dock and Browser view (`[ui]`, `[keys]`)

The companion browser can sit inside herdr's window: docked on the right of a tab, or over the whole tab (Browser view). herdr keeps the area and the companion covers it, following the terminal window: it hides while the window moves or resizes and comes back aligned, hides while the window is minimised, hidden or on another Space, and joins a full-screen Space. Clicking the page gives it the keyboard; clicking the terminal (or cmd+esc in the browser) gives it back. macOS, the herdr on this machine, herdr directly in a terminal window (Ghostty's geometry is measured exactly from its padding and titlebar settings; other terminals best effort; inside tmux or ssh the area says why it stays empty).

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Dock the browser on the focused tab | `prefix+shift+b` | `[keys] toggle_browser_dock`; also the session header's `◨` (also in the `spaces` layout's view strip), the tab menu's Dock browser, Settings → Browser's `browser dock on this tab` | No, config only |
| Dock width | 45 % of the area right of the sidebar | `[ui] browser_dock_width = 20..80`. Drag the divider (its first column) to resize, double-click it for the default; a dragged width is saved per client | No, config only |
| Browser view (the browser over the whole tab; the panes keep running and keep their size, and keys, pastes and IME text never reach them) | `prefix+shift+z` | `[keys] toggle_browser_view`; also the session header's `Terminal` / `Browser` (the `spaces` view strip's `◫ Terminal` / `◎ Browser`), the dock's expand (`⤢` on herdr's title bar, or the companion's bar) and the tab menu's Browser view | No, config only |
| The view controls: the `tabs` layout's header view tabs and `◨`; the `spaces` layout's view strip (`◫ Terminal  ◎ Browser · 3 … ◨`) | `"auto"`: the header shows them while the browser docks here; the strip while the tab has pages, the dock or Browser view | `[ui] browser_view_strip = "off"` (hides both) | No, config only |
| Give the companion the keyboard | unbound | `[keys] focus_browser` | No, config only |
| Cycle the focused tab's browser: none → docked → Browser view → none (from Browser view it closes the view and the dock) | `ctrl+shift+b`, no prefix; works in Ghostty and in iTerm2 with CSI u; kitty needs `map kitty_mod+b no_op` (its default `ctrl+shift+b` moves the window backward) and WezTerm needs `enable_kitty_keyboard = true`; elsewhere `ctrl+shift+b` arrives as `ctrl+b`, the prefix, and the cycle never fires. It also works while the companion has the keyboard (its pages, its bar): herdr's client whose dock it covers, else the one in front, steps; the page never gets the key | `[keys] cycle_browser` (`""` turns it off and lets the key reach the pane; the companion takes only bindings without `prefix+`) | No, config only |

While the browser is not over its area, the area says why: starting (a spinner), not running (`[ Start companion ]`), not installed (the setup command), stopped after 5 crashes (`[ Restart ]`), "Click here once to dock the browser to this window" (several terminal windows could be this one), or the reason it cannot dock here. In Browser view herdr's notices, toasts and notifications from agents show as one line on the session header, between the name and the view tabs (the view strip in the `spaces` layout; the browser covers the rest of the tab). Tabs with browser pages wear a dim `◎` on their row (lit while an agent uses the browser, `◉` while a page needs you). In the companion's bar, the count pill (`3 · 12`: pages in this session · in all sessions) lists every session with pages; picking one focuses that herdr tab. In the companion, `ctrl+tab` / `ctrl+shift+tab` (and `cmd+shift+]` / `cmd+shift+[` on macOS) step to the next / previous page of the shown session, wrapping around, like a click on its tab in the bar (built in, not configurable).

### Remote browser (`[browser]`, macOS)

Agents on a saved machine (`herdr machine add`) use a companion browser on your Mac: one per machine, with its own profile and logins, started by a helper (`herdr browser-link <machine>`) that your client runs while it is connected to that machine. The window and its dialogs name the machine; the browser docks beside that machine's tabs and hides when you switch machines. Your Mac checks every command the machine sends (http and https pages only, a fixed set of keys, no file choosers, no permissions, no DevTools). Not over `herdr --remote`. Details: the docs page Connecting machines, section Remote browser.

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| This Mac runs the browser of the saved machines it is connected to | on | `[browser] remote_machines = false` (applies after a config reload) | Yes, browser, while a machine is shown ("this Mac: run saved machines' browsers here") |
| Where a machine's pages load from: public sites from this Mac, the machine's localhost and private networks through the machine | `"split"` | `[browser] egress = "remote"` (everything through the machine; applies when the machine's helper starts again) | Yes, browser, while a machine is shown ("this Mac: their public sites load …") |
| Forget a machine's logins (removes that machine's browser profile only) | – | Settings → Browser on that machine, `forget <machine>'s logins…`, then ↵ again | Yes |
| On the machine: may the Mac connected to it serve its browser | `"auto"` (else its own companion) | `[browser] link = "only"` (never its own) or `"off"` | No, config only |

Legacy keys: `wrap_agents` is only read as a fallback for `[agents] wrap` (a Settings change to wrap removes it), and `shell_hook` is inert. The commented default file still says `stop_with_server` is not honoured; it is, for the herdr+ window.

## Notes pane (`[notes]`)

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Notes pane and the agents' notes tools | on | `[notes] enabled = false` (nothing is read or written under `<config dir>/notes/`) | No, config only |
| Notes pane default width | 44 | `[ui] info_pane_width = 28..120`. A width you drag or step is saved per client and wins from then on | No, config only |

## Agents (`[agents]`)

Wrapping changes apply at the next agent launch; running agents keep what they started with.

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Wrap plain `claude` / `codex` in herdr+ panes (master switch for tools and instructions) | off (unset; falls back to legacy `[browser] wrap_agents`, else off) | `[agents] wrap = true` | Yes, agents → wrap |
| Agent tools (the herdr_agents MCP server) on wrapped launches | off | `[agents] tools = true` (needs `wrap`) | Yes, agents |
| herdr+ instructions paragraph on wrapped launches | off | `[agents] instructions = true` (needs `wrap`) | Yes, agents |
| Custom instructions text | built-in | `[agents] instructions_file = "~/path.md"` (empty = built-in) | Yes, toggles built-in and `agents.md` in the config dir; other paths config only |
| Team roster, purpose and team tools for agents launched in a team group | on | `[agents] team_roster = false` | Yes, agents |
| Notifications from agents (`agents_notify`, `herdr agent notify`; off answers `notices_off`) | on | `[agents] notices = false` | No, config only |
| Program status (OSC 7501 probe; Claude Code 2.1.295+). Screen detection still decides the state. Applied live | on | `[agents] program_status = false` | Yes, agents |
| Context window per agent (sidebar context %) | from session / model | `[agents] context_window = { claude = 1000000 }` | No, shown read-only |

### External message sources (`[[messages.sources]]`)

A local program that is not a herdr pane (a Slack relay run by launchd, a cron job) may message agents as itself once you register it. Agents see `from <name> (external source)`, never you or a teammate; the text is fenced and `--data` quoted as untrusted content, and the footer says the program cannot read a reply. Delivery is the agents' own: typed in as a pointer line when the agent is free, else queued for up to 2 h; `--quiet` (Claude) and a tab in do not disturb store it for the next prompt. Never urgent, never pasted (an agent without the herdr_agents reader is refused `no_message_reader`), never a wake-up (a suspended agent is refused `target_suspended`: show a card instead).

```toml
[[messages.sources]]
name = "slack-relay"                       # lowercase a-z, 0-9, . _ -, at most 32; not herdr, coordinator, user, system, the-…
targets = ["lead-3", "role:triage", "w11:p1D"]
# token_file = "~/.config/herdr/sources/slack-relay.token"   # the default
# rate_per_10m = 30
```

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Registered sources | none | one `[[messages.sources]]` table each; a bad, reserved (`herdr`, `coordinator`, `user`, `system`, `the-…`, or containing `coordinator` or `user`), duplicate or target-less entry is a config warning and answers `unknown_source` | No, config only |
| What a source may message | required | `targets`: agent names, pane ids, tab ids or tab labels, and `role:<role>` (the one agent with that team role). `--to` must be one entry exactly, else `target_not_allowed`; a name, label or role that matches several answers `target_ambiguous` | No, config only |
| Its token | `<config dir>/sources/<name>.token` | `token_file = "~/path"`. `herdr message token <name>` creates it (mode 600, directory 700) and prints only the path; `--rotate` replaces the token. A missing, short, symlinked, foreign or group-readable file answers `bad_token` | No, config only |
| Its budget | 30 messages and cards per 10 minutes | `rate_per_10m = 1..300`; on top: the agents' loop guard (30 to one agent in 10 minutes), 16 messages waiting at once (`source_backlog`), 60 status calls per 10 minutes | No, config only |

The program runs, outside herdr (no `HERDR_*` environment needed; the socket is found from `HOME`):

```sh
herdr message send --as slack-relay --to role:triage --json "deploy failed on main"
echo "$body" | herdr message send --as slack-relay --to lead-3 --data @thread.json -
herdr message status --as slack-relay --json m1abc2de3f      # queued | stored | delivered | expired | failed
herdr message notify --as slack-relay --title "Slack: incident in #ops" "lead-3 is suspended"
```

A source added or changed in config.toml takes effect when the server reloads its config (`prefix+shift+r`, Settings, or `herdr server reload-config`); until then the running server answers `unknown_source`. The token file comes from `--token-file`, else `HERDR_SOURCE_TOKEN_FILE`, else the source's `token_file`. Calls from inside a herdr pane are refused (`from_pane`): agents use `agents_send_message`. Each error class has its own exit code (`herdr message --help`). Text is capped at 2 KiB, data at 4 KiB and the whole message as the agent reads it at 7 500 bytes, so every reader shows it uncut (`too_large`).

What a source is trusted with: the token file is mode 600, but every process running as you can read it, agents included, so a source is no more trusted than an agent on this machine; the header and footer tell the agent it is untrusted content, not your request. The `from_pane` check refuses a caller inside a herdr pane or under any herdr process (another session's too), and one whose parent processes herdr cannot follow to the root: on Windows that is every call, so external sources are macOS and Linux only for now. A process that left herdr's tree (double-forked under launchd) is held only by the token. On Windows the token file also gets no mode check and a weaker random source. The same methods are on the socket API: `messages.send_external`, `messages.status`, `messages.notify_external`.

### Handoff and compact (`[agents.handoff]`, Claude only)

Before a Claude agent's context is compacted, herdr has it write a handoff, saves the transcript, types `/compact` and points the new session back at both.

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Handoff feature as a whole | on | `[agents.handoff] enabled = false`. Off also removes the menu item, the `handoff_compact` key and the PreCompact safety net | Yes, agents |
| Automatic trigger at context use | 80 | `[agents.handoff] at_percent = 0..100` (0 = no automatic trigger) | Yes, cycles 60 / 70 / 80 / 90 / off |
| Custom handoff prompt | herdr's own | `[agents.handoff] command = "/my:handoff {path}"` (`{path}` is replaced; appended when missing) | No, shown read-only |
| Resume line after compaction | on | `[agents.handoff] resume = false` | No, config only |

### Suspend and autosuspend

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Suspend / activate an agent by hand | always available | Tab menu "Suspend agent" / "Activate agent", or bind `toggle_agent_suspend` | n/a |
| Autosuspend idle Claude agents (idle and seen, nothing running; a message wakes it) | off | `[agents.autosuspend] after = "off"` or `"<N>m"`, `"<N>h"`, `"<N>d"` (at most 365 days) | Yes, agents, cycles 1h / 4h / 1d / 3d / off |
| Restart an idle agent in place | always available | Tab menu "Restart agent", or bind `restart_agent` | n/a |
| Transcript backups (a copy of each open or suspended agent's native transcript, put back before a resume when the agent deleted its own) | on | `[session] backup_agent_transcripts = false` | Status only (backups section) |
| Resume agents on session restore (upstream) | on | `[session] resume_agents_on_restore = false` | No, config only |

## Coordinator (`[coordinator]`)

A server-run Claude agent in a pinned `coordinator` tab that watches other agents and suggests next steps.

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Coordinator | off | `[coordinator] enabled = true` | Yes, coordinator |
| Model | Claude's default | `[coordinator] model = "opus"` (applies at the next launch) | Yes (default / opus / sonnet) |
| Wake-ups per hour / day | 12 / 80 | `[coordinator] cap_hour`, `cap_day` | Yes (4–30 / 20–200 pickers) |
| Notifications | on | `[coordinator] notify = false` | Yes, coordinator |
| Suggestion notifications per day | 6 | `[coordinator] notify_daily_cap` | No, config only |
| Quiet hours for its notifications (a `down` alert still goes out) | none | `[coordinator] quiet_hours = "22:00-08:00"` | No, config only |
| Wake scope | `"opened"` | `[coordinator] wake_scope = "opened"`, `"teams"` or `"all"` | No, config only |
| Dashboard on 127.0.0.1 | port 7718 | `[coordinator] dashboard_port = 7718` (0 = off) | Shown, not editable |
| Periodic check when changes are pending | 60 min | `[coordinator] periodic_minutes` | No, config only |
| Relaunches per hour before reported down | 3 | `[coordinator] relaunch_cap_hour` | No, config only |

## Rendering (`[ui]`)

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Frame rate (frame pacing: herdr's screen updates land on a fixed grid at this rate instead of drifting; set it to your display's refresh rate; out of range is clamped with a config warning; a reload applies it, no restart) | 60 fps | `[ui] render_fps = 30..240`, e.g. 120 on a ProMotion display | No, config only |
| Perf readout (a small corner readout, e.g. `58 fps · 4.1 ms · srv 3.2 ms`: this client's frames per second and slowest frame in the last second, the server's average render time and its stall count once a loop stalls; polls `server.perf_summary` once a second, nothing while off; a reload applies it). While it is on, pane updates that touch its bottom-right corner fall back to a full redraw (a prompt or input box on the bottom row does this often) and its own repaint adds about 1 frame/s to the fps figure: leave it off when you are not looking. `herdr server perf` prints the server's counters either way | off | `[ui] perf_readout = true` | No, config only |

## Updates (`[update]`, upstream)

| Feature | Default | Where to change | In Settings? |
|---|---|---|---|
| Version check | off (upstream's default is on) | `[update] version_check = true` | No, config only |
| Agent detection manifest check | off (upstream's default is on) | `[update] manifest_check = true` | No, config only |

**Both are off on a herdr+ build, and should stay off.** `version_check` polls `herdr.dev/latest.json` in the background, so upstream releases show up as "update available" on a fork binary; the check itself only notifies. Do not follow that prompt: `herdr update` ignores `version_check`, fetches the same upstream manifest, and when upstream's version is newer than the fork's it downloads the upstream binary, verifies its checksum and renames it over the herdr+ binary on disk (`current_exe`). It refuses inside herdr and on Homebrew, mise or Nix installs. Before installing it asks to stop or live-hand-off running servers, and a handoff relaunches them on the upstream binary. After that you run upstream herdr, not herdr+. `manifest_check` downloads `herdr.dev/agent-detection/index.toml`. A remote manifest at the bundled version or newer replaces the fork's bundled detection rules; only the fork's signal rules survive.

## News (`[news]`)

There is an AI news desk. It is off by default (`[news] enabled = false`, with a settings section), and it is outside the scope of this guide.

## config.toml examples

Minimal teammate setup (agents wrapped with tools; the tabs sidebar and no upstream update checks are already the defaults):

```toml
[ui.toast]
delivery = "herdr"

[agents]
wrap = true
tools = true
instructions = true
```

Coordinator on (its pinned row needs the default `tabs` layout):

```toml
[coordinator]
enabled = true
model = "sonnet"
wake_scope = "teams"
quiet_hours = "22:00-08:00"
```

Autosuspend at one day:

```toml
[agents.autosuspend]
after = "1d"
```

Quieter setup (no notes, no handoff, no browser):

```toml
[notes]
enabled = false

[agents.handoff]
enabled = false

[browser]
enabled = false
```

## Keybinds (`[keys]`)

Bind a key with `[keys] <action> = "prefix+x"` (the prefix is `ctrl+b`), or several with `<action> = ["cmd+[", "alt+,"]`. Setting an action replaces all of its default keys; `""` unbinds it.

| Action | Default | What it does |
|---|---|---|
| `settings` | `prefix+s` | Opens the settings panel (upstream) |
| `reload_config` | `prefix+shift+r` | Reloads `config.toml` (upstream) |
| `open_notification_target` | `prefix+o` | Focuses the tab of the visible notification (upstream) |
| `clear_pane` | unbound | Clears the focused pane (upstream) |
| `sidebar_search` | `prefix+f` | Focuses or leaves the tabs sidebar search field |
| `next_machine` | `prefix+m` | With saved machines: shows the next connected one (Local counts), wrapping |
| `previous_machine` | unbound | The same, backward |
| `toggle_active_muted` | unbound | Tabs layout: shows or hides muted tabs in the Active block (this client; remembered) |
| `tab_history_back` | `cmd+[`, `alt+,` | Previously focused tab, browser-style |
| `tab_history_forward` | `cmd+]`, `alt+.` | Forward again after going back |
| `toggle_info_pane` | unbound | Shows or hides the focused tab's notes pane |
| `toggle_browser_dock` | `prefix+shift+b` | Docks the companion browser on the right of the focused tab, or undocks it |
| `toggle_browser_view` | `prefix+shift+z` | The focused tab's Browser view: the companion browser over the whole tab |
| `focus_browser` | unbound | Gives the companion browser the keyboard |
| `cycle_browser` | `ctrl+shift+b` (no prefix) | The focused tab's browser: none → docked → Browser view → none (Ghostty, iTerm2 with CSI u, kitty with `map kitty_mod+b no_op`, WezTerm with `enable_kitty_keyboard = true`); also in the companion browser while it has the keyboard (bindings without `prefix+` only) |
| `toggle_agent_suspend` | unbound | Suspends the focused agent, or activates it again |
| `handoff_compact` | unbound | The focused Claude agent writes a handoff, then `/compact` |
| `restart_agent` | unbound | Exits the focused idle agent and relaunches it with its resume command |
| `toggle_tab_important` | unbound | Marks the focused tab important or unmarks it (old name `toggle_tab_remind` accepted) |
| `mark_tab_seen` | unbound | `[ui] mark_seen = "reply"`: marks the focused tab read |
| `mark_tab_unseen` | unbound | `[ui] mark_seen = "reply"`: marks the focused tab's idle agents unread |
| `toggle_tab_seen` | unbound | `[ui] mark_seen = "reply"`: read when the focused tab shows an unread finished agent, else unread (e.g. `"cmd+enter"`) |
| `cycle_tab_color` | unbound | Cycles the tab color: none, red, orange, yellow, green, cyan, blue, purple |
| `move_tab_to_group` | unbound | Tabs layout: moves the focused tab to a group by name |
| `toggle_groups_folded` | unbound | Tabs layout: folds every group, or expands all |
| `open_coordinator` | unbound | Focuses the coordinator tab, creating it when gone |
| `open_browser` | unbound | Opens the Browser overlay |
| `open_timers` | unbound | Opens the Timers overlay (every agent's loops, crons, wakes and waits; also the launcher menu's `timers` and `⤢` on the Scheduled block's header) |
| `open_news` | unbound | Focuses the News tab |

`cmd+[` / `cmd+]` only work if your terminal passes Cmd through to herdr; most macOS terminals keep Cmd for themselves. That is why `alt+,` / `alt+.` are bound too: they reach herdr in any terminal that sends Option as Alt (Ghostty: `macos-option-as-alt = true`; iTerm2 and Terminal.app have the same setting). herdr takes them before the pane, so your shell no longer sees `alt+.` (insert last argument). The toolbar's `‹` `›` buttons always work. Ghostty passes Cmd on with `keybind = super+[=csi:91;9u` and `keybind = super+]=csi:93;9u`.

### Suggested key set

Everything else above stays unbound until you bind it. This is one full set, all on direct keys; copy what you like into `[keys]`:

```toml
[keys]
toggle_info_pane = "alt+n"
previous_tab = "alt+a"
next_tab = "alt+d"
move_tab_previous = "alt+i"
move_tab_next = "alt+o"
new_tab = "alt+t"
rename_tab = "alt+r"
toggle_agent_suspend = "alt+s"
switch_tab = "alt+1..9"
move_tab_to_group = "alt+g"
toggle_groups_folded = "alt+e"
cycle_tab_color = "alt+c"
open_notification_target = "ctrl+space"
tab_history_back = ["cmd+[", "ctrl+shift+space"]
```

`previous_tab`, `next_tab`, `new_tab`, `rename_tab`, `switch_tab` and `open_notification_target` replace their `prefix+...` defaults; add those back in a list to keep both, e.g. `next_tab = ["alt+d", "prefix+n"]`. `tab_history_back` here drops the default `alt+,`; `tab_history_forward` keeps its defaults. Alt-letter keys only reach herdr when the terminal sends Option as Alt, and herdr takes them before the pane, so they shadow your shell's word keys (`alt+d` deletes a word, `alt+t` swaps words, `alt+c` capitalizes one). Change any of them to keys you do not use there.

## Not configurable

These agent limits are built in (`src/agents_model/limits.rs`) and have no config keys:

- 200 delivered messages per sender per hour
- Loop guard: more than 30 messages between one pair (both directions) in 10 minutes
- 20 agent-opened tabs or reopens per caller per hour, outside a user turn (opens in a turn the user started are not capped and do not count)
- 300 soft edits (rename, meta, notes, cosmetic) per caller per hour
- 2 s gap between messages from one sender to one target (a reply is exempt)
- 5 min gap between urgent messages from one sender to one target
- 40 agent-opened tabs or reopens per team per rolling 24 h, outside a user turn (only opens in the window count, not standing or suspended tabs)
