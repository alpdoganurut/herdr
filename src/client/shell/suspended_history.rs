//! Fork (suspended history): the tabs layout's suspended pane shows the
//! parked agent's last conversation, read from its own transcript through
//! the endpoint's `agent.history`, instead of a bare card.
//!
//! Layout (design concept C, `.local/prd/suspended-history/concepts.html`):
//! the transcript at full contrast behind a dashed `┆` gutter, newest at the
//! bottom; below it a dashed, disabled input box titled "◌ suspended ·
//! read-only" holding the ▸ Activate button (the same `agent.activate` the
//! tab menu's "Activate agent" sends); the last row holds the scroll hints
//! and the position. Long messages show three lines and "… N more lines ▸
//! expand" (a click toggles them). Only the scroll keys (↑↓, PgUp/PgDn,
//! Home/End) and the wheel reach the view; every other key stays dropped by
//! the suspended-pane lock, so Enter never resumes. Without a history (no
//! session, no transcript, an older server, a read in flight) the pane keeps
//! today's card with a reason line and the button.
//!
//! The fetch runs from the client tick, only for suspended panes on screen,
//! once per pane and agent state (`state_change_seq`), silently (no notice);
//! a failed or lost read is retried after a while. Everything here is client
//! presentation: the wire snapshot is untouched.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

use super::agent_times::ClientResumeMark;
use super::*;
use crate::api::schema::agent_history::{
    AgentHistoryEntry, AgentHistoryInfo, AgentHistoryParams, AgentHistoryRole, AgentHistoryToolKind,
};
use crate::protocol::{color_to_u32, CellData, FrameData};

/// A read that never answered is asked again after this long.
const LOADING_TIMEOUT: Duration = Duration::from_secs(20);
/// A read that failed is asked again after this long.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// A message longer than this many lines is folded to [`FOLDED_LINES`].
const FOLD_OVER_LINES: usize = 4;
const FOLDED_LINES: usize = 3;
/// Below this width the box and the hints take their short forms.
const NARROW_WIDTH: u16 = 60;
/// Below this content width a folded message's lead is short (`… +N`).
const NARROW_FOLD_WIDTH: usize = 30;
/// Rows below the transcript: the three-row box and the hint row.
const CHROME_ROWS: u16 = 4;

/// The views of the suspended panes on screen, by public pane id.
#[derive(Default)]
pub(crate) struct SuspendedHistoryState {
    views: HashMap<String, PaneHistory>,
    /// What the last compose painted (buttons, toggles, transcript areas).
    hits: RefCell<Vec<HistoryHit>>,
}

struct PaneHistory {
    endpoint_id: ClientEndpointId,
    boot_id: String,
    /// The snapshot agent's `state_change_seq` the shown phase belongs to
    /// (a loaded history: the one it was read for).
    seq: u64,
    phase: HistoryPhase,
    /// A refresh of a loaded history for a newer `seq`: (that seq, when it
    /// was asked, whether it failed). The shown history and its `seq` stay
    /// until a refresh succeeds.
    refresh: Option<(u64, Instant, bool)>,
    /// Lines scrolled up from the newest (0: at the newest).
    scroll: usize,
    expanded: HashSet<usize>,
    /// Laid-out lines for one width and fold state.
    layout: RefCell<Option<CachedLayout>>,
    /// The furthest `scroll` the last paint could show (lines past the
    /// viewport), so a key never scrolls into nothing.
    max_scroll: std::cell::Cell<usize>,
}

