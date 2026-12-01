//! Quiet downloads (fork, companion browser): the companion saves a page's
//! download without a dialog (`[browser] downloads`) and reports its start
//! and end (`browser.host_report` kind `download`). This ledger keeps the
//! recent ones in memory (at most [`KEEP`], never persisted) for
//! `browser downloads` and tells the agent that drives the tab once per
//! state: the next browser result for that tab carries a line like
//! `downloaded "report.pdf" → ~/Downloads/herdr/auth/report.pdf (1.2 MB)`.
//! Listing them tells nobody: only the agent's own result on the tab does.
//! Paths and file names are kept as the companion sent them (the listing's
//! JSON carries them exactly); only the text lines shorten and escape them.
//! Pure data.

use std::collections::VecDeque;

use crate::api::schema::BrowserHostDownload;

use super::shape::{age, sanitize};

/// Downloads kept.
pub const KEEP: usize = 50;
/// A file name or path longer than this (bytes) is not kept (never cut:
/// a cut path names another file); the companion's are far shorter.
const NAME_BYTES: usize = 1024;
const PATH_BYTES: usize = 4096;
/// Longest origin and reason kept (one line of text).
const ORIGIN_CHARS: usize = 200;
const REASON_CHARS: usize = 300;
/// The most download lines one browser result carries; the rest are
/// counted (`browser downloads` lists them).
pub const NOTES_PER_RESULT: usize = 5;
/// Why a running download stopped when its companion went away.
pub const COMPANION_GONE: &str = "the companion browser stopped or lost herdr";

pub const PROGRESSING: &str = "progressing";
pub const COMPLETED: &str = "completed";
pub const CANCELLED: &str = "cancelled";
pub const INTERRUPTED: &str = "interrupted";
pub const BLOCKED: &str = "blocked";

/// One download of the companion.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DownloadRecord {
    /// The companion's id.
    pub id: String,
    /// The companion target (page) it came from, when known.
    pub target: Option<String>,
    /// The herdr tab of that page (`w1:t2`), when known.
    pub herdr_tab: Option<String>,
    pub filename: String,
    pub path: String,
    pub origin: String,
    pub bytes: u64,
    pub total: u64,
    pub state: String,
    pub reason: Option<String>,
    pub started_unix: u64,
    pub updated_unix: u64,
    /// The state an agent was last told of.
    told: Option<String>,
}

impl DownloadRecord {
    pub fn ended(&self) -> bool {
        self.state != PROGRESSING
    }

    /// The size worth naming: the bytes received, else the announced total.
    pub fn size(&self) -> u64 {
        if self.bytes > 0 {
            self.bytes
        } else {
            self.total
        }
    }

    /// The agent's one line: `downloaded "report.pdf" → ~/…/report.pdf (1.2 MB)`
    /// (the page-chosen name quoted and escaped, the path escaped).
    pub fn note_line(&self, home: Option<&str>) -> String {
        let path = escaped(&short_path(&self.path, home));
        let name = format!("{:?}", self.filename);
        let size = match self.size() {
            0 => String::new(),
            n => format!(" ({})", format_bytes(n)),
        };
        let reason = self
            .reason
            .as_deref()
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        match self.state.as_str() {
            COMPLETED => format!("downloaded {name} → {path}{size}"),
            PROGRESSING if path.is_empty() => format!("downloading {name}…"),
            PROGRESSING => format!("downloading {name} → {path}…"),
            BLOCKED => format!("download of {name} blocked{reason}"),
            state => format!("download of {name} {state}{reason}"),
        }
    }
}

/// The recent downloads, oldest first.
#[derive(Debug, Default)]
pub struct DownloadLog {
    records: VecDeque<DownloadRecord>,
}

/// What a report changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Noted {
    /// Nothing worth telling (a repeat, an unknown state).
    Nothing,
    /// A download started.
    Started(DownloadRecord),
    /// A download ended (the first time it is seen ended).
    Ended(DownloadRecord),
}

