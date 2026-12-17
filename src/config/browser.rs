//! `[browser]`: the herdr-owned Chromium the server launches for agents (fork).
//!
//! Everything is off until something asks for the browser (`autostart =
//! false`); `enabled = false` turns every `browser.*` method into
//! `browser_disabled`. Sizes are clamped with a diagnostic rather than
//! rejected, so a typo never disables the feature.

use serde::Deserialize;

/// The profile a call without `--profile` uses when `default_profile` is unset.
pub const DEFAULT_BROWSER_PROFILE: &str = "main";
/// `executable = "auto"`: look for `Chromium.app` in the usual places.
/// The agents whose MCP registration is kept by default.
pub const DEFAULT_MCP_AGENTS: [&str; 2] = ["claude", "codex"];
/// The agents `[browser] mcp_agents` may name.
pub const MCP_AGENTS: [&str; 2] = DEFAULT_MCP_AGENTS;
pub const AUTO_EXECUTABLE: &str = "auto";

pub const MIN_READ_MAX_CHARS: u64 = 2_000;
pub const MAX_READ_MAX_CHARS: u64 = 200_000;
pub const MIN_SCREENSHOT_MAX_PX: u32 = 256;
pub const MAX_SCREENSHOT_MAX_PX: u32 = 8_192;
pub const MIN_LAUNCH_TIMEOUT_MS: u64 = 3_000;
pub const MAX_LAUNCH_TIMEOUT_MS: u64 = 120_000;
pub const MIN_OP_TIMEOUT_MS: u64 = 1_000;
pub const MAX_OP_TIMEOUT_MS: u64 = 600_000;
/// Fewer kept screenshots than this would prune the file just written before
/// the MCP copy is read.
pub const MIN_SCREENSHOT_KEEP: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct BrowserConfig {
    /// Whether the browser feature answers at all. Default: true.
    pub enabled: bool,
    /// Start `default_profile` with the server. Default: false (lazy, on first use).
    pub autostart: bool,
    /// `herdr server stop` also closes the browser. Default: false (the window
    /// survives herdr). Read but not yet honoured (v1b wires the shutdown).
    pub stop_with_server: bool,
    /// The profile used when a call names none. Default: `main`.
    pub default_profile: String,
    /// `"auto"` (`~/Applications/herdr+ Browser.app`, `~/Applications/Chromium.app`, then `/Applications/Chromium.app`) or an
    /// absolute path to a `Chromium.app` bundle or its inner binary.
    pub executable: String,
    /// The node binary that runs the sidecar; empty = the one recorded by `herdr browser
    /// setup`, then discovery.
    pub node: String,
    /// Extra switches appended to the Chromium argv.
    pub extra_args: Vec<String>,
    /// Relaunch a profile that has run before with `--restore-last-session`. Default: true.
    pub restore_tabs: bool,
    /// Fork (sidecar health): herdr restarts its browser sidecar by itself when it stops
    /// reading the browser (two failed CDP pings while the browser answers, a companion
    /// attach blocked twice while the companion answers). Default: true; `false` leaves it to
    /// `herdr browser sidecar restart`.
    pub sidecar_watchdog: bool,
    /// Characters a `read` returns per page when `--max` is not given. 2000..=200000.
    pub read_max_chars: u64,
    /// Characters a `snapshot` returns per page. 2000..=200000.
    pub snapshot_max_chars: u64,
    /// Long edge, in pixels, of the copy an MCP screenshot returns inline. 256..=8192.
    pub screenshot_max_px: u32,
    /// How many herdr-named screenshot files are kept per profile; older ones are pruned.
    pub screenshot_keep: u32,
    /// A tab or pane touched within this many seconds counts as active. Default: 120.
    pub active_seconds: u64,
    /// Whether `browser eval` is allowed. Default: true.
    pub allow_eval: bool,
    /// Whether the `act` family (click, type, press, select, fill, hover) is
    /// allowed. Default: true.
    pub allow_act: bool,
    /// Whether agents may type into password fields. Default: false (the user
    /// logs in by hand).
    pub type_into_password_fields: bool,
    /// The activity window: a herdr tab whose pane used the browser within
    /// this many seconds wears the `◎` glyph in the tabs sidebar and its tab
    /// group keeps the `●` mark in its title and stays expanded for as long.
    /// The page frame and cursor fade sooner (15 s and 5 s after the last
    /// act), or at the end of this window when it is shorter. Default: 120.
    pub active_glyph_secs: u64,
    /// How long a launch may take to answer `/json/version`. 3000..=120000 ms.
    pub launch_timeout_ms: u64,
    /// The default deadline of one browser operation. 1000..=600000 ms.
    pub op_timeout_ms: u64,
    /// Show agent activity in the window: per-pane tab groups (the companion
    /// extension), the glow frame and the cursor on tabs an agent works on.
    /// Default: true.
    pub show_activity: bool,
    /// The activity overlay's colour (frame border and glow, cursor fill,
    /// ripple), `#rrggbb`. Default: `#aa6eff`. Invalid → the default.
    pub activity_color: String,
    /// The symbol that starts a tab group's title, keyed by canonical agent
    /// id plus `default` (any other agent, or none). Plain Unicode Chrome's
    /// UI font renders. Keys you omit keep their defaults:
    /// claude `✻`, codex `◇`, default `◌`.
    pub group_symbols: std::collections::BTreeMap<String, String>,
    /// Steer agents in herdr panes to the herdr browser: the MCP server's
    /// instructions and, while `[agents] wrap` is on, `herdr agent wrap` add
    /// a preference for the herdr-browser tools over the agents' own browser
    /// tools. Default: true.
    pub steer_agents: bool,
    /// While `[agents] wrap` is on, `herdr agent wrap` turns the agents'
    /// built-in browsers off for that session (Codex's in-app browser and
    /// browser_use, Claude in Chrome). Default: true.
    pub disable_native_browser: bool,
    /// Legacy: read only as a fallback for `[agents] wrap` when that key is
    /// unset. Default: unset.
    pub wrap_agents: Option<bool>,
    /// Keep the herdr+ dashboard (the new tab page) as a pinned first tab in
    /// every browser window; a user who unpins or closes it is left alone
    /// until the next browser launch. Default: true.
    pub pin_dashboard: bool,
    /// The agents whose MCP registration herdr keeps (`claude`: Claude Code's
    /// user scope; `codex`: `~/.codex/config.toml`); `setup` and the settings
    /// overlay register or remove accordingly. Default: both.
    pub mcp_agents: Vec<String>,
    /// Legacy and inert: the shell hook moved to Settings → Agents (an
    /// explicit, confirmed fix) and `herdr browser setup --shell`; nothing
    /// reads this key to edit a file. Kept so old configs parse.
    pub shell_hook: bool,
    /// Fork (companion launcher): the herdr+ Chromium window (every profile
    /// but `companion`). Off by default: agents use the companion browser,
    /// and an op on a window profile answers `window_disabled` naming this
    /// key. `true` brings the window back exactly as before. Default: false.
    pub window: bool,
    /// Fork (companion browser): where `open` / `show` without a profile
    /// go: `companion` (the companion, started on demand when it is not
    /// running), `auto` (the companion while one is registered, else the
    /// herdr+ window; with the window off: the companion) or `window`
    /// (needs `window = true`). Anything else is a diagnostic and reads as
    /// `companion`. Default: `companion`.
    pub host: String,
    /// Fork (companion browser): page errors of a tab an agent uses go to
    /// that agent quietly (`agent`, Claude only; others pull) or nowhere
    /// (`off`), only for a page the agent builds or tests (a shown HTML
    /// view, a `file:` URL, a loopback host or `0.0.0.0`; one waiting notice per tab).
    /// Anything else is a diagnostic and reads as `agent`.
    /// Default: `agent`.
    pub page_errors: String,
    /// Fork (companion launcher): start the installed companion with the
    /// server (in the background) instead of on the first `open` routed to
    /// it. Default: false.
    pub companion_autostart: bool,
    /// Fork (page API): a page an agent shows with `page_api` may message
    /// that agent (`window.herdr.send`, `browser.page_message`). `false`
    /// is the kill switch: show drops the flag, the lease does not
    /// advertise `page_messages` and the server refuses every page
    /// message (`page_messages_off`). Default: true.
    pub page_api: bool,
    /// Fork (remote browser): whether the Mac that has this machine saved
    /// may serve this server's browser over its connection: `auto` (while it
    /// is connected, else this machine's own companion), `only` (nothing
    /// else: this machine's companion is never started for an agent) or
    /// `off`. Anything else is a diagnostic and reads as `auto`.
    /// Default: `auto`.
    pub link: String,
    /// Fork (remote browser): this Mac serves the browser of the saved
    /// machines it is connected to (the client starts a helper per machine).
    /// Default: true.
    pub remote_machines: bool,
    /// Fork (remote browser), this Mac's side: how a saved machine's
    /// browser reaches the web: `split` (public sites from this Mac,
    /// everything else, such as the machine's localhost and private
    /// networks, through the machine) or `remote` (everything through the
    /// machine). Anything else is a diagnostic and reads as `split`. A
    /// machine's helper reads it when it starts. Default: `split`.
    pub egress: String,
    /// Fork (quiet downloads): what the companion does with a page's
    /// download: `save` (no dialog: into `downloads_dir`, a folder per
    /// herdr tab, never overwriting), `ask` (the save dialog) or `block`.
    /// Anything else is a diagnostic and reads as `save`. Default: `save`.
    pub downloads: String,
    /// Fork (quiet downloads): where `save` puts downloads (absolute or
    /// `~/…`; on the companion's machine). Empty: the system Downloads
    /// folder's `herdr` folder. Anything else is a diagnostic and reads as
    /// empty. Default: empty.
    pub downloads_dir: String,
    /// Fork (quiet downloads): a download larger than this many MiB is
    /// cancelled (with a note to the agent). 0 is a diagnostic and reads as
    /// the default. Default: 2048.
    pub downloads_max_mb: u64,
    /// Not a key: the effective `[agents] wrap` (`Config::agents_wrap`),
    /// filled in by the config loaders so the browser hub, which only
    /// receives this section, reports and applies the resolved value.
    #[serde(skip)]
    pub effective_wrap: bool,
}

