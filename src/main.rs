use std::io;

pub(crate) const HERDR_ENV_VAR: &str = "HERDR_ENV";
pub(crate) const HERDR_ENV_VALUE: &str = "1";
const NESTED_HERDR_MESSAGES: [&str; 6] = [
    "inception detected. we need to go deeper... said no one ever.",
    "recursion is a pathway to many abilities some consider to be... unnatural.",
    "you were so preoccupied with whether you could, you didn't stop to think if you should. — dr. malcolm",
    "recursive herdring is disabled. somewhere, a call stack breathes a sigh of relief.",
    "recursive descent denied. there is, in fact, such a thing as too much herdr.",
    "recursion detected. base case not found. aborting.",
];

mod agent_context;
mod agent_handoff;
mod agent_history;
mod agent_resume;
mod agent_session_chain;
/// Fork (timers): agents' schedules and waits (cron next fires, per-agent state).
mod agent_timers;
mod agent_view_eval;
mod agent_wrap;
mod agents_model;
mod api;
mod app;
mod browser;
mod build_info;
mod checksum;
mod cli;
mod client;
mod codex_sessions;
mod config;
mod coordinator;
mod copy_mode;
mod detect;
mod events;
use ghostty_vt as ghostty;
mod handoff_runtime;
mod input;
mod integration;
mod ipc;
mod kitty_graphics;
mod layout;
mod logging;
mod metadata_tokens;
mod noninteractive_process;
mod notes;
mod pane;
mod perf;
use ghostty_vt::pane_graphics_files;
mod persist;
mod platform;
mod plugin_command;
mod plugin_installations;
mod plugin_paths;
mod popup_size;
mod product_announcements;
mod protocol;
mod pty;
mod raw_input;
mod release_notes;
mod remote;
mod render_prof;
mod render_signal;
mod selection;
mod server;
mod session;
mod sound;
mod terminal;
mod terminal_effects;
mod terminal_modes;
mod terminal_notify;
mod terminal_theme;
mod thread_spawn;
mod ui;
mod update;
mod workspace;
mod worktree;

const DEFAULT_CONFIG: &str = r##"# herdr configuration
# Place this file at ~/.config/herdr/config.toml

# Show first-run notification setup on startup.
# Missing also shows onboarding; set false after you've chosen.
# onboarding = true

[theme]
# Built-in themes: catppuccin, terminal, tokyo-night, dracula, nord,
#                  gruvbox, one-dark, solarized, kanagawa, rose-pine,
#                  vesper
# name = "catppuccin"

# Follow host terminal light/dark appearance and switch Herdr UI themes.
# Existing manual behavior is unchanged unless this is true.
# auto_switch = false
# dark_name = "catppuccin"
# light_name = "catppuccin-latte"

# Override individual color tokens on top of the base theme.
# Accepts: hex (#rrggbb), named colors, rgb(r,g,b), or panel_bg = "reset"
# [theme.custom]
# sidebar_bg = "#181825"
# active_row_bg = "#1e1e2e"
# selection_bg = "#313244"
# panel_bg = "reset"
# accent = "#f5c2e7"
# red = "#ff6188"
# green = "#a6e3a1"
# Background of the tabs sidebar's chrome rows (toolbar, active agents, detail,
# status footer, menu); defaults to surface_dim.
# sidebar_chrome_bg = "#11111b"

# Layer appearance-specific overrides on top when auto_switch is enabled.
# [theme.custom.light]
# panel_bg = "#eff1f5"
# text = "#4c4f69"
#
# [theme.custom.dark]
# panel_bg = "#1e1e2e"
# text = "#cdd6f4"

[terminal]
# Executable used for new interactive panes.
# Empty means $SHELL, then /bin/sh.
# default_shell = ""

# Startup mode for new interactive pane shells: "auto", "login", or "non_login".
# "auto" uses login shells on macOS and keeps the current behavior elsewhere.
# shell_mode = "auto"

# CWD policy for new panes, tabs, and workspaces when no explicit --cwd is provided.
# Use "follow" to inherit the source pane/workspace, "home" for $HOME,
# "current" for Herdr's process directory, or a fixed path such as "~/Projects".
# new_cwd = "follow"

# Render pane images in Kitty graphics-compatible outer terminals.
# kitty_graphics = true

[update]
# Update channel used by background version checks and `herdr update`.
# Stable builds default to "stable". Windows preview builds default to "preview"
# so existing preview installs stay there until explicitly switched.
# channel = "stable"

# Check herdr.dev for new Herdr versions in the background. Off by default on herdr+:
# herdr.dev announces upstream releases, which would replace this build.
# version_check = false

# Check herdr.dev for remote agent-detection manifest updates in the background. Off by
# default on herdr+, so the bundled agent-detection rules stay in effect.
# manifest_check = false

[keys]
# Prefix key to enter prefix mode (default: "ctrl+b")
# Examples: "ctrl+b", "f12", "esc", "-"
# Action bindings use explicit syntax: "prefix+n" requires the prefix;
# "ctrl+alt+n" is a direct terminal-mode shortcut.
# Accepted key syntax: plain keys, ctrl/shift/alt/cmd/super modifiers, and special keys like enter/tab/esc/left/right/up/down.
# Named punctuation such as minus, comma, ampersand, plus, and backtick is also accepted.
# Most reliable direct bindings are ctrl+letter, function keys, and explicit modified chords.
# alt+..., cmd/super, and punctuation-with-modifiers may depend on your terminal/tmux setup.
# prefix = "ctrl+b"

