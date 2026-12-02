//! `[messages]`: local programs the user registered as named external
//! message sources (fork). Each `[[messages.sources]]` entry lets one
//! program that is not a herdr pane (a launchd daemon, a cron job) message
//! the agents its `targets` list names, as itself (`messages.send_external`,
//! `herdr message send --as <name>`), with a token only it holds.
//!
//! Nothing is registered by default. An entry with a bad name, a duplicate
//! name or no usable target is a diagnostic and stays unusable (its calls
//! answer `unknown_source`); the rest load.

use std::path::PathBuf;

use serde::Deserialize;

/// The longest source name.
pub const SOURCE_NAME_MAX_CHARS: usize = 32;
/// The longest target entry.
pub const TARGET_MAX_CHARS: usize = 64;
/// Messages and cards a source may send per 10 minutes, unless its
/// `rate_per_10m` says otherwise.
pub const DEFAULT_RATE_PER_10M: u32 = 30;
/// The largest `rate_per_10m`.
pub const MAX_RATE_PER_10M: u32 = 300;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct MessagesConfig {
    /// The registered external sources (`[[messages.sources]]`). Default:
    /// none.
    pub sources: Vec<MessageSourceConfig>,
}

/// One `[[messages.sources]]` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct MessageSourceConfig {
    /// The source's name: lowercase letters, digits, `.`, `_` and `-`, at
    /// most 32, starting with a letter or digit. Agents see it as the
    /// sender. Required.
    pub name: String,
    /// What the source may message: agent names, pane ids, tab ids or tab
    /// labels, and `role:<role>` (the one agent with that team role).
    /// Required (at least one).
    pub targets: Vec<String>,
    /// The token file the source presents; `~` expanded. Default:
    /// `<config dir>/sources/<name>.token` (`herdr message token <name>`
    /// writes it).
    pub token_file: Option<String>,
    /// Messages and cards per 10 minutes (1..=300). Default: 30.
    pub rate_per_10m: Option<u32>,
}

/// A target entry as the server matches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceTarget {
    /// `role:<role>`: the one agent whose team role is this.
    Role(String),
    /// An agent name, pane id, tab id or tab label, matched literally.
    Name(String),
}

/// A usable source: valid name, unique, at least one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSource {
    pub name: String,
    pub targets: Vec<SourceTarget>,
    /// The raw entries, in config order (`to` must equal one of them).
    pub entries: Vec<String>,
    pub token_file: PathBuf,
    pub rate_per_10m: u32,
}

/// Whether `name` is a usable source name (it goes verbatim into message
/// headers, pointer lines and the default token file name).
pub fn valid_source_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.chars().count() <= SOURCE_NAME_MAX_CHARS
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-')
        })
        && !name.contains("..")
}

/// Whether `name` is reserved: it would read like herdr, the coordinator,
/// the user or the system on a message header (`herdr`, `coordinator`,
/// `user`, `system`, a name starting `the-`, or one containing
/// `coordinator` or `user`).
pub fn reserved_source_name(name: &str) -> bool {
    matches!(name, "herdr" | "coordinator" | "user" | "system")
        || name.starts_with("the-")
        || name.contains("coordinator")
        || name.contains("user")
}

/// The default token file of `name`: `<config dir>/sources/<name>.token`.
pub fn default_token_path(name: &str) -> PathBuf {
    super::config_dir()
        .join("sources")
        .join(format!("{name}.token"))
}

fn parse_target(entry: &str) -> Result<SourceTarget, String> {
    let entry = entry.trim();
    if entry.is_empty() {
        return Err("an empty target".into());
    }
    if entry.chars().count() > TARGET_MAX_CHARS {
        return Err(format!(
            "target {entry:?} is longer than {TARGET_MAX_CHARS} characters"
        ));
    }
    if entry.chars().any(char::is_control) {
        return Err(format!("target {entry:?} holds control characters"));
    }
    if let Some(role) = entry.strip_prefix("role:") {
        let role = role.trim();
        if role.is_empty() {
            return Err("role: needs a role".into());
        }
        return Ok(SourceTarget::Role(role.to_string()));
    }
    if entry.starts_with("group:") {
        return Err(format!(
            "target {entry:?}: group targets are not supported; list the agents"
        ));
    }
    Ok(SourceTarget::Name(entry.to_string()))
}