/// `[browser] host` (fork, companion browser).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserHostMode {
    Auto,
    Companion,
    Window,
}

impl BrowserHostMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "auto" | "" => Some(Self::Auto),
            "companion" => Some(Self::Companion),
            "window" => Some(Self::Window),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Companion => "companion",
            Self::Window => "window",
        }
    }
}

/// `[browser] link` (fork, remote browser).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserLinkMode {
    Auto,
    Only,
    Off,
}

impl BrowserLinkMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "auto" | "" => Some(Self::Auto),
            "only" => Some(Self::Only),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Only => "only",
            Self::Off => "off",
        }
    }
}

/// `[browser] egress` (fork, remote browser).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserEgress {
    Split,
    Remote,
}

impl BrowserEgress {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "split" | "" => Some(Self::Split),
            "remote" => Some(Self::Remote),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Split => "split",
            Self::Remote => "remote",
        }
    }
}

/// `[browser] page_errors = "agent"` (the default).
pub const PAGE_ERRORS_AGENT: &str = "agent";
/// `[browser] page_errors = "off"`.
pub const PAGE_ERRORS_OFF: &str = "off";

/// `[browser] downloads = "save"` (the default), `"ask"`, `"block"`.
pub const DOWNLOADS_SAVE: &str = "save";
pub const DOWNLOADS_ASK: &str = "ask";
pub const DOWNLOADS_BLOCK: &str = "block";
/// `[browser] downloads_max_mb`'s default: 2 GiB.
pub const DEFAULT_DOWNLOADS_MAX_MB: u64 = 2048;