# Prefix-mode actions
# help = "prefix+?"
# settings = "prefix+s"
# detach = "prefix+q"
# reload_config = "prefix+shift+r"
# open_notification_target = "prefix+o"
# workspace_picker = "prefix+w"
# goto = "prefix+g"
# new_workspace = "prefix+shift+n"
# new_worktree = "prefix+shift+g"
# open_worktree = ""    # optional, unset by default
# remove_worktree = ""  # optional, unset by default; opens confirmation
# rename_workspace = "prefix+shift+w"
# close_workspace = "prefix+shift+d"
# previous_workspace = "" # optional, unset by default
# next_workspace = ""     # optional, unset by default
# previous_agent = ""     # optional, unset by default
# next_agent = ""         # optional, unset by default
# focus_agent = ""        # optional indexed binding, e.g. "prefix+alt+1..9"
# remote_image_paste = "ctrl+v" # only active in herdr --remote; empty disables raw-key image paste
# new_tab = "prefix+c"
# rename_tab = "prefix+shift+t"
# previous_tab = "prefix+p"
# next_tab = "prefix+n"
# move_tab_previous = ""   # optional, e.g. "alt+shift+left" moves the tab toward the front
# move_tab_next = ""       # optional, e.g. "alt+shift+right" moves the tab toward the back
# switch_tab = "prefix+1..9"
# switch_workspace = ""   # optional indexed binding, e.g. "prefix+shift+1..9"
# close_tab = "prefix+shift+x"
# rename_pane = "prefix+shift+p"
# edit_scrollback = "prefix+e"
# clear_pane = ""                  # unbound; e.g. "prefix+ctrl+k"
# toggle_agent_suspend = ""        # unbound; suspends the focused agent, or activates it again
# handoff_compact = ""             # unbound; the focused Claude agent writes a handoff, then /compact
# move_tab_to_group = ""            # unbound; "tabs" layout: move the focused tab to a group by name
# toggle_groups_folded = ""         # unbound; "tabs" layout: fold all groups, or expand all once folded
# restart_agent = ""                # unbound; exits the focused idle agent and relaunches it in place
# cycle_tab_color = ""              # unbound; cycles the focused tab's color: none, red, ... purple, none
# toggle_tab_important = ""         # unbound; marks the focused tab important, or unmarks it
# mark_tab_seen = ""                # unbound; ui.mark_seen = "reply": marks the focused tab's finished agents read
# mark_tab_unseen = ""              # unbound; ui.mark_seen = "reply": marks the focused tab's idle agents unread
# toggle_tab_seen = ""              # unbound; ui.mark_seen = "reply": read when unread, else unread (e.g. "cmd+enter")
# open_news = ""                    # unbound; focuses the News tab, creating it with the page viewer when gone
# open_browser = ""                 # unbound; opens the Browser overlay (the herdr browser's tabs and who uses them)
# open_timers = ""                  # unbound; opens the Timers overlay (every agent's loops, crons, wakes and waits)
# open_coordinator = ""             # unbound; focuses the coordinator tab, creating it when gone
# toggle_info_pane = ""             # unbound; shows or hides the focused tab's info pane (notes)
# toggle_browser_dock = "prefix+shift+b"  # docks the companion browser on the right of the focused tab, or undocks it
# toggle_browser_view = "prefix+shift+z"  # the focused tab's Browser view: the companion browser over the whole tab
# focus_browser = ""                # unbound; gives the companion browser the keyboard (cmd+esc in it gives it back)
# cycle_browser = "ctrl+shift+b"    # no prefix: the focused tab's browser none -> docked -> Browser view -> none
#                                   # works in Ghostty and in iTerm2 with CSI u; kitty needs `map kitty_mod+b no_op`
#                                   # (its default ctrl+shift+b moves the window backward) and WezTerm needs
#                                   # `enable_kitty_keyboard = true`; elsewhere ctrl+shift+b arrives as ctrl+b,
#                                   # the prefix, and the cycle never fires
# tab_history_back = ["cmd+[", "alt+,"]     # previously focused tab, browser-style (Ghostty: keybind = super+[=csi:91;9u)
# tab_history_forward = ["cmd+]", "alt+."]  # forward again (Ghostty: keybind = super+]=csi:93;9u)
# sidebar_search = "prefix+f"       # "tabs" layout: type to filter the tab list (Esc clears, Enter focuses the first match)
# next_machine = "prefix+m"         # with saved machines: show the next online one (Local counts), wrapping
# previous_machine = ""             # unbound; the same, backward
# toggle_active_muted = ""          # unbound; "tabs" layout: show or hide muted tabs in the Active block (this client)
# focus_pane_left = "prefix+h"
# focus_pane_down = "prefix+j"
# focus_pane_up = "prefix+k"
# focus_pane_right = "prefix+l"
# cycle_pane_next = "prefix+tab"
# cycle_pane_previous = "prefix+shift+tab"
# last_pane = ""          # optional, unset by default; bind e.g. "prefix+tab" for global back-and-forth
# split_vertical = "prefix+v"
# split_horizontal = "prefix+minus"
# close_pane = "prefix+x"
# zoom = "prefix+z"       # legacy alias: fullscreen
# resize_mode = "prefix+r"
# resize_pane_left = ""   # optional, e.g. "ctrl+shift+alt+left" resizes without entering resize mode
# resize_pane_down = ""   # optional, e.g. "ctrl+shift+alt+down"
# resize_pane_up = ""     # optional, e.g. "ctrl+shift+alt+up"
# resize_pane_right = ""  # optional, e.g. "ctrl+shift+alt+right"
# toggle_sidebar = "prefix+b"

# Navigate-mode movement. These local shortcuts win while navigate mode is open.
# They are independent from focus_pane_*. Do not include prefix+, esc, enter, tab, or 1..9 here.
# navigate_workspace_up = "up"
# navigate_workspace_down = "down"
# navigate_pane_left = "h"      # left arrow always focuses the pane to the left
# navigate_pane_down = "j"
# navigate_pane_up = "k"
# navigate_pane_right = "l"     # right arrow always focuses the pane to the right

# Custom commands use the same binding syntax.
# type = "shell" runs detached in the background.
# type = "pane" opens a temporary pane and closes it when the command exits.
# type = "popup" opens a session-modal terminal without changing the tab layout.
# Popup width and height accept terminal cells or percentages such as "80%".
# On Windows, command strings run through cmd.exe /d /c.
# [[keys.command]]
# key = "prefix+alt+g"
# type = "popup"
# command = "lazygit"
# width = "80%"
# height = "80%"

# Legacy indexed shortcut config is still parsed for compatibility.
# Prefer switch_tab, switch_workspace, and focus_agent for new configs.
# [keys.indexed]
# tabs = ""       # e.g. "ctrl" makes ctrl+1..9 switch tabs directly
# workspaces = "" # e.g. "ctrl+shift" makes ctrl+shift+1..9 switch workspaces directly
# agents = ""     # e.g. "alt" makes alt+1..9 focus agent rows directly