impl DownloadLog {
    /// A `download` report: a new record or an update of the same id. A
    /// record that ended stays ended (a late start report changes nothing).
    pub fn note(
        &mut self,
        target: Option<&str>,
        herdr_tab: Option<&str>,
        download: &BrowserHostDownload,
        now: u64,
    ) -> Noted {
        let state = download.state.trim();
        if !matches!(
            state,
            PROGRESSING | COMPLETED | CANCELLED | INTERRUPTED | BLOCKED
        ) {
            return Noted::Nothing;
        }
        let id = clip(&download.id, 64);
        if id.is_empty() {
            return Noted::Nothing;
        }
        let existing = self.records.iter().position(|r| r.id == id);
        let index = match existing {
            Some(i) => {
                if self.records[i].ended() {
                    return Noted::Nothing;
                }
                i
            }
            None => {
                self.records.push_back(DownloadRecord {
                    id: id.clone(),
                    target: target.map(|t| clip(t, 128)).filter(|t| !t.is_empty()),
                    herdr_tab: herdr_tab.map(|t| clip(t, 64)).filter(|t| !t.is_empty()),
                    started_unix: now,
                    ..Default::default()
                });
                while self.records.len() > KEEP {
                    self.records.pop_front();
                }
                self.records.len() - 1
            }
        };
        let record = &mut self.records[index];
        record.filename = match download.filename.as_str() {
            "" => "download".into(),
            name if name.len() > NAME_BYTES => "download".into(),
            name => name.to_string(),
        };
        if !download.path.is_empty() && download.path.len() <= PATH_BYTES {
            record.path = download.path.clone();
        }
        if !download.origin.is_empty() {
            record.origin = clip(&download.origin, ORIGIN_CHARS);
        }
        record.bytes = record.bytes.max(download.bytes);
        if download.total > 0 {
            record.total = download.total;
        }
        record.state = state.to_string();
        record.reason = download
            .reason
            .as_deref()
            .map(|r| clip(r, REASON_CHARS))
            .filter(|r| !r.is_empty());
        record.updated_unix = now;
        let record = record.clone();
        match (existing.is_some(), record.ended()) {
            (_, true) => Noted::Ended(record),
            (false, false) => Noted::Started(record),
            (true, false) => Noted::Nothing,
        }
    }

    /// The lines an agent has not been told yet for the page `target`
    /// (each record once per state), oldest first; marks them told. At
    /// most [`NOTES_PER_RESULT`] lines, then one counting the rest (told
    /// too: `browser downloads` lists them).
    pub fn take_notes(&mut self, target: &str, home: Option<&str>) -> Vec<String> {
        let mut lines: Vec<String> = self
            .records
            .iter_mut()
            .filter(|r| r.target.as_deref() == Some(target))
            .filter(|r| r.told.as_deref() != Some(r.state.as_str()))
            .map(|r| {
                r.told = Some(r.state.clone());
                r.note_line(home)
            })
            .collect();
        if lines.len() > NOTES_PER_RESULT {
            let more = lines.len() - NOTES_PER_RESULT;
            lines.truncate(NOTES_PER_RESULT);
            lines.push(format!(
                "and {more} more download{} (browser downloads lists them)",
                if more == 1 { "" } else { "s" }
            ));
        }
        lines
    }

    /// The recent downloads (of `targets` when given), newest first. Tells
    /// nobody: the agent on the tab still gets its notes.
    pub fn list(&self, targets: Option<&[String]>) -> Vec<DownloadRecord> {
        self.records
            .iter()
            .rev()
            .filter(|r| {
                targets.is_none_or(|targets| {
                    r.target
                        .as_ref()
                        .is_some_and(|t| targets.iter().any(|x| x == t))
                })
            })
            .cloned()
            .collect()
    }

    /// The companion went away (its lease expired or was dropped): every
    /// download still running is interrupted, its agent told so. The count.
    pub fn interrupt_running(&mut self, now: u64) -> usize {
        let mut count = 0;
        for record in self.records.iter_mut().filter(|r| !r.ended()) {
            record.state = INTERRUPTED.into();
            record.reason = Some(COMPANION_GONE.into());
            record.updated_unix = now;
            count += 1;
        }
        count
    }
}

/// The lease's download policy, from `[browser] downloads`,
/// `downloads_dir` and `downloads_max_mb` (a heartbeat carries a reloaded
/// config; a remote machine's helper sends this Mac's).
pub fn policy(
    config: &crate::config::BrowserConfig,
) -> crate::api::schema::BrowserHostDownloadPolicy {
    crate::api::schema::BrowserHostDownloadPolicy {
        mode: config.downloads_mode().into(),
        dir: config.downloads_dir(),
        max_bytes: config.downloads_max_bytes(),
    }
}

/// The home folder paths are shortened against (`~/…`): `HOME`, the
/// companion's on this machine.
pub fn home() -> Option<String> {
    std::env::var("HOME").ok().filter(|home| !home.is_empty())
}