/// The tab group title symbols keys omit fall back to.
pub const DEFAULT_GROUP_SYMBOLS: [(&str, &str); 3] =
    [("claude", "✻"), ("codex", "◇"), ("default", "◌")];

/// A `downloads_dir` the companion can use: absolute (`/…`) or from the
/// home folder (`~`, `~/…`); the path is on the companion's machine, so
/// only its form is checked.
fn downloads_dir_usable(dir: &str) -> Option<&str> {
    (dir.starts_with('/') || dir == "~" || dir.starts_with("~/")).then_some(dir)
}

/// The activity overlay's default colour (the approved purple).
pub const DEFAULT_ACTIVITY_COLOR: &str = "#aa6eff";

/// A `#rrggbb` colour, case-insensitive.
pub fn valid_hex_color(value: &str) -> bool {
    let Some(hex) = value.strip_prefix('#') else {
        return false;
    };
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            autostart: false,
            stop_with_server: false,
            default_profile: DEFAULT_BROWSER_PROFILE.into(),
            executable: AUTO_EXECUTABLE.into(),
            node: String::new(),
            extra_args: Vec::new(),
            restore_tabs: true,
            sidecar_watchdog: true,
            read_max_chars: 20_000,
            snapshot_max_chars: 16_000,
            screenshot_max_px: 1_568,
            screenshot_keep: 300,
            active_seconds: 120,
            allow_eval: true,
            allow_act: true,
            type_into_password_fields: false,
            active_glyph_secs: 120,
            launch_timeout_ms: 15_000,
            op_timeout_ms: 30_000,
            show_activity: true,
            activity_color: DEFAULT_ACTIVITY_COLOR.into(),
            group_symbols: std::collections::BTreeMap::new(),
            steer_agents: true,
            disable_native_browser: true,
            wrap_agents: None,
            pin_dashboard: true,
            mcp_agents: DEFAULT_MCP_AGENTS
                .iter()
                .map(|a| (*a).to_string())
                .collect(),
            shell_hook: true,
            window: false,
            host: BrowserHostMode::Companion.as_str().into(),
            page_errors: PAGE_ERRORS_AGENT.into(),
            companion_autostart: false,
            page_api: true,
            link: BrowserLinkMode::Auto.as_str().into(),
            remote_machines: true,
            egress: BrowserEgress::Split.as_str().into(),
            downloads: DOWNLOADS_SAVE.into(),
            downloads_dir: String::new(),
            downloads_max_mb: DEFAULT_DOWNLOADS_MAX_MB,
            effective_wrap: false,
        }
    }
}