impl MessagesConfig {
    /// Every entry's problems, one line each.
    pub fn diagnostics(&self) -> Vec<String> {
        self.validated().1
    }

    /// The usable source named `name`.
    pub fn source(&self, name: &str) -> Option<MessageSource> {
        self.validated()
            .0
            .into_iter()
            .find(|source| source.name == name)
    }

    /// The usable sources and the diagnostics of the rest.
    pub fn validated(&self) -> (Vec<MessageSource>, Vec<String>) {
        let mut sources = Vec::new();
        let mut diagnostics = Vec::new();
        for (index, entry) in self.sources.iter().enumerate() {
            let name = entry.name.trim();
            let label = if name.is_empty() {
                format!("messages.sources[{index}]")
            } else {
                format!("messages.sources {name:?}")
            };
            if !valid_source_name(name) {
                diagnostics.push(format!(
                    "{label}: name must be 1..={SOURCE_NAME_MAX_CHARS} lowercase letters, digits, '.', '_' or '-', starting with a letter or digit; source ignored"
                ));
                continue;
            }
            if reserved_source_name(name) {
                diagnostics.push(format!(
                    "{label}: the name is reserved (herdr, coordinator, user, system, the-…, or one containing coordinator or user); source ignored"
                ));
                continue;
            }
            let duplicate = self
                .sources
                .iter()
                .enumerate()
                .any(|(other, source)| other != index && source.name.trim() == name);
            if duplicate {
                diagnostics.push(format!(
                    "{label}: the name is registered more than once; every entry with it is ignored"
                ));
                continue;
            }
            let mut targets = Vec::new();
            let mut entries = Vec::new();
            for raw in &entry.targets {
                match parse_target(raw) {
                    Ok(target) => {
                        if !entries.iter().any(|seen: &String| seen == raw.trim()) {
                            entries.push(raw.trim().to_string());
                            targets.push(target);
                        }
                    }
                    Err(problem) => diagnostics.push(format!("{label}: {problem}; target ignored")),
                }
            }
            if targets.is_empty() {
                diagnostics.push(format!(
                    "{label}: no usable targets; source ignored (list agent names, pane ids, tab labels or role:<role>)"
                ));
                continue;
            }
            let rate_per_10m = match entry.rate_per_10m {
                None => DEFAULT_RATE_PER_10M,
                Some(rate) if (1..=MAX_RATE_PER_10M).contains(&rate) => rate,
                Some(rate) => {
                    diagnostics.push(format!(
                        "{label}: rate_per_10m = {rate} is outside 1..={MAX_RATE_PER_10M}; using {DEFAULT_RATE_PER_10M}"
                    ));
                    DEFAULT_RATE_PER_10M
                }
            };
            let token_file = match entry
                .token_file
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
            {
                Some(path) => crate::worktree::expand_tilde_path(path),
                None => default_token_path(name),
            };
            sources.push(MessageSource {
                name: name.to_string(),
                targets,
                entries,
                token_file,
                rate_per_10m,
            });
        }
        (sources, diagnostics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> MessagesConfig {
        let config: crate::config::Config = toml::from_str(text).expect("config parses");
        config.messages
    }

    #[test]
    fn nothing_is_registered_by_default() {
        let config = load("");
        assert!(config.sources.is_empty());
        assert!(config.diagnostics().is_empty());
        assert_eq!(config.source("slack-relay"), None);
    }

    #[test]
    fn a_source_loads_its_targets_token_file_and_rate() {
        let config = load(
            r#"
[[messages.sources]]
name = "slack-relay"
targets = ["lead-3", "role:triage", " w11:p1D ", "lead-3"]
token_file = "/tmp/relay.token"
rate_per_10m = 12
"#,
        );
        assert!(
            config.diagnostics().is_empty(),
            "{:?}",
            config.diagnostics()
        );
        let source = config.source("slack-relay").expect("usable");
        assert_eq!(
            source.targets,
            vec![
                SourceTarget::Name("lead-3".into()),
                SourceTarget::Role("triage".into()),
                SourceTarget::Name("w11:p1D".into()),
            ]
        );
        assert_eq!(source.entries, vec!["lead-3", "role:triage", "w11:p1D"]);
        assert_eq!(source.token_file, PathBuf::from("/tmp/relay.token"));
        assert_eq!(source.rate_per_10m, 12);
    }

    #[test]
    fn the_default_token_file_sits_under_the_config_dir() {
        let config = load("[[messages.sources]]\nname = \"cron.job_1\"\ntargets = [\"lead\"]\n");
        let source = config.source("cron.job_1").expect("usable");
        assert_eq!(source.token_file, default_token_path("cron.job_1"));
        assert!(source.token_file.ends_with("sources/cron.job_1.token"));
        assert_eq!(source.rate_per_10m, DEFAULT_RATE_PER_10M);
    }

    #[test]
    fn bad_entries_are_diagnostics_and_unusable() {
        let config = load(
            r#"
[[messages.sources]]
name = "Bad Name"
targets = ["lead"]

[[messages.sources]]
name = "../escape"
targets = ["lead"]

[[messages.sources]]
name = "twice"
targets = ["lead"]

[[messages.sources]]
name = "twice"
targets = ["lead"]

[[messages.sources]]
name = "empty"
targets = ["", "group:team", "role:"]

[[messages.sources]]
name = "fast"
targets = ["lead"]
rate_per_10m = 0
"#,
        );
        let diagnostics = config.diagnostics();
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("\"Bad Name\": name must be")));
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("\"../escape\": name must be")));
        assert_eq!(
            diagnostics
                .iter()
                .filter(|d| d.contains("registered more than once"))
                .count(),
            2
        );
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("group targets are not supported")));
        assert!(diagnostics
            .iter()
            .any(|d| d.contains("\"empty\": no usable targets")));
        assert!(diagnostics.iter().any(|d| d.contains("rate_per_10m = 0")));
        for name in ["Bad Name", "../escape", "twice", "empty"] {
            assert_eq!(config.source(name), None, "{name}");
        }
        assert_eq!(
            config.source("fast").map(|source| source.rate_per_10m),
            Some(DEFAULT_RATE_PER_10M)
        );
    }

    #[test]
    fn names_that_read_like_herdr_or_the_user_are_reserved() {
        for name in [
            "herdr",
            "coordinator",
            "user",
            "system",
            "the-coordinator",
            "the-lead",
            "my-coordinator",
            "your-user",
            "users",
        ] {
            assert!(reserved_source_name(name), "{name}");
            let config = load(&format!(
                "[[messages.sources]]\nname = \"{name}\"\ntargets = [\"lead\"]\n"
            ));
            assert_eq!(config.source(name), None, "{name}");
            assert!(
                config.diagnostics().iter().any(|d| d.contains("reserved")),
                "{name}"
            );
        }
        for name in ["slack-relay", "theme-bot", "cron"] {
            assert!(!reserved_source_name(name), "{name}");
        }
    }

    #[test]
    fn source_names_are_header_and_path_safe() {
        for name in ["slack-relay", "a", "cron.job_1", "0day"] {
            assert!(valid_source_name(name), "{name}");
        }
        for name in [
            "",
            "-lead",
            ".hidden",
            "a..b",
            "a/b",
            "Slack",
            "a b",
            "x]",
            &"a".repeat(33),
        ] {
            assert!(!valid_source_name(name), "{name}");
        }
    }
}