enum HistoryPhase {
    Loading {
        since: Instant,
    },
    Loaded {
        history: Box<AgentHistoryInfo>,
        received: Instant,
    },
    Unavailable {
        reason: Option<String>,
        at: Instant,
        /// Asking again cannot help (no session, an agent without a
        /// transcript, a server without the method): only a new agent state
        /// asks again.
        permanent: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryHitAction {
    Activate,
    Toggle(usize),
}

#[derive(Debug, Clone)]
pub(super) struct HistoryHit {
    pub(super) pane_id: String,
    pub(super) rect: Rect,
    pub(super) action: HistoryHitAction,
}

/// One styled run of a line.
#[derive(Debug, Clone, PartialEq)]
struct Span {
    text: String,
    fg: Color,
    modifier: Modifier,
    bg: Option<Color>,
}

impl Span {
    fn new(text: impl Into<String>, fg: Color) -> Self {
        Self {
            text: text.into(),
            fg,
            modifier: Modifier::empty(),
            bg: None,
        }
    }

    fn with(mut self, modifier: Modifier) -> Self {
        self.modifier |= modifier;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Line {
    left: Vec<Span>,
    /// Flush right (two columns from the edge).
    right: Vec<Span>,
    /// Centered instead of left-aligned.
    centered: bool,
    /// The message this line belongs to.
    entry: Option<usize>,
    /// A role line (counts the message as shown).
    head: bool,
    /// Clicking the line's `▸ expand` / `▴ collapse` toggles this message.
    toggle: Option<usize>,
}

struct CachedLayout {
    width: u16,
    expanded: Vec<usize>,
    /// The age labels were computed against this second.
    age_second: u64,
    lines: Vec<Line>,
}

impl ClientShellState {
    /// The tick: ask for the history of each suspended pane on screen that
    /// has none (or an outdated one). Silent; a no-op without suspended
    /// panes in the tabs layout.
    pub(crate) fn tick_suspended_history(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        if self.suspended_history.views.is_empty() && self.suspended_pane_ids.is_empty() {
            return;
        }
        let tabs = self.config.sidebar_layout == crate::config::SidebarLayoutConfig::Tabs;
        let Some(boot_id) = self
            .snapshot
            .as_deref()
            .map(|snapshot| snapshot.boot_id.clone())
        else {
            self.suspended_history.views.clear();
            return;
        };
        let endpoint_id = self.active_endpoint_id.clone();
        // O(views): drop views whose pane is no longer parked (or resuming),
        // or that belong to another endpoint or boot.
        let mut views = std::mem::take(&mut self.suspended_history.views);
        views.retain(|pane_id, view| {
            tabs && view.endpoint_id == endpoint_id
                && view.boot_id == boot_id
                && (self.pane_suspended(pane_id) || self.pane_resuming(pane_id))
        });
        self.suspended_history.views = views;
        if !tabs {
            return;
        }
        // The suspended panes on screen (one in the tabs layout).
        let shown: Vec<(String, u64)> = self
            .hits
            .panes
            .iter()
            .filter(|hit| !hit.popup && self.pane_suspended(&hit.pane_id))
            .map(|hit| {
                let seq = self
                    .snapshot
                    .as_deref()
                    .and_then(|snapshot| {
                        snapshot
                            .agents
                            .iter()
                            .find(|agent| agent.pane_id == hit.pane_id)
                    })
                    .map_or(0, |agent| agent.state_change_seq);
                (hit.pane_id.clone(), seq)
            })
            .collect();
        for (pane_id, seq) in shown {
            let due = match self.suspended_history.views.get(&pane_id) {
                None => true,
                Some(view) => match &view.phase {
                    HistoryPhase::Loading { since } => {
                        now.duration_since(*since) >= LOADING_TIMEOUT
                    }
                    HistoryPhase::Loaded { .. } => {
                        view.seq != seq
                            && view.refresh.is_none_or(|(asked, at, failed)| {
                                let wait = if failed { RETRY_AFTER } else { LOADING_TIMEOUT };
                                asked != seq || now.duration_since(at) >= wait
                            })
                    }
                    HistoryPhase::Unavailable { at, permanent, .. } => {
                        view.seq != seq || (!*permanent && now.duration_since(*at) >= RETRY_AFTER)
                    }
                },
            };
            if !due {
                continue;
            }
            let method = crate::api::schema::Method::AgentHistory(AgentHistoryParams {
                target: pane_id.clone(),
                limit: None,
            });
            // Background read: never ahead of a command already on the wire
            // (the endpoint lane serializes them; the user's go first).
            if !self.endpoint_is_online(&self.active_endpoint_id)
                || !self.pending_requests.is_empty()
            {
                continue;
            }
            if !self.supports_endpoint_method(&method) {
                // An older server: the card, without a reason, until it
                // is updated (the next boot asks again).
                self.set_history_phase(
                    &pane_id,
                    &endpoint_id,
                    &boot_id,
                    seq,
                    HistoryPhase::Unavailable {
                        reason: None,
                        at: now,
                        permanent: true,
                    },
                );
                outcome.repaint = true;
                continue;
            }
            if self.push_endpoint_method_with_kind(
                method,
                PendingEndpointKind::SuspendedHistory {
                    pane_id: pane_id.clone(),
                },
                outcome,
            ) {
                let loading = HistoryPhase::Loading { since: now };
                match self.suspended_history.views.get_mut(&pane_id) {
                    // A refresh keeps the history (and its seq) shown until
                    // it succeeds.
                    Some(view) if matches!(view.phase, HistoryPhase::Loaded { .. }) => {
                        view.refresh = Some((seq, now, false));
                    }
                    _ => self.set_history_phase(&pane_id, &endpoint_id, &boot_id, seq, loading),
                }
            }
        }
    }

    fn set_history_phase(
        &mut self,
        pane_id: &str,
        endpoint_id: &ClientEndpointId,
        boot_id: &str,
        seq: u64,
        phase: HistoryPhase,
    ) {
        let view = self
            .suspended_history
            .views
            .entry(pane_id.to_string())
            .or_insert_with(|| PaneHistory {
                endpoint_id: endpoint_id.clone(),
                boot_id: boot_id.to_string(),
                seq,
                phase: HistoryPhase::Loading {
                    since: Instant::now(),
                },
                refresh: None,
                scroll: 0,
                expanded: HashSet::new(),
                layout: RefCell::new(None),
                max_scroll: std::cell::Cell::new(usize::MAX),
            });
        view.seq = seq;
        view.phase = phase;
        view.refresh = None;
        view.layout.replace(None);
    }

    /// The `agent.history` reply: never a notice; an error is the card's
    /// reason line, a cancelled read is asked again.
    pub(super) fn complete_suspended_history(
        &mut self,
        pane_id: String,
        result: Result<crate::api::schema::ResponseResult, ClientShellEndpointError>,
    ) -> (bool, Vec<ClientShellAction>) {
        let Some(view) = self.suspended_history.views.get_mut(&pane_id) else {
            return (false, Vec::new());
        };
        let now = Instant::now();
        match result {
            Ok(crate::api::schema::ResponseResult::AgentHistory { history }) => {
                let changed = match &view.phase {
                    HistoryPhase::Loaded { history: shown, .. } => {
                        entries_key(shown) != entries_key(&history)
                    }
                    _ => true,
                };
                if changed {
                    // Folds are by position; a new list keeps none, and the
                    // view goes back to the newest message.
                    view.scroll = 0;
                    view.expanded.clear();
                }
                if let Some((seq, _, _)) = view.refresh.take() {
                    view.seq = seq;
                }
                view.phase = HistoryPhase::Loaded {
                    history: Box::new(history),
                    received: now,
                };
            }
            Err(error) if error.code.as_deref() == Some("endpoint_cancelled") => {
                if matches!(view.phase, HistoryPhase::Loaded { .. }) {
                    // Asked again at the next tick.
                    view.refresh = None;
                    return (false, Vec::new());
                }
                // Due again at the next tick.
                self.suspended_history.views.remove(&pane_id);
                return (false, Vec::new());
            }
            Err(error) => {
                if matches!(view.phase, HistoryPhase::Loaded { .. }) {
                    // Keep what is shown; the refresh is asked again later.
                    if let Some(refresh) = view.refresh.as_mut() {
                        *refresh = (refresh.0, now, true);
                    }
                    return (false, Vec::new());
                }
                view.phase = HistoryPhase::Unavailable {
                    reason: Some(unavailable_reason(error.code.as_deref(), &error.message)),
                    at: now,
                    permanent: is_permanent(error.code.as_deref()),
                };
            }
            Ok(_) => {
                view.phase = HistoryPhase::Unavailable {
                    reason: Some("history unavailable: unexpected reply".into()),
                    at: now,
                    permanent: false,
                };
            }
        }
        view.layout.replace(None);
        (true, Vec::new())
    }

    /// The loaded history shown for `pane_id`, if any.
    fn shown_history(&self, pane_id: &str) -> Option<(&PaneHistory, &AgentHistoryInfo, Instant)> {
        let view = self.suspended_history.views.get(pane_id)?;
        if view.endpoint_id != self.active_endpoint_id {
            return None;
        }
        match &view.phase {
            HistoryPhase::Loaded { history, received } => Some((view, history, *received)),
            _ => None,
        }
    }

    /// The card's reason line for a pane without a history view.
    fn history_reason(&self, pane_id: &str) -> Option<String> {
        let view = self.suspended_history.views.get(pane_id)?;
        match &view.phase {
            HistoryPhase::Unavailable { reason, .. } => reason.clone(),
            HistoryPhase::Loading { .. } => Some("reading its transcript…".into()),
            HistoryPhase::Loaded { .. } => None,
        }
    }

    /// Whether a key for `pane_id` is a history scroll key; consumes it
    /// then. Other keys fall through to the suspended-pane lock.
    pub(super) fn suspended_history_key(
        &mut self,
        pane_id: &str,
        key: &crate::input::TerminalKey,
        outcome: &mut ClientShellInput,
    ) -> bool {
        use crossterm::event::KeyCode;
        if !self.suspended_pane_locked(pane_id) || self.shown_history(pane_id).is_none() {
            return false;
        }
        let page = self
            .hits
            .panes
            .iter()
            .find(|hit| hit.pane_id == pane_id)
            .map_or(10, |hit| {
                usize::from(hit.inner_rect.height.saturating_sub(CHROME_ROWS + 1)).max(1)
            });
        let delta: isize = match key.code {
            KeyCode::Up => 1,
            KeyCode::Down => -1,
            KeyCode::PageUp => page as isize,
            KeyCode::PageDown => -(page as isize),
            KeyCode::Home => isize::MAX,
            KeyCode::End => isize::MIN,
            _ => return false,
        };
        self.scroll_suspended_history(pane_id, delta);
        outcome.repaint = true;
        true
    }

    /// Scroll a pane's history by `delta` lines (positive: older). Clamped
    /// at paint time to the laid-out lines.
    pub(super) fn scroll_suspended_history(&mut self, pane_id: &str, delta: isize) {
        let Some(view) = self.suspended_history.views.get_mut(pane_id) else {
            return;
        };
        let max = view.max_scroll.get();
        view.scroll = view.scroll.min(max);
        view.scroll = if delta >= 0 {
            view.scroll.saturating_add(delta as usize).min(max)
        } else {
            view.scroll.saturating_sub(delta.unsigned_abs())
        };
    }

    /// The wheel over a pane showing a history: scroll it. `false` when the
    /// pane shows none.
    pub(super) fn suspended_history_wheel(&mut self, pane_id: &str, up: bool) -> bool {
        if !self.suspended_pane_locked(pane_id) || self.shown_history(pane_id).is_none() {
            return false;
        }
        let lines = self.config.mouse_scroll_lines.clamp(1, 20) as isize;
        self.scroll_suspended_history(pane_id, if up { lines } else { -lines });
        true
    }

    /// A left press on a history button or toggle; `true` when it hit one.
    pub(super) fn suspended_history_press(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) -> bool {
        let hit = self
            .suspended_history
            .hits
            .borrow()
            .iter()
            .find(|hit| super::contains(hit.rect, point))
            .cloned();
        let Some(hit) = hit else {
            return false;
        };
        match hit.action {
            HistoryHitAction::Activate => {
                self.push_endpoint_method(
                    crate::api::schema::Method::AgentActivate(
                        crate::api::schema::AgentActivateParams {
                            target: hit.pane_id.clone(),
                        },
                    ),
                    outcome,
                );
            }
            HistoryHitAction::Toggle(entry) => {
                if let Some(view) = self.suspended_history.views.get_mut(&hit.pane_id) {
                    if !view.expanded.remove(&entry) {
                        view.expanded.insert(entry);
                    }
                    view.layout.replace(None);
                }
            }
        }
        outcome.repaint = true;
        true
    }

    /// Paint the history view of a suspended pane into `area`; `false` when
    /// the pane has none to show (the caller paints the card).
    pub(super) fn paint_suspended_history(
        &self,
        frame: &mut FrameData,
        area: Rect,
        pane_id: &str,
        mark: Option<ClientResumeMark>,
        snapshot: &ClientShellSnapshot,
    ) -> bool {
        let Some((view, history, received)) = self.shown_history(pane_id) else {
            return false;
        };
        if area.width < 20 || area.height < CHROME_ROWS + 3 {
            return false;
        }
        let palette = &self.config.palette;
        let now_ms = history
            .server_now_unix_ms
            .saturating_add(received.elapsed().as_millis().min(u128::from(u64::MAX)) as u64);
        fill(frame, area, palette.sidebar_bg);
        let region = Rect::new(area.x, area.y, area.width, area.height - CHROME_ROWS);
        // The transcript: gutter, lines, scrollbar thumb.
        let content_width = area.width.saturating_sub(2);
        let age_second = now_ms / 1000;
        let mut cache = view.layout.borrow_mut();
        let mut expanded: Vec<usize> = view.expanded.iter().copied().collect();
        expanded.sort_unstable();
        let stale = cache.as_ref().is_none_or(|layout| {
            layout.width != content_width
                || layout.expanded != expanded
                || layout.age_second / 60 != age_second / 60
        });
        if stale {
            *cache = Some(CachedLayout {
                width: content_width,
                expanded: expanded.clone(),
                age_second,
                lines: layout_history(history, &view.expanded, content_width, now_ms, palette),
            });
        }
        let lines = cache
            .as_ref()
            .map(|layout| layout.lines.as_slice())
            .unwrap_or_default();
        let rows = usize::from(region.height);
        let total = lines.len();
        view.max_scroll.set(total.saturating_sub(rows));
        let scroll = view.scroll.min(total.saturating_sub(rows));
        let end = total - scroll;
        let start = end.saturating_sub(rows);
        let visible = &lines[start..end];
        // Bottom-aligned: a short history sits on the box like a chat.
        let top = region.y + (rows - visible.len()) as u16;
        let mut hits = self.suspended_history.hits.borrow_mut();
        for y in region.y..region.bottom() {
            put(
                frame,
                area.x,
                y,
                area.right(),
                &Span::new("┆", palette.overlay0),
                palette.sidebar_bg,
            );
        }
        let text_left = area.x + 1;
        let text_right = area.right().saturating_sub(1);
        for (row, line) in visible.iter().enumerate() {
            let y = top + row as u16;
            paint_line(frame, line, text_left, text_right, y, palette.sidebar_bg);
            if let Some(entry) = line.toggle {
                // The `▸ expand` / `▴ collapse` words.
                let width = line_width(&line.left) as u16;
                let words = line
                    .left
                    .last()
                    .map_or(0, |span| span_width(&span.text) as u16);
                // Only where it was painted: a line cut at the edge has
                // no button past it.
                let start = text_left.saturating_add(width.saturating_sub(words));
                let end = text_left.saturating_add(width).min(text_right);
                if end > start {
                    hits.push(HistoryHit {
                        pane_id: pane_id.to_string(),
                        rect: Rect::new(start, y, end - start, 1),
                        action: HistoryHitAction::Toggle(entry),
                    });
                }
            }
        }
        // Messages above the viewport.
        let first_shown = visible.iter().find_map(|line| line.entry);
        let earlier = first_shown.map_or(0, |first| {
            first
                + usize::from(
                    visible
                        .iter()
                        .find(|line| line.entry == Some(first))
                        .is_some_and(|line| !line.head),
                )
        });
        if start > 0 && earlier > 0 {
            let marker = Line {
                left: vec![Span::new(
                    format!(
                        "  ↑ {earlier} earlier message{}",
                        if earlier == 1 { "" } else { "s" }
                    ),
                    palette.overlay0,
                )],
                ..Line::default()
            };
            clear_row(frame, text_left, text_right, region.y, palette.sidebar_bg);
            paint_line(
                frame,
                &marker,
                text_left,
                text_right,
                region.y,
                palette.sidebar_bg,
            );
        }
        if total > rows && rows > 0 {
            let thumb = (rows * rows / total).max(1);
            let offset = (start * rows) / total.max(1);
            let offset = offset.min(rows - thumb);
            for row in offset..offset + thumb {
                put(
                    frame,
                    area.right() - 1,
                    region.y + row as u16,
                    area.right(),
                    &Span::new("▐", palette.surface1),
                    palette.sidebar_bg,
                );
            }
        }
        // The disabled input box and the hint row.
        let agent = snapshot
            .agents
            .iter()
            .find(|agent| agent.pane_id == pane_id);
        let pane = snapshot.panes.iter().find(|pane| pane.pane_id == pane_id);
        let kind = agent
            .and_then(|agent| agent.agent.as_deref())
            .unwrap_or(history.agent.as_str());
        let cwd = pane.and_then(|pane| pane.cwd.as_deref()).unwrap_or("");
        let ago = exited_ago(history, now_ms);
        self.paint_history_box(
            frame,
            Rect::new(area.x + 1, region.bottom(), area.width - 2, 3),
            pane_id,
            mark,
            BoxText {
                kind,
                cwd,
                ago: ago.as_deref(),
                exited: history.suspended_since_unix_ms.is_some(),
            },
            &mut hits,
        );
        let shown_entries = {
            let mut entries: Vec<usize> = visible.iter().filter_map(|line| line.entry).collect();
            entries.dedup();
            entries.len()
        };
        let narrow = area.width < NARROW_WIDTH;
        let hint = Line {
            left: vec![Span::new(
                if narrow {
                    " ↑↓ wheel"
                } else {
                    " wheel · ↑↓ · PgUp PgDn · Home oldest · End newest"
                },
                palette.overlay0,
            )],
            right: vec![Span::new(
                format!(
                    "{shown_entries} of {}{}",
                    history.entries.len(),
                    if scroll == 0 && !narrow {
                        " · newest"
                    } else {
                        ""
                    }
                ),
                palette.overlay0,
            )],
            ..Line::default()
        };
        paint_line(
            frame,
            &hint,
            area.x,
            area.right(),
            area.bottom() - 1,
            palette.sidebar_bg,
        );
        true
    }

    fn paint_history_box(
        &self,
        frame: &mut FrameData,
        area: Rect,
        pane_id: &str,
        mark: Option<ClientResumeMark>,
        text: BoxText<'_>,
        hits: &mut Vec<HistoryHit>,
    ) {
        let palette = &self.config.palette;
        let bg = palette.sidebar_bg;
        let border = palette.surface1;
        if area.width < 8 {
            return;
        }
        let narrow = area.width < NARROW_WIDTH;
        let (left, right) = (area.x, area.right() - 1);
        let icon = status_icon(
            crate::api::schema::AgentStatus::Suspended,
            self.config.status_indicators,
        );
        let resuming = mark.filter(|mark| mark.is_resuming());
        // Top border with the title.
        let mut top = vec![Span::new("╭╌", border)];
        if !narrow {
            match resuming {
                Some(mark) => top.push(Span::new(
                    format!(
                        " ↻ {} ",
                        if mark == ClientResumeMark::Waking {
                            "waking"
                        } else {
                            "restarting"
                        }
                    ),
                    palette.accent,
                )),
                None => {
                    top.push(Span::new(format!(" {icon} "), palette.overlay0));
                    top.push(Span::new("suspended · read-only ", palette.overlay1));
                }
            }
        }
        let used = line_width(&top) as u16;
        top.push(Span::new(
            "╌".repeat(usize::from((right - left).saturating_sub(used))),
            border,
        ));
        top.push(Span::new("╮", border));
        paint_spans(frame, &top, left, area.right(), area.y, bg);
        let bottom = vec![
            Span::new("╰", border),
            Span::new("╌".repeat(usize::from(right - left - 1)), border),
            Span::new("╯", border),
        ];
        paint_spans(frame, &bottom, left, area.right(), area.y + 2, bg);
        // The middle row: the side borders, the message, the button.
        let y = area.y + 1;
        clear_row(frame, left, area.right(), y, bg);
        put(frame, left, y, area.right(), &Span::new("╎", border), bg);
        put(frame, right, y, area.right(), &Span::new("╎", border), bg);
        let inner_left = left + 2;
        let inner_right = right.saturating_sub(1);
        if let Some(mark) = resuming {
            let note = Span::new("input locked until ready", palette.overlay0);
            let note_width = span_width(&note.text) as u16;
            let message = if narrow {
                format!(
                    "↻ {}",
                    if mark == ClientResumeMark::Waking {
                        "waking"
                    } else {
                        "restarting"
                    }
                )
            } else {
                let place = if text.cwd.is_empty() {
                    String::new()
                } else {
                    format!(" in {}", text.cwd)
                };
                format!("starting {}{place} …", text.kind)
            };
            let room = inner_right.saturating_sub(inner_left);
            let show_note = !narrow && room > note_width + 12;
            let message_room = if show_note {
                room - note_width - 2
            } else {
                room
            };
            put(
                frame,
                inner_left,
                y,
                inner_left + message_room,
                &Span::new(
                    crate::ui::truncate_end(&message, usize::from(message_room)),
                    palette.accent,
                )
                .with(Modifier::ITALIC),
                bg,
            );
            if show_note {
                put(frame, inner_right - note_width, y, inner_right, &note, bg);
            }
            return;
        }
        // The button (and the bound key) flush right.
        let key = self.config.keybinds.keybinds.toggle_agent_suspend.label();
        let button = Span {
            text: " ▸ Activate ".into(),
            fg: palette.sidebar_bg,
            modifier: Modifier::BOLD,
            bg: Some(palette.accent),
        };
        let button_width = span_width(&button.text) as u16;
        let key_width = key
            .as_deref()
            .filter(|_| !narrow)
            .map_or(0, |key| span_width(key) as u16 + 2);
        let button_x = inner_right.saturating_sub(button_width + key_width);
        if button_x <= inner_left {
            return;
        }
        put(frame, button_x, y, inner_right, &button, bg);
        hits.push(HistoryHit {
            pane_id: pane_id.to_string(),
            rect: Rect::new(button_x, y, button_width, 1),
            action: HistoryHitAction::Activate,
        });
        if let Some(key) = key.as_deref().filter(|_| !narrow) {
            put(
                frame,
                button_x + button_width + 2,
                y,
                inner_right,
                &Span::new(key, palette.overlay0),
                bg,
            );
        }
        let room = usize::from(button_x.saturating_sub(inner_left + 2));
        let (message, color) = match mark {
            Some(ClientResumeMark::WakeFailed) => (
                "couldn't wake — the agent did not start".to_string(),
                palette.yellow,
            ),
            Some(ClientResumeMark::RestartFailed) => (
                "restart didn't finish — the agent did not start".to_string(),
                palette.yellow,
            ),
            _ if narrow => (format!("{icon} suspended"), palette.overlay1),
            _ => (
                match text.ago {
                    Some(ago) if text.exited => {
                        format!("❯ agent exited {ago} — Activate to continue this conversation")
                    }
                    Some(ago) => {
                        format!("❯ last active {ago} — Activate to continue this conversation")
                    }
                    None => "❯ suspended — Activate to continue this conversation".to_string(),
                },
                palette.overlay0,
            ),
        };
        let modifier = if color == palette.overlay0 {
            Modifier::ITALIC
        } else {
            Modifier::empty()
        };
        put(
            frame,
            inner_left,
            y,
            inner_left + room as u16,
            &Span::new(crate::ui::truncate_end(&message, room), color).with(modifier),
            bg,
        );
    }

    /// Clear the previous compose's hit rects (one per compose).
    pub(super) fn clear_suspended_history_hits(&self) {
        self.suspended_history.hits.borrow_mut().clear();
    }

    /// Record the fallback card's ▸ Activate button.
    pub(super) fn push_suspended_card_button(&self, pane_id: &str, rect: Rect) {
        self.suspended_history.hits.borrow_mut().push(HistoryHit {
            pane_id: pane_id.to_string(),
            rect,
            action: HistoryHitAction::Activate,
        });
    }

    pub(super) fn suspended_card_reason(&self, pane_id: &str) -> Option<String> {
        self.history_reason(pane_id)
    }

    #[cfg(test)]
    pub(super) fn suspended_history_hits(&self) -> Vec<HistoryHit> {
        self.suspended_history.hits.borrow().clone()
    }

    #[cfg(test)]
    pub(super) fn suspended_history_scroll(&self, pane_id: &str) -> Option<usize> {
        self.suspended_history
            .views
            .get(pane_id)
            .map(|view| view.scroll)
    }
}

struct BoxText<'a> {
    kind: &'a str,
    cwd: &'a str,
    ago: Option<&'a str>,
    /// `ago` is the suspend time (else the transcript's last write).
    exited: bool,
}

/// A refusal asking again cannot change while the agent's state is the
/// same.
fn is_permanent(code: Option<&str>) -> bool {
    use crate::api::schema::agent_history::error_code;
    matches!(
        code,
        Some(error_code::NO_SESSION | error_code::HISTORY_UNSUPPORTED)
    )
}

/// What identifies a reply's message list: its length and its first and
/// last message times.
fn entries_key(history: &AgentHistoryInfo) -> (usize, Option<u64>, Option<u64>) {
    (
        history.entries.len(),
        history.entries.first().and_then(|entry| entry.at_unix_ms),
        history.entries.last().and_then(|entry| entry.at_unix_ms),
    )
}

/// The card's reason for an `agent.history` refusal.
fn unavailable_reason(code: Option<&str>, message: &str) -> String {
    use crate::api::schema::agent_history::error_code;
    match code {
        Some(error_code::NO_SESSION) => "no history: herdr has no session id for this agent".into(),
        Some(error_code::TRANSCRIPT_NOT_FOUND | error_code::HISTORY_UNSUPPORTED) => {
            message.to_string()
        }
        _ => format!("history unavailable: {message}"),
    }
}

/// "2h 40m ago" since the agent was parked (else since its transcript was
/// last written).
fn exited_ago(history: &AgentHistoryInfo, now_ms: u64) -> Option<String> {
    let at = history
        .suspended_since_unix_ms
        .or(history.transcript_modified_unix_ms)?;
    Some(format!(
        "{} ago",
        crate::agent_history::compact_age(now_ms.saturating_sub(at))
    ))
}

fn role_color(role: AgentHistoryRole, agent: &str, palette: &Palette) -> (&'static str, Color) {
    match role {
        AgentHistoryRole::User => ("you", palette.mauve),
        _ if agent == "codex" => ("codex", palette.teal),
        _ if agent == "claude" => ("claude", palette.peach),
        _ => ("agent", palette.peach),
    }
}

/// The transcript's lines at `width` columns (gutter and scrollbar
/// excluded): per message a role line with its age, the text indented
/// (folded when long, unless expanded), its tool lines; a closing marker.
fn layout_history(
    history: &AgentHistoryInfo,
    expanded: &HashSet<usize>,
    width: u16,
    now_ms: u64,
    palette: &Palette,
) -> Vec<Line> {
    let width = usize::from(width);
    let body_width = width.saturating_sub(6).max(8);
    let mut lines = Vec::new();
    if history.more_before {
        lines.push(Line {
            left: vec![Span::new(
                "older messages are in the agent's own transcript",
                palette.overlay0,
            )],
            centered: true,
            ..Line::default()
        });
        lines.push(Line::default());
    }
    for (index, entry) in history.entries.iter().enumerate() {
        if index > 0 {
            lines.push(Line {
                entry: Some(index),
                ..Line::default()
            });
        }
        let (role, color) = role_color(entry.role, &history.agent, palette);
        let age = entry.at_unix_ms.map(|at| {
            format!(
                "{} ago",
                crate::agent_history::compact_age(now_ms.saturating_sub(at))
            )
        });
        lines.push(Line {
            left: vec![
                Span::new("  ", color),
                Span::new(role, color).with(Modifier::BOLD),
            ],
            right: age
                .map(|age| vec![Span::new(age, palette.overlay0)])
                .unwrap_or_default(),
            entry: Some(index),
            head: true,
            ..Line::default()
        });
        let body = entry_body(entry, body_width);
        let folded = body.len() > FOLD_OVER_LINES && !expanded.contains(&index);
        let shown = if folded { FOLDED_LINES } else { body.len() };
        for text in &body[..shown] {
            lines.push(Line {
                left: vec![Span::new(format!("    {text}"), palette.text)],
                entry: Some(index),
                ..Line::default()
            });
        }
        if body.len() > FOLD_OVER_LINES {
            let (lead, words) = if folded {
                (
                    if width < NARROW_FOLD_WIDTH {
                        format!("    … +{}  ", body.len() - FOLDED_LINES)
                    } else {
                        format!("    … {} more lines  ", body.len() - FOLDED_LINES)
                    },
                    "▸ expand",
                )
            } else {
                ("    ".to_string(), "▴ collapse")
            };
            lines.push(Line {
                left: vec![
                    Span::new(lead, palette.overlay0),
                    Span::new(words, palette.accent).with(Modifier::UNDERLINED),
                ],
                entry: Some(index),
                toggle: Some(index),
                ..Line::default()
            });
        }
        for tool in &entry.tools {
            lines.push(tool_line(tool, width, palette, index));
        }
    }
    if !history.entries.is_empty() {
        lines.push(Line::default());
    }
    let ago = exited_ago(history, now_ms);
    let session = crate::app::agent_history::short_id(&history.session_id);
    let what = match (history.suspended_since_unix_ms, ago) {
        (Some(_), Some(ago)) => format!("agent exited {ago}"),
        (None, Some(ago)) => format!("last active {ago}"),
        _ => "suspended".to_string(),
    };
    lines.push(Line {
        left: vec![Span::new(
            format!("── {what} · {} session {session} ──", history.agent),
            palette.overlay0,
        )],
        centered: true,
        ..Line::default()
    });
    lines.push(Line::default());
    lines
}

/// A message's text wrapped to `width` columns (paragraph breaks kept).
fn entry_body(entry: &AgentHistoryEntry, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in entry.text.lines() {
        if paragraph.trim().is_empty() {
            if out.last().is_some_and(|last: &String| !last.is_empty()) {
                out.push(String::new());
            }
            continue;
        }
        wrap_into(paragraph, width, &mut out);
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    if entry.text_truncated {
        out.push("…".to_string());
    }
    out
}

/// Greedy word wrap; a word wider than `width` is cut by grapheme.
fn wrap_into(text: &str, width: usize, out: &mut Vec<String>) {
    let width = width.max(1);
    let mut line = String::new();
    let mut used = 0usize;
    for word in text.split_whitespace() {
        let word_width = span_width(word);
        if used > 0 && used + 1 + word_width <= width {
            line.push(' ');
            line.push_str(word);
            used += 1 + word_width;
            continue;
        }
        if used > 0 {
            out.push(std::mem::take(&mut line));
            used = 0;
        }
        if word_width <= width {
            line.push_str(word);
            used = word_width;
            continue;
        }
        for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(word, true) {
            let cells = span_width(grapheme);
            if used + cells > width {
                out.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push_str(grapheme);
            used += cells;
        }
    }
    if used > 0 || !line.is_empty() {
        out.push(line);
    }
}

/// `   ⚙ Bash   cargo test …         ✓ 12 passed`.
fn tool_line(
    tool: &crate::api::schema::agent_history::AgentHistoryTool,
    width: usize,
    palette: &Palette,
    entry: usize,
) -> Line {
    let icon = match tool.kind {
        AgentHistoryToolKind::Write => "✎",
        _ => "⚙",
    };
    let name = format!("{:<5}", tool.name);
    let trailer = crate::agent_history::tool_trailer(tool);
    let trailer_color = match tool.failed {
        Some(true) => palette.red,
        Some(false) => palette.green,
        None => palette.overlay1,
    };
    let lead = 4 + 2 + span_width(&name) + 2;
    let room = width.saturating_sub(lead + 2).saturating_sub(
        trailer
            .as_deref()
            .map_or(0, |trailer| span_width(trailer) + 2),
    );
    let detail = tool
        .detail
        .as_deref()
        .map(|detail| crate::ui::truncate_end(detail, room))
        .unwrap_or_default();
    Line {
        left: vec![
            Span::new(format!("    {icon} "), palette.overlay1),
            Span::new(format!("{name}  "), palette.subtext0),
            Span::new(detail, palette.overlay1),
        ],
        right: trailer
            .map(|trailer| vec![Span::new(trailer, trailer_color)])
            .unwrap_or_default(),
        entry: Some(entry),
        ..Line::default()
    }
}

fn span_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

fn line_width(spans: &[Span]) -> usize {
    spans.iter().map(|span| span_width(&span.text)).sum()
}

fn fill(frame: &mut FrameData, area: Rect, bg: Color) {
    for y in area.y..area.bottom().min(frame.height) {
        clear_row(frame, area.x, area.right(), y, bg);
    }
}

fn clear_row(frame: &mut FrameData, left: u16, right: u16, y: u16, bg: Color) {
    if y >= frame.height {
        return;
    }
    let bg = color_to_u32(bg);
    for x in left..right.min(frame.width) {
        let index = usize::from(y) * usize::from(frame.width) + usize::from(x);
        if let Some(cell) = frame.cells.get_mut(index) {
            *cell = CellData {
                symbol: " ".into(),
                fg: bg,
                bg,
                modifier: 0,
                skip: false,
                hyperlink: None,
            };
        }
    }
}

/// Paint a line between `left` and `right`: its left spans (or centered),
/// its right spans flush right with a two-column margin.
fn paint_line(frame: &mut FrameData, line: &Line, left: u16, right: u16, y: u16, bg: Color) {
    let width = right.saturating_sub(left);
    let right_width = line_width(&line.right) as u16;
    let right_x = right.saturating_sub(right_width + 2);
    let left_limit = if line.right.is_empty() {
        right
    } else {
        right_x.saturating_sub(1)
    };
    let start = if line.centered {
        let left_width = line_width(&line.left) as u16;
        left + width.saturating_sub(left_width) / 2
    } else {
        left
    };
    paint_spans(frame, &line.left, start, left_limit, y, bg);
    if !line.right.is_empty() && right_x > left {
        paint_spans(frame, &line.right, right_x, right, y, bg);
    }
}

fn paint_spans(frame: &mut FrameData, spans: &[Span], mut x: u16, limit: u16, y: u16, bg: Color) {
    for span in spans {
        x = put(frame, x, y, limit, span, bg);
    }
}

/// Paint one span from `x`, stopping before `limit`; returns the next x.
fn put(frame: &mut FrameData, mut x: u16, y: u16, limit: u16, span: &Span, bg: Color) -> u16 {
    if y >= frame.height {
        return x;
    }
    let limit = limit.min(frame.width);
    let fg = color_to_u32(span.fg);
    let bg = color_to_u32(span.bg.unwrap_or(bg));
    let modifier = span.modifier.bits();
    for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(span.text.as_str(), true) {
        let cells = span_width(grapheme).max(1) as u16;
        if x + cells > limit {
            break;
        }
        let index = usize::from(y) * usize::from(frame.width) + usize::from(x);
        if let Some(cell) = frame.cells.get_mut(index) {
            *cell = CellData {
                symbol: grapheme.to_string(),
                fg,
                bg,
                modifier,
                skip: false,
                hyperlink: None,
            };
        }
        for extra in 1..cells {
            let index = usize::from(y) * usize::from(frame.width) + usize::from(x + extra);
            if let Some(cell) = frame.cells.get_mut(index) {
                *cell = CellData {
                    symbol: String::new(),
                    fg,
                    bg,
                    modifier,
                    skip: false,
                    hyperlink: None,
                };
            }
        }
        x += cells;
    }
    x
}