/// One listed download: `report.pdf · completed · 1.2 MB · ~/…/report.pdf ·
/// from https://files.test · t3 · 2m ago`.
pub fn list_line(
    record: &DownloadRecord,
    tab: Option<&str>,
    home: Option<&str>,
    now: u64,
) -> String {
    let mut parts = vec![format!("{:?}", record.filename), record.state.clone()];
    if record.size() > 0 {
        parts.push(format_bytes(record.size()));
    }
    if !record.path.is_empty() {
        parts.push(escaped(&short_path(&record.path, home)));
    }
    if !record.origin.is_empty() {
        parts.push(format!("from {}", record.origin));
    }
    if let Some(tab) = tab {
        parts.push(tab.to_string());
    }
    parts.push(format!(
        "{} ago",
        age(now.saturating_sub(record.updated_unix.max(record.started_unix)))
    ));
    let mut line = parts.join(" · ");
    if let Some(reason) = &record.reason {
        line.push_str(&format!(" ({reason})"));
    }
    line
}

/// `path` with the home folder as `~`.
pub fn short_path(path: &str, home: Option<&str>) -> String {
    match home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())
    {
        Some(home) if path == home => "~".into(),
        Some(home) => match path.strip_prefix(home) {
            Some(rest) if rest.starts_with('/') => format!("~{rest}"),
            _ => path.to_string(),
        },
        None => path.to_string(),
    }
}

/// `1.2 MB` (1024-based, like Finder's older style and the companion's).
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    value /= 1024.0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", units[unit])
    } else {
        format!("{} {}", value.round() as u64, units[unit])
    }
}