# Size of the virtual terminal used when no client is attached.
# Attached clients always use their own terminal size.
[server]
# Windows only: allow ordinary same-account clients to control an elevated server.
# Requires a server restart.
# allow_unelevated_clients = false
# headless_cols = 120
# headless_rows = 40

# [worktrees]
# directory = "~/.herdr/worktrees"

[ui]
# Sidebar width (auto-scaled based on workspace names, this sets the default)
# sidebar_width = 26

# Minimum sidebar width when expanded (columns)
# sidebar_min_width = 18

# Maximum sidebar width when expanded (columns)
# sidebar_max_width = 36

# Start with the sidebar collapsed. Changes take effect on the next launch.
# sidebar_start_collapsed = false

# Collapsed sidebar presentation: "compact" keeps the narrow status rail, "hidden" uses zero width.
# sidebar_collapsed_mode = "compact"

# Expanded sidebar composition: "tabs" lists one row per tab across every space, in tab order;
# "spaces" stacks the space panel over the agent panel.
# sidebar_layout = "tabs"

# Tab-row agent glyphs for the "tabs" layout, keyed by canonical agent id plus
# "other" (any other agent) and "shell" (no agent). Omitted keys keep their defaults.
# tab_agent_glyphs = { claude = "⧆", codex = "⧇", other = "⍾", shell = "⧅" }

# Color of the focused tab row's agent glyph in the "tabs" layout, keyed like
# tab_agent_glyphs; hex or named colors. Keys without a color stay monochrome.
# tab_agent_glyph_colors = { claude = "#D97757", codex = "#3B82F6" }

# Minutes an important tab's agent may sit finished (unseen) or blocked before Herdr
# reminds you, then again every as many minutes until you focus the tab.
# 0 turns these reminders off; at most 240.
# idle_reminder_minutes = 10

# Local time of day (24-hour "HH:MM") a tab's daily reminder fires.
# daily_reminder_time = "09:30"

# Default width (columns) of a tab's info pane until you drag its divider; 28 through 120.
# A dragged width is remembered by the client.
# info_pane_width = 44

# Default width of the browser dock (prefix+shift+b), in percent of the area right of the
# sidebar, until you drag its divider; 20 through 80. A dragged width is remembered.
# browser_dock_width = 45

# The [Terminal | Browser] strip at the top of a tab: "auto" shows it while the tab has
# browser pages, the dock or Browser view; "off" never draws it (keys and menus still work).
# browser_view_strip = "auto"

# Frames per second herdr paces screen updates to; set it to your display's refresh rate
# (e.g. 120 on a ProMotion display). 30 through 240.
# render_fps = 60

# A small live readout in the bottom-right corner: frames per second, the slowest
# frame and the server's render time and stalls.
# perf_readout = false

# Show the Active block (blocked, voice, working, running-subagent and finished
# agents) under the tab list in the "tabs" sidebar layout; it hides while nothing is active.
# sidebar_active_agents = true

# Show the Pinned block (tabs you pinned from the tab menu) under the tab list in the
# "tabs" sidebar layout; it hides while nothing is pinned.
# sidebar_pinned_agents = true

# Show the Scheduled block (tabs with a scheduled reminder, with the time to the next
# one) under the tab list in the "tabs" sidebar layout; it hides while none is set.
# sidebar_scheduled_agents = true

# Fold three or more suspended tabs in a row into one "N suspended" row in the
# "tabs" sidebar layout; a click expands it. The focused, pinned, important and
# scheduled tabs keep their own rows.
# sidebar_collapse_suspended = true

# Show a tab's agent context use (Claude Code, Codex) in the "tabs" sidebar layout:
# NN% on its row and in the session header from 75% (yellow, red from 90%).
# sidebar_context_usage = true

# When a finished agent's tab stops showing as unseen (the teal "done" dot).
# "focus" marks it seen whenever the tab is focused. "reply" only when you submit input
# to it (Enter delivered to one of its panes; typing or pasting alone does not) or mark
# it read (tab menu "Mark as read", keys.mark_tab_seen / keys.toggle_tab_seen).
# mark_seen = "focus"

# Whether the "tabs" sidebar's Active block lists muted tabs: "show" or "hide" (its header
# then counts them). The starting value: a click on the header's mute chip, its right-click
# menu or keys.toggle_active_muted flip it for this client, which remembers the choice.
# sidebar_active_muted = "show"

# Terminal width at or below which Herdr uses the mobile single-column layout.
# Increase this for foldables, tablets, or wide phone terminals.
# mobile_width_threshold = 64

# Capture mouse input for Herdr's mouse UI.
# Set false to let the terminal handle normal clicks, such as Cmd-clicking URLs.
# Pane apps like lazygit and btop can still receive mouse when they request it.
# mouse_capture = true

# Automatically copy text selected with the mouse.
# Set false to retain drag or double-click word selection until Ctrl+C,
# or Cmd+C when the host forwards it, copies and clears it.
# copy_on_select = true

# Host cursor policy: "auto", "native", or "drawn".
# "auto" draws Herdr's own cursor on native Windows builds and WSL to avoid ConPTY cursor flicker, and uses the native terminal cursor elsewhere.
# "native" always uses the outer terminal cursor. "drawn" always draws Herdr's cursor as terminal cell content.
# host_cursor = "auto"

# Optional modifier that forwards right-click hold/drag gestures to pane apps instead of opening Herdr's pane menu.
# Empty/off disables this. Shift is intentionally unsupported because terminals commonly reserve Shift+mouse.
# right_click_passthrough_modifier = ""

# Force a full redraw when the outer terminal regains focus.
# Set false to reduce visible flashing when switching back to Herdr.
# Trade-off: rare host terminal surface corruption may persist until the next full redraw.
# redraw_on_focus_gained = true

# Pane scrollback lines to scroll per mouse wheel notch.
# mouse_scroll_lines = 3

# Ask for confirmation before closing a workspace
# confirm_close = true

# Ask for a tab name before creating a new tab.
# Set false to create tabs immediately with generated names.
# prompt_new_tab_name = true

# Ask for a workspace name before interactive creation.
# prompt_new_workspace_name = false