impl BrowserConfig {
    /// The tab group symbol for an agent (`default` for none or an unknown
    /// one); a configured value wins over the built-in, blank values are ignored.
    pub fn group_symbol(&self, agent: Option<&str>) -> String {
        let configured = |key: &str| {
            self.group_symbols
                .get(key)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let builtin = |key: &str| {
            DEFAULT_GROUP_SYMBOLS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        };
        let agent = agent.map(str::trim).filter(|a| !a.is_empty());
        agent
            .and_then(|agent| configured(agent).or_else(|| builtin(agent)))
            .or_else(|| configured("default"))
            .or_else(|| builtin("default"))
            .unwrap_or_default()
    }

    /// The overlay colour, lower-case `#rrggbb`; the default when invalid.
    pub fn activity_color(&self) -> String {
        let value = self.activity_color.trim();
        if valid_hex_color(value) {
            value.to_ascii_lowercase()
        } else {
            DEFAULT_ACTIVITY_COLOR.to_string()
        }
    }

    /// The default profile name: the configured one when valid, else `main`.
    pub fn default_profile(&self) -> &str {
        if valid_profile_name(&self.default_profile) {
            &self.default_profile
        } else {
            DEFAULT_BROWSER_PROFILE
        }
    }

    pub fn read_max_chars(&self) -> u64 {
        self.read_max_chars
            .clamp(MIN_READ_MAX_CHARS, MAX_READ_MAX_CHARS)
    }

    pub fn snapshot_max_chars(&self) -> u64 {
        self.snapshot_max_chars
            .clamp(MIN_READ_MAX_CHARS, MAX_READ_MAX_CHARS)
    }

    pub fn screenshot_max_px(&self) -> u32 {
        self.screenshot_max_px
            .clamp(MIN_SCREENSHOT_MAX_PX, MAX_SCREENSHOT_MAX_PX)
    }

    pub fn launch_timeout_ms(&self) -> u64 {
        self.launch_timeout_ms
            .clamp(MIN_LAUNCH_TIMEOUT_MS, MAX_LAUNCH_TIMEOUT_MS)
    }

    pub fn op_timeout_ms(&self) -> u64 {
        self.op_timeout_ms
            .clamp(MIN_OP_TIMEOUT_MS, MAX_OP_TIMEOUT_MS)
    }

    /// A caller-supplied per-call deadline, kept within the same bounds.
    pub fn clamp_op_timeout_ms(ms: u64) -> u64 {
        ms.clamp(MIN_OP_TIMEOUT_MS, MAX_OP_TIMEOUT_MS)
    }

    pub fn screenshot_keep(&self) -> u32 {
        self.screenshot_keep.max(MIN_SCREENSHOT_KEEP)
    }

    /// The configured node path, if any.
    pub fn node(&self) -> Option<&str> {
        let node = self.node.trim();
        (!node.is_empty()).then_some(node)
    }

    pub fn diagnostics(&self) -> Vec<String> {
        let mut diagnostics = Vec::new();
        for agent in &self.mcp_agents {
            if !MCP_AGENTS.contains(&agent.as_str()) {
                diagnostics.push(format!(
                    "browser.mcp_agents names {agent:?}; only \"claude\" and \"codex\" have an MCP registration; ignored"
                ));
            }
        }
        if !valid_profile_name(&self.default_profile) {
            diagnostics.push(format!(
                "browser.default_profile = {:?} is not a profile name ([a-z][a-z0-9-]{{0,31}}); using \"main\"",
                self.default_profile
            ));
        }
        let clamp_u64 =
            |key: &str, value: u64, min: u64, max: u64, diagnostics: &mut Vec<String>| {
                if value < min || value > max {
                    diagnostics.push(format!(
                        "browser.{key} = {value} is outside {min}..={max}; clamped to {}",
                        value.clamp(min, max)
                    ));
                }
            };
        clamp_u64(
            "read_max_chars",
            self.read_max_chars,
            MIN_READ_MAX_CHARS,
            MAX_READ_MAX_CHARS,
            &mut diagnostics,
        );
        clamp_u64(
            "snapshot_max_chars",
            self.snapshot_max_chars,
            MIN_READ_MAX_CHARS,
            MAX_READ_MAX_CHARS,
            &mut diagnostics,
        );
        clamp_u64(
            "screenshot_max_px",
            u64::from(self.screenshot_max_px),
            u64::from(MIN_SCREENSHOT_MAX_PX),
            u64::from(MAX_SCREENSHOT_MAX_PX),
            &mut diagnostics,
        );
        clamp_u64(
            "launch_timeout_ms",
            self.launch_timeout_ms,
            MIN_LAUNCH_TIMEOUT_MS,
            MAX_LAUNCH_TIMEOUT_MS,
            &mut diagnostics,
        );
        clamp_u64(
            "op_timeout_ms",
            self.op_timeout_ms,
            MIN_OP_TIMEOUT_MS,
            MAX_OP_TIMEOUT_MS,
            &mut diagnostics,
        );
        if self.screenshot_keep < MIN_SCREENSHOT_KEEP {
            diagnostics.push(format!(
                "browser.screenshot_keep = {} is below {MIN_SCREENSHOT_KEEP}; clamped to {MIN_SCREENSHOT_KEEP}",
                self.screenshot_keep
            ));
        }
        if self.executable != AUTO_EXECUTABLE && !self.executable.starts_with('/') {
            diagnostics.push(format!(
                "browser.executable = {:?} is neither \"auto\" nor an absolute path; the browser will not start",
                self.executable
            ));
        }
        if !valid_hex_color(self.activity_color.trim()) {
            diagnostics.push(format!(
                "browser.activity_color = {:?} is not a #rrggbb colour; using {DEFAULT_ACTIVITY_COLOR}",
                self.activity_color
            ));
        }
        if BrowserHostMode::parse(&self.host).is_none() {
            diagnostics.push(format!(
                "browser.host = {:?} is not auto, companion or window; using companion",
                self.host
            ));
        }
        if BrowserLinkMode::parse(&self.link).is_none() {
            diagnostics.push(format!(
                "browser.link = {:?} is not auto, only or off; using auto",
                self.link
            ));
        }
        if BrowserEgress::parse(&self.egress).is_none() {
            diagnostics.push(format!(
                "browser.egress = {:?} is not split or remote; using split",
                self.egress
            ));
        }
        // Fork (companion launcher): the window is off.
        if !self.window && BrowserHostMode::parse(&self.host) == Some(BrowserHostMode::Window) {
            diagnostics.push(
                "browser.host = \"window\" needs [browser] window = true; agents get window_disabled until it is set".into(),
            );
        }
        if !self.window && self.autostart {
            diagnostics.push(
                "browser.autostart starts the herdr+ window, which is off ([browser] window = false); ignored (companion_autostart starts the companion)".into(),
            );
        }
        if !matches!(self.page_errors.trim(), PAGE_ERRORS_AGENT | PAGE_ERRORS_OFF) {
            diagnostics.push(format!(
                "browser.page_errors = {:?} is not agent or off; using agent",
                self.page_errors
            ));
        }
        if !matches!(
            self.downloads.trim(),
            DOWNLOADS_SAVE | DOWNLOADS_ASK | DOWNLOADS_BLOCK
        ) {
            diagnostics.push(format!(
                "browser.downloads = {:?} is not save, ask or block; using save",
                self.downloads
            ));
        }
        let dir = self.downloads_dir.trim();
        if !dir.is_empty() && downloads_dir_usable(dir).is_none() {
            diagnostics.push(format!(
                "browser.downloads_dir = {:?} is not an absolute or ~/ path; using the Downloads folder's herdr folder",
                self.downloads_dir
            ));
        }
        if self.downloads_max_mb == 0 {
            diagnostics.push(format!(
                "browser.downloads_max_mb = 0 is not a size; using {DEFAULT_DOWNLOADS_MAX_MB}"
            ));
        }
        for arg in &self.extra_args {
            if is_forbidden_switch(arg) {
                diagnostics.push(format!(
                    "browser.extra_args entry {arg:?} is never passed (it marks the browser as automated or weakens it); dropped"
                ));
            }
        }
        diagnostics
    }

    /// `[browser] host`; an unknown value reads as `companion` (the default).
    pub fn host_mode(&self) -> BrowserHostMode {
        BrowserHostMode::parse(&self.host).unwrap_or(BrowserHostMode::Companion)
    }

    /// `[browser] link`; an unknown value reads as `auto` (the default).
    pub fn link_mode(&self) -> BrowserLinkMode {
        BrowserLinkMode::parse(&self.link).unwrap_or(BrowserLinkMode::Auto)
    }

    /// `[browser] link = "off"`.
    pub fn link_off(&self) -> bool {
        self.link_mode() == BrowserLinkMode::Off
    }

    /// `[browser] link = "only"`.
    pub fn link_only(&self) -> bool {
        self.link_mode() == BrowserLinkMode::Only
    }

    /// `[browser] egress = "remote"`: a saved machine's browser reaches
    /// every site through that machine.
    pub fn egress_remote(&self) -> bool {
        BrowserEgress::parse(&self.egress) == Some(BrowserEgress::Remote)
    }

    /// `[browser] page_errors = "agent"` (anything but `off`).
    pub fn page_errors_to_agents(&self) -> bool {
        self.page_errors.trim() != PAGE_ERRORS_OFF
    }

    /// `[browser] downloads`: `save`, `ask` or `block` (anything else: `save`).
    pub fn downloads_mode(&self) -> &'static str {
        match self.downloads.trim() {
            DOWNLOADS_ASK => DOWNLOADS_ASK,
            DOWNLOADS_BLOCK => DOWNLOADS_BLOCK,
            _ => DOWNLOADS_SAVE,
        }
    }