/// A path for a text line: control characters (a newline in a file name)
/// shown escaped, everything else as it is.
fn escaped(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// One line of companion-reported text: no control characters, at most
/// `max` characters.
fn clip(text: &str, max: usize) -> String {
    sanitize(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn download(id: &str, state: &str) -> BrowserHostDownload {
        BrowserHostDownload {
            id: id.into(),
            filename: "report.pdf".into(),
            path: "/Users/u/Downloads/herdr/auth/report.pdf".into(),
            origin: "https://files.test".into(),
            bytes: 0,
            total: 1_258_291,
            state: state.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_download_is_started_then_ended_once_and_an_end_is_final() {
        let mut log = DownloadLog::default();
        let started = log.note(
            Some("T1"),
            Some("w1:t2"),
            &download("d1", "progressing"),
            10,
        );
        assert!(
            matches!(started, Noted::Started(ref r) if r.herdr_tab.as_deref() == Some("w1:t2"))
        );
        assert_eq!(
            log.note(Some("T1"), None, &download("d1", "progressing"), 11),
            Noted::Nothing
        );
        let mut done = download("d1", "completed");
        done.bytes = 1_258_291;
        let ended = log.note(Some("T1"), None, &done, 12);
        assert!(
            matches!(ended, Noted::Ended(ref r) if r.bytes == 1_258_291 && r.started_unix == 10)
        );
        // a late or repeated report changes nothing
        assert_eq!(
            log.note(Some("T1"), None, &download("d1", "progressing"), 13),
            Noted::Nothing
        );
        assert_eq!(log.note(Some("T1"), None, &done, 14), Noted::Nothing);
        assert_eq!(
            log.note(Some("T1"), None, &download("d2", "exploded"), 14),
            Noted::Nothing
        );
        assert_eq!(
            log.note(Some("T1"), None, &download("", "completed"), 14),
            Noted::Nothing
        );
        let blocked = log.note(None, None, &download("d3", "blocked"), 15);
        assert!(
            matches!(blocked, Noted::Ended(_)),
            "a download that never started ended at once"
        );
    }

    #[test]
    fn the_agent_is_told_once_per_state_for_its_page_only() {
        let mut log = DownloadLog::default();
        let home = Some("/Users/u");
        log.note(Some("T1"), None, &download("d1", "progressing"), 1);
        log.note(Some("T2"), None, &download("d2", "progressing"), 1);
        assert_eq!(
            log.take_notes("T1", home),
            ["downloading \"report.pdf\" → ~/Downloads/herdr/auth/report.pdf…"]
        );
        assert!(log.take_notes("T1", home).is_empty());
        let mut done = download("d1", "completed");
        done.bytes = 1_258_291;
        log.note(Some("T1"), None, &done, 2);
        assert_eq!(
            log.take_notes("T1", home),
            ["downloaded \"report.pdf\" → ~/Downloads/herdr/auth/report.pdf (1.2 MB)"]
        );
        let mut capped = download("d4", "cancelled");
        capped.reason = Some("larger than the 2.0 GB cap".into());
        log.note(Some("T1"), None, &capped, 3);
        assert_eq!(
            log.take_notes("T1", home),
            ["download of \"report.pdf\" cancelled: larger than the 2.0 GB cap"]
        );
        assert_eq!(log.take_notes("T2", None).len(), 1);
    }

    #[test]
    fn listing_is_newest_first_filters_by_page_and_tells_nobody() {
        let mut log = DownloadLog::default();
        log.note(Some("T1"), None, &download("d1", "completed"), 1);
        log.note(Some("T2"), None, &download("d2", "completed"), 2);
        log.note(None, None, &download("d3", "blocked"), 3);
        let all: Vec<String> = log.list(None).into_iter().map(|r| r.id).collect();
        assert_eq!(all, ["d3", "d2", "d1"]);
        let mine: Vec<String> = log
            .list(Some(&["T1".to_string()]))
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(mine, ["d1"]);
        assert_eq!(
            log.take_notes("T1", None).len(),
            1,
            "a listing does not take the agent's note"
        );
    }

    #[test]
    fn one_result_carries_at_most_five_lines_and_counts_the_rest() {
        let mut log = DownloadLog::default();
        for i in 0..8 {
            log.note(Some("T"), None, &download(&format!("d{i}"), "completed"), 1);
        }
        let notes = log.take_notes("T", None);
        assert_eq!(notes.len(), NOTES_PER_RESULT + 1);
        assert_eq!(
            notes[NOTES_PER_RESULT],
            "and 3 more downloads (browser downloads lists them)"
        );
        assert!(log.take_notes("T", None).is_empty());
    }

    #[test]
    fn a_lost_companion_interrupts_running_downloads_once() {
        let mut log = DownloadLog::default();
        log.note(Some("T"), None, &download("run", "progressing"), 1);
        log.note(Some("T"), None, &download("done", "completed"), 1);
        assert_eq!(log.interrupt_running(5), 1);
        assert_eq!(log.interrupt_running(6), 0);
        let notes = log.take_notes("T", None);
        assert!(
            notes.contains(&format!(
                "download of \"report.pdf\" interrupted: {COMPANION_GONE}"
            )),
            "{notes:?}"
        );
        // a late end from a companion that came back changes nothing
        assert_eq!(
            log.note(Some("T"), None, &download("run", "completed"), 7),
            Noted::Nothing
        );
    }

    #[test]
    fn the_log_is_bounded_and_page_text_is_cleaned() {
        let mut log = DownloadLog::default();
        for i in 0..KEEP + 5 {
            log.note(
                Some("T"),
                None,
                &download(&format!("d{i}"), "completed"),
                i as u64,
            );
        }
        assert_eq!(log.list(None).len(), KEEP);
        let mut evil = download("x", "completed");
        evil.filename = "a\u{1b}]52;c;Zm9v\u{7}.pdf\nnext".into();
        evil.path = "/Users/u/dl/two  spaces\nline.pdf".into();
        let Noted::Ended(record) = log.note(Some("T"), None, &evil, 99) else {
            panic!("ended");
        };
        // kept exactly (the listing's JSON names the real file) ...
        assert_eq!(record.filename, evil.filename);
        assert_eq!(record.path, evil.path);
        // ... and escaped in every text line
        let line = record.note_line(Some("/Users/u"));
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(line.contains("two  spaces\\nline.pdf"), "{line}");
        let listed = list_line(&record, None, None, 99);
        assert!(!listed.chars().any(char::is_control), "{listed:?}");
        // a path too long to be real is not kept (never cut)
        let mut long = download("y", "completed");
        long.path = format!("/{}", "a".repeat(5000));
        let Noted::Ended(record) = log.note(Some("T"), None, &long, 99) else {
            panic!("ended");
        };
        assert!(record.path.is_empty());
    }

    #[test]
    fn paths_sizes_and_list_lines_read_short() {
        assert_eq!(
            short_path("/Users/u/Downloads/x", Some("/Users/u")),
            "~/Downloads/x"
        );
        assert_eq!(short_path("/Users/uu/x", Some("/Users/u")), "/Users/uu/x");
        assert_eq!(short_path("/tmp/x", None), "/tmp/x");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(50 * 1024 * 1024), "50 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
        let mut log = DownloadLog::default();
        let Noted::Ended(record) = log.note(Some("T"), None, &download("d1", "completed"), 100)
        else {
            panic!("ended");
        };
        assert_eq!(
            list_line(&record, Some("companion:t3"), Some("/Users/u"), 220),
            "\"report.pdf\" · completed · 1.2 MB · ~/Downloads/herdr/auth/report.pdf · from https://files.test · companion:t3 · 2m ago"
        );
    }
}