# Draw borders around split panes.
# "auto" draws them only for split panes, "always" also frames a lone pane
# (only while pane_outer_borders is enabled), "off" disables them.
# Legacy booleans still parse: true = "auto", false = "off".
# pane_borders = "auto"

# Draw borders along the outside edge of the pane area.
# Disable for tmux-style internal splitters without an outside frame.
# pane_outer_borders = true

# Draw interactive scrollbars beside terminal panes.
# Set false to reclaim the scrollbar column and keep it out of terminal-native selections.
# pane_scrollbars = true

# Keep split panes visually separated instead of sharing divider borders.
# pane_gaps = true

# Show detected/reported agent labels in split pane borders when no manual pane name is set.
# show_agent_labels_on_pane_borders = false

# Hide the tab row when a workspace has exactly one tab.
# New tabs can still be created with the configured keybinding.
# hide_tab_bar_when_single_tab = false

# Desktop tab row placement: "top" or "bottom".
# tab_bar_position = "top"

# Ordered status entries at the right edge of the desktop tab bar.
# Supported types: zoom, hostname, datetime, text, and command.
# Hostname, datetime, and command entries resolve on the Herdr server.
# tab_bar_right = []
# tab_bar_right_separator = " "

# Title Herdr writes to the terminal it runs in, which is what window managers
# show in title, tab, and group bars. Tokens are {hostname}, {workspace}, {tab},
# {pane}, and {terminal_title}; {{ and }} are literal braces.
# The title renders on the Herdr server, so {hostname} names the host the panes
# run on even when attaching from a remote client.
# Set to "" to leave the outer terminal title alone.
# window_title = "{hostname}: {workspace}"

# Agent panel ordering: "spaces" (grouped by space) or "priority" (attention queue).
# "workspaces" is accepted as an alias for "spaces".
# agent_panel_sort = "spaces"

# Agent status indicators: "dots" preserves the compact color marks; "symbols" uses
# distinct static glyphs for blocked, working, done, idle, and unknown states.
# status_indicators = "dots"

# Accent color for highlights, borders, and navigation UI.
# Accepts: hex (#89b4fa), named colors (cyan, blue, magenta), or rgb(r,g,b)
# accent = "cyan"

# Expanded agent rows. Built-ins are state_icon, state_text, machine, workspace, tab,
# pane, agent, terminal_title, and terminal_title_stripped.
# Custom values reported through pane metadata use a $name token.
# A token occurrence may be styled with { token = "workspace", fg = "#89b4fa", bold = true, dim = false }.
# Omitted style fields preserve the contextual default.
# [ui.sidebar.agents]
# Blank rows between agent entries. Set to 1 to restore the previous spacing.
# row_gap = 0
# rows = [["state_icon", "machine", "workspace", "tab"], ["agent"]]
# Optional canonical agent IDs replace the default rows for matching agents.
# [ui.sidebar.agents.rows_by_agent]
# claude = [["state_icon", "machine", "workspace", "tab"], ["terminal_title_stripped"], ["agent"]]

# Expanded space rows. Built-ins are state_icon, state_text, workspace, branch, and git_status.
# Custom values reported through workspace metadata use a $name token, for example $jj_status.
# Inline token styles accept strict #RGB/#RRGGBB foregrounds plus bold and dim booleans.
# [ui.sidebar.spaces]
# Blank rows between space entries. Set to 1 to restore the previous spacing.
# row_gap = 0
# rows = [["state_icon", "workspace"], ["branch", "git_status"]]

# Background notification popup delivery
[ui.toast]
# off = disable pop-up notifications
# herdr = show in-app toasts
# terminal = ask the outer terminal to show a desktop notification
# system = ask the OS notification service directly
# delivery = "off"
# delay_seconds = 1

[ui.toast.herdr]
# position = "bottom-right"
# sticky = false
# max_stack = 6

[ui.toast.clipboard]
# enabled = true
# position = "bottom-center"

# Play sounds when agents change state in background workspaces
[ui.sound]
# enabled = true
# Optional custom mp3 sound files. Relative paths are resolved from this config file's directory.
# path = "sounds/notification.mp3"   # one mp3 file for all sound notifications
# done_path = "sounds/done.mp3"      # overrides only finished notifications
# request_path = "sounds/request.mp3" # overrides only needs-attention notifications
# reminder_path = "/System/Library/Sounds/Glass.aiff" # idle reminders; unset plays the done/request sound

# Per-agent overrides: default | on | off
# By default, droid is muted.
# [ui.sound.agents]
# droid = "off"

[session]
# Resume supported AI-agent panes into their native conversation sessions after
# a Herdr server restart. Requires official integrations that report session refs.
# resume_agents_on_restore = true
# Milliseconds between automatic agent restores; 0 starts them without spacing.
# startup_per_agent_delay_ms = 100
# Keep a copy of each open or suspended agent pane's native conversation
# transcript under the session directory (agent-transcripts/) and put it back
# before a resume if the agent has deleted its own. Herdr never deletes backups.
# backup_agent_transcripts = true

[news]
# Run the AI news desk on a schedule in a News tab (fork feature). Off by default;
# a desk that has never run starts its first run as soon as this is on.
# `herdr news run` starts a run by hand either way.
# enabled = false
# Local times (HH:MM, 24-hour) of the scheduled runs; an empty list schedules none.
# times = ["08:00", "13:00", "19:00"]
# Local window HH:MM-HH:MM in which a news notification waits; empty disables it.
# quiet_hours = "00:00-08:00"
# Model handed to the runner (`claude -p --model`); unset uses the runner's default.
# model = "opus"