    /// `[browser] downloads_dir` when usable (absolute or `~/…`), else
    /// `None` (the companion's default folder).
    pub fn downloads_dir(&self) -> Option<String> {
        downloads_dir_usable(self.downloads_dir.trim()).map(str::to_string)
    }

    /// `[browser] downloads_max_mb` in bytes (0 reads as the default).
    pub fn downloads_max_bytes(&self) -> u64 {
        let mb = if self.downloads_max_mb == 0 {
            DEFAULT_DOWNLOADS_MAX_MB
        } else {
            self.downloads_max_mb
        };
        mb.saturating_mul(1024 * 1024)
    }

    /// `extra_args` without the switches herdr never passes.
    pub fn extra_args(&self) -> Vec<String> {
        self.extra_args
            .iter()
            .filter(|arg| !is_forbidden_switch(arg))
            .cloned()
            .collect()
    }
}

/// Switches that are never passed to Chromium, whatever the config says: they
/// mark the browser as automated, weaken it, or belong to herdr (the port, the
/// profile dir and the companion extension). The one list the argv filter and
/// the diagnostics share.
pub const FORBIDDEN_SWITCHES: &[&str] = &[
    "--enable-automation",
    "--remote-allow-origins",
    "--headless",
    "--disable-web-security",
    "--remote-debugging-address",
    "--remote-debugging-pipe",
    "--remote-debugging-port",
    "--no-sandbox",
    "--use-mock-keychain",
    "--user-data-dir",
    "--load-extension",
    "--disable-extensions",
];

