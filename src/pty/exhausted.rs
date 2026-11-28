//! Fork (suspended release): a pane's shell could not start because the
//! pseudo-terminals ran out (macOS `kern.tty.ptmx_max`, Linux
//! `kernel.pty.max`).
//!
//! The vendored portable-pty flattens `openpty`'s errno into its message
//! (`failed to openpty: Os { code: 6, .. }`); [`openpty_error`] reads it back
//! and, when the platform says the code means "none left", returns a
//! [`PtyExhausted`] inside the `io::Error`, which the app describes with its
//! own counts ([`crate::app::App::describe_spawn_error`]).

/// The pseudo-terminals ran out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PtyExhausted {
    /// The OS limit, when it can be read.
    pub(crate) limit: Option<crate::platform::PtyLimit>,
}

impl PtyExhausted {
    /// The exhaustion `err` carries, if it is one.
    pub(crate) fn of(err: &std::io::Error) -> Option<&Self> {
        err.get_ref()?.downcast_ref::<Self>()
    }

    /// The full sentence: the limit, what herdr holds (`held` terminals,
    /// `suspended` of them for suspended agents) and how to raise it.
    pub(crate) fn describe(&self, held: usize, suspended: usize) -> String {
        let holds = format!("herdr holds {held}, {suspended} for suspended agents");
        match &self.limit {
            Some(limit) => format!(
                "out of terminals: {} allows {} pseudo-terminals ({}) and {holds}. Close tabs, or raise it: `{}`.",
                limit.os, limit.max, limit.setting, limit.raise_command
            ),
            None => format!("out of terminals: no pseudo-terminal is left and {holds}. Close tabs to free some."),
        }
    }
}

impl std::fmt::Display for PtyExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.limit {
            Some(limit) => write!(
                f,
                "out of terminals: {} allows {} pseudo-terminals ({})",
                limit.os, limit.max, limit.setting
            ),
            None => f.write_str("out of terminals: no pseudo-terminal is left"),
        }
    }
}

impl std::error::Error for PtyExhausted {}

/// The errno in a portable-pty `openpty` failure message, if it names one.
pub(crate) fn openpty_errno(message: &str) -> Option<i32> {
    let rest = message.split_once("failed to openpty")?.1;
    let digits = rest.split_once("code: ")?.1;
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits.get(..end)?.parse().ok()
}

/// The `io::Error` for a failed `openpty` whose message is `message`: a
/// [`PtyExhausted`] when the platform says its errno means none are left.
pub(crate) fn openpty_error(message: String) -> std::io::Error {
    if openpty_errno(&message).is_some_and(crate::platform::pty_exhausted_errno) {
        return std::io::Error::other(PtyExhausted {
            limit: crate::platform::pty_limit(),
        });
    }
    std::io::Error::other(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_openpty_errno_is_read_back_from_the_flattened_message() {
        assert_eq!(
            openpty_errno(
                "failed to openpty: Os { code: 6, kind: Uncategorized, message: \"Device not configured\" }"
            ),
            Some(6)
        );
        assert_eq!(
            openpty_errno("failed to openpty: Os { code: 28, kind: StorageFull, message: \"No space left on device\" }"),
            Some(28)
        );
        assert_eq!(openpty_errno("failed to spawn: Os { code: 2 }"), None);
        assert_eq!(openpty_errno("failed to openpty: weird"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_macos_enxio_openpty_failure_is_exhaustion_with_a_readable_message() {
        let err = openpty_error(
            "failed to openpty: Os { code: 6, kind: Uncategorized, message: \"Device not configured\" }"
                .into(),
        );
        let exhausted = PtyExhausted::of(&err).expect("ENXIO from openpty is exhaustion on macOS");
        let limit = exhausted
            .limit
            .clone()
            .expect("kern.tty.ptmx_max is readable");
        assert!(limit.max > 0);
        assert_eq!(
            exhausted.describe(508, 402),
            format!(
                "out of terminals: macOS allows {} pseudo-terminals (kern.tty.ptmx_max) and herdr holds 508, 402 for suspended agents. Close tabs, or raise it: `sudo sysctl -w kern.tty.ptmx_max=999`.",
                limit.max
            )
        );
        let other = openpty_error("failed to openpty: Os { code: 2 }".into());
        assert!(PtyExhausted::of(&other).is_none());
        assert_eq!(other.to_string(), "failed to openpty: Os { code: 2 }");
    }

    #[test]
    fn without_a_limit_the_message_still_names_the_cause() {
        let exhausted = PtyExhausted { limit: None };
        assert_eq!(
            exhausted.describe(3, 1),
            "out of terminals: no pseudo-terminal is left and herdr holds 3, 1 for suspended agents. Close tabs to free some."
        );
    }
}