[browser]
# The Chromium herdr launches for agents (fork feature). Nothing runs until an agent
# or `herdr browser start` asks for it; the window is the user's, herdr only attaches.
# enabled = true
# Start the default profile with the server instead of on first use.
# autostart = false
# `herdr server stop` also closes the browser (by default the window survives herdr).
# Not yet honoured in v1a.
# stop_with_server = false
# default_profile = "main"
# "auto" looks for "~/Applications/herdr+ Browser.app" (herdr browser install-chromium),
# then ~/Applications/Chromium.app, then /Applications/Chromium.app; or an absolute
# path to a Chromium.app bundle (Google Chrome is not used).
# executable = "auto"
# The node binary that runs the Playwright sidecar; empty = the one `herdr browser setup` recorded.
# node = ""
# Extra Chromium switches (automation and debugging switches are dropped).
# extra_args = []
# Relaunch a profile that has run before with --restore-last-session.
# restore_tabs = true
# Restart herdr's browser driver (the sidecar) by itself when it stops reading the browser.
# sidecar_watchdog = true
# Characters per page of `browser read` / `browser snapshot` (2000..200000).
# read_max_chars = 20000
# snapshot_max_chars = 16000
# Long edge in pixels of the screenshot copy returned inline over MCP.
# screenshot_max_px = 1568
# Herdr-named screenshot files kept per profile.
# screenshot_keep = 300
# A tab or pane touched within this many seconds counts as active.
# active_seconds = 120
# allow_eval = true
# The act family (click, type, press, select, fill, hover); false answers act_disabled.
# allow_act = true
# Whether agents may type into password fields (the user logs in by hand otherwise).
# type_into_password_fields = false
# The activity window: a tab whose pane used the browser within this many seconds
# wears the ◎ glyph and its tab group keeps the ● mark in its title for as long; the
# page frame and cursor fade sooner (15 s and 5 s after the last act).
# active_glyph_secs = 120
# launch_timeout_ms = 15000
# op_timeout_ms = 30000
# Show agent activity in the window: per-pane tab groups (the companion
# extension), the glow frame and the cursor on the tabs an agent works on.
# show_activity = true
# The overlay's colour (frame glow, cursor, ripple), #rrggbb; applies on reload-config.
# activity_color = "#aa6eff"
# The symbol that starts a tab group's title (then the herdr tab label), keyed by
# canonical agent id plus "default"; plain Unicode Chrome renders. Omitted keys keep their defaults.
# group_symbols = { claude = "✻", codex = "◇", default = "◌" }
# Steer agents in herdr+ panes to this browser: the MCP instructions and, while [agents] wrap
# is on, `herdr agent wrap` add a preference for the herdr-browser tools over the agents' own.
# steer_agents = true
# While [agents] wrap is on, `herdr agent wrap` turns the agents' built-in browsers off for
# that session (Codex in-app browser / browser_use, Claude in Chrome).
# disable_native_browser = true
# Keep the herdr+ dashboard as a pinned first tab in every browser window (a user who
# unpins or closes it is left alone until the next launch). Needs show_activity.
# pin_dashboard = true
# The agents `herdr browser setup` (and settings → browser) keep the herdr-browser MCP server
# registered for: "claude" (Claude Code, user scope) and/or "codex" (~/.codex/config.toml).
# mcp_agents = ["claude", "codex"]
# Where `open` / `show` without a profile go: "companion" (the companion browser, started on
# demand), "auto" (the companion while it runs, else the herdr+ window when it is on) or
# "window" (needs window = true).
# host = "companion"
# Page errors of a tab an agent uses, for local pages only (a shown HTML file, file://,
# localhost, 127.0.0.1, 0.0.0.0): "agent" (stored quietly for that Claude agent, the latest per tab; other
# agents read them with `herdr browser console`) or "off".
# page_errors = "agent"
# Start the installed companion browser with the server (in the background) instead of on
# the first page an agent opens. Install it with `herdr browser setup --companion`.
# companion_autostart = false
# The herdr+ Chromium window (every profile but the companion). Off: agents use the companion
# browser and a window profile answers window_disabled; true brings the window back as before.
# window = false
# A page an agent shows with page_api (`herdr browser show --page-api`) may message that agent
# with window.herdr.send (page content, never the user's words). false turns page messages off.
# page_api = true
# On a saved machine: its agents may use the browser of the Mac connected to it: "auto" (while
# one is, else this machine's own companion), "only" (never this machine's own) or "off".
# link = "auto"
# On your Mac: serve the browser of the saved machines this client is connected to (one helper
# and one companion per machine, started when an agent there first opens a page).
# remote_machines = true
# On your Mac: how a saved machine's browser reaches the web: "split" (public sites from this
# Mac; the machine's localhost and private networks through the machine) or "remote" (all of it
# through the machine). A machine's helper reads it when it starts.
# egress = "split"
# A page's download in the companion browser: "save" (no dialog, the window stays where it is:
# into downloads_dir/<herdr tab>/, never overwriting; the agent on that tab is told the path),
# "ask" (the save dialog) or "block".
# downloads = "save"
# Where saved downloads go (absolute or ~/…); empty: the Downloads folder's herdr folder.
# downloads_dir = ""
# A download larger than this many MiB is cancelled.
# downloads_max_mb = 2048

[coordinator]
# Run the coordinator agent (a Claude session that watches your agents) in a
# pinned `coordinator` tab, started and monitored by the herdr server (fork feature).
# enabled = false
# Claude model for the coordinator; applies at its next launch. Unset uses Claude's default.
# model = "opus"
# Wake-ups per hour and per day.
# cap_hour = 12
# cap_day = 80
# The slow periodic check, in minutes, while changes are pending.
# periodic_minutes = 60
# Relaunches of a coordinator that went missing per hour before it is reported down.
# relaunch_cap_hour = 3
# Coordinator notifications (new suggestions, down, blocked); the daily cap counts suggestions only.
# notify = true
# notify_daily_cap = 6
# Local window HH:MM-HH:MM in which coordinator notifications wait; empty disables it.
# quiet_hours = ""
# The coordinator dashboard on http://127.0.0.1:<port>/; 0 disables serving.
# dashboard_port = 7718
# Which agents wake the coordinator: "opened" (the agents it opened), "teams" (also every
# team member) or "all". Every agent still shows on the dashboard.
# wake_scope = "opened"