/// Whether `arg` is a forbidden switch, in its `--switch`, `--switch=value`,
/// `-switch` or `-switch=value` form.
pub fn is_forbidden_switch(arg: &str) -> bool {
    let Some(body) = arg.strip_prefix('-') else {
        return false;
    };
    let body = body.strip_prefix('-').unwrap_or(body);
    let name = body.split_once('=').map(|(name, _)| name).unwrap_or(body);
    FORBIDDEN_SWITCHES
        .iter()
        .any(|switch| switch.trim_start_matches('-') == name)
}

/// A profile name: `[a-z][a-z0-9-]{0,31}`.
pub fn valid_profile_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_lazy_main_auto() {
        let config = BrowserConfig::default();
        assert!(config.enabled);
        assert!(!config.autostart);
        assert!(!config.stop_with_server);
        assert_eq!(config.default_profile(), "main");
        assert_eq!(config.executable, "auto");
        assert_eq!(config.node(), None);
        assert!(config.restore_tabs);
        assert_eq!(config.read_max_chars(), 20_000);
        assert_eq!(config.snapshot_max_chars(), 16_000);
        assert_eq!(config.screenshot_max_px(), 1_568);
        assert_eq!(config.launch_timeout_ms(), 15_000);
        assert_eq!(config.op_timeout_ms(), 30_000);
        assert!(config.allow_eval);
        assert!(config.allow_act);
        assert!(!config.type_into_password_fields);
        assert_eq!(config.active_glyph_secs, 120);
        assert!(config.diagnostics().is_empty());
    }

    #[test]
    fn sizes_clamp_with_a_diagnostic() {
        let config = BrowserConfig {
            read_max_chars: 10,
            snapshot_max_chars: 1_000_000,
            screenshot_max_px: 1,
            launch_timeout_ms: 1,
            op_timeout_ms: 10_000_000,
            screenshot_keep: 0,
            ..BrowserConfig::default()
        };
        assert_eq!(config.screenshot_keep(), MIN_SCREENSHOT_KEEP);
        assert_eq!(BrowserConfig::clamp_op_timeout_ms(1), MIN_OP_TIMEOUT_MS);
        assert_eq!(
            BrowserConfig::clamp_op_timeout_ms(u64::MAX),
            MAX_OP_TIMEOUT_MS
        );
        assert_eq!(BrowserConfig::clamp_op_timeout_ms(5_000), 5_000);
        assert_eq!(config.read_max_chars(), MIN_READ_MAX_CHARS);
        assert_eq!(config.snapshot_max_chars(), MAX_READ_MAX_CHARS);
        assert_eq!(config.screenshot_max_px(), MIN_SCREENSHOT_MAX_PX);
        assert_eq!(config.launch_timeout_ms(), MIN_LAUNCH_TIMEOUT_MS);
        assert_eq!(config.op_timeout_ms(), MAX_OP_TIMEOUT_MS);
        let diagnostics = config.diagnostics();
        assert_eq!(diagnostics.len(), 6, "{diagnostics:?}");
        assert!(diagnostics[0].contains("browser.read_max_chars = 10"));
        assert!(diagnostics[4].contains("clamped to 600000"));
        assert!(diagnostics[5].contains("browser.screenshot_keep = 0"));
    }

    #[test]
    fn bad_profile_name_and_executable_report() {
        let config = BrowserConfig {
            default_profile: "Main Profile".into(),
            executable: "chromium".into(),
            ..BrowserConfig::default()
        };
        assert_eq!(config.default_profile(), "main");
        let diagnostics = config.diagnostics();
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert!(diagnostics[0].contains("browser.default_profile"));
        assert!(diagnostics[1].contains("browser.executable"));
    }

    #[test]
    fn forbidden_switches_are_dropped_from_extra_args() {
        let config = BrowserConfig {
            extra_args: vec![
                "--lang=en".into(),
                "--enable-automation".into(),
                "--remote-debugging-port=9222".into(),
                "--headless=new".into(),
                "-no-sandbox".into(),
                "--use-mock-keychain".into(),
                "-user-data-dir=/x".into(),
                "--no-sandboxing-extra".into(),
            ],
            ..BrowserConfig::default()
        };
        assert_eq!(config.extra_args(), ["--lang=en", "--no-sandboxing-extra"]);
        assert_eq!(config.diagnostics().len(), 6);
        assert!(is_forbidden_switch("-headless"));
        assert!(is_forbidden_switch("--remote-debugging-pipe"));
        assert!(is_forbidden_switch("--load-extension=/x"));
        assert!(is_forbidden_switch("--disable-extensions"));
        assert!(!is_forbidden_switch("headless"));
        assert!(!is_forbidden_switch("--lang"));
    }

    #[test]
    fn activity_color_parses_hex_and_falls_back_with_a_diagnostic() {
        let config = BrowserConfig {
            activity_color: " #00C8FF ".into(),
            ..BrowserConfig::default()
        };
        assert_eq!(config.activity_color(), "#00c8ff");
        assert!(config.diagnostics().is_empty());
        assert_eq!(BrowserConfig::default().activity_color(), "#aa6eff");
        for bad in ["aa6eff", "#aa6ef", "#aa6efg", "#aa6eff00", "purple", ""] {
            let config = BrowserConfig {
                activity_color: bad.into(),
                ..BrowserConfig::default()
            };
            assert_eq!(config.activity_color(), DEFAULT_ACTIVITY_COLOR, "{bad:?}");
            let diagnostics = config.diagnostics();
            assert_eq!(diagnostics.len(), 1, "{bad:?}: {diagnostics:?}");
            assert!(
                diagnostics[0].contains("browser.activity_color"),
                "{diagnostics:?}"
            );
        }
        assert!(valid_hex_color("#AbCdEf"));
        assert!(!valid_hex_color("#abcdeff"));
    }

    #[test]
    fn group_symbols_default_per_agent_and_take_overrides() {
        let config = BrowserConfig::default();
        assert_eq!(config.group_symbol(Some("claude")), "✻");
        assert_eq!(config.group_symbol(Some("codex")), "◇");
        assert_eq!(config.group_symbol(Some("pi")), "◌");
        assert_eq!(config.group_symbol(None), "◌");
        let config: BrowserConfig =
            toml::from_str("group_symbols = { claude = \"C\", default = \"*\", codex = \" \" }")
                .unwrap();
        assert_eq!(config.group_symbol(Some("claude")), "C");
        assert_eq!(
            config.group_symbol(Some("codex")),
            "◇",
            "a blank override is ignored"
        );
        assert_eq!(config.group_symbol(Some("pi")), "*");
        assert_eq!(config.group_symbol(None), "*");
        assert!(config.diagnostics().is_empty());
    }

    #[test]
    fn profile_names() {
        for ok in ["main", "work", "tmp-20260930-1201", "a", "a-b-c9"] {
            assert!(valid_profile_name(ok), "{ok}");
        }
        for bad in [
            "",
            "Main",
            "1abc",
            "-x",
            "a b",
            "a_b",
            "x".repeat(33).as_str(),
        ] {
            assert!(!valid_profile_name(bad), "{bad}");
        }
    }

    #[test]
    fn section_deserializes_from_toml() {
        let config: BrowserConfig = toml::from_str(
            "window = true\nexecutable = \"/Applications/Chromium.app\"\nautostart = true\nextra_args = [\"--lang=tr\"]\nread_max_chars = 30000\n",
        )
        .unwrap();
        assert!(config.autostart);
        assert_eq!(config.executable, "/Applications/Chromium.app");
        assert_eq!(config.extra_args, ["--lang=tr"]);
        assert_eq!(config.read_max_chars(), 30_000);
        assert!(config.diagnostics().is_empty());
    }

    #[test]
    fn host_and_page_errors_default_and_fall_back_with_a_diagnostic() {
        let config = BrowserConfig::default();
        assert_eq!(config.host_mode(), BrowserHostMode::Companion);
        assert!(config.page_errors_to_agents());
        let config: BrowserConfig =
            toml::from_str("window = true\nhost = \"window\"\npage_errors = \"off\"\n").unwrap();
        assert_eq!(config.host_mode(), BrowserHostMode::Window);
        assert!(!config.page_errors_to_agents());
        assert!(config.diagnostics().is_empty());
        let config: BrowserConfig =
            toml::from_str("host = \"electron\"\npage_errors = \"loud\"\n").unwrap();
        assert_eq!(config.host_mode(), BrowserHostMode::Companion);
        assert!(config.page_errors_to_agents());
        let diagnostics = config.diagnostics();
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert!(diagnostics[0].contains("browser.host"));
        assert!(diagnostics[1].contains("browser.page_errors"));
    }

    /// Fork (quiet downloads): save into the Downloads herdr folder up to
    /// 2 GiB by default; `ask` / `block`, a `~/` or absolute folder and a
    /// cap read as such; anything else is a diagnostic and the default.
    #[test]
    fn downloads_default_to_a_quiet_save_and_fall_back_with_a_diagnostic() {
        let config = BrowserConfig::default();
        assert_eq!(config.downloads_mode(), "save");
        assert_eq!(config.downloads_dir(), None);
        assert_eq!(config.downloads_max_bytes(), 2048 * 1024 * 1024);
        let config: BrowserConfig = toml::from_str(
            "downloads = \"block\"\ndownloads_dir = \"~/agent-files\"\ndownloads_max_mb = 10\n",
        )
        .unwrap();
        assert_eq!(config.downloads_mode(), "block");
        assert_eq!(config.downloads_dir().as_deref(), Some("~/agent-files"));
        assert_eq!(config.downloads_max_bytes(), 10 * 1024 * 1024);
        assert!(config.diagnostics().is_empty());
        let config: BrowserConfig =
            toml::from_str("downloads = \"ask\"\ndownloads_dir = \"/tmp/dl\"\n").unwrap();
        assert_eq!(config.downloads_mode(), "ask");
        assert_eq!(config.downloads_dir().as_deref(), Some("/tmp/dl"));
        let config: BrowserConfig = toml::from_str(
            "downloads = \"silent\"\ndownloads_dir = \"relative/dir\"\ndownloads_max_mb = 0\n",
        )
        .unwrap();
        assert_eq!(config.downloads_mode(), "save");
        assert_eq!(config.downloads_dir(), None);
        assert_eq!(config.downloads_max_bytes(), 2048 * 1024 * 1024);
        let diagnostics = config.diagnostics();
        assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
        assert!(diagnostics[0].contains("browser.downloads ="));
        assert!(diagnostics[1].contains("browser.downloads_dir"));
        assert!(diagnostics[2].contains("browser.downloads_max_mb"));
    }

    /// Fork (remote browser): a linked Mac may serve the browser by
    /// default; `only` and `off` read as such, anything else as `auto`
    /// with a diagnostic; this Mac serves its saved machines by default.
    #[test]
    fn the_link_is_auto_and_remote_machines_on_by_default() {
        let config = BrowserConfig::default();
        assert_eq!(config.link_mode(), BrowserLinkMode::Auto);
        assert!(!config.link_off() && !config.link_only());
        assert!(config.remote_machines);
        let config: BrowserConfig =
            toml::from_str("link = \"only\"\nremote_machines = false\n").unwrap();
        assert!(config.link_only() && !config.remote_machines);
        assert!(config.diagnostics().is_empty());
        let config: BrowserConfig = toml::from_str("link = \" off \"\n").unwrap();
        assert!(config.link_off());
        let config: BrowserConfig = toml::from_str("link = \"never\"\n").unwrap();
        assert_eq!(config.link_mode(), BrowserLinkMode::Auto);
        assert_eq!(
            config.diagnostics(),
            ["browser.link = \"never\" is not auto, only or off; using auto"]
        );
    }

    /// Fork (remote browser): a saved machine's browser is split by
    /// default; `remote` sends everything through the machine; anything
    /// else reads as split with a diagnostic.
    #[test]
    fn egress_is_split_by_default_and_remote_on_request() {
        let config = BrowserConfig::default();
        assert_eq!(config.egress, "split");
        assert!(!config.egress_remote());
        let config: BrowserConfig = toml::from_str("egress = \"remote\"\n").unwrap();
        assert!(config.egress_remote());
        assert!(config.diagnostics().is_empty());
        let config: BrowserConfig = toml::from_str("egress = \"direct\"\n").unwrap();
        assert!(!config.egress_remote());
        assert_eq!(
            config.diagnostics(),
            ["browser.egress = \"direct\" is not split or remote; using split"]
        );
    }

    /// Fork (companion launcher): the herdr+ window is off and agents use
    /// the companion; a window-only setting without the window says so.
    #[test]
    fn the_window_is_off_and_the_host_is_the_companion_by_default() {
        let config = BrowserConfig::default();
        assert!(!config.window);
        assert_eq!(config.host, "companion");
        assert_eq!(config.host_mode(), BrowserHostMode::Companion);
        assert!(!config.companion_autostart);
        assert!(config.diagnostics().is_empty());
        let config: BrowserConfig =
            toml::from_str("host = \"window\"\nautostart = true\n").unwrap();
        let diagnostics = config.diagnostics();
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert!(diagnostics[0].contains("needs [browser] window = true"));
        assert!(diagnostics[1].contains("browser.autostart"));
        let config: BrowserConfig =
            toml::from_str("window = true\nhost = \"auto\"\nautostart = true\n").unwrap();
        assert!(config.window);
        assert_eq!(config.host_mode(), BrowserHostMode::Auto);
        assert!(config.diagnostics().is_empty(), "the old setup, exactly");
    }
}