[agents]
# Plain claude / codex in herdr+ panes run through `herdr agent wrap` (the shell hook from
# Settings → Agents [fix] or `herdr browser setup --shell`). Off runs them exactly as typed,
# except Codex's --no-daemon (attribution). Unset falls back to the legacy [browser] wrap_agents.
# Per launch: `claude --no-herdr`, `codex --no-herdr`, HERDR_NO_WRAP=1 or `command claude`.
# wrap = false
# Add the herdr_agents MCP server (the notify tool) to a wrapped launch.
# tools = false
# Add the herdr+ paragraph to a wrapped launch's system prompt / developer instructions.
# instructions = false
# "" = the built-in paragraph; a path (~ expanded) replaces it, including the built-in rule for
# agents' messages (in a team group: act on teammates within the purpose, else untrusted).
# instructions_file = ""
# Accept agent notices (agents_notify, `herdr agent notify`); off answers notices_off.
# notices = true
# claude / codex launched in a team group get the team's roster, purpose and the team tools
# (herdr_agents for messaging teammates) and, for Claude, a per-turn hook with roster changes.
# Works without `wrap`; launches outside team groups are unchanged. Needs the shell hook.
# team_roster = true
# The context window in tokens per agent for the sidebar's context use; unset uses the
# window the session states (Codex) or 200k / 1M by model and use (Claude).
# context_window = { claude = 1000000 }
# Answer the OSC 7501 Program Status probe and keep what agents report (Claude Code 2.1.295+;
# silent while Claude's terminal title updates are turned off in its environment). Observe
# only: shown by `herdr agent explain`; disagreements with screen detection go to the state dir.
# program_status = true
# A suspended agent's pane gives back its shell and pseudo-terminal (macOS allows 511 by
# default): on a restore, a live handoff and 10 s after a suspend; activation starts a new one.
# release_suspended_terminals = true

# [agents.handoff]
# Handoff, then compact (Claude Code): herdr saves the transcript, asks the agent for a
# handoff file, types /compact, then points the compacted session back at both.
# enabled = true
# Start automatically at this context use percent; 0 = only the menu, key and CLI.
# at_percent = 80
# Your own prompt line instead of herdr's; {path} is the handoff file.
# command = "/my:handoff --compact {path}"
# Type one line after the compaction asking the agent to read the handoff and continue.
# resume = true

# [agents.autosuspend]
# Suspend a Claude agent left idle (and seen) this long; a message to it wakes it.
# "off", or <N>m, <N>h, <N>d. Never: blocked, unseen, on screen, the coordinator,
# subagents or background tasks running, messages waiting for it.
# after = "1d"

[notes]
# Per-session notes page behind the info pane and the agents' notes tools
# (stored under <config dir>/notes). The page is yours: agents write it only
# when you ask. Wrapped and team agents get it back after /clear and compaction.
# enabled = true

# External message sources: local programs (not herdr panes) you allow to
# message agents as themselves, e.g. a Slack relay run by launchd. Agents see
# "from <name> (external source)", never you. Create the token with
# `herdr message token <name>`; the program runs
# `herdr message send --as <name> --to <target> <text>` outside herdr.
# [[messages.sources]]
# name = "slack-relay"                     # a-z, 0-9, . _ -, at most 32
# targets = ["lead-3", "role:triage"]      # agent names, pane ids, tab labels, role:<role>
# token_file = "~/.config/herdr/sources/slack-relay.token"   # default
# rate_per_10m = 30                        # messages and cards per 10 minutes

[remote]
# Whether herdr manages the ssh config used for `herdr --remote`.
# When true (default), herdr runs remote ssh through a generated config that
# includes your ~/.ssh/config first and adds ServerAliveInterval/
# ServerAliveCountMax as fallbacks (so any keepalive values you set yourself
# still win) to survive idle network/NAT timeouts. Herdr also uses a private
# per-attach OpenSSH control socket to reuse the first authenticated connection.
# Set false to run plain ssh against your ssh config unchanged — this does not
# force keepalive or multiplexing off, it only stops herdr from adding its own.
# manage_ssh_config = true

[experimental]
# Allow launching herdr from inside a herdr-managed pane.
# allow_nested = false
# Save recent pane screen history across full server restarts.
pane_history = false
# While prefix mode is active, temporarily switch the host input source to
# an ASCII-capable mode so prefix commands register even when an IME is
# active, then restore the previous input source when prefix mode exits. On
# macOS this selects the ASCII-capable keyboard layout; on Windows it toggles
# a Korean IME between Hangul and English (other IME languages are left
# unchanged). macOS and Windows only; best-effort. Default: false.
# switch_ascii_input_source_in_prefix = false
# Expose the focused pane's cursor to the outer terminal so macOS input
# methods keep tracking the candidate window when TUIs paint their own
# cursor (Claude Code, pi, codex). Trade-off: extra cursor visible for
# apps that hide it without painting a replacement (vim normal mode, etc.).
# reveal_hidden_cursor_for_cjk_ime = false
# Optional allow-list: only reveal for focused panes whose detected agent
# matches one of these names. Empty means apply to any focused pane.
# If the list contains no valid names, the reveal does not apply.
# Accepted: pi, claude, codex, gemini, cursor, devin, cline, opencode,
# copilot, kimi, kiro, droid, amp, grok, hermes, kilo, qodercli, qoder, qwen,
# qwen-code, letta, letta-code, maki.
# cjk_ime_agents = []
# Cursor shape rendered when reveal_hidden_cursor_for_cjk_ime is true.
# Values: block, steady_block (default), underline, steady_underline, bar, steady_bar.
# cjk_ime_cursor_shape = "steady_block"

[advanced]
# Maximum scrollback buffer size in bytes retained per pane terminal.
# Matches Ghostty's default scrollback-limit behavior.
# scrollback_limit_bytes = 10000000
"##;

// Bundled at build time so the printed skill always matches this binary's release.
const SKILL: &str = include_str!("../skills/herdr/SKILL.md");

fn should_block_nested(config: &config::Config) -> bool {
    should_block_nested_for_env(config, std::env::var(HERDR_ENV_VAR).ok().as_deref())
}

fn should_block_nested_for_env(config: &config::Config, herdr_env: Option<&str>) -> bool {
    !config.experimental.allow_nested && herdr_env == Some(HERDR_ENV_VALUE)
}

fn random_nested_message() -> &'static str {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as usize)
        .unwrap_or(0);
    let index = (nanos ^ (std::process::id() as usize)) % NESTED_HERDR_MESSAGES.len();
    NESTED_HERDR_MESSAGES[index]
}

fn exit_if_nested_disabled(config: &config::Config) {
    if should_block_nested(config) {
        eprintln!("\x1b[1merror:\x1b[0m nested herdr is disabled by default.");
        eprintln!("see configuration if you want to enable it.");
        eprintln!();
        eprintln!("\x1b[2m\"{}\"\x1b[0m", random_nested_message());
        std::process::exit(1);
    }
}

fn args_as_utf8<I>(args: I) -> Result<Vec<String>, String>
where
    I: IntoIterator<Item = std::ffi::OsString>,
{
    args.into_iter()
        .enumerate()
        .map(|(index, arg)| {
            arg.into_string()
                .map_err(|_| format!("argument {index} is not valid UTF-8"))
        })
        .collect()
}

fn finish_cli(outcome: io::Result<cli::CommandOutcome>) -> io::Result<()> {
    match outcome {
        Ok(cli::CommandOutcome::Handled(code)) => std::process::exit(code),
        Ok(cli::CommandOutcome::NotCli) => Ok(()),
        Err(err) if cli::protocol_mismatch_was_reported(&err) => std::process::exit(1),
        Err(err) if cli::server_not_running_was_reported(&err) => {
            if let Some(response) = cli::server_not_running_reported_response(&err) {
                if let Ok(json) = serde_json::to_string(response) {
                    eprintln!("{json}");
                }
            }
            std::process::exit(1);
        }
        Err(err) => Err(err),
    }
}

fn main() -> io::Result<()> {
    let raw_args: Vec<String> = match args_as_utf8(std::env::args_os()) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("run 'herdr --help' for usage");
            std::process::exit(2);
        }
    };
    #[cfg(windows)]
    if let Some(result) = platform::maybe_activate_desktop_notification(&raw_args) {
        return result;
    }
    if let Some(outcome) = cli::maybe_run_machine(&raw_args) {
        return finish_cli(outcome);
    }
    let args = match session::configure_from_args(&raw_args) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("run 'herdr --help' for usage");
            std::process::exit(2);
        }
    };
    let (args, remote_launch) = match remote::extract_remote_args(&args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("run 'herdr --help' for usage");
            std::process::exit(2);
        }
    };

    if remote_launch.is_some()
        && args.get(1).is_some()
        && !args.iter().any(|a| {
            matches!(
                a.as_str(),
                "--help" | "-h" | "--version" | "-V" | "--default-config" | "--skill"
            )
        })
    {
        eprintln!("error: --remote can only be used with the default launch command");
        eprintln!("run 'herdr --help' for usage");
        std::process::exit(2);
    }

    finish_cli(cli::maybe_run(&args))?;

    if args.get(1).map(String::as_str) == Some("remote-api-bridge") {
        return remote::run_remote_api_bridge(&args[2..]);
    }

    // Subcommands and flags (no TUI, no logging needed)
    if args.get(1).map(|s| s.as_str()) == Some("remote-client-bridge") {
        return remote::run_remote_client_bridge(&args[2..]);
    }

    // Fork (remote browser): a saved machine's browser helper, started by
    // the client (`client/browser_link`).
    #[cfg(unix)]
    if args.get(1).map(|s| s.as_str()) == Some("browser-link") {
        return client::run_browser_link(&args[2..]);
    }

    if args.get(1).map(|s| s.as_str()) == Some("server") {
        return server::headless::run_server();
    }

    // Hidden client mode: connect to an existing server's client socket.
    if args.get(1).map(|s| s.as_str()) == Some("client") {
        let loaded_config = config::Config::load();
        exit_if_nested_disabled(&loaded_config.config);
        return client::run_client();
    }

    if args.get(1).map(|s| s.as_str()) == Some("update") {
        let options = match update::parse_self_update_args(&args[2..]) {
            Ok(options) => options,
            Err(err) if err.starts_with("usage:") => {
                eprintln!("{err}");
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("{err}");
                eprintln!("usage: herdr update [--handoff]");
                std::process::exit(2);
            }
        };
        match update::self_update(options) {
            Ok(_) => return Ok(()),
            Err(e) => {
                if e.starts_with("self-update is disabled") {
                    eprintln!("{e}");
                } else {
                    eprintln!("update failed: {e}");
                }
                std::process::exit(1);
            }
        }
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        platform::begin_cli_output();
        println!("herdr — terminal workspace manager for AI coding agents");
        println!();
        println!("Usage: herdr [options]");
        println!("       herdr --session <name> [options]");
        println!("       herdr --machine <label-or-id> <command>");
        println!("       herdr --remote <ssh-target> [--session <name>]");
        println!("       herdr session attach <name>");
        println!("       herdr completion zsh");
        println!("       herdr update [--handoff]");
        println!("       herdr channel set <stable|preview>");
        println!("       herdr machine <subcommand> ...");
        println!("       herdr server stop");
        println!("       herdr server reload-config");
        println!("       herdr api <subcommand> ...");
        println!("       herdr completion <shell>");
        println!("       herdr config <subcommand> ...");
        println!("       herdr channel <subcommand> ...");
        println!("       herdr workspace <subcommand> ...");
        println!("       herdr worktree <subcommand> ...");
        println!("       herdr tab <subcommand> ...");
        println!("       herdr notification <subcommand> ...");
        println!("       herdr agent <subcommand> ...");
        println!("       herdr pane <subcommand> ...");
        println!("       herdr session <subcommand> ...");
        println!("       herdr integration <subcommand> ...");
        println!();
        println!("Common commands:");
        for (command, description) in [
            ("herdr", "Launch or attach to the persistent session"),
            (
                "herdr status [server|client]",
                "Show local client and running server status",
            ),
            ("herdr update", "Download and install the latest version"),
            ("herdr completion zsh", "Generate shell completions for zsh"),
            (
                "herdr server stop",
                "Stop the running server via the API socket",
            ),
            (
                "herdr channel set <stable|preview>",
                "Choose the stable or preview update channel",
            ),
            (
                "herdr server reload-config",
                "Reload config.toml in the running server",
            ),
            (
                "herdr config reset-keys",
                "Back up config.toml and remove custom keybindings",
            ),
            (
                "herdr channel <subcommand>",
                "Manage the stable or preview update channel",
            ),
            ("herdr machine <subcommand>", "Manage saved SSH machines"),
            (
                "herdr api <subcommand>",
                "Inspect socket API metadata and live runtime state",
            ),
            (
                "herdr workspace <subcommand>",
                "Workspace helpers over the socket API",
            ),
            (
                "herdr worktree <subcommand>",
                "Git worktree helpers over the socket API",
            ),
            ("herdr tab <subcommand>", "Tab helpers over the socket API"),
            (
                "herdr notification <subcommand>",
                "Notification helpers over the socket API",
            ),
            (
                "herdr agent <subcommand>",
                "Agent/terminal helpers over the socket API",
            ),
            (
                "herdr pane <subcommand>",
                "Pane control helpers over the socket API",
            ),
            (
                "herdr session <subcommand>",
                "Manage named persistent sessions",
            ),
            (
                "herdr integration <subcommand>",
                "Manage built-in agent integrations",
            ),
        ] {
            println!("  {command:<32} {description}");
        }
        println!();
        println!("Advanced commands:");
        println!("  {:<32} Run as headless server", "herdr server");
        println!();
        println!("Options:");
        println!("  --session <name>    Use or create a named persistent session");
        println!("  --machine <label-or-id>  Run an API command on a saved SSH machine");
        println!("  --remote <target>   Attach through SSH to a remote Herdr server");
        println!("  --remote-keybindings <local|server>");
        println!("                      Keybindings for --remote app attach (default: local)");
        println!("  --handoff           Opt into live handoff for update or remote attach");
        println!("  --default-config    Print default configuration and exit");
        println!("  --skill             Print the agent skill file and exit");
        println!("  --version, -V       Print version and exit");
        println!("  --help, -h          Show this help");
        println!();
        println!("Config: {}", config::config_path().display());
        println!("Logs:   {}", logging::help_log_paths_summary());
        println!("Env:    HERDR_CONFIG_PATH overrides config file path");
        println!("Home:   https://herdr.dev");
        println!();
        println!("{}", cli::AGENT_HELP_FOOTER);
        return Ok(());
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        platform::begin_cli_output();
        println!("herdr {}", crate::build_info::version());
        return Ok(());
    }

    if args.iter().any(|a| a == "--default-config") {
        platform::begin_cli_output();
        print!("{DEFAULT_CONFIG}");
        return Ok(());
    }

    if args.iter().any(|a| a == "--skill") {
        platform::begin_cli_output();
        print!("{SKILL}");
        return Ok(());
    }

    // Reject unknown flags
    let known_flags = [
        "--session",
        "--machine",
        "--remote",
        "--remote-keybindings",
        "--version",
        "-V",
        "--default-config",
        "--skill",
        "--help",
        "-h",
    ];
    for arg in &args[1..] {
        let arg_name = arg.split_once('=').map(|(name, _)| name).unwrap_or(arg);
        if arg.starts_with('-') && !known_flags.contains(&arg_name) {
            eprintln!("unknown option: {arg}");
            eprintln!("run 'herdr --help' for usage");
            std::process::exit(2);
        }
        if !arg.starts_with('-')
            && ![
                "server",
                "client",
                "remote-client-bridge",
                "update",
                "status",
                "config",
                "channel",
                "machine",
                "workspace",
                "worktree",
                "pane",
                "session",
                "integration",
            ]
            .contains(&arg.as_str())
        {
            eprintln!("unknown command: {arg}");
            eprintln!("run 'herdr --help' for usage");
            std::process::exit(2);
        }
    }

    if let Some(remote_launch) = remote_launch {
        let remote_target = remote_launch.target.clone();
        if let Err(err) = remote::run_remote(remote_launch) {
            eprintln!("error: {err}");
            remote::print_remote_error_hint(&err, &remote_target);
            std::process::exit(1);
        }
        return Ok(());
    }

    let loaded_config = config::Config::load();
    exit_if_nested_disabled(&loaded_config.config);

    let saved_federation =
        client::endpoint::EndpointCatalog::load().is_ok_and(|catalog| catalog.has_enabled_ssh());
    if let Err(err) = server::autodetect::auto_detect_launch(saved_federation) {
        eprintln!("herdr: {err}");
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_lists_ui_accent_before_nested_tables() {
        let accent_marker = "# accent = \"cyan\"";
        assert_eq!(DEFAULT_CONFIG.matches(accent_marker).count(), 1);

        let accent = DEFAULT_CONFIG.find(accent_marker).unwrap();
        let sidebar = DEFAULT_CONFIG.find("# [ui.sidebar.agents]").unwrap();

        assert!(accent < sidebar);
    }

    #[test]
    fn nested_herdr_blocks_when_env_is_set() {
        let config = config::Config::default();
        assert!(should_block_nested_for_env(&config, Some(HERDR_ENV_VALUE)));
    }

    #[test]
    fn nested_herdr_does_not_block_when_allowed() {
        let config: config::Config =
            toml::from_str("[experimental]\nallow_nested = true\n").unwrap();
        assert!(!should_block_nested_for_env(&config, Some(HERDR_ENV_VALUE)));
    }

    #[test]
    fn nested_herdr_does_not_block_without_env() {
        let config = config::Config::default();
        assert!(!should_block_nested_for_env(&config, None));
    }

    #[test]
    fn random_nested_message_comes_from_known_set() {
        let message = random_nested_message();
        assert!(NESTED_HERDR_MESSAGES.contains(&message));
    }

    #[test]
    fn nested_message_strings_no_longer_repeat_herdr_prefix() {
        assert!(NESTED_HERDR_MESSAGES
            .iter()
            .all(|message| !message.starts_with("herdr:")));
    }

    #[cfg(unix)]
    fn invalid_utf8_arg() -> std::ffi::OsString {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff])
    }

    #[cfg(windows)]
    fn invalid_utf8_arg() -> std::ffi::OsString {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    }

    #[test]
    fn args_as_utf8_passes_through_valid_arguments() {
        let args = ["herdr", "pane", "get", "pane-1"].map(std::ffi::OsString::from);
        assert_eq!(
            args_as_utf8(args).unwrap(),
            ["herdr", "pane", "get", "pane-1"]
        );
    }

    #[test]
    fn args_as_utf8_reports_the_offending_argument_instead_of_panicking() {
        let args = vec![
            std::ffi::OsString::from("herdr"),
            std::ffi::OsString::from("pane"),
            invalid_utf8_arg(),
        ];
        assert_eq!(
            args_as_utf8(args).unwrap_err(),
            "argument 2 is not valid UTF-8"
        );
    }
}
