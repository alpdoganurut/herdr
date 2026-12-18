use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

// Effective state arbitration is intentionally centralized here. Full lifecycle
// Herdr hook integrations are hook-authoritative while live; screen recovery
// remains only for session-only/custom hook paths and fallback detection.
// Process-exit updates clear matching hook authority before recomputing state.

use crate::detect::{Agent, AgentState};
use crate::terminal::TerminalId;

#[path = "metadata.rs"]
mod metadata;
pub use metadata::{AgentMetadata, AgentMetadataReport, EffectivePresentation};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HookAuthority {
    pub source: String,
    pub agent_label: String,
    pub state: AgentState,
    pub message: Option<String>,
    #[serde(skip, default = "Instant::now")]
    pub reported_at: Instant,
    pub session_ref: Option<crate::agent_resume::AgentSessionRef>,
}

/// Fork: a saved agent state time waiting for the restored pane's agent
/// state (`TerminalState::restored_agent_state_since`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredAgentStateSince {
    /// The state the time belongs to (never `Unknown`).
    pub state: AgentState,
    /// The agent label it belonged to (`effective_agent_label`).
    pub agent_label: Option<String>,
    /// Wall-clock milliseconds (server clock) when that state began.
    pub since_unix_ms: u64,
    /// Past this instant the restore is over and the time is dropped.
    pub until: Instant,
}

#[cfg(unix)]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct HandoffAgentState {
    authority: HookAuthority,
    sequence: Option<u64>,
    acquisition_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SuppressedFullLifecycleHookReport {
    agent_label: String,
    session_ref: Option<crate::agent_resume::AgentSessionRef>,
    observed_at: Instant,
    reason: FullLifecycleHookSuppressionReason,
    replacement_session_ref: Option<crate::agent_resume::AgentSessionRef>,
    pending_replacement_report: Option<PendingFullLifecycleHookReport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingFullLifecycleHookReport {
    authority: HookAuthority,
    seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FullLifecycleHookSuppressionReason {
    HookClear,
    ProcessExit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FullLifecycleHookReportRoute {
    Accept { reanchor_sequence: bool },
    Ignore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StaleFullLifecycleHookSession {
    agent_label: String,
    session_ref: crate::agent_resume::AgentSessionRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManagedAgentPhase {
    Pending {
        ready_after: Option<Instant>,
        deadline: Instant,
        observed_expected: bool,
    },
    Blocked,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ManagedAgent {
    kind: Agent,
    phase: ManagedAgentPhase,
}

/// How far Herdr has escalated while waiting for a suspended agent to exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspendExitEscalation {
    /// The graceful exit input was sent; nothing has been signaled yet.
    Pending,
    /// The foreground job received `SIGTERM` after the graceful deadline passed.
    Terminated,
    /// The foreground job received `SIGKILL` after `SIGTERM` did not end it.
    Killed,
}

/// How many failed foreground-job probes an exit wait tolerates before the
/// escalation gives up waiting; each retry pushes the deadline forward.
pub const SUSPEND_PROBE_RETRY_LIMIT: u8 = 5;

/// An agent parked in its pane: the process was asked to exit while the pane
/// keeps the native session reference needed to relaunch it in place.
///
/// `exit_deadline` is only set while the process is still expected to exit;
/// it is never persisted. The wait fields are private so every transition
/// goes through [`TerminalState::advance_suspend_escalation`] and bumps the
/// terminal revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuspendedAgent {
    /// Canonical agent kind label, e.g. `claude`.
    pub agent: String,
    /// Agent name at suspend time, restored on activation.
    pub name: Option<String>,
    pub session: crate::agent_resume::PersistedAgentSession,
    /// Fork (agents v2): who suspended it; `None` counts as the user (D4).
    pub suspended_by: Option<crate::api::schema::agents_model::AgentsWho>,
    /// Fork (autosuspend): herdr suspended it for idling
    /// (`[agents.autosuspend]`); a message to it wakes it.
    pub auto: bool,
    /// Fork (suspended history): when this server parked it (Unix ms,
    /// server clock), for `agent.history`. Runtime only: a restored or
    /// handed-off record has `None` (the history falls back to its
    /// transcript's times).
    pub suspended_at_unix_ms: Option<u64>,
    /// Set while the process is still expected to exit; escalation clears it.
    exit_deadline: Option<Instant>,
    escalation: SuspendExitEscalation,
    /// Detection reported the agent process gone. Only then is a live
    /// observation of the same agent kind a manual relaunch.
    exit_observed: bool,
    /// Escalation ticks whose foreground-job probe failed; capped by
    /// [`SUSPEND_PROBE_RETRY_LIMIT`].
    probe_retries: u8,
    /// Set by `agent.restart`: relaunch with the native resume command as
    /// soon as activation's preconditions hold. Never persisted, so a
    /// restored or handed-off record is always a plain parked agent.
    resume_pending: Option<AgentRestartResume>,
    /// Fork (force suspend): the graceful exit input a forced suspend owes
    /// once its Esc took effect; `exit_deadline` is the next look meanwhile.
    /// Never persisted.
    forced_exit: Option<ForcedExitInput>,
    /// Fork (restart screen): a wake (a message for an auto-suspended agent)
    /// is being retried until this instant. Never persisted.
    waking_until: Option<Instant>,
    /// Fork (restart screen): a wake of this record gave up; it stays so
    /// (no more waking) until the record goes. Never persisted.
    wake_failed: bool,
    /// Fork (suspended release): when the live release pass next looks at
    /// whether the pane's idle shell may be given back: set
    /// [`SUSPENDED_RELEASE_SETTLE`] after the exit was observed (or the
    /// record reinstated), pushed by a pass that found the shell busy,
    /// cleared once released. Never persisted.
    release_check_at: Option<Instant>,
    /// Fork (suspended release): when the exit was observed (or the record
    /// reinstated). Input into the pane's shell after it (the user's or a
    /// programmatic write) keeps the shell: it may hold state the user made.
    /// Never persisted.
    exit_observed_at: Option<Instant>,
}

/// Fork (suspended release): how long a suspended pane's idle shell stays
/// before the live release pass may give it back (src/app/terminal_release.rs).
pub const SUSPENDED_RELEASE_SETTLE: Duration = Duration::from_secs(10);

/// Fork (restart screen): a relaunched agent (restart or activation) that
/// detection has not reported again yet. Runtime only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentResuming {
    pub kind: AgentResumeKind,
    /// The agent kind expected back; `None` accepts any.
    pub agent: Option<Agent>,
    /// Past this instant the relaunch counts as failed.
    pub detect_by: Instant,
    /// When the scheduler next probes whether the pane is back at its shell
    /// prompt with no agent (the relaunch never started). `None` when the
    /// relaunch was not typed into a live shell (a cold restored pane).
    pub probe_at: Option<Instant>,
}

/// Fork (restart screen): what a parked agent's relaunch is for: a restart
/// (`agent.restart`) or a wake (a message for an auto-suspended agent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentResumeKind {
    Restart,
    Wake,
}

impl AgentResumeKind {
    /// The name on the agent times push.
    pub fn name(self) -> &'static str {
        match self {
            Self::Restart => "restart",
            Self::Wake => "wake",
        }
    }
}

/// Fork (force suspend): the exit input a forced suspend types once the
/// interrupted agent is back at its prompt, by `send_by` at the latest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForcedExitInput {
    pub input: &'static str,
    pub send_by: Instant,
}

/// The automatic relaunch an `agent.restart` owes a suspended agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRestartResume {
    /// Past this instant the restart is abandoned and the pane stays parked.
    pub give_up_at: Instant,
    /// The next time the pane is probed for an available shell prompt.
    pub next_check: Instant,
    /// Fork (force suspend): a forced restart (`agent.restart_force`): it
    /// relaunches once the process is gone, even after `SIGKILL`.
    pub forced: bool,
}

impl SuspendedAgent {
    pub fn exit_deadline(&self) -> Option<Instant> {
        self.exit_deadline
    }

    pub fn escalation(&self) -> SuspendExitEscalation {
        self.escalation
    }

    pub fn exit_observed(&self) -> bool {
        self.exit_observed
    }

    pub fn probe_retries(&self) -> u8 {
        self.probe_retries
    }

    pub fn resume_pending(&self) -> Option<AgentRestartResume> {
        self.resume_pending
    }

    /// Fork (force suspend): the exit input still owed, if any.
    pub fn forced_exit(&self) -> Option<ForcedExitInput> {
        self.forced_exit
    }

    /// Fork (suspended release): when the release pass next looks at it.
    pub fn release_check_at(&self) -> Option<Instant> {
        self.release_check_at
    }

    /// Fork (suspended release): the next look is at `at` (`None`: never,
    /// the terminal was released).
    pub fn set_release_check_at(&mut self, at: Option<Instant>) {
        self.release_check_at = at;
    }

    /// Fork (suspended release): when the exit was observed (or the record
    /// reinstated).
    pub fn exit_observed_at(&self) -> Option<Instant> {
        self.exit_observed_at
    }

    /// Fork (suspended release): the parked agent is settled at `now`: its
    /// exit was observed, no escalation, forced exit, restart or wake is in
    /// flight. Its pane's shell may be given back.
    pub fn settled_for_release(&self, now: Instant) -> bool {
        self.exit_observed
            && self.exit_deadline.is_none()
            && self.forced_exit.is_none()
            && self.resume_pending.is_none()
            && self.resuming(now).is_none()
    }

    /// Fork (restart screen): the relaunch this parked agent is waiting for
    /// at `now`: a pending restart, else a wake still being retried.
    pub fn resuming(&self, now: Instant) -> Option<AgentResumeKind> {
        if self.resume_pending.is_some() {
            return Some(AgentResumeKind::Restart);
        }
        self.waking_until
            .filter(|until| !self.wake_failed && now < *until)
            .map(|_| AgentResumeKind::Wake)
    }

    /// Fork (restart screen): a wake of this record gave up.
    pub fn wake_failed(&self) -> bool {
        self.wake_failed
    }
}

/// What an escalation tick learned about the pane's foreground job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuspendProbe {
    /// The pane has no runtime or child pid, or its foreground job could not
    /// be read; nothing is known about the agent process.
    Failed,
    /// The foreground job was read. The pids are the parked agent's processes
    /// (never the pane shell); empty means the job holds no such agent.
    Job { agent_pids: Vec<u32> },
}

/// The state transition an escalation tick produced; the caller performs the
/// process I/O it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuspendEscalationOutcome {
    /// No parked agent or its deadline has not passed.
    NotDue,
    /// The probe failed; the deadline was pushed forward for another try.
    ProbeRetried { retries: u8 },
    /// The probe failed too often; the wait ended without a verdict.
    ProbeGaveUp,
    /// The job was read and holds no agent process; the wait ended.
    NoAgentProcess,
    /// Send this signal to the agent pids the probe reported.
    Signal {
        signal: crate::platform::Signal,
        pids: Vec<u32>,
    },
    /// `SIGKILL` was already sent; the wait ended.
    Exhausted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveStateChange {
    pub previous_agent_label: Option<String>,
    pub previous_known_agent: Option<Agent>,
    pub previous_state: AgentState,
    pub previous_presentation: EffectivePresentation,
    pub agent_label: Option<String>,
    pub known_agent: Option<Agent>,
    pub state: AgentState,
    pub presentation: EffectivePresentation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct TerminalTitleChange {
    pub(crate) raw_changed: bool,
    pub(crate) stripped_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TerminalStateMutation {
    pub effective_state_change: Option<EffectiveStateChange>,
    pub session_ref_changed: bool,
    pub agent_released: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentNameOwner {
    agent_label: String,
    session_ref: Option<crate::agent_resume::AgentSessionRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RecentAgentProcessExit {
    agent: Agent,
    observed_at: Instant,
}

/// Pure state for a server-owned terminal.
///
/// During the migration this is still one-to-one with a pane-backed PTY, but
/// pane/view state no longer owns terminal identity, cwd, labels, or agent
/// metadata.
pub struct TerminalState {
    pub id: TerminalId,
    pub cwd: PathBuf,
    pub detected_agent: Option<Agent>,
    pub fallback_state: AgentState,
    fallback_visible_blocker: bool,
    fallback_observed_at: Option<Instant>,
    pub hook_authority: Option<HookAuthority>,
    pub agent_metadata: HashMap<String, AgentMetadata>,
    pub metadata_tokens: crate::metadata_tokens::MetadataTokens,
    pub persisted_agent_session: Option<crate::agent_resume::PersistedAgentSession>,
    reported_resume: Option<crate::agent_resume::ReportedAgentResume>,
    reported_resume_revision: u64,
    pub terminal_title: Option<String>,
    pub manual_label: Option<String>,
    pub agent_name: Option<String>,
    agent_name_owner: Option<AgentNameOwner>,
    managed_agent: Option<ManagedAgent>,
    codex_prompt_ready: bool,
    managed_agent_launch_session: Option<crate::agent_resume::PersistedAgentSession>,
    hook_report_sequences: HashMap<String, u64>,
    suppressed_full_lifecycle_hook_reports: HashMap<String, SuppressedFullLifecycleHookReport>,
    stale_full_lifecycle_hook_sessions: HashMap<String, Vec<StaleFullLifecycleHookSession>>,
    metadata_report_sequences: HashMap<String, u64>,
    metadata_report_agents: HashMap<String, Agent>,
    metadata_token_sequence_sources: std::collections::HashSet<String>,
    pub state: AgentState,
    pub last_agent_state_change_seq: Option<u64>,
    /// Fork: wall-clock milliseconds (server clock) of the last agent state
    /// change, stamped with `last_agent_state_change_seq` and cleared with it;
    /// pushed to client shells as `endpoint.agent-times.v1`. Saved with the
    /// pane (`PaneSnapshot.agent_state_since`) and carried across a restore or
    /// live handoff through `restored_agent_state_since`.
    pub agent_state_since_unix_ms: Option<u64>,
    /// Fork: the state time a restore or live handoff brought for this pane,
    /// until its agent's state is known again (src/app/agent_times.rs): kept
    /// when that state and agent match the saved ones, else dropped.
    pub restored_agent_state_since: Option<RestoredAgentStateSince>,
    /// Fork: the agent's context use, read from its session file
    /// (`App::handle_agent_context_probe`); pushed as `endpoint.agent-context.v1`.
    pub agent_context: Option<crate::agent_context::ContextUsage>,
    pub last_agent_completion_seq: Option<u64>,
    pub revision: u64,
    pub launch_argv: Option<Vec<String>>,
    pub respawn_shell_on_exit: bool,
    recent_agent_process_exit: Option<RecentAgentProcessExit>,
    agent_process_acquisition_pending: bool,
    /// Fork (session binding): how many session reports the setter bound
    /// (runtime only); [`Self::report_session_start`] reads it.
    session_report_accepts: u64,
    pub pending_agent_resume_plan: Option<crate::agent_resume::AgentResumePlan>,
    pub suspended_agent: Option<SuspendedAgent>,
    pub restore_error: Option<String>,
    /// Native transcript paths reported for sessions seen in this pane, keyed
    /// by the session's dedupe key. Kept aside from the hook authority so the
    /// path survives whichever record ends up persisted for the session.
    agent_transcript_paths: HashMap<String, PathBuf>,
    /// Claude Code subagents reported running (`pane.report_subagent`), by
    /// subagent id, including background ones that outlive the main turn.
    /// Runtime only: never persisted or handed off; cleared when the agent is
    /// replaced (label change, exit, respawn, session change), suspended or
    /// released. A turn end does not clear it: the Stop hook's snapshot
    /// replaces it instead.
    active_subagents: std::collections::HashSet<String>,
    /// Fork (autosuspend): the agent's other in-flight background tasks
    /// (shells, monitors, workflows, session crons) from the Stop hook's
    /// snapshot (Claude integration v16). Runtime only, with the same
    /// lifecycle as `active_subagents`; suspend refuses while any is listed.
    background_tasks: std::collections::HashSet<String>,
    /// Fork: subagents that ended their turn while background tasks they
    /// started still run (a `stop` with `waiting_on`): Claude marks such a
    /// subagent completed and drops it from `background_tasks`, yet it
    /// wakes when its task ends. Disjoint from `active_subagents` and
    /// counted with it; an entry goes when a replaced `background_tasks`
    /// lists none of its tasks, or with a start or stop of the subagent.
    /// Runtime only, with the lifecycle of `background_tasks`.
    waiting_subagents: HashMap<String, WaitingSubagent>,
    /// Fork (timers): the agent's session crons, pending wakes and the
    /// details of its background tasks (src/agent_timers.rs). Runtime only,
    /// with the lifecycle of `background_tasks`.
    agent_timers: crate::agent_timers::AgentTimers,
    /// Fork: the agent's voice mode as its screen shows it (detection
    /// signal `voice`). Runtime only, never persisted; set by the detector,
    /// `Off` when the pane has no agent. Holds automatic typing while on.
    agent_voice: crate::detect::AgentVoice,
    /// Whether this agent has sent a subagent snapshot (a Claude Code that
    /// reports `background_tasks` on Stop). Until then an idle agent drops
    /// its set, since nothing else would heal a missed SubagentStop. The set
    /// never changes the agent's status: background work is not a turn.
    subagent_snapshot_seen: bool,
    /// The agent session the set belongs to, taken when it became non-empty:
    /// a different session (/clear, a resume of another conversation) has
    /// none of its subagents.
    subagent_session: Option<(
        String,
        String,
        crate::agent_resume::AgentSessionRefKind,
        String,
    )>,
    /// Fork: when the set last became non-empty (`None` while empty).
    /// Runtime only; the stuck-message notice names how long a working
    /// agent's subagents have run.
    subagents_since: Option<Instant>,
    /// Fork (agents v2): the pane's role, note, opener and team exclusion.
    /// Persisted with the pane snapshot; carried through close and reopen.
    agent_meta: crate::agents_model::PaneAgentMeta,
    /// Fork (agents v2): where the current turn came from. Runtime only:
    /// never persisted or handed off.
    turn: crate::agents_model::turn::TurnState,
    /// Fork (agents v2): when this terminal state was created (a restore
    /// creates it anew), for the `managed.json` migration's pane matches.
    created_unix: u64,
    /// Fork: the session the running agent was launched into, read from its
    /// process argv when no hook reported one (`App::fill_process_agent_session`).
    /// The last fallback of the session readers, only while its agent is the
    /// live one; hook routing never sees it, so any reported session wins.
    process_agent_session: Option<crate::agent_resume::PersistedAgentSession>,
    /// Fork: restore recreated this pane's missing directory
    /// (src/app/missing_cwd.rs); `App::note_recreated_cwds` takes it once.
    /// Runtime only, never persisted.
    pub cwd_recreated: bool,
    /// Fork: restore advanced this pane's saved Claude session from this id
    /// to the newest of its chain (src/agent_session_chain.rs); App::new
    /// moves the queued messages for it once. Runtime only, never persisted.
    pub session_advanced_from: Option<String>,
    /// Fork (restart screen): the relaunched agent not detected yet.
    /// Runtime only, never persisted.
    pub agent_resuming: Option<AgentResuming>,
    /// Fork (restart screen): a restart or relaunch that gave up, shown
    /// until the instant. Runtime only, never persisted.
    pub agent_resume_failed: Option<(AgentResumeKind, Instant)>,
    /// Fork: the detected agent runs behind a remote-shell client, keyed by
    /// the agent it was reported with (src/detect/remote.rs). Set with each
    /// process identification; read through [`Self::agent_remote`]. Runtime
    /// only, never persisted.
    agent_remote: Option<(Agent, crate::detect::remote::RemoteOrigin)>,
    /// Fork (agent change dir): the directory the pane's agent runs in when
    /// it differs from its shell's: set by a confirmed `/cd`
    /// (src/app/agent_change_dir.rs) and at suspend from the agent's own
    /// process. It belongs to the agent, not to a session id (`/clear` and a
    /// session chain keep it), and goes when the agent exits unparked or the
    /// pane respawns its shell. It wins over the shell's directory for
    /// persistence and relaunches; saved as `PaneSnapshot.agent_dir`.
    agent_dir: Option<std::path::PathBuf>,
    /// Fork (agent change dir): the agent's process was seen in `agent_dir`
    /// (it follows `/cd`), so its directory at suspend is trusted, also when
    /// it is back in its shell's.
    agent_dir_follows_process: bool,
}

/// Most subagents a pane tracks; further starts are ignored until some stop.
pub const SUBAGENT_LIMIT: usize = 64;

/// How many reported transcript paths a pane remembers before the ones that
/// no longer match any live, persisted, or parked session are dropped.
const AGENT_TRANSCRIPT_PATH_LIMIT: usize = 8;

impl TerminalState {
    pub fn new(id: TerminalId, cwd: PathBuf) -> Self {
        Self {
            id,
            cwd,
            detected_agent: None,
            fallback_state: AgentState::Unknown,
            fallback_visible_blocker: false,
            fallback_observed_at: None,
            hook_authority: None,
            agent_metadata: HashMap::new(),
            metadata_tokens: crate::metadata_tokens::MetadataTokens::default(),
            persisted_agent_session: None,
            reported_resume: None,
            reported_resume_revision: 0,
            terminal_title: None,
            manual_label: None,
            agent_name: None,
            agent_name_owner: None,
            managed_agent: None,
            codex_prompt_ready: false,
            managed_agent_launch_session: None,
            hook_report_sequences: HashMap::new(),
            suppressed_full_lifecycle_hook_reports: HashMap::new(),
            stale_full_lifecycle_hook_sessions: HashMap::new(),
            metadata_report_sequences: HashMap::new(),
            metadata_report_agents: HashMap::new(),
            metadata_token_sequence_sources: std::collections::HashSet::new(),
            state: AgentState::Unknown,
            last_agent_state_change_seq: None,
            agent_state_since_unix_ms: None,
            restored_agent_state_since: None,
            agent_context: None,
            last_agent_completion_seq: None,
            revision: 0,
            launch_argv: None,
            respawn_shell_on_exit: false,
            recent_agent_process_exit: None,
            agent_process_acquisition_pending: false,
            session_report_accepts: 0,
            pending_agent_resume_plan: None,
            suspended_agent: None,
            restore_error: None,
            agent_transcript_paths: HashMap::new(),
            active_subagents: std::collections::HashSet::new(),
            background_tasks: std::collections::HashSet::new(),
            waiting_subagents: HashMap::new(),
            agent_timers: crate::agent_timers::AgentTimers::default(),
            agent_voice: crate::detect::AgentVoice::Off,
            subagent_snapshot_seen: false,
            subagent_session: None,
            subagents_since: None,
            agent_meta: crate::agents_model::PaneAgentMeta::default(),
            turn: crate::agents_model::turn::TurnState::default(),
            created_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0),
            process_agent_session: None,
            cwd_recreated: false,
            session_advanced_from: None,
            agent_resuming: None,
            agent_resume_failed: None,
            agent_remote: None,
            agent_dir: None,
            agent_dir_follows_process: false,
        }
    }

    /// Fork (agent change dir): the directory the pane's agent (live or
    /// parked) runs in, when it differs from its shell's.
    pub fn agent_dir(&self) -> Option<&std::path::Path> {
        self.agent_dir.as_deref()
    }

    /// Fork (agent change dir): the pane's agent runs in `dir` (`None`: where
    /// its shell is); `follows`: its process was seen there.
    pub fn set_agent_dir(&mut self, dir: Option<std::path::PathBuf>, follows: bool) {
        self.agent_dir_follows_process = follows && dir.is_some();
        self.agent_dir = dir;
    }

    /// Fork (agent change dir): whether the agent's process is known to
    /// follow `/cd`.
    pub fn agent_dir_follows_process(&self) -> bool {
        self.agent_dir_follows_process
    }

    /// Fork (agents v2): when this terminal state was created.
    pub fn created_unix(&self) -> u64 {
        self.created_unix
    }

    /// Fork (agents v2): the pane's agent meta, for the agents model's writers.
    pub fn agent_meta_mut(&mut self) -> &mut crate::agents_model::PaneAgentMeta {
        &mut self.agent_meta
    }

    /// Fork (agents v2): the pane's turn tracker.
    pub fn turn(&self) -> &crate::agents_model::turn::TurnState {
        &self.turn
    }

    /// Fork (agents v2): the pane's turn tracker, for input and status edges.
    pub fn turn_mut(&mut self) -> &mut crate::agents_model::turn::TurnState {
        &mut self.turn
    }

    /// Fork (agents v2): this terminal came from a restore or a live
    /// handoff: its turn is `Unknown` and its first edge out of `unknown`
    /// does not capture.
    pub fn mark_restored(&mut self) {
        self.turn = crate::agents_model::turn::TurnState::restored();
    }

    /// Fork (agents v2): the pane's agent meta.
    pub fn agent_meta(&self) -> &crate::agents_model::PaneAgentMeta {
        &self.agent_meta
    }

    /// Remember where an integration says the native transcript for
    /// `session_ref` lives, so the path can be attached to whichever record
    /// of that session is persisted later.
    pub fn remember_agent_transcript_path(
        &mut self,
        source: &str,
        agent_label: &str,
        session_ref: &crate::agent_resume::AgentSessionRef,
        path: PathBuf,
    ) {
        let key = crate::agent_resume::dedupe_key(source, agent_label, session_ref);
        if self.agent_transcript_paths.len() >= AGENT_TRANSCRIPT_PATH_LIMIT
            && !self.agent_transcript_paths.contains_key(&key)
        {
            let live_keys: Vec<String> = self
                .known_agent_sessions()
                .iter()
                .map(|session| {
                    crate::agent_resume::dedupe_key(
                        &session.source,
                        &session.agent,
                        &session.session_ref,
                    )
                })
                .collect();
            self.agent_transcript_paths
                .retain(|key, _| live_keys.contains(key));
        }
        self.agent_transcript_paths.insert(key, path);
    }

    /// The reported transcript path for `session`, from the remembered
    /// reports first and then from any stored record of the same session.
    pub fn agent_transcript_path(
        &self,
        session: &crate::agent_resume::PersistedAgentSession,
    ) -> Option<PathBuf> {
        let key =
            crate::agent_resume::dedupe_key(&session.source, &session.agent, &session.session_ref);
        if let Some(path) = self.agent_transcript_paths.get(&key) {
            return Some(path.clone());
        }
        self.known_agent_sessions()
            .into_iter()
            .filter(|known| known.same_session(session))
            .find_map(|known| known.transcript_path)
    }

    /// `session` with its transcript path filled in when this pane knows it.
    pub fn attach_transcript_path(
        &self,
        session: crate::agent_resume::PersistedAgentSession,
    ) -> crate::agent_resume::PersistedAgentSession {
        let path = self.agent_transcript_path(&session);
        session.with_transcript_path(path)
    }

    /// The session records this pane currently holds: the parked session,
    /// the hook authority's session, and the persisted session.
    fn known_agent_sessions(&self) -> Vec<crate::agent_resume::PersistedAgentSession> {
        let mut sessions = Vec::new();
        if let Some(record) = self.suspended_agent.as_ref() {
            sessions.push(record.session.clone());
        }
        if let Some(session) = self.hook_authority_session() {
            sessions.push(session);
        }
        if let Some(session) = self.persisted_agent_session.clone() {
            sessions.push(session);
        }
        sessions
    }

    /// The hook authority's session without a transcript path attached.
    fn hook_authority_session(&self) -> Option<crate::agent_resume::PersistedAgentSession> {
        let authority = self.hook_authority.as_ref()?;
        let session_ref = authority.session_ref.as_ref()?;
        Some(crate::agent_resume::PersistedAgentSession {
            source: authority.source.clone(),
            agent: authority.agent_label.clone(),
            session_ref: session_ref.clone(),
            transcript_path: None,
        })
    }

    /// The native session a snapshot or transcript backup should record for
    /// this pane: the parked session first, because it relaunches the agent
    /// and the live fields may already be wiped by the exit; then the hook
    /// authority's session; then the persisted session.
    pub fn persistable_agent_session(&self) -> Option<crate::agent_resume::PersistedAgentSession> {
        if let Some(record) = self.suspended_agent.as_ref() {
            return Some(self.attach_transcript_path(record.session.clone()));
        }
        if let Some(session) = self.hook_authority_session() {
            return Some(self.attach_transcript_path(session));
        }
        self.persisted_agent_session
            .clone()
            .or_else(|| self.process_agent_session())
            .map(|session| self.attach_transcript_path(session))
    }

    /// Fork: the argv-derived session while its agent is the live one.
    pub fn process_agent_session(&self) -> Option<crate::agent_resume::PersistedAgentSession> {
        let session = self.process_agent_session.as_ref()?;
        let live = self.effective_known_agent()?;
        (crate::detect::parse_agent_label(&session.agent) == Some(live)).then(|| session.clone())
    }

    /// Fork: set or clear the argv-derived session.
    pub fn set_process_agent_session(
        &mut self,
        session: Option<crate::agent_resume::PersistedAgentSession>,
    ) {
        self.process_agent_session = session;
    }

    /// Fork: whether an argv-derived session is stored (live or not).
    pub fn has_process_agent_session(&self) -> bool {
        self.process_agent_session.is_some()
    }

    /// Fork (session binding): forget agent session id `id` in every live
    /// record that names it (the hook authority's session, the persisted
    /// and launch sessions, the argv one): another pane runs it. A parked
    /// record is never touched. True when a record named it.
    pub fn release_agent_session(&mut self, id: &str) -> bool {
        use crate::agent_resume::AgentSessionRefKind;
        let names = |session_ref: &crate::agent_resume::AgentSessionRef| {
            session_ref.kind == AgentSessionRefKind::Id && session_ref.value == id
        };
        let mut released = false;
        if let Some(authority) = self.hook_authority.as_mut() {
            if authority.session_ref.as_ref().is_some_and(names) {
                authority.session_ref = None;
                released = true;
            }
        }
        for slot in [
            &mut self.persisted_agent_session,
            &mut self.managed_agent_launch_session,
            &mut self.process_agent_session,
        ] {
            if slot
                .as_ref()
                .is_some_and(|session| names(&session.session_ref))
            {
                *slot = None;
                released = true;
            }
        }
        released
    }

    /// Fork (session binding): the pane's live Claude agent is bound to
    /// `next` (`herdr agent rebind`): the hook authority's session and the
    /// launch and argv sessions, when they are Claude's, and the persisted
    /// session name it, and its transcript path is remembered. A parked
    /// agent or a non-Claude id is refused. True when bound.
    pub fn rebind_agent_session(
        &mut self,
        next: crate::agent_resume::PersistedAgentSession,
    ) -> bool {
        use crate::agent_resume::AgentSessionRefKind;
        let claude = |source: &str, agent: &str| (source, agent) == ("herdr:claude", "claude");
        if self.suspended_agent.is_some()
            || !claude(&next.source, &next.agent)
            || next.session_ref.kind != AgentSessionRefKind::Id
        {
            return false;
        }
        let bare = crate::agent_resume::PersistedAgentSession {
            transcript_path: None,
            ..next.clone()
        };
        if let Some(authority) = self.hook_authority.as_mut() {
            if claude(&authority.source, &authority.agent_label) {
                authority.session_ref = Some(next.session_ref.clone());
            }
        }
        for slot in [
            &mut self.managed_agent_launch_session,
            &mut self.process_agent_session,
        ] {
            if let Some(session) = slot.as_mut() {
                if claude(&session.source, &session.agent) {
                    *session = bare.clone();
                }
            }
        }
        self.persisted_agent_session = Some(bare);
        if let Some(path) = next.transcript_path {
            self.remember_agent_transcript_path(&next.source, &next.agent, &next.session_ref, path);
        }
        true
    }

    /// Fork (session chains): the pane's Claude conversation `from` went on
    /// in `next` (its transcript's `continued-in` record names it; the App
    /// reads that off the render path). Every live record of `from` (the
    /// hook authority's, the persisted and launch sessions, the argv one)
    /// now names `next`, and `next`'s transcript path is remembered. A
    /// parked agent is left to its activation. True when a record moved.
    pub fn follow_continued_agent_session(
        &mut self,
        from: &str,
        next: crate::agent_resume::PersistedAgentSession,
    ) -> bool {
        use crate::agent_resume::{AgentSessionRef, AgentSessionRefKind};
        if self.suspended_agent.is_some()
            || (next.source.as_str(), next.agent.as_str()) != ("herdr:claude", "claude")
            || next.session_ref.kind != AgentSessionRefKind::Id
        {
            return false;
        }
        let names_from = |source: &str, agent: &str, session_ref: &AgentSessionRef| {
            (source, agent) == ("herdr:claude", "claude")
                && session_ref.kind == AgentSessionRefKind::Id
                && session_ref.value == from
        };
        let mut moved = false;
        if let Some(authority) = self.hook_authority.as_mut() {
            if authority.session_ref.as_ref().is_some_and(|session_ref| {
                names_from(&authority.source, &authority.agent_label, session_ref)
            }) {
                authority.session_ref = Some(next.session_ref.clone());
                moved = true;
            }
        }
        for slot in [
            &mut self.persisted_agent_session,
            &mut self.managed_agent_launch_session,
            &mut self.process_agent_session,
        ] {
            if let Some(session) = slot.as_mut() {
                if names_from(&session.source, &session.agent, &session.session_ref) {
                    *session = crate::agent_resume::PersistedAgentSession {
                        transcript_path: None,
                        ..next.clone()
                    };
                    moved = true;
                }
            }
        }
        if moved {
            if let Some(path) = next.transcript_path {
                self.remember_agent_transcript_path(
                    &next.source,
                    &next.agent,
                    &next.session_ref,
                    path,
                );
            }
        }
        moved
    }

    /// Fork: record where the agent a process probe just identified runs
    /// (`None` = a local process). Every identification overwrites it.
    pub fn set_agent_remote(
        &mut self,
        agent: Agent,
        remote: Option<crate::detect::remote::RemoteOrigin>,
    ) {
        self.agent_remote = remote.map(|remote| (agent, remote));
    }

    /// Fork: the live agent runs behind a remote-shell client: herdr sees
    /// only the client process, so nothing may act on that process for it
    /// (suspend, restart, resume, handoff) and no hook speaks for it.
    /// `None` once the agent it was recorded for is no longer the live one.
    pub fn agent_remote(&self) -> Option<crate::detect::remote::RemoteOrigin> {
        let (agent, remote) = self.agent_remote?;
        (self.detected_agent == Some(agent)
            && self.recent_agent_process_exit.is_none()
            && self.effective_known_agent() == Some(agent))
        .then_some(remote)
    }

    pub fn set_detected_agent_process_at(
        &mut self,
        agent: Agent,
        now: Instant,
    ) -> TerminalStateMutation {
        let starts_acquisition = !self
            .should_ignore_detected_state_under_full_lifecycle_hook(Some(agent), false)
            && !self.detected_state_observed_before_release_suppression(Some(agent), now);
        let mutation = self.set_detected_state_with_screen_signals_at(
            Some(agent),
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now,
        );
        if starts_acquisition {
            self.codex_prompt_ready = false;
            self.agent_process_acquisition_pending = true;
        }
        mutation
    }

    #[cfg(unix)]
    pub(crate) fn handoff_agent_state(&self) -> Option<HandoffAgentState> {
        if !self.live_full_lifecycle_hook_authority() {
            return None;
        }
        let authority = self.hook_authority.as_ref()?;
        Some(HandoffAgentState {
            authority: authority.clone(),
            sequence: self.hook_report_sequences.get(&authority.source).copied(),
            acquisition_pending: self.agent_process_acquisition_pending,
        })
    }

    #[cfg(unix)]
    pub(crate) fn restore_handoff_agent_state(&mut self, snapshot: HandoffAgentState) {
        if let Some(sequence) = snapshot.sequence {
            self.hook_report_sequences
                .insert(snapshot.authority.source.clone(), sequence);
        }
        self.detected_agent = crate::detect::parse_agent_label(&snapshot.authority.agent_label);
        self.state = snapshot.authority.state;
        self.hook_authority = Some(snapshot.authority);
        self.agent_process_acquisition_pending = snapshot.acquisition_pending;
    }

    pub(crate) fn finish_agent_process_acquisition(&mut self) -> bool {
        let reached_idle = self.agent_process_acquisition_pending && self.state == AgentState::Idle;
        let suppress_completion = reached_idle && self.recent_agent_process_exit.is_none();
        if reached_idle {
            self.agent_process_acquisition_pending = false;
        }
        suppress_completion
    }

    pub(crate) fn terminal_title_stripped(&self) -> Option<String> {
        self.terminal_title
            .as_deref()
            .and_then(super::stripped_terminal_title)
    }

    pub(crate) fn set_terminal_title(&mut self, title: Option<String>) -> TerminalTitleChange {
        if self.terminal_title == title {
            return TerminalTitleChange::default();
        }
        let previous_stripped = self.terminal_title_stripped();
        self.terminal_title = title;
        let stripped_changed = previous_stripped != self.terminal_title_stripped();
        if stripped_changed {
            self.revision = self.revision.wrapping_add(1);
        }
        TerminalTitleChange {
            raw_changed: true,
            stripped_changed,
        }
    }

    pub fn with_launch_argv(mut self, argv: Vec<String>) -> Self {
        self.launch_argv = Some(argv);
        self
    }

    pub fn with_respawn_shell_on_exit(mut self) -> Self {
        self.respawn_shell_on_exit = true;
        self
    }

    #[cfg(any(windows, test))]
    pub(crate) fn agent_process_exited_within(&self, now: Instant, max_age: Duration) -> bool {
        self.recent_agent_process_exit
            .is_some_and(|exit| now.saturating_duration_since(exit.observed_at) <= max_age)
    }

    pub fn with_pending_agent_resume_plan(
        mut self,
        plan: crate::agent_resume::AgentResumePlan,
    ) -> Self {
        self.pending_agent_resume_plan = Some(plan);
        self
    }

    #[cfg(test)]
    pub fn set_detected_state(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
    ) -> Option<EffectiveStateChange> {
        self.set_detected_state_with_visible_blocker(agent, fallback_state, false, false, false)
    }

    #[cfg(test)]
    pub fn set_detected_state_with_mutation(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
    ) -> TerminalStateMutation {
        self.set_detected_state_with_screen_signals_at(
            agent,
            fallback_state,
            false,
            false,
            false,
            false,
            Instant::now(),
        )
    }

    #[cfg(test)]
    pub fn set_detected_state_with_visible_blocker(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        visible_blocker: bool,
        _ignored_screen_idle: bool,
        process_exited: bool,
    ) -> Option<EffectiveStateChange> {
        self.set_detected_state_with_screen_signals_at(
            agent,
            fallback_state,
            visible_blocker,
            false,
            false,
            process_exited,
            Instant::now(),
        )
        .effective_state_change
    }

    pub fn set_detected_state_with_screen_signals_at(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        visible_blocker: bool,
        _visible_idle: bool,
        _visible_working: bool,
        process_exited: bool,
        now: Instant,
    ) -> TerminalStateMutation {
        let previous_agent_label = self.effective_agent_label().map(str::to_string);
        let previous_known_agent = self.effective_known_agent();
        let previous_state = self.state;
        let previous_presentation = self.effective_presentation_for_state_at(previous_state, now);
        let previous_detected_agent = self.detected_agent;
        let previous_session = self.current_session_identity_for_persistence();
        let newer_custom_authority = process_exited
            && self.hook_authority.as_ref().is_some_and(|authority| {
                crate::detect::parse_agent_label(&authority.agent_label) == agent
                    && !crate::agent_resume::is_official_agent_source(
                        &authority.source,
                        &authority.agent_label,
                    )
                    && authority.reported_at > now
            });
        let agent_released = process_exited
            && !newer_custom_authority
            && (previous_agent_label.is_some() || self.agent_name.is_some());
        if self.should_ignore_detected_state_under_full_lifecycle_hook(agent, process_exited) {
            if self
                .hook_authority
                .as_ref()
                .and_then(|authority| crate::detect::parse_agent_label(&authority.agent_label))
                == agent
            {
                self.detected_agent = agent;
            }
            return TerminalStateMutation {
                effective_state_change: self.recompute_effective_state(
                    previous_agent_label,
                    previous_known_agent,
                    previous_state,
                    previous_presentation,
                    now,
                ),
                session_ref_changed: previous_session
                    != self.current_session_identity_for_persistence(),
                agent_released: false,
            };
        }
        let replacement_process_detected = !process_exited
            && agent.is_some()
            && self
                .recent_agent_process_exit
                .is_some_and(|exit| Some(exit.agent) == agent && exit.observed_at < now);
        if !process_exited && self.detected_state_observed_before_release_suppression(agent, now) {
            return TerminalStateMutation {
                effective_state_change: self.recompute_effective_state(
                    previous_agent_label,
                    previous_known_agent,
                    previous_state,
                    previous_presentation,
                    now,
                ),
                session_ref_changed: previous_session
                    != self.current_session_identity_for_persistence(),
                agent_released: false,
            };
        }
        self.detected_agent = agent;
        self.reconcile_suspended_agent_with_detection(agent, process_exited, now);
        if process_exited || agent != Some(Agent::Codex) || fallback_state == AgentState::Blocked {
            self.codex_prompt_ready = false;
        }
        if let Some(agent) = agent {
            let agent_label = crate::detect::agent_label(agent);
            self.reconcile_agent_name_owner(agent_label, None);
        }
        if !process_exited {
            self.clear_full_lifecycle_hook_suppression_for_detected_agent(
                if replacement_process_detected {
                    None
                } else {
                    previous_detected_agent
                },
                agent,
            );
        }
        self.fallback_state = fallback_state;
        self.fallback_visible_blocker = visible_blocker && fallback_state == AgentState::Blocked;
        self.fallback_observed_at = Some(now);
        if process_exited {
            if let Some(agent) = agent {
                self.recent_agent_process_exit = Some(RecentAgentProcessExit {
                    agent,
                    observed_at: now,
                });
            }
        } else if agent.is_some() {
            self.recent_agent_process_exit = None;
        }
        if process_exited {
            let mut reset_sources = Vec::new();
            let mut stale_sessions = Vec::new();
            for (source, suppressed) in &mut self.suppressed_full_lifecycle_hook_reports {
                if crate::detect::parse_agent_label(&suppressed.agent_label) != agent
                    || suppressed.reason == FullLifecycleHookSuppressionReason::HookClear
                {
                    continue;
                }
                let exited_session_ref = suppressed
                    .replacement_session_ref
                    .take()
                    .or_else(|| {
                        suppressed
                            .pending_replacement_report
                            .as_ref()
                            .and_then(|pending| pending.authority.session_ref.clone())
                    })
                    .or_else(|| suppressed.session_ref.clone());
                if let (Some(previous), Some(exited)) =
                    (suppressed.session_ref.as_ref(), exited_session_ref.as_ref())
                {
                    if previous != exited {
                        stale_sessions.push((
                            source.clone(),
                            suppressed.agent_label.clone(),
                            previous.clone(),
                        ));
                    }
                }
                suppressed.session_ref = exited_session_ref;
                suppressed.pending_replacement_report = None;
                suppressed.observed_at = now;
                reset_sources.push(source.clone());
            }
            for (source, agent_label, session_ref) in stale_sessions {
                self.remember_stale_full_lifecycle_hook_session(source, agent_label, session_ref);
            }
            for source in reset_sources {
                self.hook_report_sequences.remove(&source);
            }

            let official_session = self
                .hook_authority
                .as_ref()
                .filter(|authority| {
                    crate::agent_resume::is_official_agent_source(
                        &authority.source,
                        &authority.agent_label,
                    ) && crate::detect::parse_agent_label(&authority.agent_label) == agent
                })
                .map(|authority| {
                    (
                        authority.source.clone(),
                        authority.agent_label.clone(),
                        authority.session_ref.clone(),
                    )
                })
                .or_else(|| {
                    self.persisted_agent_session.as_ref().and_then(|session| {
                        (crate::agent_resume::is_official_agent_source(
                            &session.source,
                            &session.agent,
                        ) && crate::detect::parse_agent_label(&session.agent) == agent)
                            .then(|| {
                                (
                                    session.source.clone(),
                                    session.agent.clone(),
                                    Some(session.session_ref.clone()),
                                )
                            })
                    })
                });
            if let Some((source, agent_label, session_ref)) = official_session {
                self.hook_report_sequences.remove(&source);
                self.suppress_full_lifecycle_hook_report_with_session_ref(
                    source,
                    agent_label,
                    session_ref,
                    FullLifecycleHookSuppressionReason::ProcessExit,
                    now,
                );
            }
            let cleared_hook_source = self.hook_authority.as_ref().and_then(|authority| {
                (crate::detect::parse_agent_label(&authority.agent_label) == agent
                    && !newer_custom_authority)
                    .then(|| authority.source.clone())
            });
            if let Some(source) = cleared_hook_source {
                self.hook_report_sequences.remove(&source);
                self.hook_authority = None;
            }
            if !newer_custom_authority
                && self
                    .persisted_agent_session
                    .as_ref()
                    .is_some_and(|session| {
                        crate::detect::parse_agent_label(&session.agent) == agent
                    })
            {
                self.persisted_agent_session = None;
            }
            // Fork (agent change dir): an agent that exits unparked takes its
            // directory with it; a parked one keeps it for the relaunch.
            if agent.is_some() && self.suspended_agent.is_none() {
                self.agent_dir = None;
                self.agent_dir_follows_process = false;
            }
            if !newer_custom_authority
                && agent.is_some()
                && self
                    .reported_resume
                    .as_ref()
                    .is_some_and(|resume| crate::detect::parse_agent_label(&resume.agent) == agent)
            {
                self.set_reported_resume(None);
            }
            if let Some(agent) = agent {
                let agent_label = crate::detect::agent_label(agent);
                let mut cleared_metadata_sources = Vec::new();
                self.agent_metadata.retain(|source, metadata| {
                    let official_metadata = crate::agent_resume::is_official_agent_source(
                        &metadata.source,
                        agent_label,
                    ) || metadata.applies_to_source.as_deref().is_some_and(
                        |applies_to| {
                            crate::agent_resume::is_official_agent_source(applies_to, agent_label)
                        },
                    );
                    let matches_agent =
                        metadata.agent_label.as_deref() == Some(agent_label) || official_metadata;
                    let clear = matches_agent && (official_metadata || metadata.reported_at <= now);
                    if clear {
                        cleared_metadata_sources.push(source.clone());
                    }
                    !clear
                });
                for source in cleared_metadata_sources {
                    self.metadata_report_sequences.remove(&source);
                    self.metadata_report_agents.remove(&source);
                    self.metadata_token_sequence_sources.remove(&source);
                }
                let mut exited_generation_sources = Vec::new();
                self.metadata_report_agents.retain(|source, owner| {
                    if *owner == agent {
                        exited_generation_sources.push(source.clone());
                        false
                    } else {
                        true
                    }
                });
                for source in exited_generation_sources {
                    self.metadata_report_sequences.remove(&source);
                    self.metadata_token_sequence_sources.remove(&source);
                }
            }
        }
        if self.hook_authority_not_newer_than(now)
            && (self.hook_authority_conflicts_with_detected_agent(agent)
                || (previous_detected_agent.is_some()
                    && agent != previous_detected_agent
                    && self.hook_authority.as_ref().is_some_and(|authority| {
                        crate::detect::parse_agent_label(&authority.agent_label)
                            == previous_detected_agent
                    })))
        {
            let durable_session = self
                .hook_authority_session()
                .map(|session| self.attach_transcript_path(session));
            self.suppress_current_full_lifecycle_hook_authority(
                FullLifecycleHookSuppressionReason::HookClear,
            );
            self.hook_authority = None;
            self.persisted_agent_session = durable_session;
        }
        // Observing a process exit is not the same as the agent being gone: the
        // observation can be wrong while the agent keeps running, and the name
        // is the only handle its owner has on the pane. Detection uncertainty
        // already keeps the name, so free it at the point the agent actually
        // leaves the pane - a recorded exit with no agent detected any more.
        // A suspended agent is expected to leave; its name stays with the
        // parked session until activation or a different agent takes the pane.
        if agent.is_none()
            && self.recent_agent_process_exit.is_some()
            && self.suspended_agent.is_none()
        {
            self.clear_agent_name();
        }
        let effective_state_change = self.recompute_effective_state(
            previous_agent_label,
            previous_known_agent,
            previous_state,
            previous_presentation,
            now,
        );
        if fallback_state == AgentState::Working && self.state == AgentState::Working {
            self.agent_process_acquisition_pending = false;
        }
        TerminalStateMutation {
            effective_state_change,
            session_ref_changed: previous_session
                != self.current_session_identity_for_persistence(),
            agent_released,
        }
    }

    #[cfg(test)]
    pub fn set_hook_authority(
        &mut self,
        source: String,
        agent_label: String,
        state: AgentState,
        message: Option<String>,
        seq: Option<u64>,
    ) -> Option<EffectiveStateChange> {
        self.set_hook_authority_at(
            source,
            agent_label,
            state,
            message,
            None,
            seq,
            Instant::now(),
        )
        .and_then(|mutation| mutation.effective_state_change)
    }

    pub fn set_hook_authority_with_session_ref(
        &mut self,
        source: String,
        agent_label: String,
        state: AgentState,
        message: Option<String>,
        session_ref: Option<crate::agent_resume::AgentSessionRef>,
        seq: Option<u64>,
    ) -> Option<TerminalStateMutation> {
        self.set_hook_authority_at(
            source,
            agent_label,
            state,
            message,
            session_ref,
            seq,
            Instant::now(),
        )
    }

    pub fn set_hook_authority_at(
        &mut self,
        source: String,
        agent_label: String,
        state: AgentState,
        message: Option<String>,
        session_ref: Option<crate::agent_resume::AgentSessionRef>,
        seq: Option<u64>,
        now: Instant,
    ) -> Option<TerminalStateMutation> {
        if crate::detect::session_identity_only_integration(&source, &agent_label) {
            return None;
        }
        if !crate::detect::full_lifecycle_hook_authority(&source, &agent_label)
            && self.recent_agent_process_exit.is_some_and(|exit| {
                crate::detect::parse_agent_label(&agent_label) == Some(exit.agent)
            })
        {
            return None;
        }
        let reanchor_sequence = match self.route_full_lifecycle_hook_report(
            &source,
            &agent_label,
            state,
            message.as_deref(),
            &session_ref,
            seq,
            now,
        ) {
            FullLifecycleHookReportRoute::Accept { reanchor_sequence } => reanchor_sequence,
            FullLifecycleHookReportRoute::Ignore => return None,
        };
        if self.known_agent_label_conflicts_with_detected_agent(&agent_label) {
            return None;
        }
        let owner_conflicts = self.current_session_owner_conflicts(&source, &agent_label);
        let foreground_takeover_allowed = owner_conflicts
            && self.foreground_agent_confirms_hook_authority_takeover(
                &source,
                &agent_label,
                &session_ref,
            );
        if owner_conflicts && !foreground_takeover_allowed {
            return None;
        }
        let session_ref = session_ref.map(|session_ref| {
            if self.lifecycle_hook_report_replaces_persisted_session(
                &source,
                &agent_label,
                &session_ref,
            ) {
                session_ref
            } else {
                self.conflicting_same_owner_session_ref(&source, &agent_label, &session_ref, None)
                    .unwrap_or(session_ref)
            }
        });
        if self.live_full_lifecycle_hook_authority_conflicts_with_session(
            &source,
            &agent_label,
            &session_ref,
        ) {
            return None;
        }
        if reanchor_sequence {
            self.hook_report_sequences.remove(&source);
        }
        if !self.accept_hook_report(&source, seq) {
            return None;
        }

        let previous_agent_label = self.effective_agent_label().map(str::to_string);
        let previous_known_agent = self.effective_known_agent();
        let previous_state = self.state;
        let previous_presentation = self.effective_presentation_for_state_at(previous_state, now);
        let previous_session = self.current_session_identity_for_persistence();
        self.reconcile_agent_name_owner(&agent_label, session_ref.as_ref());
        if foreground_takeover_allowed {
            self.suppress_current_full_lifecycle_hook_authority(
                FullLifecycleHookSuppressionReason::HookClear,
            );
        }
        if session_ref.is_some() || reanchor_sequence {
            if let Some(suppressed) = self.suppressed_full_lifecycle_hook_reports.remove(&source) {
                if let Some(suppressed_ref) = suppressed.session_ref {
                    self.remember_stale_full_lifecycle_hook_session(
                        source.clone(),
                        suppressed.agent_label,
                        suppressed_ref,
                    );
                }
            }
        }
        self.persisted_agent_session = None;
        self.hook_authority = Some(HookAuthority {
            source,
            agent_label,
            state,
            message,
            reported_at: now,
            session_ref,
        });
        let current_session = self.current_session_identity_for_persistence();
        let effective_state_change = self.recompute_effective_state(
            previous_agent_label,
            previous_known_agent,
            previous_state,
            previous_presentation,
            now,
        );
        if state == AgentState::Working && self.state == AgentState::Working {
            self.agent_process_acquisition_pending = false;
        }
        Some(TerminalStateMutation {
            effective_state_change,
            session_ref_changed: previous_session != current_session,
            agent_released: false,
        })
    }

    fn hook_authority_not_newer_than(&self, observed_at: Instant) -> bool {
        self.hook_authority
            .as_ref()
            .is_none_or(|authority| authority.reported_at <= observed_at)
    }

    fn fallback_not_older_than_hook(&self) -> bool {
        self.hook_authority.as_ref().is_none_or(|authority| {
            self.fallback_observed_at
                .is_some_and(|observed_at| authority.reported_at <= observed_at)
        })
    }

    fn hook_authority_conflicts_with_detected_agent(&self, detected_agent: Option<Agent>) -> bool {
        let Some(detected_agent) = detected_agent else {
            return false;
        };
        self.hook_authority.as_ref().is_some_and(|authority| {
            crate::detect::parse_agent_label(&authority.agent_label)
                .is_some_and(|hook_agent| hook_agent != detected_agent)
        })
    }

    fn should_ignore_detected_state_under_full_lifecycle_hook(
        &self,
        detected_agent: Option<Agent>,
        process_exited: bool,
    ) -> bool {
        self.live_full_lifecycle_hook_authority()
            && !process_exited
            && !self.hook_authority_conflicts_with_detected_agent(detected_agent)
    }

    fn persisted_agent_session_matches(&self, source: &str, agent: &str) -> bool {
        self.persisted_agent_session
            .as_ref()
            .is_some_and(|session| session.source == source && session.agent == agent)
    }

    fn suppress_current_full_lifecycle_hook_authority(
        &mut self,
        reason: FullLifecycleHookSuppressionReason,
    ) {
        if let Some((source, agent_label, session_ref)) =
            self.hook_authority.as_ref().and_then(|authority| {
                crate::detect::full_lifecycle_hook_authority(
                    &authority.source,
                    &authority.agent_label,
                )
                .then(|| {
                    (
                        authority.source.clone(),
                        authority.agent_label.clone(),
                        authority.session_ref.clone(),
                    )
                })
            })
        {
            self.suppress_full_lifecycle_hook_report_with_session_ref(
                source,
                agent_label,
                session_ref,
                reason,
                Instant::now(),
            );
        }
    }

    fn suppress_full_lifecycle_hook_report(
        &mut self,
        source: &str,
        agent_label: &str,
        reason: FullLifecycleHookSuppressionReason,
    ) {
        if crate::detect::full_lifecycle_hook_authority(source, agent_label) {
            let session_ref = self
                .hook_authority
                .as_ref()
                .and_then(|authority| authority.session_ref.clone());
            self.suppress_full_lifecycle_hook_report_with_session_ref(
                source.to_string(),
                agent_label.to_string(),
                session_ref,
                reason,
                Instant::now(),
            );
        }
    }

    fn suppress_full_lifecycle_hook_report_with_session_ref(
        &mut self,
        source: String,
        agent_label: String,
        session_ref: Option<crate::agent_resume::AgentSessionRef>,
        reason: FullLifecycleHookSuppressionReason,
        observed_at: Instant,
    ) {
        self.suppressed_full_lifecycle_hook_reports.insert(
            source,
            SuppressedFullLifecycleHookReport {
                agent_label,
                session_ref,
                observed_at,
                reason,
                replacement_session_ref: None,
                pending_replacement_report: None,
            },
        );
    }

    fn route_full_lifecycle_hook_report(
        &mut self,
        source: &str,
        agent_label: &str,
        state: AgentState,
        message: Option<&str>,
        session_ref: &Option<crate::agent_resume::AgentSessionRef>,
        seq: Option<u64>,
        reported_at: Instant,
    ) -> FullLifecycleHookReportRoute {
        if !crate::detect::full_lifecycle_hook_authority(source, agent_label) {
            return FullLifecycleHookReportRoute::Accept {
                reanchor_sequence: false,
            };
        }
        if self.full_lifecycle_hook_report_matches_stale_session(source, agent_label, session_ref) {
            return FullLifecycleHookReportRoute::Ignore;
        }

        let known_agent = crate::detect::parse_agent_label(agent_label);
        let process_present = known_agent.is_some()
            && self.detected_agent == known_agent
            && self.recent_agent_process_exit.is_none();
        let anchored_session_ref = self
            .hook_authority
            .as_ref()
            .filter(|authority| authority.source == source && authority.agent_label == agent_label)
            .and_then(|authority| authority.session_ref.as_ref())
            .or_else(|| {
                self.persisted_agent_session
                    .as_ref()
                    .filter(|session| session.source == source && session.agent == agent_label)
                    .map(|session| &session.session_ref)
            });
        let session_anchored = anchored_session_ref.is_some_and(|anchored| {
            session_ref
                .as_ref()
                .is_none_or(|incoming| incoming == anchored)
        });
        let opencode_cross_talk = (source, agent_label) == ("herdr:opencode", "opencode")
            && process_present
            && anchored_session_ref
                .zip(session_ref.as_ref())
                .is_some_and(|(anchored, incoming)| anchored != incoming);
        if opencode_cross_talk {
            return FullLifecycleHookReportRoute::Ignore;
        }
        if let Some(suppressed) = self.suppressed_full_lifecycle_hook_reports.get(source) {
            if suppressed.agent_label != agent_label {
                return FullLifecycleHookReportRoute::Ignore;
            }
            if suppressed.reason == FullLifecycleHookSuppressionReason::HookClear {
                let reanchor_sequence = matches!(
                    (&suppressed.session_ref, session_ref),
                    (Some(previous), Some(incoming)) if previous != incoming
                );
                return if reanchor_sequence {
                    FullLifecycleHookReportRoute::Accept {
                        reanchor_sequence: true,
                    }
                } else {
                    FullLifecycleHookReportRoute::Ignore
                };
            }
        }

        if process_present
            && session_anchored
            && !self
                .suppressed_full_lifecycle_hook_reports
                .contains_key(source)
        {
            return FullLifecycleHookReportRoute::Accept {
                reanchor_sequence: self
                    .full_lifecycle_hook_report_has_fresh_session_after_stale_session(
                        source,
                        agent_label,
                        session_ref,
                    ),
            };
        }

        let Some(session_ref) = session_ref.clone() else {
            return FullLifecycleHookReportRoute::Ignore;
        };
        let Some(seq) = seq else {
            return FullLifecycleHookReportRoute::Ignore;
        };
        if self
            .hook_report_sequences
            .get(source)
            .is_some_and(|previous| seq <= *previous)
        {
            return FullLifecycleHookReportRoute::Ignore;
        }

        let previous_session_ref = self
            .persisted_agent_session
            .as_ref()
            .filter(|session| session.source == source && session.agent == agent_label)
            .map(|session| session.session_ref.clone());
        let suppressed = self
            .suppressed_full_lifecycle_hook_reports
            .entry(source.to_string())
            .or_insert_with(|| SuppressedFullLifecycleHookReport {
                agent_label: agent_label.to_string(),
                session_ref: previous_session_ref,
                observed_at: reported_at,
                reason: FullLifecycleHookSuppressionReason::ProcessExit,
                replacement_session_ref: None,
                pending_replacement_report: None,
            });
        let replace_pending = suppressed
            .pending_replacement_report
            .as_ref()
            .is_none_or(|pending| seq > pending.seq);
        if replace_pending {
            suppressed.pending_replacement_report = Some(PendingFullLifecycleHookReport {
                authority: HookAuthority {
                    source: source.to_string(),
                    agent_label: agent_label.to_string(),
                    state,
                    message: message.map(str::to_string),
                    reported_at,
                    session_ref: Some(session_ref),
                },
                seq,
            });
        }
        FullLifecycleHookReportRoute::Ignore
    }

    fn full_lifecycle_hook_report_matches_stale_session(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &Option<crate::agent_resume::AgentSessionRef>,
    ) -> bool {
        if !crate::detect::full_lifecycle_hook_authority(source, agent_label) {
            return false;
        }
        self.stale_full_lifecycle_hook_sessions
            .get(source)
            .is_some_and(|stale_sessions| {
                session_ref.as_ref().is_some_and(|incoming_ref| {
                    stale_sessions.iter().any(|stale| {
                        stale.agent_label == agent_label && incoming_ref == &stale.session_ref
                    })
                })
            })
    }

    fn full_lifecycle_hook_report_has_fresh_session_after_stale_session(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &Option<crate::agent_resume::AgentSessionRef>,
    ) -> bool {
        if !crate::detect::full_lifecycle_hook_authority(source, agent_label) {
            return false;
        }
        self.stale_full_lifecycle_hook_sessions
            .get(source)
            .is_some_and(|stale_sessions| {
                stale_sessions
                    .iter()
                    .any(|stale| stale.agent_label == agent_label)
                    && session_ref.as_ref().is_some_and(|incoming_ref| {
                        stale_sessions.iter().all(|stale| {
                            stale.agent_label != agent_label || incoming_ref != &stale.session_ref
                        })
                    })
            })
    }

    fn live_full_lifecycle_hook_authority_conflicts_with_session(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &Option<crate::agent_resume::AgentSessionRef>,
    ) -> bool {
        let Some(authority) = self.hook_authority.as_ref() else {
            return false;
        };
        if !crate::detect::full_lifecycle_hook_authority(&authority.source, &authority.agent_label)
        {
            return false;
        }
        if authority.source != source || authority.agent_label != agent_label {
            return false;
        }
        authority
            .session_ref
            .as_ref()
            .zip(session_ref.as_ref())
            .is_some_and(|(current, incoming)| current != incoming)
    }

    fn same_owner_full_lifecycle_hook_authority_session_ref(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &crate::agent_resume::AgentSessionRef,
    ) -> Option<crate::agent_resume::AgentSessionRef> {
        let authority = self.hook_authority.as_ref()?;
        if !crate::detect::full_lifecycle_hook_authority(&authority.source, &authority.agent_label)
            || authority.source != source
            || authority.agent_label != agent_label
        {
            return None;
        }
        authority
            .session_ref
            .as_ref()
            .filter(|current| *current != session_ref)
            .cloned()
    }

    fn clear_full_lifecycle_hook_suppression_for_detected_agent(
        &mut self,
        previous_detected_agent: Option<Agent>,
        detected_agent: Option<Agent>,
    ) {
        let Some(detected_agent) = detected_agent else {
            return;
        };
        if previous_detected_agent == Some(detected_agent) {
            return;
        }
        let detected_label = crate::detect::agent_label(detected_agent);
        let mut stale_sessions = Vec::new();
        let mut validated_replacement_sessions = Vec::new();
        self.suppressed_full_lifecycle_hook_reports
            .retain(|source, suppressed| {
                let should_clear = crate::detect::parse_agent_label(&suppressed.agent_label)
                    == Some(detected_agent);
                if !should_clear {
                    return true;
                }
                if suppressed.reason == FullLifecycleHookSuppressionReason::ProcessExit {
                    if let Some(session_ref) = suppressed.replacement_session_ref.take() {
                        if let Some(exited_session_ref) = suppressed
                            .session_ref
                            .as_ref()
                            .filter(|exited_session_ref| *exited_session_ref != &session_ref)
                            .cloned()
                        {
                            stale_sessions.push((
                                source.clone(),
                                StaleFullLifecycleHookSession {
                                    agent_label: suppressed.agent_label.clone(),
                                    session_ref: exited_session_ref,
                                },
                            ));
                        }
                        let session_start_seq = self.hook_report_sequences.get(source).copied();
                        let pending =
                            suppressed
                                .pending_replacement_report
                                .take()
                                .filter(|pending| {
                                    pending.authority.session_ref.as_ref() == Some(&session_ref)
                                        && session_start_seq.is_none_or(|seq| pending.seq > seq)
                                });
                        validated_replacement_sessions.push((
                            source.clone(),
                            suppressed.agent_label.clone(),
                            session_ref,
                            pending,
                        ));
                        return false;
                    }
                    return true;
                }
                if let Some(session_ref) = suppressed.session_ref.clone() {
                    stale_sessions.push((
                        source.clone(),
                        StaleFullLifecycleHookSession {
                            agent_label: suppressed.agent_label.clone(),
                            session_ref,
                        },
                    ));
                }
                false
            });
        for (source, stale_session) in stale_sessions {
            self.remember_stale_full_lifecycle_hook_session(
                source,
                stale_session.agent_label,
                stale_session.session_ref,
            );
        }
        self.hook_report_sequences.retain(|source, _| {
            validated_replacement_sessions
                .iter()
                .any(|(validated_source, _, _, _)| validated_source == source)
                || !crate::detect::full_lifecycle_hook_authority(source, detected_label)
        });
        for (source, agent_label, session_ref, pending) in validated_replacement_sessions {
            self.forget_stale_full_lifecycle_hook_session(&source, &agent_label, &session_ref);
            self.reconcile_agent_name_owner(&agent_label, Some(&session_ref));
            let session = crate::agent_resume::PersistedAgentSession {
                source: source.clone(),
                agent: agent_label,
                session_ref,
                transcript_path: None,
            };
            self.persisted_agent_session = Some(self.attach_transcript_path(session));
            if let Some(pending) = pending {
                self.hook_report_sequences.insert(source, pending.seq);
                self.hook_authority = Some(pending.authority);
            }
        }
    }

    fn remember_stale_full_lifecycle_hook_session(
        &mut self,
        source: String,
        agent_label: String,
        session_ref: crate::agent_resume::AgentSessionRef,
    ) {
        let stale_session = StaleFullLifecycleHookSession {
            agent_label,
            session_ref,
        };
        let source_stale_sessions = self
            .stale_full_lifecycle_hook_sessions
            .entry(source)
            .or_default();
        if !source_stale_sessions
            .iter()
            .any(|existing| existing == &stale_session)
        {
            source_stale_sessions.push(stale_session);
        }
    }

    fn forget_stale_full_lifecycle_hook_session(
        &mut self,
        source: &str,
        agent_label: &str,
        session_ref: &crate::agent_resume::AgentSessionRef,
    ) {
        let remove_source = self
            .stale_full_lifecycle_hook_sessions
            .get_mut(source)
            .is_some_and(|stale_sessions| {
                stale_sessions.retain(|stale| {
                    stale.agent_label != agent_label || &stale.session_ref != session_ref
                });
                stale_sessions.is_empty()
            });
        if remove_source {
            self.stale_full_lifecycle_hook_sessions.remove(source);
        }
    }

    fn detected_state_observed_before_release_suppression(
        &self,
        detected_agent: Option<Agent>,
        observed_at: Instant,
    ) -> bool {
        let Some(detected_agent) = detected_agent else {
            return false;
        };
        self.suppressed_full_lifecycle_hook_reports
            .values()
            .any(|suppressed| {
                crate::detect::parse_agent_label(&suppressed.agent_label) == Some(detected_agent)
                    && observed_at <= suppressed.observed_at
            })
    }

    fn current_session_identity_for_persistence(
        &self,
    ) -> Option<(
        String,
        String,
        crate::agent_resume::AgentSessionRefKind,
        String,
    )> {
        if let Some(authority) = self.hook_authority.as_ref() {
            if let Some(session_ref) = authority.session_ref.as_ref() {
                return Some((
                    authority.source.clone(),
                    authority.agent_label.clone(),
                    session_ref.kind,
                    session_ref.value.clone(),
                ));
            }
        }
        self.persisted_agent_session.as_ref().map(|session| {
            (
                session.source.clone(),
                session.agent.clone(),
                session.session_ref.kind,
                session.session_ref.value.clone(),
            )
        })
    }

    fn current_session_owner_conflicts(&self, source: &str, agent_label: &str) -> bool {
        self.current_session_identity_for_persistence().is_some_and(
            |(current_source, current_agent, _, _)| {
                current_source != source || current_agent != agent_label
            },
        )
    }

    fn conflicting_same_owner_session_ref(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &crate::agent_resume::AgentSessionRef,
        session_start_source: Option<&str>,
    ) -> Option<crate::agent_resume::AgentSessionRef> {
        self.current_session_identity_for_persistence().and_then(
            |(current_source, current_agent, current_kind, current_value)| {
                (current_source == source
                    && current_agent == agent_label
                    && current_kind == crate::agent_resume::AgentSessionRefKind::Id
                    && session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
                    && current_value != session_ref.value
                    && !Self::session_report_allows_session_replacement(
                        source,
                        agent_label,
                        session_start_source,
                    ))
                .then_some(crate::agent_resume::AgentSessionRef {
                    kind: current_kind,
                    value: current_value,
                })
            },
        )
    }

    fn lifecycle_hook_report_replaces_persisted_session(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &crate::agent_resume::AgentSessionRef,
    ) -> bool {
        self.hook_authority.is_none()
            && (source, agent_label) == ("herdr:mastracode", "mastracode")
            && self
                .persisted_agent_session
                .as_ref()
                .is_some_and(|session| {
                    session.source == source
                        && session.agent == agent_label
                        && session.session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
                        && session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
                        && session.session_ref.value != session_ref.value
                })
    }

    fn session_report_allows_session_replacement(
        source: &str,
        agent_label: &str,
        session_start_source: Option<&str>,
    ) -> bool {
        matches!(
            (source, agent_label, session_start_source),
            (
                "herdr:claude",
                "claude",
                Some("clear" | "resume" | "compact")
            ) | (
                "herdr:codex",
                "codex",
                Some("startup" | "clear" | "resume" | "compact")
            ) | ("herdr:mastracode", "mastracode", Some("startup"))
                | ("herdr:hermes", "hermes", Some("startup" | "new" | "resume"))
                | ("herdr:opencode", "opencode", Some("select"))
                | ("herdr:pi", "pi", Some("new" | "resume" | "fork"))
                | ("herdr:grok", "grok", Some("new"))
                | (
                    "herdr:omp",
                    "omp",
                    Some("startup" | "new" | "resume" | "fork")
                )
                | (
                    "herdr:qwen",
                    "qwen",
                    Some("startup" | "clear" | "resume" | "compact" | "branch")
                )
                | ("herdr:antigravity_cli", "agy", None)
        )
    }

    fn session_start_source_is_recognized(session_start_source: Option<&str>) -> bool {
        matches!(
            session_start_source,
            Some("startup" | "clear" | "resume" | "compact" | "new" | "fork" | "select")
        )
    }

    fn is_unsequenced_opencode_selection(
        source: &str,
        agent_label: &str,
        session_start_source: Option<&str>,
        seq: Option<u64>,
    ) -> bool {
        (source, agent_label, session_start_source, seq)
            == ("herdr:opencode", "opencode", Some("select"), None)
    }

    pub fn set_persisted_agent_session(
        &mut self,
        session: crate::agent_resume::PersistedAgentSession,
    ) {
        self.persisted_agent_session = Some(session);
    }

    pub fn set_managed_agent_launch_session(
        &mut self,
        session: crate::agent_resume::PersistedAgentSession,
    ) {
        self.persisted_agent_session = Some(session.clone());
        self.managed_agent_launch_session = Some(session);
    }

    pub fn set_agent_session_ref(
        &mut self,
        source: String,
        agent_label: String,
        session_ref: Option<crate::agent_resume::AgentSessionRef>,
        seq: Option<u64>,
    ) -> Option<TerminalStateMutation> {
        self.set_agent_session_ref_for_session_start(source, agent_label, session_ref, seq, None)
    }

    /// Fork (session binding): [`Self::set_agent_session_ref_for_session_start`]
    /// and whether the setter accepted and bound the report (its accept
    /// path ran), never inferred from the session the pane names after it.
    pub fn report_session_start(
        &mut self,
        source: String,
        agent_label: String,
        session_ref: Option<crate::agent_resume::AgentSessionRef>,
        seq: Option<u64>,
        session_start_source: Option<String>,
    ) -> (Option<TerminalStateMutation>, bool) {
        let before = self.session_report_accepts;
        let mutation = self.set_agent_session_ref_for_session_start(
            source,
            agent_label,
            session_ref,
            seq,
            session_start_source,
        );
        (mutation, self.session_report_accepts != before)
    }

    pub fn set_agent_session_ref_for_session_start(
        &mut self,
        source: String,
        agent_label: String,
        session_ref: Option<crate::agent_resume::AgentSessionRef>,
        seq: Option<u64>,
        session_start_source: Option<String>,
    ) -> Option<TerminalStateMutation> {
        let session_ref = session_ref?;
        let known_agent = crate::detect::parse_agent_label(&agent_label);
        let process_present = known_agent.is_some()
            && self.detected_agent == known_agent
            && self.recent_agent_process_exit.is_none();
        let full_lifecycle_source =
            crate::detect::full_lifecycle_hook_authority(&source, &agent_label);
        let generation_gated = self
            .suppressed_full_lifecycle_hook_reports
            .get(&source)
            .is_some_and(|suppressed| {
                suppressed.agent_label == agent_label
                    && suppressed.reason != FullLifecycleHookSuppressionReason::HookClear
            });
        let session_anchored = self.hook_authority.as_ref().is_some_and(|authority| {
            authority.source == source
                && authority.agent_label == agent_label
                && authority.session_ref.is_some()
        }) || self.persisted_agent_session_matches(&source, &agent_label);
        let unsequenced_selection = Self::is_unsequenced_opencode_selection(
            &source,
            &agent_label,
            session_start_source.as_deref(),
            seq,
        );
        let selection_can_reconcile = unsequenced_selection && process_present;
        if selection_can_reconcile {
            self.suppressed_full_lifecycle_hook_reports.remove(&source);
        } else if full_lifecycle_source && unsequenced_selection {
            let previous_session_ref = self
                .hook_authority
                .as_ref()
                .filter(|authority| {
                    authority.source == source && authority.agent_label == agent_label
                })
                .and_then(|authority| authority.session_ref.clone())
                .or_else(|| {
                    self.persisted_agent_session
                        .as_ref()
                        .filter(|session| session.source == source && session.agent == agent_label)
                        .map(|session| session.session_ref.clone())
                });
            let suppressed = self
                .suppressed_full_lifecycle_hook_reports
                .entry(source)
                .or_insert_with(|| SuppressedFullLifecycleHookReport {
                    agent_label,
                    session_ref: previous_session_ref,
                    observed_at: Instant::now(),
                    reason: FullLifecycleHookSuppressionReason::ProcessExit,
                    replacement_session_ref: None,
                    pending_replacement_report: None,
                });
            suppressed.replacement_session_ref = Some(session_ref);
            suppressed.pending_replacement_report = None;
            return None;
        }
        if full_lifecycle_source
            && !selection_can_reconcile
            && (!process_present || generation_gated || !session_anchored)
        {
            if !Self::session_start_source_is_recognized(session_start_source.as_deref()) {
                return None;
            }
            let seq = seq?;
            if self
                .hook_report_sequences
                .get(&source)
                .is_some_and(|previous| seq <= *previous)
            {
                return None;
            }

            let previous_agent_label = self.effective_agent_label().map(str::to_string);
            let previous_known_agent = self.effective_known_agent();
            let previous_state = self.state;
            let now = Instant::now();
            let previous_presentation =
                self.effective_presentation_for_state_at(previous_state, now);
            let previous_session = self.current_session_identity_for_persistence();
            let suppressed = self
                .suppressed_full_lifecycle_hook_reports
                .entry(source.clone())
                .or_insert_with(|| SuppressedFullLifecycleHookReport {
                    agent_label: agent_label.clone(),
                    session_ref: None,
                    observed_at: now,
                    reason: FullLifecycleHookSuppressionReason::ProcessExit,
                    replacement_session_ref: None,
                    pending_replacement_report: None,
                });
            if suppressed.replacement_session_ref.as_ref() != Some(&session_ref) {
                if suppressed
                    .pending_replacement_report
                    .as_ref()
                    .is_some_and(|pending| {
                        pending.authority.session_ref.as_ref() != Some(&session_ref)
                    })
                {
                    suppressed.pending_replacement_report = None;
                }
                suppressed.replacement_session_ref = Some(session_ref);
            }
            self.hook_report_sequences.insert(source.clone(), seq);

            if process_present {
                self.clear_full_lifecycle_hook_suppression_for_detected_agent(None, known_agent);
                // Fork (session binding): the replacement report is bound.
                self.session_report_accepts = self.session_report_accepts.wrapping_add(1);
                let current_session = self.current_session_identity_for_persistence();
                return Some(TerminalStateMutation {
                    effective_state_change: self.recompute_effective_state(
                        previous_agent_label,
                        previous_known_agent,
                        previous_state,
                        previous_presentation,
                        now,
                    ),
                    session_ref_changed: previous_session != current_session,
                    agent_released: false,
                });
            }
            return None;
        }
        if !unsequenced_selection && !self.accept_hook_report(&source, seq) {
            return None;
        }
        if self.known_agent_label_conflicts_with_detected_agent(&agent_label) {
            return None;
        }
        let session_replacement_allowed = Self::session_report_allows_session_replacement(
            &source,
            &agent_label,
            session_start_source.as_deref(),
        );
        let replacing_identity_only_session =
            crate::detect::session_identity_only_integration(&source, &agent_label)
                && session_replacement_allowed
                && self.current_session_identity_for_persistence().is_some_and(
                    |(current_source, current_agent, current_kind, current_value)| {
                        current_source == source
                            && current_agent == agent_label
                            && current_kind == crate::agent_resume::AgentSessionRefKind::Id
                            && session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
                            && current_value != session_ref.value
                    },
                );
        if replacing_identity_only_session && !process_present {
            return None;
        }
        let owner_conflicts = self.current_session_owner_conflicts(&source, &agent_label);
        let foreground_takeover_allowed = owner_conflicts
            && self.foreground_agent_confirms_different_owner_takeover(
                &source,
                &agent_label,
                &session_ref,
                session_start_source.as_deref(),
            );
        if owner_conflicts && !foreground_takeover_allowed {
            return None;
        }
        if self
            .conflicting_same_owner_session_ref(
                &source,
                &agent_label,
                &session_ref,
                session_start_source.as_deref(),
            )
            .is_some()
        {
            return None;
        }
        let replaced_hook_session = self.same_owner_full_lifecycle_hook_authority_session_ref(
            &source,
            &agent_label,
            &session_ref,
        );
        if replaced_hook_session.is_some() && !session_replacement_allowed {
            return None;
        }

        let now = Instant::now();
        let previous_agent_label = self.effective_agent_label().map(str::to_string);
        let previous_known_agent = self.effective_known_agent();
        let previous_state = self.state;
        let previous_presentation = self.effective_presentation_for_state_at(previous_state, now);
        let previous_session = self.current_session_identity_for_persistence();
        if session_replacement_allowed || foreground_takeover_allowed {
            self.forget_stale_full_lifecycle_hook_session(&source, &agent_label, &session_ref);
        }
        if let Some(replaced_hook_session) = replaced_hook_session {
            self.remember_stale_full_lifecycle_hook_session(
                source.clone(),
                agent_label.clone(),
                replaced_hook_session,
            );
            self.hook_authority = None;
        } else if foreground_takeover_allowed {
            self.suppress_current_full_lifecycle_hook_authority(
                FullLifecycleHookSuppressionReason::HookClear,
            );
            self.hook_authority = None;
        }
        self.reconcile_agent_name_owner(&agent_label, Some(&session_ref));
        let persisted_session = crate::agent_resume::PersistedAgentSession {
            source,
            agent: agent_label,
            session_ref,
            transcript_path: None,
        };
        // The launch session may carry a transcript path (activate from
        // suspend); the hook report never does, so compare identity only.
        if self
            .managed_agent_launch_session
            .as_ref()
            .is_some_and(|session| session.same_session(&persisted_session))
        {
            self.managed_agent_launch_session = None;
        }
        self.persisted_agent_session = Some(persisted_session);
        // Fork (session binding): the report was accepted and bound.
        self.session_report_accepts = self.session_report_accepts.wrapping_add(1);
        let current_session = self.current_session_identity_for_persistence();
        if previous_session.is_some() && previous_session != current_session {
            // Rebinding can expose a cached Working screen; only a fresh report ends acquisition.
            self.agent_process_acquisition_pending = true;
        }
        Some(TerminalStateMutation {
            effective_state_change: self.recompute_effective_state(
                previous_agent_label,
                previous_known_agent,
                previous_state,
                previous_presentation,
                now,
            ),
            session_ref_changed: previous_session != current_session,
            agent_released: false,
        })
    }

    fn known_agent_label_conflicts_with_detected_agent(&self, agent_label: &str) -> bool {
        let Some(detected_agent) = self.detected_agent else {
            return false;
        };
        crate::detect::parse_agent_label(agent_label)
            .is_some_and(|hook_agent| hook_agent != detected_agent)
    }

    fn foreground_agent_confirms_different_owner_takeover(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &crate::agent_resume::AgentSessionRef,
        session_start_source: Option<&str>,
    ) -> bool {
        (source, agent_label) != ("herdr:grok", "grok")
            && Self::session_start_source_is_recognized(session_start_source)
            && self.foreground_agent_confirms_session_owner(source, agent_label, session_ref)
    }

    fn foreground_agent_confirms_hook_authority_takeover(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &Option<crate::agent_resume::AgentSessionRef>,
    ) -> bool {
        session_ref.as_ref().is_some_and(|session_ref| {
            self.foreground_agent_confirms_session_owner(source, agent_label, session_ref)
        })
    }

    fn foreground_agent_confirms_session_owner(
        &self,
        source: &str,
        agent_label: &str,
        session_ref: &crate::agent_resume::AgentSessionRef,
    ) -> bool {
        let Some(detected_agent) = self.detected_agent else {
            return false;
        };
        crate::detect::parse_agent_label(agent_label) == Some(detected_agent)
            && crate::agent_resume::plan(source, agent_label, session_ref).is_some()
    }

    fn accept_hook_report(&mut self, source: &str, seq: Option<u64>) -> bool {
        if !self.hook_report_is_newer(source, seq) {
            return false;
        }
        if let Some(seq) = seq {
            self.hook_report_sequences.insert(source.to_string(), seq);
        }
        true
    }

    #[cfg(test)]
    pub fn clear_hook_authority(
        &mut self,
        source: Option<&str>,
        seq: Option<u64>,
    ) -> Option<EffectiveStateChange> {
        self.clear_hook_authority_with_mutation(source, seq)
            .and_then(|mutation| mutation.effective_state_change)
    }

    pub fn clear_hook_authority_with_mutation(
        &mut self,
        source: Option<&str>,
        seq: Option<u64>,
    ) -> Option<TerminalStateMutation> {
        let sequence_source = source.map(str::to_string).or_else(|| {
            self.hook_authority
                .as_ref()
                .map(|authority| authority.source.clone())
        });
        let should_clear = self
            .hook_authority
            .as_ref()
            .is_some_and(|authority| source.is_none_or(|source| authority.source == source));
        if !should_clear {
            return None;
        }
        if let Some(source) = sequence_source.as_deref() {
            if !self.accept_hook_report(source, seq) {
                return None;
            }
        }

        let now = Instant::now();
        let previous_agent_label = self.effective_agent_label().map(str::to_string);
        let previous_known_agent = self.effective_known_agent();
        let previous_state = self.state;
        let previous_presentation = self.effective_presentation_for_state_at(previous_state, now);
        let previous_session = self.current_session_identity_for_persistence();
        self.suppress_current_full_lifecycle_hook_authority(
            FullLifecycleHookSuppressionReason::HookClear,
        );
        if let Some(authority) = self.hook_authority.take() {
            self.forget_reported_resume_of(&authority.source, &authority.agent_label);
        }
        self.persisted_agent_session = None;
        Some(TerminalStateMutation {
            effective_state_change: self.recompute_effective_state(
                previous_agent_label,
                previous_known_agent,
                previous_state,
                previous_presentation,
                now,
            ),
            session_ref_changed: previous_session.is_some(),
            agent_released: false,
        })
    }

    pub fn release_agent_with_mutation(
        &mut self,
        source: &str,
        agent_label: &str,
        seq: Option<u64>,
    ) -> Option<TerminalStateMutation> {
        if self.hook_authority.as_ref().is_some_and(|authority| {
            authority.agent_label != agent_label || authority.source != source
        }) {
            return None;
        }

        let matches_current_agent = self.effective_agent_label() == Some(agent_label);
        let matches_persisted_session = self.persisted_agent_session_matches(source, agent_label);
        if !matches_current_agent && !matches_persisted_session {
            return None;
        }
        if !self.accept_hook_report(source, seq) {
            return None;
        }
        let preserve_foreign_persisted_session = self
            .persisted_agent_session
            .as_ref()
            .is_some_and(|session| session.source != source || session.agent != agent_label);
        let process_owns_agent =
            crate::detect::parse_agent_label(agent_label).is_some_and(|agent| {
                self.detected_agent == Some(agent) && self.recent_agent_process_exit.is_none()
            });

        let now = Instant::now();
        let previous_agent_label = self.effective_agent_label().map(str::to_string);
        let previous_known_agent = self.effective_known_agent();
        let previous_state = self.state;
        let previous_presentation = self.effective_presentation_for_state_at(previous_state, now);
        let previous_session = self.current_session_identity_for_persistence();
        self.suppress_full_lifecycle_hook_report(
            source,
            agent_label,
            FullLifecycleHookSuppressionReason::HookClear,
        );
        if !process_owns_agent {
            self.detected_agent = None;
            self.fallback_state = AgentState::Unknown;
            self.fallback_visible_blocker = false;
            self.fallback_observed_at = None;
            // A parked agent's name stays with the suspended record.
            if self.suspended_agent.is_none() {
                self.clear_agent_name();
            }
        }
        self.hook_authority = None;
        self.forget_reported_resume_of(source, agent_label);
        if !preserve_foreign_persisted_session {
            self.persisted_agent_session = None;
        }
        self.forget_subagents();
        // The old agent's turn hooks describe nothing that runs here now.
        self.turn.clear_hook_marks();
        let current_session = self.current_session_identity_for_persistence();
        Some(TerminalStateMutation {
            effective_state_change: self.recompute_effective_state(
                previous_agent_label,
                previous_known_agent,
                previous_state,
                previous_presentation,
                now,
            ),
            session_ref_changed: previous_session != current_session,
            agent_released: !process_owns_agent,
        })
    }

    /// A reporter that Herdr cannot also identify by process holds this pane,
    /// so only the pane returning to its shell can tell Herdr it exited.
    pub fn self_reported_agent_active(&self) -> bool {
        self.hook_authority.as_ref().is_some_and(|authority| {
            crate::detect::parse_agent_label(&authority.agent_label).is_none()
        })
    }

    /// `observed_at` is when the idle shell was seen; a claim made after that
    /// belongs to a newer agent and must survive the delayed signal.
    pub fn clear_self_reported_agent(
        &mut self,
        observed_at: Instant,
    ) -> Option<TerminalStateMutation> {
        if !self.self_reported_agent_active() || !self.hook_authority_not_newer_than(observed_at) {
            return None;
        }
        let now = Instant::now();
        let previous_agent_label = self.effective_agent_label().map(str::to_string);
        let previous_known_agent = self.effective_known_agent();
        let previous_state = self.state;
        let previous_presentation = self.effective_presentation_for_state_at(previous_state, now);
        let previous_session = self.current_session_identity_for_persistence();
        self.hook_authority = None;
        self.set_reported_resume(None);
        self.detected_agent = None;
        self.fallback_state = AgentState::Unknown;
        self.fallback_visible_blocker = false;
        self.fallback_observed_at = None;
        self.clear_agent_name();
        let current_session = self.current_session_identity_for_persistence();
        Some(TerminalStateMutation {
            effective_state_change: self.recompute_effective_state(
                previous_agent_label,
                previous_known_agent,
                previous_state,
                previous_presentation,
                now,
            ),
            session_ref_changed: previous_session != current_session,
            agent_released: true,
        })
    }

    pub fn session_ref_is_current(
        &self,
        session_ref: &crate::agent_resume::AgentSessionRef,
    ) -> bool {
        self.current_session_identity_for_persistence()
            .is_some_and(|(_, _, kind, value)| {
                kind == session_ref.kind && value == session_ref.value
            })
    }

    /// A reporter may own the resume command when it holds the pane, or when it
    /// is an agent Herdr currently sees running there and can therefore see exit.
    pub fn can_record_reported_resume(&self, source: &str, agent_label: &str) -> bool {
        match self.hook_authority.as_ref() {
            Some(authority) => authority.source == source && authority.agent_label == agent_label,
            None => {
                self.recent_agent_process_exit.is_none()
                    && self.detected_agent.is_some()
                    && crate::detect::parse_agent_label(agent_label) == self.detected_agent
            }
        }
    }

    /// Same ordering rule as lifecycle reports, evaluated before the report is
    /// applied so a duplicate cannot pass as the report that was just accepted.
    pub fn hook_report_is_newer(&self, source: &str, seq: Option<u64>) -> bool {
        let last_seq = self.hook_report_sequences.get(source).copied();
        match seq {
            Some(seq) => last_seq.is_none_or(|last| seq > last),
            None => last_seq.is_none(),
        }
    }

    /// Callers must first check `hook_report_is_newer` against the state
    /// before the carrying report was applied.
    pub fn record_reported_resume(
        &mut self,
        source: &str,
        agent_label: &str,
        seq: Option<u64>,
        argv: Vec<String>,
    ) -> bool {
        if !self.can_record_reported_resume(source, agent_label) {
            return false;
        }
        if let Some(seq) = seq {
            let last = self
                .hook_report_sequences
                .entry(source.to_string())
                .or_insert(seq);
            *last = (*last).max(seq);
        }
        let resume = crate::agent_resume::ReportedAgentResume {
            source: source.to_string(),
            agent: agent_label.to_string(),
            argv,
        };
        if self.reported_resume.as_ref() == Some(&resume) {
            return false;
        }
        self.set_reported_resume(Some(resume));
        true
    }

    pub fn reported_resume(&self) -> Option<&crate::agent_resume::ReportedAgentResume> {
        self.reported_resume.as_ref()
    }

    /// Changes whenever the stored resume command changes, so callers can
    /// persist removals as well as new commands.
    pub fn reported_resume_revision(&self) -> u64 {
        self.reported_resume_revision
    }

    /// Drops the command once a different agent holds the pane.
    pub fn reconcile_reported_resume(&mut self) {
        let Some(resume) = self.reported_resume.as_ref() else {
            return;
        };
        let other_authority = self.hook_authority.as_ref().is_some_and(|authority| {
            authority.source != resume.source || authority.agent_label != resume.agent
        });
        let other_process = self
            .detected_agent
            .is_some_and(|agent| crate::detect::agent_label(agent) != resume.agent);
        if other_authority || other_process {
            self.set_reported_resume(None);
        }
    }

    pub fn restore_reported_resume(&mut self, resume: crate::agent_resume::ReportedAgentResume) {
        self.set_reported_resume(Some(resume));
    }

    fn set_reported_resume(&mut self, resume: Option<crate::agent_resume::ReportedAgentResume>) {
        if self.reported_resume != resume {
            self.reported_resume = resume;
            self.reported_resume_revision += 1;
        }
    }

    fn forget_reported_resume_of(&mut self, source: &str, agent_label: &str) {
        if self
            .reported_resume
            .as_ref()
            .is_some_and(|resume| resume.source == source && resume.agent == agent_label)
        {
            self.set_reported_resume(None);
        }
    }

    fn hook_authority_is_effective(&self, authority: &HookAuthority) -> bool {
        !crate::detect::full_lifecycle_hook_authority(&authority.source, &authority.agent_label)
            || crate::detect::parse_agent_label(&authority.agent_label).is_none_or(|agent| {
                self.detected_agent == Some(agent) && self.recent_agent_process_exit.is_none()
            })
    }

    pub fn effective_agent_label(&self) -> Option<&str> {
        self.hook_authority
            .as_ref()
            .filter(|authority| self.hook_authority_is_effective(authority))
            .map(|authority| authority.agent_label.as_str())
            .or_else(|| {
                self.recent_agent_process_exit
                    .is_none()
                    .then(|| self.detected_agent.map(crate::detect::agent_label))
                    .flatten()
            })
    }

    pub fn effective_known_agent(&self) -> Option<Agent> {
        self.effective_agent_label()
            .and_then(crate::detect::parse_agent_label)
    }

    pub(crate) fn unchanged_effective_state_change_at(&self, now: Instant) -> EffectiveStateChange {
        let agent_label = self.effective_agent_label().map(str::to_string);
        let known_agent = self.effective_known_agent();
        let state = self.state;
        let presentation = self.effective_presentation_for_state_at(state, now);
        EffectiveStateChange {
            previous_agent_label: agent_label.clone(),
            previous_known_agent: known_agent,
            previous_state: state,
            previous_presentation: presentation.clone(),
            agent_label,
            known_agent,
            state,
            presentation,
        }
    }

    pub fn full_lifecycle_hook_authority_active(&self) -> bool {
        self.live_full_lifecycle_hook_authority()
    }

    fn visible_blocker_overrides_hook(&self) -> bool {
        if self.live_full_lifecycle_hook_authority() {
            return false;
        }
        self.fallback_visible_blocker
            && self.fallback_not_older_than_hook()
            && self.hook_authority.as_ref().is_some_and(|authority| {
                authority.state != AgentState::Blocked
                    && crate::detect::parse_agent_label(&authority.agent_label)
                        == self.detected_agent
            })
    }

    fn live_full_lifecycle_hook_authority(&self) -> bool {
        self.hook_authority.as_ref().is_some_and(|authority| {
            self.hook_authority_is_effective(authority)
                && crate::detect::full_lifecycle_hook_authority(
                    &authority.source,
                    &authority.agent_label,
                )
        })
    }

    pub fn set_manual_label(&mut self, label: String) {
        let label = label.trim().to_string();
        self.manual_label = (!label.is_empty()).then_some(label);
    }

    pub fn clear_manual_label(&mut self) {
        self.manual_label = None;
    }

    pub fn set_agent_name(&mut self, name: String) {
        self.agent_name = (!name.is_empty()).then_some(name);
        self.agent_name_owner = self.agent_name.as_ref().and_then(|_| {
            self.hook_authority
                .as_ref()
                .map(|authority| AgentNameOwner {
                    agent_label: authority.agent_label.clone(),
                    session_ref: authority.session_ref.clone(),
                })
                .or_else(|| {
                    self.persisted_agent_session
                        .as_ref()
                        .map(|session| AgentNameOwner {
                            agent_label: session.agent.clone(),
                            session_ref: Some(session.session_ref.clone()),
                        })
                })
                .or_else(|| {
                    self.effective_agent_label()
                        .map(|agent_label| AgentNameOwner {
                            agent_label: agent_label.to_string(),
                            session_ref: None,
                        })
                })
        });
    }

    pub fn begin_managed_agent(
        &mut self,
        name: String,
        kind: Agent,
        now: Instant,
        settle_delay: Duration,
        timeout: Duration,
    ) {
        self.codex_prompt_ready = false;
        self.set_agent_name(name);
        self.agent_process_acquisition_pending = true;
        self.agent_name_owner = Some(AgentNameOwner {
            agent_label: crate::detect::agent_label(kind).to_string(),
            session_ref: None,
        });
        self.managed_agent = Some(ManagedAgent {
            kind,
            phase: ManagedAgentPhase::Pending {
                ready_after: Some(now.checked_add(settle_delay).unwrap_or(now)),
                deadline: now.checked_add(timeout).unwrap_or(now),
                observed_expected: false,
            },
        });
    }

    pub fn managed_agent_launch_pending(&self) -> bool {
        self.suspended_agent.is_none()
            && self.managed_agent.is_some_and(|managed| {
                matches!(
                    managed.phase,
                    ManagedAgentPhase::Pending { .. } | ManagedAgentPhase::Blocked
                )
            })
    }

    pub fn managed_agent_interactive_ready(&self) -> bool {
        self.suspended_agent.is_none()
            && self
                .managed_agent
                .is_some_and(|managed| matches!(managed.phase, ManagedAgentPhase::Active))
    }

    pub fn observe_codex_prompt_ready(&mut self, ready: bool) -> Option<TerminalStateMutation> {
        if self.detected_agent != Some(Agent::Codex)
            || self.recent_agent_process_exit.is_some()
            || !self.managed_agent.is_some_and(|managed| {
                managed.kind == Agent::Codex && managed.phase != ManagedAgentPhase::Active
            })
            || self.codex_prompt_ready == ready
        {
            return None;
        }
        self.codex_prompt_ready = ready;
        Some(TerminalStateMutation::default())
    }

    pub fn managed_agent_kind(&self) -> Option<Agent> {
        if self.suspended_agent.is_some() {
            return None;
        }
        self.managed_agent.map(|managed| managed.kind)
    }

    pub fn next_managed_agent_deadline(&self) -> Option<Instant> {
        let ManagedAgentPhase::Pending {
            ready_after,
            deadline,
            ..
        } = self.managed_agent?.phase
        else {
            return None;
        };
        Some(ready_after.unwrap_or(deadline).min(deadline))
    }

    pub fn reconcile_managed_agent_at(&mut self, now: Instant, process_exited: bool) -> bool {
        let Some(managed) = self.managed_agent else {
            return false;
        };
        if self.suspended_agent.is_some() {
            // A parked agent is no longer a managed launch; the name stays
            // with the suspended record instead of the launch lifecycle.
            self.managed_agent = None;
            self.managed_agent_launch_session = None;
            return true;
        }
        let known_agent = self.effective_known_agent();
        let observed_expected = match managed.phase {
            ManagedAgentPhase::Pending {
                observed_expected, ..
            } => observed_expected || known_agent == Some(managed.kind),
            ManagedAgentPhase::Blocked | ManagedAgentPhase::Active => false,
        };
        let clear = process_exited
            || known_agent.is_some_and(|agent| agent != managed.kind)
            || matches!(managed.phase, ManagedAgentPhase::Pending { .. })
                && observed_expected
                && known_agent.is_none();
        if clear {
            self.clear_agent_name();
            return true;
        }
        if managed.phase == ManagedAgentPhase::Blocked {
            if known_agent == Some(managed.kind)
                && (self.state == AgentState::Idle
                    || managed.kind == Agent::Codex
                        && self.state == AgentState::Unknown
                        && self.codex_prompt_ready)
            {
                self.managed_agent = Some(ManagedAgent {
                    kind: managed.kind,
                    phase: ManagedAgentPhase::Active,
                });
                self.managed_agent_launch_session = None;
                return true;
            }
            return false;
        }
        if let ManagedAgentPhase::Pending {
            ready_after,
            deadline,
            observed_expected: previous_observed_expected,
        } = managed.phase
        {
            if known_agent == Some(managed.kind) && self.state == AgentState::Blocked {
                self.managed_agent = Some(ManagedAgent {
                    kind: managed.kind,
                    phase: ManagedAgentPhase::Blocked,
                });
                return true;
            }
            if now >= deadline {
                self.clear_agent_name();
                return true;
            }
            if ready_after.is_none_or(|ready_after| now >= ready_after) {
                if known_agent == Some(managed.kind)
                    && (self.state == AgentState::Idle
                        || managed.kind == Agent::Codex
                            && self.state == AgentState::Unknown
                            && self.codex_prompt_ready)
                {
                    self.managed_agent = Some(ManagedAgent {
                        kind: managed.kind,
                        phase: ManagedAgentPhase::Active,
                    });
                    self.managed_agent_launch_session = None;
                    return true;
                }
                if ready_after.is_some() {
                    self.managed_agent = Some(ManagedAgent {
                        kind: managed.kind,
                        phase: ManagedAgentPhase::Pending {
                            ready_after: None,
                            deadline,
                            observed_expected,
                        },
                    });
                    return true;
                }
            }
            if observed_expected != previous_observed_expected {
                self.managed_agent = Some(ManagedAgent {
                    kind: managed.kind,
                    phase: ManagedAgentPhase::Pending {
                        ready_after,
                        deadline,
                        observed_expected,
                    },
                });
                return true;
            }
        }
        false
    }

    pub fn restore_managed_agent(&mut self, name: String, kind: Agent) {
        self.set_agent_name(name);
        self.agent_name_owner = Some(AgentNameOwner {
            agent_label: crate::detect::agent_label(kind).to_string(),
            session_ref: None,
        });
        self.managed_agent = Some(ManagedAgent {
            kind,
            phase: ManagedAgentPhase::Active,
        });
    }

    pub fn clear_agent_name(&mut self) {
        self.codex_prompt_ready = false;
        if self
            .managed_agent_launch_session
            .take()
            .as_ref()
            .is_some_and(|session| {
                self.persisted_agent_session
                    .as_ref()
                    .is_some_and(|persisted| persisted.same_session(session))
            })
        {
            self.persisted_agent_session = None;
        }
        self.agent_name = None;
        self.agent_name_owner = None;
        self.managed_agent = None;
    }

    pub fn clear_agent_runtime_identity_after_respawn(&mut self) {
        self.detected_agent = None;
        self.fallback_state = AgentState::Unknown;
        self.fallback_visible_blocker = false;
        self.fallback_observed_at = None;
        self.hook_authority = None;
        self.persisted_agent_session = None;
        self.agent_metadata.clear();
        self.metadata_report_agents.clear();
        self.suppressed_full_lifecycle_hook_reports.clear();
        self.stale_full_lifecycle_hook_sessions.clear();
        self.state = AgentState::Unknown;
        self.forget_subagents();
        // The old agent's turn hooks describe nothing that runs here now.
        self.turn.clear_hook_marks();
        self.last_agent_state_change_seq = None;
        self.agent_state_since_unix_ms = None;
        self.restored_agent_state_since = None;
        self.last_agent_completion_seq = None;
        self.launch_argv = None;
        self.respawn_shell_on_exit = false;
        self.recent_agent_process_exit = None;
        self.agent_process_acquisition_pending = false;
        self.pending_agent_resume_plan = None;
        self.agent_resuming = None;
        // Fork (agent change dir): a new shell, no agent directory.
        self.agent_dir = None;
        self.agent_dir_follows_process = false;
        self.clear_agent_name();
        // The parked session outlives the shell that hosted the agent; only
        // the exit wait is over.
        if let Some(record) = self.suspended_agent.as_mut() {
            record.exit_deadline = None;
            record.exit_observed = true;
            if let Some(name) = record.name.clone() {
                self.set_agent_name(name);
            }
        }
    }

    pub fn is_agent_terminal(&self) -> bool {
        self.agent_name.is_some()
            || self.effective_agent_label().is_some()
            || self.suspended_agent.is_some()
    }

    /// The official native session the live agent could be relaunched from.
    ///
    /// Prefers the lifecycle hook authority, then the persisted session, and
    /// requires the session owner to be the agent currently detected in the
    /// pane so a stale reference from a previous occupant is never captured.
    pub fn suspendable_agent_session(&self) -> Option<crate::agent_resume::PersistedAgentSession> {
        let live_agent = self.effective_known_agent()?;
        let session = self
            .hook_authority_session()
            .or_else(|| self.persisted_agent_session.clone())
            .or_else(|| self.process_agent_session())?;
        (crate::detect::parse_agent_label(&session.agent) == Some(live_agent)
            && crate::agent_resume::is_official_agent_source(&session.source, &session.agent))
        .then(|| self.attach_transcript_path(session))
    }

    /// Park the live agent: record its session and name before the exit input
    /// is sent, because the process-exit path wipes the live session fields.
    ///
    /// The managed launch phase ends on the next reconcile without clearing
    /// the name, and the managed accessors already report nothing while
    /// parked, so a suspended pane never claims interactive readiness or
    /// persists a managed kind that a cold restore would treat as running.
    pub fn begin_agent_suspend(
        &mut self,
        session: crate::agent_resume::PersistedAgentSession,
        exit_deadline: Instant,
    ) {
        self.forget_subagents();
        // The old agent's turn hooks describe nothing that runs here now.
        self.turn.clear_hook_marks();
        // Fork (restart screen): a new episode starts unmarked.
        self.agent_resuming = None;
        self.agent_resume_failed = None;
        self.suspended_agent = Some(SuspendedAgent {
            agent: session.agent.clone(),
            name: self.agent_name.clone(),
            session,
            suspended_by: None,
            auto: false,
            suspended_at_unix_ms: Some(crate::codex_sessions::now_unix_ms()),
            exit_deadline: Some(exit_deadline),
            escalation: SuspendExitEscalation::Pending,
            exit_observed: false,
            probe_retries: 0,
            resume_pending: None,
            forced_exit: None,
            waking_until: None,
            wake_failed: false,
            release_check_at: None,
            exit_observed_at: None,
        });
        self.revision = self.revision.saturating_add(1);
    }

    /// Fork (force suspend): [`Self::begin_agent_suspend`] for an agent that
    /// was just interrupted (Esc): the exit input waits until it is back at
    /// its prompt; `first_look` is when the wait first checks.
    pub fn begin_forced_agent_suspend(
        &mut self,
        session: crate::agent_resume::PersistedAgentSession,
        first_look: Instant,
        forced_exit: ForcedExitInput,
    ) {
        self.begin_agent_suspend(session, first_look);
        if let Some(record) = self.suspended_agent.as_mut() {
            record.forced_exit = Some(forced_exit);
        }
    }

    /// Fork (force suspend): end the forced exit wait; the exit escalation
    /// goes on from `exit_deadline` (the graceful grace after the exit input,
    /// or now when no input could be typed).
    pub fn finish_forced_exit_wait(&mut self, exit_deadline: Option<Instant>) {
        let Some(record) = self.suspended_agent.as_mut() else {
            return;
        };
        record.forced_exit = None;
        record.exit_deadline = exit_deadline;
        self.revision = self.revision.saturating_add(1);
    }

    /// Fork (force suspend): look again at `next_look` while the forced exit
    /// input still waits.
    pub fn defer_forced_exit(&mut self, next_look: Instant) {
        if let Some(record) = self
            .suspended_agent
            .as_mut()
            .filter(|record| record.forced_exit.is_some())
        {
            record.exit_deadline = Some(next_look);
        }
    }

    /// Reinstate a parked agent from persisted state: no process is expected
    /// to exit, and the saved name resolves the pane again.
    pub fn restore_suspended_agent(
        &mut self,
        agent: String,
        name: Option<String>,
        session: crate::agent_resume::PersistedAgentSession,
    ) {
        if let Some(name) = name.clone() {
            self.set_agent_name(name);
        }
        self.suspended_agent = Some(SuspendedAgent {
            agent,
            name,
            session,
            suspended_by: None,
            auto: false,
            suspended_at_unix_ms: None,
            exit_deadline: None,
            escalation: SuspendExitEscalation::Pending,
            exit_observed: true,
            probe_retries: 0,
            resume_pending: None,
            forced_exit: None,
            waking_until: None,
            wake_failed: false,
            // Fork (suspended release): a reinstated record's shell (one
            // kept by a handoff, or a restore with release off) may go too.
            release_check_at: Some(Instant::now() + SUSPENDED_RELEASE_SETTLE),
            exit_observed_at: Some(Instant::now()),
        });
    }

    /// Reopen the exit wait on a reinstated record whose process was handed
    /// off mid-exit: the agent is still live, so a same-kind observation must
    /// not be mistaken for a manual relaunch, and escalation starts over.
    #[cfg(unix)]
    pub fn resume_suspend_exit_wait(&mut self, exit_deadline: Instant) -> bool {
        let Some(record) = self.suspended_agent.as_mut() else {
            return false;
        };
        record.exit_deadline = Some(exit_deadline);
        record.escalation = SuspendExitEscalation::Pending;
        record.exit_observed = false;
        record.probe_retries = 0;
        // Fork (suspended release): not settled until the exit is seen here.
        record.release_check_at = None;
        record.exit_observed_at = None;
        self.revision = self.revision.saturating_add(1);
        true
    }

    /// Advance the exit wait of the parked agent once its deadline has passed.
    ///
    /// A failed probe keeps waiting (deadline pushed by `grace`) until
    /// [`SUSPEND_PROBE_RETRY_LIMIT`] is reached; a job read without the agent
    /// ends the wait. Otherwise the escalation steps `Pending` → `Terminated`
    /// → `Killed`, naming the signal the caller must send. Only detection's
    /// process-exit observation marks the exit as seen.
    pub fn advance_suspend_escalation(
        &mut self,
        now: Instant,
        grace: Duration,
        probe: SuspendProbe,
    ) -> SuspendEscalationOutcome {
        let Some(record) = self.suspended_agent.as_mut() else {
            return SuspendEscalationOutcome::NotDue;
        };
        if record.exit_deadline.is_none_or(|deadline| now < deadline) {
            return SuspendEscalationOutcome::NotDue;
        }
        let outcome = match probe {
            SuspendProbe::Failed if record.probe_retries < SUSPEND_PROBE_RETRY_LIMIT => {
                record.probe_retries += 1;
                record.exit_deadline = Some(now + grace);
                SuspendEscalationOutcome::ProbeRetried {
                    retries: record.probe_retries,
                }
            }
            SuspendProbe::Failed => {
                record.exit_deadline = None;
                SuspendEscalationOutcome::ProbeGaveUp
            }
            SuspendProbe::Job { agent_pids } if agent_pids.is_empty() => {
                record.exit_deadline = None;
                SuspendEscalationOutcome::NoAgentProcess
            }
            SuspendProbe::Job { agent_pids } => match record.escalation {
                SuspendExitEscalation::Pending => {
                    record.escalation = SuspendExitEscalation::Terminated;
                    record.exit_deadline = Some(now + grace);
                    SuspendEscalationOutcome::Signal {
                        signal: crate::platform::Signal::Terminate,
                        pids: agent_pids,
                    }
                }
                SuspendExitEscalation::Terminated => {
                    record.escalation = SuspendExitEscalation::Killed;
                    record.exit_deadline = None;
                    SuspendEscalationOutcome::Signal {
                        signal: crate::platform::Signal::Kill,
                        pids: agent_pids,
                    }
                }
                SuspendExitEscalation::Killed => {
                    record.exit_deadline = None;
                    SuspendEscalationOutcome::Exhausted
                }
            },
        };
        self.revision = self.revision.saturating_add(1);
        outcome
    }

    /// Owe the parked agent an automatic relaunch (`agent.restart`), probed
    /// from `now` until `give_up_at`; `forced` for `agent.restart_force`.
    pub fn mark_suspended_agent_resume_pending(
        &mut self,
        now: Instant,
        give_up_at: Instant,
        forced: bool,
    ) -> bool {
        let Some(record) = self.suspended_agent.as_mut() else {
            return false;
        };
        record.resume_pending = Some(AgentRestartResume {
            give_up_at,
            next_check: now,
            forced,
        });
        self.revision = self.revision.saturating_add(1);
        true
    }

    /// Push the next shell-prompt probe of a pending relaunch to `next_check`.
    pub fn defer_suspended_agent_resume(&mut self, next_check: Instant) {
        if let Some(pending) = self
            .suspended_agent
            .as_mut()
            .and_then(|record| record.resume_pending.as_mut())
        {
            pending.next_check = next_check;
        }
    }

    /// Drop a pending relaunch; the agent stays parked.
    pub fn clear_suspended_agent_resume_pending(&mut self) -> bool {
        let cleared = self
            .suspended_agent
            .as_mut()
            .and_then(|record| record.resume_pending.take())
            .is_some();
        if cleared {
            self.revision = self.revision.saturating_add(1);
        }
        cleared
    }

    /// Fork (restart screen): the relaunch under way at `now`: the parked
    /// record's restart or wake, else a relaunched agent not detected yet.
    pub fn resuming_mark(&self, now: Instant) -> Option<AgentResumeKind> {
        match self.suspended_agent.as_ref() {
            Some(record) => record.resuming(now),
            None => self.agent_resuming.map(|resuming| resuming.kind),
        }
    }

    /// Fork (restart screen): the relaunch that gave up, while it is shown.
    pub fn resume_failed_mark(&self, now: Instant) -> Option<AgentResumeKind> {
        if self
            .suspended_agent
            .as_ref()
            .is_some_and(SuspendedAgent::wake_failed)
        {
            return Some(AgentResumeKind::Wake);
        }
        self.agent_resume_failed
            .filter(|(_, until)| now < *until)
            .map(|(kind, _)| kind)
    }

    /// Fork (restart screen): whether a relaunch or failed mark is set on the pane.
    pub fn has_resume_marks(&self) -> bool {
        self.agent_resuming.is_some() || self.agent_resume_failed.is_some()
    }

    /// Fork (restart screen): a wake of the parked agent is being retried
    /// until `until`. Ignored once a wake of this record failed. Returns
    /// whether the agent was not shown waking before.
    pub fn mark_suspended_agent_waking(&mut self, now: Instant, until: Instant) -> bool {
        let Some(record) = self.suspended_agent.as_mut() else {
            return false;
        };
        if record.wake_failed {
            return false;
        }
        let was = record.resuming(now).is_some();
        record.waking_until = Some(until);
        !was
    }

    /// Fork (restart screen): the parked agent's wake gave up; it stays so
    /// until the record goes. Returns whether that is new.
    pub fn fail_suspended_agent_wake(&mut self) -> bool {
        let Some(record) = self.suspended_agent.as_mut() else {
            return false;
        };
        if record.wake_failed {
            return false;
        }
        record.wake_failed = true;
        record.waking_until = None;
        true
    }

    /// Fork (restart screen): a `kind` restart or relaunch gave up; shown
    /// until `until`.
    pub fn fail_agent_resume(&mut self, kind: AgentResumeKind, until: Instant) {
        self.agent_resuming = None;
        self.agent_resume_failed = Some((kind, until));
    }

    /// Fork (restart screen): the parked agent was relaunched as `kind`; it
    /// shows resuming until detection reports `agent` again or `detect_by`.
    pub fn begin_agent_resuming(
        &mut self,
        kind: AgentResumeKind,
        agent: Option<Agent>,
        detect_by: Instant,
        probe_at: Option<Instant>,
    ) {
        self.agent_resume_failed = None;
        self.agent_resuming = Some(AgentResuming {
            kind,
            agent,
            detect_by,
            probe_at,
        });
    }

    /// Fork (restart screen): end the resuming mark once detection reports
    /// the expected agent outside a parked record. Returns whether it ended.
    pub fn finish_agent_resuming_if_detected(&mut self) -> bool {
        let Some(resuming) = self.agent_resuming else {
            return false;
        };
        if self.suspended_agent.is_some() {
            return false;
        }
        let Some(agent) = self.effective_known_agent() else {
            return false;
        };
        if resuming.agent.is_some_and(|expected| expected != agent) {
            return false;
        }
        self.agent_resuming = None;
        true
    }

    /// Fork (restart screen): drop a lapsed wake or failed mark; a relaunch
    /// not detected by its deadline ends, and only on a parked record is it
    /// shown failed (for `failed_ttl`). Returns whether a mark changed and
    /// the kind of a relaunch that lapsed undetected.
    pub fn expire_suspended_agent_resume_marks(
        &mut self,
        now: Instant,
        failed_ttl: Duration,
    ) -> (bool, Option<AgentResumeKind>) {
        let mut changed = false;
        let mut lapsed = None;
        if let Some(record) = self.suspended_agent.as_mut() {
            if record.waking_until.is_some_and(|until| now >= until) {
                record.waking_until = None;
                changed = true;
            }
        }
        if self
            .agent_resume_failed
            .is_some_and(|(_, until)| now >= until)
        {
            self.agent_resume_failed = None;
            changed = true;
        }
        if let Some(resuming) = self
            .agent_resuming
            .filter(|resuming| now >= resuming.detect_by)
        {
            if self.suspended_agent.is_some() {
                self.fail_agent_resume(resuming.kind, now + failed_ttl);
            } else {
                self.agent_resuming = None;
            }
            lapsed = Some(resuming.kind);
            changed = true;
        }
        (changed, lapsed)
    }

    /// Fork (restart screen): the relaunch whose shell probe is due at
    /// `now`, outside a parked record.
    pub fn agent_resuming_probe_due(&self, now: Instant) -> Option<AgentResuming> {
        if self.suspended_agent.is_some() {
            return None;
        }
        self.agent_resuming
            .filter(|resuming| resuming.probe_at.is_some_and(|at| now >= at))
    }

    /// Fork (restart screen): the relaunch's next shell probe is at `at`.
    pub fn defer_agent_resuming_probe(&mut self, at: Instant) {
        if let Some(resuming) = self.agent_resuming.as_mut() {
            resuming.probe_at = Some(at);
        }
    }

    /// When the pending relaunch next needs the scheduler: the probe instant
    /// once the exit was observed, otherwise only the give-up instant (the
    /// exit observation itself arrives as an event). Fork (restart screen):
    /// also when a wake, relaunch or failed mark lapses.
    pub fn suspended_agent_resume_deadline(&self) -> Option<Instant> {
        let record = self.suspended_agent.as_ref();
        let pending = record.and_then(|record| {
            let pending = record.resume_pending?;
            Some(if record.exit_observed {
                pending.next_check.min(pending.give_up_at)
            } else {
                pending.give_up_at
            })
        });
        pending
            .into_iter()
            .chain(record.and_then(|record| record.waking_until))
            .chain(self.agent_resuming.map(|resuming| resuming.detect_by))
            .chain(
                self.agent_resuming
                    .filter(|_| record.is_none())
                    .and_then(|resuming| resuming.probe_at),
            )
            .chain(self.agent_resume_failed.map(|(_, until)| until))
            .min()
    }

    pub fn take_suspended_agent(&mut self) -> Option<SuspendedAgent> {
        let record = self.suspended_agent.take();
        if record.is_some() {
            self.revision = self.revision.saturating_add(1);
        }
        record
    }

    pub fn suspended_agent_exit_deadline(&self) -> Option<Instant> {
        self.suspended_agent
            .as_ref()
            .and_then(SuspendedAgent::exit_deadline)
    }

    /// A process observation while parked either completes the exit or shows
    /// that something else took the pane. The same agent kind seen live before
    /// detection reported the exit is the suspended process itself (including
    /// a stale observation that overtook the escalation tick); seen live after
    /// the observed exit, it is a manual relaunch and the parked record no
    /// longer describes the pane.
    fn reconcile_suspended_agent_with_detection(
        &mut self,
        agent: Option<Agent>,
        process_exited: bool,
        now: Instant,
    ) {
        let Some(record) = self.suspended_agent.as_mut() else {
            return;
        };
        if process_exited {
            record.exit_deadline = None;
            // Fork (suspended release): the idle shell may go once settled.
            if !record.exit_observed {
                record.release_check_at = Some(now + SUSPENDED_RELEASE_SETTLE);
                record.exit_observed_at = Some(now);
            }
            record.exit_observed = true;
            return;
        }
        let Some(agent) = agent else {
            return;
        };
        let same_agent = crate::detect::parse_agent_label(&record.agent) == Some(agent);
        if !same_agent || record.exit_observed {
            self.suspended_agent = None;
            self.revision = self.revision.saturating_add(1);
        }
    }

    fn reconcile_agent_name_owner(
        &mut self,
        agent_label: &str,
        session_ref: Option<&crate::agent_resume::AgentSessionRef>,
    ) {
        if self.agent_name.is_none() {
            return;
        }
        if self.managed_agent.is_some_and(|managed| {
            crate::detect::parse_agent_label(agent_label) == Some(managed.kind)
        }) {
            return;
        }
        match self.agent_name_owner.as_mut() {
            Some(owner)
                if owner.agent_label != agent_label
                    || owner
                        .session_ref
                        .as_ref()
                        .zip(session_ref)
                        .is_some_and(|(current, incoming)| current != incoming) =>
            {
                self.agent_name = None;
                self.agent_name_owner = None;
            }
            Some(owner) if owner.session_ref.is_none() && session_ref.is_some() => {
                owner.session_ref = session_ref.cloned();
            }
            None => {
                self.agent_name_owner = Some(AgentNameOwner {
                    agent_label: agent_label.to_string(),
                    session_ref: session_ref.cloned(),
                })
            }
            _ => {}
        }
    }

    pub fn border_label(&self, show_agent_labels: bool) -> Option<String> {
        self.effective_title().or_else(|| {
            self.manual_label.clone().or_else(|| {
                show_agent_labels
                    .then(|| {
                        self.effective_display_agent()
                            .or_else(|| self.effective_agent_label().map(str::to_string))
                    })
                    .flatten()
            })
        })
    }

    fn recompute_effective_state(
        &mut self,
        previous_agent_label: Option<String>,
        previous_known_agent: Option<Agent>,
        previous_state: AgentState,
        previous_presentation: EffectivePresentation,
        now: Instant,
    ) -> Option<EffectiveStateChange> {
        let detected_state = if self.visible_blocker_overrides_hook() {
            AgentState::Blocked
        } else {
            self.hook_authority
                .as_ref()
                .filter(|authority| self.hook_authority_is_effective(authority))
                .map(|authority| authority.state)
                .unwrap_or(self.fallback_state)
        };
        let agent_label = self.effective_agent_label().map(str::to_string);
        let known_agent = self.effective_known_agent();

        // Background subagents outlive the main turn, so a turn end keeps
        // them (the Stop hook's snapshot corrects the set) and so does a
        // transient Unknown with the same label. A replaced or gone agent, or
        // another session, has none left. A Claude Code without snapshots
        // keeps the old rule: idle drops them, since nothing else would heal
        // a missed SubagentStop. Fork: the background task set is always a
        // whole list from Claude (a Stop snapshot or a subagent's `tasks`
        // report, Claude integration v18), so it is not dropped there: a
        // `tasks` report before the first snapshot keeps its count.
        if previous_agent_label != agent_label {
            self.forget_subagents();
            // The old agent's turn hooks describe nothing that runs here now.
            self.turn.clear_hook_marks();
        } else if detected_state == AgentState::Idle && !self.subagent_snapshot_seen {
            self.clear_subagent_set();
        } else if !self.subagent_set_is_empty() {
            let session = self.current_session_identity_for_persistence();
            if self.subagent_session.is_some()
                && session.is_some()
                && self.subagent_session != session
            {
                self.clear_subagents();
            }
        }
        // Fork: background subagents are counted, never a status: an agent
        // whose own turn ended is idle while they run.
        let state = detected_state;

        let presentation = self.effective_presentation_for_state_at(state, now);
        self.clear_expiry_pending_for_hidden_metadata();

        if previous_agent_label == agent_label
            && previous_state == state
            && previous_presentation == presentation
        {
            return None;
        }

        self.state = state;
        Some(EffectiveStateChange {
            previous_agent_label,
            previous_known_agent,
            previous_state,
            previous_presentation,
            agent_label,
            known_agent,
            state,
            presentation,
        })
    }
}

/// Fork: what a subagent report (`pane.report_subagent`) changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentReport<'a> {
    /// One subagent started (`true`) or stopped (`false`).
    Record(bool, &'a str),
    /// The running set and the background task set, both replaced (the
    /// main agent's Stop).
    Snapshot(Vec<&'a str>, Vec<&'a str>),
    /// Only the background task set, replaced (a subagent's SubagentStop,
    /// Claude integration v18).
    Tasks(Vec<&'a str>),
    /// One subagent ended its turn (a SubagentStop that carries the
    /// session's background tasks, or the ones it started): the background
    /// task set is replaced first (`tasks`, when sent), then the subagent
    /// waits while a task of `waiting_on` still runs, or stops. Without
    /// `waiting_on` (its transcript could not be read), the tasks `tasks`
    /// newly lists are taken as its own.
    Stop {
        subagent_id: &'a str,
        tasks: Option<Vec<&'a str>>,
        waiting_on: Option<Vec<&'a str>>,
        description: Option<&'a str>,
    },
}

/// Fork: a subagent waiting on background tasks it started
/// (`TerminalState::waiting_subagents`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct WaitingSubagent {
    tasks: Vec<String>,
    description: Option<String>,
    /// Fork (timers): when herdr first saw it waiting, Unix milliseconds.
    since_ms: u64,
}

/// Longest subagent description kept for messages.
const WAITING_DESCRIPTION_MAX_CHARS: usize = 80;

impl TerminalState {
    /// Apply a subagent report through the effective state (the sets never
    /// change the status): record one subagent starting or stopping, replace
    /// the running set and the background task set with a snapshot, or
    /// replace only the background task set.
    pub fn report_subagents_with_mutation(
        &mut self,
        report: SubagentReport<'_>,
    ) -> Option<TerminalStateMutation> {
        let now = Instant::now();
        let previous_agent_label = self.effective_agent_label().map(str::to_string);
        let previous_known_agent = self.effective_known_agent();
        let previous_state = self.state;
        let previous_presentation = self.effective_presentation_for_state_at(previous_state, now);
        match report {
            SubagentReport::Record(start, subagent_id) => {
                self.record_subagent(start, subagent_id);
            }
            SubagentReport::Snapshot(snapshot, tasks) => {
                self.replace_subagents(snapshot);
                self.replace_background_tasks(tasks);
            }
            SubagentReport::Tasks(tasks) => {
                self.replace_background_tasks(tasks);
            }
            SubagentReport::Stop {
                subagent_id,
                tasks,
                waiting_on,
                description,
            } => {
                self.stop_subagent(subagent_id, tasks, waiting_on, description);
            }
        }
        Some(TerminalStateMutation {
            effective_state_change: self.recompute_effective_state(
                previous_agent_label,
                previous_known_agent,
                previous_state,
                previous_presentation,
                now,
            ),
            session_ref_changed: false,
            agent_released: false,
        })
    }

    /// Record a subagent starting (`start`) or stopping. Returns whether the
    /// set changed. Starts beyond `SUBAGENT_LIMIT` are ignored.
    /// Fork: a start or stop also ends the subagent's wait on its
    /// background tasks (a start: it woke and runs again).
    pub fn record_subagent(&mut self, start: bool, subagent_id: &str) -> bool {
        let was_empty = self.subagent_set_is_empty();
        let was_waiting = self.waiting_subagents.remove(subagent_id).is_some();
        let changed = if start {
            (self.active_subagents.len() < SUBAGENT_LIMIT
                && self.active_subagents.insert(subagent_id.to_owned()))
                || was_waiting
        } else {
            self.active_subagents.remove(subagent_id) || was_waiting
        };
        if changed {
            self.revision = self.revision.saturating_add(1);
            self.note_subagent_session(was_empty);
        }
        if was_waiting {
            self.note_agent_timers_changed();
        }
        changed
    }

    /// The set just became non-empty: remember the session it belongs to.
    fn note_subagent_session(&mut self, was_empty: bool) {
        let empty = self.subagent_set_is_empty();
        if was_empty && !empty {
            self.subagent_session = self.current_session_identity_for_persistence();
            self.subagents_since = Some(Instant::now());
        }
        if empty {
            self.subagents_since = None;
        }
    }

    /// Fork: no subagent runs or waits.
    fn subagent_set_is_empty(&self) -> bool {
        self.active_subagents.is_empty() && self.waiting_subagents.is_empty()
    }

    /// Fork: a subagent ended its turn (see [`SubagentReport::Stop`]).
    /// Returns whether anything changed.
    fn stop_subagent(
        &mut self,
        subagent_id: &str,
        tasks: Option<Vec<&str>>,
        waiting_on: Option<Vec<&str>>,
        description: Option<&str>,
    ) -> bool {
        // Kept only for the fallback: the tasks this stop newly lists.
        let previous =
            (waiting_on.is_none() && tasks.is_some()).then(|| self.background_tasks.clone());
        let mut changed = match tasks {
            Some(tasks) => self.replace_background_tasks(tasks),
            None => false,
        };
        let mut waiting: Vec<String> = match (waiting_on, previous) {
            (Some(ids), _) => ids
                .into_iter()
                .filter(|id| self.background_tasks.contains(*id))
                .map(str::to_owned)
                .collect(),
            // Session crons (`cron:<id>`) belong to the session.
            (None, Some(previous)) => self
                .background_tasks
                .iter()
                .filter(|id| !previous.contains(*id) && !id.starts_with("cron:"))
                .cloned()
                .collect(),
            (None, None) => Vec::new(),
        };
        waiting.sort();
        waiting.dedup();
        waiting.truncate(SUBAGENT_LIMIT);
        let was_empty = self.subagent_set_is_empty();
        changed |= self.active_subagents.remove(subagent_id);
        let full = self.waiting_subagents.len() >= SUBAGENT_LIMIT
            && !self.waiting_subagents.contains_key(subagent_id);
        if waiting.is_empty() || full {
            changed |= self.waiting_subagents.remove(subagent_id).is_some();
        } else {
            let entry = WaitingSubagent {
                tasks: waiting,
                description: description
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|text| text.chars().take(WAITING_DESCRIPTION_MAX_CHARS).collect()),
                // Fork (timers): a wait that goes on keeps its first sighting.
                since_ms: self
                    .waiting_subagents
                    .get(subagent_id)
                    .map_or_else(crate::agent_timers::unix_now_ms, |waiting| waiting.since_ms),
            };
            changed |= self
                .waiting_subagents
                .insert(subagent_id.to_owned(), entry.clone())
                != Some(entry);
        }
        if changed {
            self.revision = self.revision.saturating_add(1);
            self.note_subagent_session(was_empty);
            self.note_agent_timers_changed();
        }
        changed
    }

    /// Fork: drop the waiting subagents none of whose tasks still run.
    /// Returns whether any went.
    fn prune_waiting_subagents(&mut self) -> bool {
        let before = self.waiting_subagents.len();
        let running = &self.background_tasks;
        self.waiting_subagents
            .retain(|_, waiting| waiting.tasks.iter().any(|task| running.contains(task)));
        if self.waiting_subagents.len() == before {
            return false;
        }
        self.revision = self.revision.saturating_add(1);
        self.note_subagent_session(false);
        self.note_agent_timers_changed();
        true
    }

    /// Replace the set with a snapshot of every running subagent (the main
    /// agent's Stop hook). Ids beyond `SUBAGENT_LIMIT` are dropped. Returns
    /// whether the set changed.
    pub fn replace_subagents<'a>(
        &mut self,
        subagent_ids: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        self.subagent_snapshot_seen = true;
        // Fork: a waiting subagent stays counted as waiting (its start or
        // stop, or its tasks ending, decides), whether or not Claude lists
        // it here.
        let next: std::collections::HashSet<String> = subagent_ids
            .into_iter()
            .take(SUBAGENT_LIMIT)
            .filter(|id| !self.waiting_subagents.contains_key(*id))
            .map(str::to_owned)
            .collect();
        if next == self.active_subagents {
            return false;
        }
        let was_empty = self.subagent_set_is_empty();
        self.active_subagents = next;
        self.revision = self.revision.saturating_add(1);
        self.note_subagent_session(was_empty);
        true
    }

    /// Subagents running under this agent, whatever its turn is doing; 0
    /// while it is suspended. Fork: the ones waiting on background tasks
    /// they started count too.
    pub fn active_subagent_count(&self) -> u32 {
        if self.suspended_agent.is_some() {
            return 0;
        }
        u32::try_from(self.active_subagents.len() + self.waiting_subagents.len())
            .unwrap_or(u32::MAX)
    }

    /// Fork: the subagents counted while they wait on background tasks they
    /// started, as their descriptions (the id when Claude sent none), sorted;
    /// empty while suspended.
    pub fn waiting_subagent_labels(&self) -> Vec<String> {
        if self.suspended_agent.is_some() {
            return Vec::new();
        }
        let mut labels: Vec<String> = self
            .waiting_subagents
            .iter()
            .map(|(id, waiting)| waiting.description.clone().unwrap_or_else(|| id.clone()))
            .collect();
        labels.sort();
        labels
    }

    /// Fork (dead subagents): the ids of the subagents counted as running
    /// (not the waiting ones), sorted; empty while suspended.
    pub fn running_subagent_ids(&self) -> Vec<String> {
        if self.suspended_agent.is_some() {
            return Vec::new();
        }
        let mut ids: Vec<String> = self.active_subagents.iter().cloned().collect();
        ids.sort();
        ids
    }

    /// Fork (dead subagents): the id of the session the subagent set was
    /// taken in (their transcripts live in its side directory).
    pub fn subagent_session_id(&self) -> Option<&str> {
        self.subagent_session
            .as_ref()
            .map(|(_, _, _, value)| value.as_str())
    }

    /// Fork (autosuspend): replace the background task set with a snapshot
    /// (ids beyond `SUBAGENT_LIMIT` are dropped). Returns whether it changed.
    pub fn replace_background_tasks<'a>(
        &mut self,
        task_ids: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        let next: std::collections::HashSet<String> = task_ids
            .into_iter()
            .take(SUBAGENT_LIMIT)
            .map(str::to_owned)
            .collect();
        if next == self.background_tasks {
            return false;
        }
        self.background_tasks = next;
        self.revision = self.revision.saturating_add(1);
        // Fork (timers): the tasks' details and first sightings follow.
        self.agent_timers
            .sync_task_ids(&self.background_tasks, crate::agent_timers::unix_now_ms());
        // Fork: a waiting subagent whose tasks all ended is gone.
        self.prune_waiting_subagents();
        self.note_agent_timers_changed();
        true
    }

    /// Fork (autosuspend): whether the agent has sent a subagent snapshot
    /// since herdr started watching it (so its background work is known).
    pub fn subagent_snapshot_seen(&self) -> bool {
        self.subagent_snapshot_seen
    }

    /// Fork (autosuspend): background tasks other than subagents in flight
    /// under this agent; 0 while it is suspended.
    pub fn active_background_task_count(&self) -> u32 {
        if self.suspended_agent.is_some() {
            return 0;
        }
        u32::try_from(self.background_tasks.len()).unwrap_or(u32::MAX)
    }

    /// Fork: the running subagents and when the set became non-empty;
    /// `None` without any (or while suspended, like
    /// [`Self::active_subagent_count`]).
    pub fn active_subagents_since(&self) -> Option<(u32, Instant)> {
        let count = self.active_subagent_count();
        if count == 0 {
            return None;
        }
        self.subagents_since.map(|since| (count, since))
    }

    /// Fork: the agent's voice mode; `Off` without a known agent or while
    /// it is suspended.
    pub fn agent_voice(&self) -> crate::detect::AgentVoice {
        if self.suspended_agent.is_some() || self.effective_known_agent().is_none() {
            return crate::detect::AgentVoice::Off;
        }
        self.agent_voice
    }

    /// Fork: record the detector's voice mode. Returns whether the stored
    /// or the reported value ([`Self::agent_voice`]) changed: a suspended
    /// agent reports `Off` while its stored mode still differs, and its exit
    /// must still refresh what clients were last told.
    pub fn set_agent_voice(&mut self, voice: crate::detect::AgentVoice) -> bool {
        let before = (self.agent_voice, self.agent_voice());
        self.agent_voice = voice;
        before != (self.agent_voice, self.agent_voice())
    }

    /// Forget the subagents of an agent that went away (or a new
    /// conversation): the set, and whether it sent snapshots.
    pub(crate) fn forget_subagents(&mut self) {
        self.subagent_snapshot_seen = false;
        self.clear_subagents();
    }

    fn clear_subagents(&mut self) {
        let mut timers_changed = false;
        if !self.waiting_subagents.is_empty() {
            self.waiting_subagents.clear();
            self.revision = self.revision.saturating_add(1);
            timers_changed = true;
        }
        self.clear_subagent_set();
        if !self.background_tasks.is_empty() {
            self.background_tasks.clear();
            self.revision = self.revision.saturating_add(1);
            timers_changed = true;
        }
        // Fork (timers): the agent's schedules and wait details go with it.
        timers_changed |= self.agent_timers.clear();
        if timers_changed {
            self.note_agent_timers_changed();
        }
    }

    /// Fork: drop the running subagent set only (the background task set
    /// and the subagents waiting on it stay).
    fn clear_subagent_set(&mut self) {
        if !self.active_subagents.is_empty() {
            self.active_subagents.clear();
            self.revision = self.revision.saturating_add(1);
        }
        self.note_subagent_session(false);
    }

    /// Fork (timers): the counts of the summary follow a change, and the
    /// generation moves (the app pushes on a new generation sum).
    fn note_agent_timers_changed(&mut self) {
        let (loops, crons, wakes) = self.agent_timers.kind_counts();
        let waits = self
            .background_tasks
            .iter()
            .filter(|id| !id.starts_with("cron:"))
            .count()
            + self.waiting_subagents.len();
        let has_schedules = self.agent_timers.has_schedules();
        let summary = &mut self.agent_timers.summary;
        summary.loops = loops;
        summary.crons = crons;
        summary.wakes = wakes;
        summary.waits = u32::try_from(waits).unwrap_or(u32::MAX);
        if !has_schedules {
            summary.next_fire_at_ms = None;
            summary.next_fire_approx = false;
        }
        self.agent_timers.touch();
    }

    /// Fork (timers): changes with every change to the agent's timers (a
    /// clear included).
    pub fn agent_timers_generation(&self) -> u64 {
        self.agent_timers.generation()
    }

    /// Fork (timers): `AgentInfo.timers`; `None` without any or while
    /// suspended. The soonest fire is as of the app's last refresh.
    pub fn agent_timers_summary(&self) -> Option<crate::api::schema::AgentTimersSummary> {
        if self.suspended_agent.is_some() {
            return None;
        }
        let summary = self.agent_timers.summary;
        (!summary.is_empty()).then_some(summary)
    }

    /// Fork (timers): apply a change to the agent's schedules or task
    /// details; returns whether anything changed.
    pub fn update_agent_timers(
        &mut self,
        change: impl FnOnce(&mut crate::agent_timers::AgentTimers) -> bool,
    ) -> bool {
        let changed = change(&mut self.agent_timers);
        if changed {
            self.revision = self.revision.saturating_add(1);
            self.note_agent_timers_changed();
        }
        changed
    }

    /// Fork (timers): recompute the next fires at `now_ms`; returns the
    /// soonest one ahead and whether a published time changed.
    pub fn refresh_agent_timers(&mut self, now_ms: u64, offset_secs: i64) -> (Option<u64>, bool) {
        if !self.agent_timers.has_schedules() {
            return (None, false);
        }
        self.agent_timers.refresh(now_ms, offset_secs)
    }

    /// Fork (timers): the agent's schedules, soonest first (as of the last
    /// refresh); empty while suspended.
    pub fn agent_timer_crons(&self) -> Vec<crate::api::schema::AgentTimerCron> {
        if self.suspended_agent.is_some() {
            return Vec::new();
        }
        self.agent_timers.crons_view()
    }

    /// Fork (timers): what the agent waits on, oldest first: its background
    /// tasks (session crons aside) and its subagents waiting on their own;
    /// empty while suspended.
    pub fn agent_timer_waits(&self) -> Vec<crate::api::schema::AgentTimerWait> {
        if self.suspended_agent.is_some() {
            return Vec::new();
        }
        let mut waits: Vec<crate::api::schema::AgentTimerWait> = self
            .background_tasks
            .iter()
            .filter(|id| !id.starts_with("cron:"))
            .map(|id| {
                let task = self.agent_timers.task(id);
                crate::api::schema::AgentTimerWait {
                    id: id.clone(),
                    kind: task
                        .and_then(|task| task.kind.clone())
                        .unwrap_or_else(|| "task".into()),
                    description: task.and_then(|task| task.description.clone()),
                    command: task.and_then(|task| task.command.clone()),
                    since_ms: task.map_or(0, |task| task.since_ms),
                }
            })
            .chain(self.waiting_subagents.iter().map(|(id, waiting)| {
                crate::api::schema::AgentTimerWait {
                    id: id.clone(),
                    kind: "subagent".into(),
                    description: waiting.description.clone(),
                    command: None,
                    since_ms: waiting.since_ms,
                }
            }))
            .collect();
        waits.sort_by(|left, right| (left.since_ms, &left.id).cmp(&(right.since_ms, &right.id)));
        waits
    }
}

pub(crate) fn stabilize_agent_detection(detection: crate::detect::AgentDetection) -> AgentState {
    detection.state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::AgentDetection;

    fn test_terminal() -> TerminalState {
        TerminalState::new(TerminalId::alloc(), "/tmp".into())
    }

    fn test_session_path(name: &str) -> String {
        std::env::current_dir()
            .unwrap()
            .join(name)
            .display()
            .to_string()
    }

    fn anchor_full_lifecycle_session(
        terminal: &mut TerminalState,
        agent: Agent,
        source: &str,
        agent_label: &str,
        session_ref: crate::agent_resume::AgentSessionRef,
    ) {
        terminal.set_detected_state(Some(agent), terminal.fallback_state);
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: source.into(),
            agent: agent_label.into(),
            session_ref,
            transcript_path: None,
        });
    }

    #[test]
    fn managed_agent_readiness_tracks_detection_state() {
        let mut terminal = test_terminal();
        let now = Instant::now();
        terminal.begin_managed_agent(
            "reviewer".into(),
            Agent::Pi,
            now,
            Duration::from_millis(100),
            Duration::from_secs(1),
        );
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Unknown);

        assert!(terminal.managed_agent_launch_pending());
        assert!(!terminal.managed_agent_interactive_ready());
        assert!(terminal.reconcile_managed_agent_at(now + Duration::from_millis(100), false));
        assert!(terminal.managed_agent_launch_pending());

        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);
        assert!(!terminal.reconcile_managed_agent_at(now + Duration::from_millis(101), false));

        terminal.set_detected_state(Some(Agent::Pi), AgentState::Blocked);
        assert!(terminal.reconcile_managed_agent_at(now + Duration::from_millis(102), false));
        assert!(terminal.managed_agent_launch_pending());
        assert!(!terminal.managed_agent_interactive_ready());
        assert_eq!(terminal.next_managed_agent_deadline(), None);
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert!(!terminal.reconcile_managed_agent_at(now + Duration::from_secs(2), false));
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        assert!(terminal.reconcile_managed_agent_at(now + Duration::from_secs(2), false));
        assert!(!terminal.managed_agent_launch_pending());
        assert!(terminal.managed_agent_interactive_ready());

        terminal.set_detected_state(None, AgentState::Unknown);
        assert!(terminal.managed_agent_interactive_ready());
        assert!(!terminal.reconcile_managed_agent_at(now + Duration::from_secs(2), false));
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert!(terminal.reconcile_managed_agent_at(now + Duration::from_secs(2), true));
        assert_eq!(terminal.agent_name, None);
    }

    #[test]
    fn codex_managed_readiness_requires_current_prompt_without_idle() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.begin_managed_agent(
            "reviewer".into(),
            Agent::Codex,
            now,
            Duration::from_millis(100),
            Duration::from_secs(1),
        );
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Unknown);
        terminal.observe_codex_prompt_ready(true);
        terminal.reconcile_managed_agent_at(now, false);
        assert!(!terminal.managed_agent_interactive_ready());
        terminal.observe_codex_prompt_ready(false);
        assert!(terminal.reconcile_managed_agent_at(now + Duration::from_millis(100), false));
        assert!(!terminal.managed_agent_interactive_ready());

        terminal.observe_codex_prompt_ready(true);
        assert!(terminal.reconcile_managed_agent_at(now + Duration::from_millis(101), false));
        assert!(terminal.managed_agent_interactive_ready());
        assert_eq!(terminal.state, AgentState::Unknown);
        terminal.observe_codex_prompt_ready(false);
        assert!(terminal.managed_agent_interactive_ready());

        terminal.begin_managed_agent(
            "next".into(),
            Agent::Codex,
            now,
            Duration::ZERO,
            Duration::from_secs(1),
        );
        terminal.reconcile_managed_agent_at(now, false);
        assert!(!terminal.managed_agent_interactive_ready());

        terminal.set_detected_state(Some(Agent::Codex), AgentState::Blocked);
        assert!(terminal.reconcile_managed_agent_at(now, false));
        terminal.observe_codex_prompt_ready(false);
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Unknown);
        assert!(!terminal.reconcile_managed_agent_at(now, false));
        terminal.observe_codex_prompt_ready(true);
        assert!(terminal.reconcile_managed_agent_at(now, false));
        assert!(terminal.managed_agent_interactive_ready());
    }

    #[test]
    fn managed_agent_mismatch_and_timeout_release_name() {
        let now = Instant::now();
        let mut mismatch = test_terminal();
        mismatch.begin_managed_agent(
            "reviewer".into(),
            Agent::Pi,
            now,
            Duration::ZERO,
            Duration::from_secs(1),
        );
        mismatch.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        assert!(mismatch.reconcile_managed_agent_at(now, false));
        assert_eq!(mismatch.agent_name, None);
        assert_eq!(mismatch.managed_agent_kind(), None);

        let mut timed_out = test_terminal();
        timed_out.begin_managed_agent(
            "reviewer".into(),
            Agent::Pi,
            now,
            Duration::from_millis(10),
            Duration::from_millis(20),
        );
        timed_out.set_managed_agent_launch_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:codex".into(),
            agent: "codex".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("codex-session").unwrap(),
            transcript_path: None,
        });
        assert!(timed_out.reconcile_managed_agent_at(now + Duration::from_millis(20), false));
        assert_eq!(timed_out.agent_name, None);
        assert_eq!(timed_out.managed_agent_kind(), None);
        assert!(timed_out.persisted_agent_session.is_none());
    }

    #[test]
    fn stabilization_uses_raw_policy_state() {
        let detection = AgentDetection {
            state: AgentState::Idle,
            skip_state_update: false,
            visible_idle: false,
            visible_blocker: false,
            visible_working: false,
            voice: crate::detect::AgentVoice::Off,
        };

        assert_eq!(stabilize_agent_detection(detection), AgentState::Idle);
    }

    #[test]
    fn hook_authority_overrides_fallback_for_same_agent() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("root.jsonl")).unwrap(),
        );
        terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
        );

        assert_eq!(terminal.detected_agent, Some(Agent::Pi));
        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.effective_agent_label(), Some("pi"));
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn hook_authority_can_override_with_unknown_agent_label() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority(
            "herdr:custom".into(),
            "custom-agent".into(),
            AgentState::Working,
            None,
            None,
        );

        assert_eq!(terminal.detected_agent, Some(Agent::Pi));
        assert_eq!(terminal.effective_agent_label(), Some("custom-agent"));
        assert_eq!(terminal.effective_known_agent(), None);
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn omp_hook_authority_overrides_detected_fallback() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Omp), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Omp,
            "herdr:omp",
            "omp",
            crate::agent_resume::AgentSessionRef::id("omp-root").unwrap(),
        );
        terminal.set_hook_authority(
            "herdr:omp".into(),
            "omp".into(),
            AgentState::Working,
            None,
            None,
        );

        assert_eq!(terminal.detected_agent, Some(Agent::Omp));
        assert_eq!(terminal.effective_agent_label(), Some("omp"));
        assert_eq!(terminal.effective_known_agent(), Some(Agent::Omp));
        assert_eq!(terminal.state, AgentState::Working);

        let change = terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Omp),
            AgentState::Blocked,
            true,
            false,
            false,
        );

        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.state, AgentState::Working);
        assert!(change.is_none());
    }

    #[test]
    fn session_only_report_does_not_create_hook_authority() {
        for (agent, source, label, session_id) in [
            (Agent::Codex, "herdr:codex", "codex", "codex-session"),
            (Agent::Devin, "herdr:devin", "devin", "devin-session"),
        ] {
            let mut terminal = test_terminal();
            terminal.set_detected_state(Some(agent), AgentState::Idle);

            let mutation = terminal.set_agent_session_ref(
                source.into(),
                label.into(),
                crate::agent_resume::AgentSessionRef::id(session_id),
                Some(1),
            );

            assert!(mutation.is_some());
            assert!(terminal.hook_authority.is_none());
            assert!(!terminal.full_lifecycle_hook_authority_active());
            assert_eq!(terminal.state, AgentState::Idle);

            terminal.set_detected_state_with_screen_signals_at(
                Some(agent),
                AgentState::Working,
                false,
                false,
                false,
                false,
                Instant::now(),
            );

            assert_eq!(terminal.state, AgentState::Working);
        }
    }

    #[test]
    fn startup_session_claim_activates_full_lifecycle_integrations() {
        for (agent, source, label) in [
            (Agent::Kimi, "herdr:kimi", "kimi"),
            (Agent::Kilo, "herdr:kilo", "kilo"),
        ] {
            let mut terminal = test_terminal();
            terminal.set_detected_state(Some(agent), AgentState::Idle);
            let session_ref = crate::agent_resume::AgentSessionRef::id(format!("{label}-root"));

            let session = terminal.set_agent_session_ref_for_session_start(
                source.into(),
                label.into(),
                session_ref.clone(),
                Some(10),
                Some("startup".into()),
            );
            let working = terminal.set_hook_authority_with_session_ref(
                source.into(),
                label.into(),
                AgentState::Working,
                None,
                session_ref,
                Some(11),
            );

            assert!(
                session.is_some(),
                "{label} should accept its startup session"
            );
            assert!(
                working.is_some(),
                "{label} should accept state after startup"
            );
            assert_eq!(terminal.state, AgentState::Working);
        }
    }

    #[test]
    fn session_identity_claims_leave_state_to_detection() {
        for (source, label, agent, start_source, replacement_source) in [
            (
                "herdr:hermes",
                "hermes",
                Agent::Hermes,
                Some("startup"),
                Some("resume"),
            ),
            (
                "herdr:antigravity_cli",
                "agy",
                Agent::Antigravity,
                None,
                None,
            ),
        ] {
            let mut terminal = test_terminal();
            terminal.set_detected_state(Some(agent), AgentState::Idle);
            let first_ref =
                crate::agent_resume::AgentSessionRef::id(format!("{label}-root")).unwrap();
            let first = terminal.set_agent_session_ref_for_session_start(
                source.into(),
                label.into(),
                Some(first_ref.clone()),
                Some(10),
                start_source.map(str::to_string),
            );

            assert!(first.is_some(), "{label} should accept its session");
            assert!(terminal.hook_authority.is_none());
            assert_eq!(terminal.state, AgentState::Idle);
            assert_eq!(
                terminal
                    .persisted_agent_session
                    .as_ref()
                    .map(|session| &session.session_ref),
                Some(&first_ref)
            );

            terminal.set_detected_state(Some(agent), AgentState::Working);
            let replacement_ref =
                crate::agent_resume::AgentSessionRef::id(format!("{label}-replacement")).unwrap();
            let replacement = terminal.set_agent_session_ref_for_session_start(
                source.into(),
                label.into(),
                Some(replacement_ref.clone()),
                Some(11),
                start_source.map(str::to_string),
            );

            assert!(
                replacement.is_some_and(|mutation| mutation.session_ref_changed),
                "{label} should replace its detected session"
            );
            assert!(terminal.hook_authority.is_none());
            assert_eq!(terminal.state, AgentState::Working);
            assert_eq!(
                terminal
                    .persisted_agent_session
                    .as_ref()
                    .map(|session| &session.session_ref),
                Some(&replacement_ref)
            );

            let legacy_state = terminal.set_hook_authority_with_session_ref(
                source.into(),
                label.into(),
                AgentState::Blocked,
                None,
                Some(replacement_ref.clone()),
                Some(12),
            );
            assert!(legacy_state.is_none());
            assert!(terminal.hook_authority.is_none());
            assert_eq!(terminal.state, AgentState::Working);

            terminal.set_detected_state(None, AgentState::Unknown);
            let background_ref =
                crate::agent_resume::AgentSessionRef::id(format!("{label}-background")).unwrap();
            let background_replacement = terminal.set_agent_session_ref_for_session_start(
                source.into(),
                label.into(),
                Some(background_ref.clone()),
                Some(13),
                replacement_source.map(str::to_string),
            );
            assert!(
                background_replacement.is_none(),
                "{label} should reject a background replacement"
            );
            assert_eq!(
                terminal
                    .persisted_agent_session
                    .as_ref()
                    .map(|session| &session.session_ref),
                Some(&replacement_ref)
            );

            terminal.set_detected_state(Some(agent), AgentState::Idle);
            let retried_replacement = terminal.set_agent_session_ref_for_session_start(
                source.into(),
                label.into(),
                Some(background_ref.clone()),
                Some(14),
                replacement_source.map(str::to_string),
            );
            assert!(
                retried_replacement.is_some_and(|mutation| mutation.session_ref_changed),
                "{label} should replace the session once detected"
            );
            assert_eq!(
                terminal
                    .persisted_agent_session
                    .as_ref()
                    .map(|session| &session.session_ref),
                Some(&background_ref)
            );
        }
    }

    #[test]
    fn pi_session_replacement_reports_reanchor_full_lifecycle_authority() {
        for reason in ["new", "resume", "fork"] {
            let mut terminal = test_terminal();
            let old_session = test_session_path(&format!("pi-{reason}-old.jsonl"));
            let new_session = test_session_path(&format!("pi-{reason}-new.jsonl"));
            terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
            terminal.set_hook_authority_with_session_ref(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Idle,
                None,
                crate::agent_resume::AgentSessionRef::path(old_session),
                Some(10),
            );

            let session_report = terminal.set_agent_session_ref_for_session_start(
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRef::path(new_session.clone()),
                Some(11),
                Some(reason.into()),
            );

            assert!(
                session_report.is_some(),
                "{reason} should replace the previous Pi session"
            );
            assert!(terminal.hook_authority.is_none());

            let working = terminal.set_hook_authority_with_session_ref(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                crate::agent_resume::AgentSessionRef::path(new_session.clone()),
                Some(12),
            );

            assert!(
                working.is_some(),
                "{reason} should accept working for the replacement session"
            );
            assert_eq!(terminal.state, AgentState::Working);
            assert_eq!(
                terminal.hook_authority.as_ref().unwrap().session_ref,
                crate::agent_resume::AgentSessionRef::path(new_session)
            );
        }
    }

    #[test]
    fn pi_resume_reactivates_a_previously_stale_session() {
        let mut terminal = test_terminal();
        let session_a = test_session_path("pi-session-a.jsonl");
        let session_b = test_session_path("pi-session-b.jsonl");
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            crate::agent_resume::AgentSessionRef::path(session_a.clone()),
            Some(10),
        );

        terminal.set_agent_session_ref_for_session_start(
            "herdr:pi".into(),
            "pi".into(),
            crate::agent_resume::AgentSessionRef::path(session_b.clone()),
            Some(11),
            Some("new".into()),
        );
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            crate::agent_resume::AgentSessionRef::path(session_b.clone()),
            Some(12),
        );

        let resumed = terminal.set_agent_session_ref_for_session_start(
            "herdr:pi".into(),
            "pi".into(),
            crate::agent_resume::AgentSessionRef::path(session_a.clone()),
            Some(13),
            Some("resume".into()),
        );
        let working = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_a.clone()),
            Some(14),
        );

        assert!(resumed.is_some());
        assert!(working.is_some());
        assert_eq!(terminal.state, AgentState::Working);
        assert_eq!(
            terminal.hook_authority.as_ref().unwrap().session_ref,
            crate::agent_resume::AgentSessionRef::path(session_a)
        );

        let late_session_b = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            crate::agent_resume::AgentSessionRef::path(session_b),
            Some(15),
        );
        assert!(late_session_b.is_none());
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn pi_startup_adopts_persisted_session_without_live_authority() {
        let mut terminal = test_terminal();
        let old_session = test_session_path("pi-startup-old.jsonl");
        let new_session = test_session_path("pi-startup-new.jsonl");
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:pi".into(),
            agent: "pi".into(),
            session_ref: crate::agent_resume::AgentSessionRef::path(old_session)
                .expect("test session path should be valid"),
            transcript_path: None,
        });

        let startup = terminal.set_agent_session_ref_for_session_start(
            "herdr:pi".into(),
            "pi".into(),
            crate::agent_resume::AgentSessionRef::path(new_session.clone()),
            Some(11),
            Some("startup".into()),
        );

        assert!(startup.is_some());
        assert_eq!(
            terminal.current_session_identity_for_persistence(),
            Some((
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRefKind::Path,
                new_session,
            ))
        );
    }

    #[test]
    fn pi_non_replacement_reports_preserve_full_lifecycle_authority() {
        for reason in [None, Some("reload"), Some("startup")] {
            let mut terminal = test_terminal();
            let old_session = test_session_path("pi-current.jsonl");
            let new_session = test_session_path("pi-unexpected.jsonl");
            terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
            anchor_full_lifecycle_session(
                &mut terminal,
                Agent::Pi,
                "herdr:pi",
                "pi",
                crate::agent_resume::AgentSessionRef::path(old_session.clone()).unwrap(),
            );
            terminal.set_hook_authority_with_session_ref(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Idle,
                None,
                crate::agent_resume::AgentSessionRef::path(old_session.clone()),
                Some(10),
            );

            let session_report = terminal.set_agent_session_ref_for_session_start(
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRef::path(new_session.clone()),
                Some(11),
                reason.map(str::to_string),
            );
            let working = terminal.set_hook_authority_with_session_ref(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                crate::agent_resume::AgentSessionRef::path(new_session),
                Some(12),
            );

            assert!(session_report.is_none());
            assert!(working.is_none());
            assert_eq!(terminal.state, AgentState::Idle);
            assert_eq!(
                terminal.hook_authority.as_ref().unwrap().session_ref,
                crate::agent_resume::AgentSessionRef::path(old_session),
                "{reason:?} must not replace the current Pi session"
            );
        }
    }

    #[test]
    fn omp_resume_session_report_reanchors_full_lifecycle_authority() {
        let mut terminal = test_terminal();
        let old_session = test_session_path("omp-old.jsonl");
        let new_session = test_session_path("omp-new.jsonl");
        terminal.set_detected_state(Some(Agent::Omp), AgentState::Idle);
        terminal.set_hook_authority_with_session_ref(
            "herdr:omp".into(),
            "omp".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(old_session.clone()),
            Some(10),
        );

        let session_report = terminal.set_agent_session_ref_for_session_start(
            "herdr:omp".into(),
            "omp".into(),
            crate::agent_resume::AgentSessionRef::path(new_session.clone()),
            Some(11),
            Some("resume".into()),
        );

        assert!(session_report.is_some());
        assert!(terminal.hook_authority.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .unwrap()
                .session_ref,
            crate::agent_resume::AgentSessionRef::path(new_session.clone()).unwrap()
        );

        let blocked = terminal.set_hook_authority_with_session_ref(
            "herdr:omp".into(),
            "omp".into(),
            AgentState::Blocked,
            Some("waiting".into()),
            crate::agent_resume::AgentSessionRef::path(new_session.clone()),
            Some(12),
        );

        assert!(blocked.is_some());
        assert_eq!(terminal.state, AgentState::Blocked);
        assert_eq!(
            terminal.hook_authority.as_ref().unwrap().session_ref,
            crate::agent_resume::AgentSessionRef::path(new_session)
        );

        let stale = terminal.set_hook_authority_with_session_ref(
            "herdr:omp".into(),
            "omp".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(old_session),
            Some(13),
        );

        assert!(stale.is_none());
        assert_eq!(terminal.state, AgentState::Blocked);
    }

    #[test]
    fn late_full_lifecycle_hook_with_same_session_after_process_exit_does_not_reacquire_authority()
    {
        let now = Instant::now();
        let mut terminal = test_terminal();
        let session_path = test_session_path("pi.jsonl");
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path.clone()),
            Some(20),
        );

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_millis(1),
        );
        let late = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path),
            Some(21),
        );

        assert!(late.is_none());
        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.state, AgentState::Idle);
    }

    #[test]
    fn live_full_lifecycle_hook_rejects_different_session_ref_for_same_source() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("one.jsonl")).unwrap(),
        );
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(test_session_path("one.jsonl")),
            Some(20),
        );

        let mutation = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            crate::agent_resume::AgentSessionRef::path(test_session_path("two.jsonl")),
            Some(21),
        );

        assert!(mutation.is_none());
        assert_eq!(terminal.state, AgentState::Working);
        assert_eq!(
            terminal
                .hook_authority
                .as_ref()
                .and_then(|authority| authority.session_ref.as_ref())
                .map(|session_ref| session_ref.value.as_str()),
            Some(test_session_path("one.jsonl").as_str())
        );
    }

    #[test]
    fn fresh_detected_process_keeps_old_session_suppressed_after_process_exit() {
        let mut terminal = test_terminal();
        let old_session = test_session_path("old-process-exit.jsonl");
        let new_session = test_session_path("new-process-exit.jsonl");
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(old_session.clone()),
            Some(1000),
        );
        let process_exit_seen_at = Instant::now() + Duration::from_secs(1);
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            process_exit_seen_at,
        );

        let fresh_process_seen_at = process_exit_seen_at + Duration::from_millis(1);
        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            fresh_process_seen_at,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            fresh_process_seen_at + Duration::from_millis(1),
        );

        let late_old = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(old_session),
            Some(500),
        );
        let fresh_new = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(new_session.clone()),
            Some(501),
        );

        assert!(late_old.is_none());
        assert!(fresh_new.is_none());
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRef::path(new_session),
                Some(400),
                Some("startup".into()),
            )
            .expect("fresh session should activate the buffered report");
        assert!(terminal.hook_authority.is_some());
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn rapid_restart_replays_reports_that_arrive_before_process_evidence() {
        let mut terminal = test_terminal();
        let session_path = test_session_path("reports-before-process-evidence.jsonl");
        let now = Instant::now();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path.clone()),
            Some(1000),
            now,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_millis(1),
        );

        let lower_sequence = terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path.clone()),
            Some(1001),
            now + Duration::from_millis(2),
        );
        let missing_sequence = terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path.clone()),
            None,
            now + Duration::from_millis(3),
        );
        let buffered_working = terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path.clone()),
            Some(2001),
            now + Duration::from_millis(4),
        );
        let startup = terminal.set_agent_session_ref_for_session_start(
            "herdr:pi".into(),
            "pi".into(),
            crate::agent_resume::AgentSessionRef::path(session_path),
            Some(2000),
            Some("startup".into()),
        );
        assert!(startup.is_none());
        assert!(lower_sequence.is_none());
        assert!(missing_sequence.is_none());
        assert!(buffered_working.is_none());
        assert!(!terminal.full_lifecycle_hook_authority_active());

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            false,
            now + Duration::from_millis(5),
        );

        assert!(terminal.full_lifecycle_hook_authority_active());
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn process_exit_discards_unclaimed_buffered_state_from_that_generation() {
        let mut terminal = test_terminal();
        let old_session = test_session_path("buffered-exit-old.jsonl");
        let shared_session = test_session_path("buffered-exit-shared.jsonl");
        let now = Instant::now();
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(old_session.clone()).unwrap(),
        );
        terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(old_session),
            Some(1000),
            now,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_millis(1),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            false,
            now + Duration::from_millis(2),
        );
        terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(shared_session.clone()),
            Some(500),
            now + Duration::from_millis(3),
        );

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_millis(4),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            false,
            now + Duration::from_millis(5),
        );
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRef::path(shared_session),
                Some(100),
                Some("startup".into()),
            )
            .expect("new generation session claim");

        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.state, AgentState::Idle);
    }

    #[test]
    fn queued_fresh_process_evidence_uses_process_exit_observation_time() {
        let mut terminal = test_terminal();
        let session_path = test_session_path("queued-after-process-exit.jsonl");
        let process_exit_at = Instant::now() - Duration::from_secs(1);
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path.clone()),
            Some(1000),
            process_exit_at - Duration::from_millis(1),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            process_exit_at,
        );

        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            process_exit_at + Duration::from_millis(1),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            false,
            process_exit_at + Duration::from_millis(2),
        );
        let startup = terminal.set_agent_session_ref_for_session_start(
            "herdr:pi".into(),
            "pi".into(),
            crate::agent_resume::AgentSessionRef::path(session_path),
            Some(2000),
            Some("startup".into()),
        );

        assert!(startup.is_some());
    }

    #[test]
    fn different_session_after_process_exit_waits_for_fresh_process_evidence() {
        let mut terminal = test_terminal();
        let old_session = test_session_path("old-before-process-exit.jsonl");
        let new_session = test_session_path("new-after-process-exit.jsonl");
        let now = Instant::now();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(old_session),
            Some(1000),
            now,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_millis(1),
        );

        let early_new = terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(new_session.clone()),
            Some(500),
            now + Duration::from_millis(2),
        );

        assert!(early_new.is_none());
        assert!(terminal.hook_authority.is_none());

        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(3),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(4),
        );
        let fresh_new = terminal.set_agent_session_ref_for_session_start(
            "herdr:pi".into(),
            "pi".into(),
            crate::agent_resume::AgentSessionRef::path(new_session),
            Some(400),
            Some("startup".into()),
        );

        assert!(fresh_new.is_some());
        assert!(terminal.hook_authority.is_some());
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn missing_session_after_process_exit_waits_for_fresh_process_evidence() {
        let mut terminal = test_terminal();
        let old_session = test_session_path("old-before-nosession-process-exit.jsonl");
        let now = Instant::now();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(old_session),
            Some(1000),
            now,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_millis(1),
        );

        let early_without_session = terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
            Some(500),
            now + Duration::from_millis(2),
        );

        assert!(early_without_session.is_none());
        assert!(terminal.hook_authority.is_none());

        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(3),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(4),
        );
        let fresh_without_session = terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
            Some(500),
            now + Duration::from_millis(5),
        );
        assert!(fresh_without_session.is_none());
        assert!(terminal.hook_authority.is_none());

        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRef::path(test_session_path(
                    "fresh-after-nosession-process-exit.jsonl",
                )),
                Some(600),
                Some("startup".into()),
            )
            .expect("fresh root session should claim the process generation");
        let child_update = terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
            Some(601),
            now + Duration::from_millis(6),
        );

        assert!(child_update.is_some());
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn mastracode_session_start_replaces_current_root_session() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Mastracode), AgentState::Idle);
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:mastracode".into(),
                "mastracode".into(),
                crate::agent_resume::AgentSessionRef::id("mastracode-old"),
                Some(20),
                Some("startup".into()),
            )
            .expect("initial root session");

        let replacement = terminal.set_agent_session_ref_for_session_start(
            "herdr:mastracode".into(),
            "mastracode".into(),
            crate::agent_resume::AgentSessionRef::id("mastracode-new"),
            Some(21),
            Some("startup".into()),
        );

        assert!(replacement.is_some_and(|mutation| mutation.session_ref_changed));
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("mastracode-new")
        );
    }

    #[test]
    fn omp_reacquires_full_lifecycle_hook_after_process_exit_with_fresh_process_and_session_ref() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Omp), AgentState::Idle);
        terminal.set_hook_authority_at(
            "herdr:omp".into(),
            "omp".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::id("omp-old"),
            Some(1000),
            now,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Omp),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_millis(1),
        );

        let stale = terminal.set_hook_authority_with_session_ref(
            "herdr:omp".into(),
            "omp".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::id("omp-old"),
            Some(500),
        );
        assert!(stale.is_none());
        assert!(terminal.hook_authority.is_none());

        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(2),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Omp),
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(3),
        );
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:omp".into(),
                "omp".into(),
                crate::agent_resume::AgentSessionRef::id("omp-new"),
                Some(400),
                Some("startup".into()),
            )
            .expect("fresh process and session should claim the pane");
        let fresh = terminal.set_hook_authority_with_session_ref(
            "herdr:omp".into(),
            "omp".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::id("omp-new"),
            Some(500),
        );

        assert!(fresh.is_some());
        assert!(terminal.hook_authority.is_some());
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn visible_blocker_overrides_non_blocked_hook_for_same_agent() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        terminal.set_hook_authority(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Working,
            None,
            None,
        );

        let change = terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Codex),
            AgentState::Blocked,
            true,
            false,
            false,
        );

        assert_eq!(terminal.fallback_state, AgentState::Blocked);
        assert_eq!(terminal.state, AgentState::Blocked);
        assert_eq!(change.unwrap().previous_state, AgentState::Working);
    }

    #[test]
    fn visible_blocker_does_not_override_full_lifecycle_hook_authority() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("root.jsonl")).unwrap(),
        );
        terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
        );

        let change = terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Pi),
            AgentState::Blocked,
            true,
            false,
            false,
        );

        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.state, AgentState::Working);
        assert!(change.is_none());
    }

    #[test]
    fn weak_blocked_fallback_does_not_override_hook_authority() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        terminal.set_hook_authority(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Working,
            None,
            None,
        );

        let change = terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Codex),
            AgentState::Blocked,
            false,
            false,
            false,
        );

        assert_eq!(terminal.fallback_state, AgentState::Blocked);
        assert_eq!(terminal.state, AgentState::Working);
        assert!(change.is_none());
    }

    #[test]
    fn hook_blocked_wins_over_visible_blocker() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Working);
        terminal.set_hook_authority(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Blocked,
            None,
            None,
        );

        terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Codex),
            AgentState::Blocked,
            true,
            false,
            false,
        );

        assert_eq!(terminal.state, AgentState::Blocked);
        assert!(terminal.hook_authority.is_some());
    }

    #[test]
    fn visible_blocker_does_not_override_different_agent_hook() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(None, AgentState::Unknown);
        terminal.set_hook_authority(
            "custom:agent".into(),
            "custom-agent".into(),
            AgentState::Working,
            None,
            None,
        );

        terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Codex),
            AgentState::Blocked,
            true,
            false,
            false,
        );

        assert_eq!(terminal.effective_agent_label(), Some("custom-agent"));
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn fallback_idle_does_not_override_hook_working() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Working);
        terminal.set_hook_authority_at(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Working,
            None,
            None,
            None,
            now,
        );

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Idle,
            false,
            true,
            false,
            false,
            now + Duration::from_secs(10),
        );

        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn fallback_idle_does_not_override_full_lifecycle_hook_working() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Working);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::OpenCode,
            "herdr:opencode",
            "opencode",
            crate::agent_resume::AgentSessionRef::id("opencode-root").unwrap(),
        );
        terminal.set_hook_authority_at(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Working,
            None,
            None,
            None,
            now,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::OpenCode),
            AgentState::Idle,
            false,
            true,
            false,
            false,
            now + Duration::from_secs(10),
        );

        assert_eq!(terminal.fallback_state, AgentState::Working);
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn visible_working_does_not_override_hook_idle_for_same_agent() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        terminal.set_hook_authority_at(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Idle,
            None,
            None,
            None,
            now,
        );

        let change = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Working,
            false,
            false,
            true,
            false,
            now + Duration::from_millis(1),
        );

        assert_eq!(terminal.fallback_state, AgentState::Working);
        assert_eq!(terminal.state, AgentState::Idle);
        assert!(change.effective_state_change.is_none());
    }

    #[test]
    fn visible_working_does_not_override_full_lifecycle_hook_idle() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Kimi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Kimi,
            "herdr:kimi",
            "kimi",
            crate::agent_resume::AgentSessionRef::id("kimi-root").unwrap(),
        );
        terminal.set_hook_authority_at(
            "herdr:kimi".into(),
            "kimi".into(),
            AgentState::Idle,
            None,
            None,
            None,
            now,
        );

        let change = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Kimi),
            AgentState::Working,
            false,
            false,
            true,
            false,
            now + Duration::from_millis(1),
        );

        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.state, AgentState::Idle);
        assert!(change.effective_state_change.is_none());
    }

    #[test]
    fn detected_working_fallback_is_ignored_under_full_lifecycle_hook_authority() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Kilo), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Kilo,
            "herdr:kilo",
            "kilo",
            crate::agent_resume::AgentSessionRef::id("kilo-root").unwrap(),
        );
        terminal.set_hook_authority_at(
            "herdr:kilo".into(),
            "kilo".into(),
            AgentState::Idle,
            None,
            None,
            None,
            now,
        );

        let change = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Kilo),
            AgentState::Working,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(1),
        );

        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.state, AgentState::Idle);
        assert!(change.effective_state_change.is_none());
    }

    #[test]
    fn visible_working_does_not_hold_against_newer_claude_hook_idle() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Working,
            false,
            false,
            true,
            false,
            now,
        );

        let change = terminal.set_hook_authority_at(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Idle,
            None,
            None,
            None,
            now + Duration::from_millis(100),
        );

        assert_eq!(terminal.state, AgentState::Idle);
        assert_eq!(
            change
                .unwrap()
                .effective_state_change
                .unwrap()
                .previous_state,
            AgentState::Working
        );
    }

    #[test]
    fn refreshed_visible_working_does_not_override_newer_hook_blocked() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Codex),
            AgentState::Working,
            false,
            false,
            true,
            false,
            now,
        );
        terminal.set_hook_authority_at(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Blocked,
            None,
            None,
            None,
            now + Duration::from_millis(1201),
        );

        assert_eq!(terminal.state, AgentState::Blocked);

        let change = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Codex),
            AgentState::Working,
            false,
            false,
            true,
            false,
            now + Duration::from_millis(2000),
        );

        assert_eq!(terminal.fallback_state, AgentState::Working);
        assert_eq!(terminal.state, AgentState::Blocked);
        assert!(change.effective_state_change.is_none());
    }

    #[test]
    fn fallback_idle_does_not_override_other_agent_hook_working() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Working);
        terminal.set_hook_authority(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Working,
            None,
            None,
        );

        let change = terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Codex),
            AgentState::Idle,
            false,
            true,
            false,
        );

        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.state, AgentState::Working);
        assert!(change.is_none());
    }

    #[test]
    fn known_hook_authority_does_not_override_different_detected_agent() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Grok), AgentState::Working);
        let change = terminal.set_hook_authority(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Blocked,
            None,
            None,
        );

        assert!(change.is_none());
        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.detected_agent, Some(Agent::Grok));
        assert_eq!(terminal.effective_agent_label(), Some("grok"));
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn detected_agent_clears_conflicting_known_hook_authority() {
        let mut terminal = test_terminal();
        terminal.set_hook_authority(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Blocked,
            None,
            None,
        );

        terminal.set_detected_state(Some(Agent::Grok), AgentState::Working);

        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.detected_agent, Some(Agent::Grok));
        assert_eq!(terminal.effective_agent_label(), Some("grok"));
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn border_label_prefers_manual_label_over_agent_label() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);

        assert_eq!(terminal.border_label(false), None);
        assert_eq!(terminal.border_label(true).as_deref(), Some("claude"));

        terminal.set_manual_label(" reviewer ".into());
        assert_eq!(terminal.border_label(false).as_deref(), Some("reviewer"));
        assert_eq!(terminal.border_label(true).as_deref(), Some("reviewer"));

        terminal.set_manual_label("   ".into());
        assert_eq!(terminal.border_label(true).as_deref(), Some("claude"));

        terminal.set_manual_label("reviewer".into());
        terminal.clear_manual_label();
        assert_eq!(terminal.border_label(true).as_deref(), Some("claude"));
    }

    #[test]
    fn hook_authority_survives_unrelated_detected_agent_clear() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority(
            "herdr:custom".into(),
            "custom-agent".into(),
            AgentState::Working,
            None,
            None,
        );

        terminal.set_detected_state(None, AgentState::Unknown);

        assert!(terminal.hook_authority.is_some());
        assert_eq!(terminal.detected_agent, None);
        assert_eq!(terminal.effective_agent_label(), Some("custom-agent"));
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn full_lifecycle_hook_authority_ignores_detected_agent_clear_without_process_exit() {
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("root.jsonl")).unwrap(),
        );
        terminal.set_hook_authority_at(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
            None,
            now,
        );

        let change = terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_millis(1),
        );

        assert!(terminal.hook_authority.is_some());
        assert_eq!(terminal.detected_agent, Some(Agent::Pi));
        assert_eq!(terminal.fallback_state, AgentState::Idle);
        assert_eq!(terminal.state, AgentState::Working);
        assert!(change.effective_state_change.is_none());
    }

    #[test]
    fn detected_agent_clear_clears_matching_hook_authority() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Cursor), AgentState::Idle);
        terminal.set_hook_authority(
            "herdr:cursor".into(),
            "cursor".into(),
            AgentState::Idle,
            None,
            None,
        );

        terminal.set_detected_state(None, AgentState::Unknown);

        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.detected_agent, None);
        assert_eq!(terminal.fallback_state, AgentState::Unknown);
        assert_eq!(terminal.effective_agent_label(), None);
        assert_eq!(terminal.state, AgentState::Unknown);
    }

    #[test]
    fn detected_agent_clear_clears_matching_working_hook_authority() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Working);
        terminal.set_hook_authority(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Working,
            None,
            None,
        );

        terminal.set_detected_state(None, AgentState::Unknown);

        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.detected_agent, None);
        assert_eq!(terminal.effective_agent_label(), None);
        assert_eq!(terminal.state, AgentState::Unknown);
    }

    #[test]
    fn process_exit_clears_matching_hook_authority_before_reporting_idle() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Working);
        terminal.set_hook_authority(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Working,
            None,
            None,
        );

        terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Codex),
            AgentState::Idle,
            false,
            false,
            true,
        );

        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.detected_agent, Some(Agent::Codex));
        assert_eq!(terminal.effective_agent_label(), None);
        assert_eq!(terminal.state, AgentState::Idle);
    }

    #[test]
    fn stale_visible_screen_signal_does_not_override_newer_hook_authority() {
        let mut terminal = test_terminal();
        let observed = Instant::now();
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Working,
            false,
            false,
            true,
            false,
            observed,
        );
        terminal.set_hook_authority_at(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Working,
            None,
            None,
            Some(1),
            observed + Duration::from_secs(1),
        );

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Idle,
            false,
            true,
            false,
            false,
            observed,
        );

        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn stale_process_exit_preserves_newer_custom_authority() {
        let mut terminal = test_terminal();
        let observed = Instant::now();
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            false,
            observed,
        );
        terminal.set_hook_authority_at(
            "custom:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
            Some(100),
            observed + Duration::from_secs(1),
        );

        let mutation = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            observed,
        );

        assert!(!mutation.agent_released);
        assert_eq!(terminal.state, AgentState::Working);
        assert_eq!(
            terminal
                .hook_authority
                .as_ref()
                .map(|hook| hook.source.as_str()),
            Some("custom:pi")
        );
    }

    #[test]
    fn custom_authority_reanchors_sequence_after_process_restart() {
        let mut terminal = test_terminal();
        let observed = Instant::now();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority_at(
            "custom:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            None,
            Some(100),
            observed,
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            observed + Duration::from_millis(1),
        );
        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            observed + Duration::from_millis(2),
        );

        assert!(terminal
            .release_agent_with_mutation("custom:pi", "pi", Some(200))
            .is_none());
        assert!(terminal
            .clear_hook_authority_with_mutation(Some("custom:pi"), Some(201))
            .is_none());
        assert!(terminal
            .set_hook_authority(
                "custom:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                Some(1),
            )
            .is_none());
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            false,
            observed + Duration::from_millis(3),
        );
        assert!(terminal
            .set_hook_authority(
                "custom:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                Some(1),
            )
            .is_some());
    }

    #[test]
    fn process_exit_clears_newer_same_agent_hook_authority() {
        let mut terminal = test_terminal();
        let observed = Instant::now();
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Codex),
            AgentState::Working,
            false,
            false,
            false,
            false,
            observed,
        );
        terminal.set_hook_authority_at(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Working,
            None,
            None,
            Some(1),
            observed,
        );
        terminal.set_hook_authority_at(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Working,
            None,
            None,
            Some(2),
            observed + Duration::from_secs(1),
        );

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Codex),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            observed,
        );

        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.state, AgentState::Idle);
        assert_eq!(terminal.effective_agent_label(), None);
    }

    #[test]
    fn detected_agent_change_clears_previous_matching_hook_authority() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        terminal.set_hook_authority(
            "herdr:codex".into(),
            "codex".into(),
            AgentState::Idle,
            None,
            None,
        );

        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Working);

        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.detected_agent, Some(Agent::OpenCode));
        assert_eq!(terminal.effective_agent_label(), Some("opencode"));
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn stale_hook_report_sequence_is_ignored_for_same_source() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("root.jsonl")).unwrap(),
        );
        terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            Some(20),
        );

        let change = terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            Some(19),
        );

        assert!(change.is_none());
        assert_eq!(terminal.state, AgentState::Working);
        assert_eq!(
            terminal.hook_authority.as_ref().unwrap().state,
            AgentState::Working
        );
    }

    #[test]
    fn accepted_hook_report_stores_session_ref() {
        let mut terminal = test_terminal();
        let session_path = test_session_path("pi.jsonl");
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(session_path.clone()).unwrap(),
        );
        let mutation = terminal
            .set_hook_authority_with_session_ref(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                crate::agent_resume::AgentSessionRef::path(session_path.clone()),
                Some(20),
            )
            .expect("accepted report");

        assert!(!mutation.session_ref_changed);
        assert_eq!(
            terminal
                .hook_authority
                .as_ref()
                .and_then(|authority| authority.session_ref.as_ref())
                .map(|session_ref| (&session_ref.kind, session_ref.value.as_str())),
            Some((
                &crate::agent_resume::AgentSessionRefKind::Path,
                session_path.as_str()
            ))
        );
    }

    #[test]
    fn stale_hook_report_cannot_overwrite_session_ref() {
        let mut terminal = test_terminal();
        let session_path = test_session_path("pi.jsonl");
        let new_session_path = test_session_path("new.jsonl");
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(session_path.clone()).unwrap(),
        );
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path.clone()),
            Some(20),
        );

        let mutation = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(new_session_path),
            Some(19),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .hook_authority
                .as_ref()
                .and_then(|authority| authority.session_ref.as_ref())
                .map(|session_ref| session_ref.value.as_str()),
            Some(session_path.as_str())
        );
    }

    #[test]
    fn accepted_hook_report_without_session_ref_clears_previous_ref() {
        let mut terminal = test_terminal();
        let session_path = test_session_path("pi.jsonl");
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(session_path.clone()).unwrap(),
        );
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path),
            Some(20),
        );

        let mutation = terminal
            .set_hook_authority_with_session_ref(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                None,
                Some(21),
            )
            .expect("accepted report");

        assert!(mutation.session_ref_changed);
        assert!(mutation.effective_state_change.is_none());
        assert!(terminal
            .hook_authority
            .as_ref()
            .unwrap()
            .session_ref
            .is_none());
    }

    #[test]
    fn different_same_agent_session_ref_is_ignored_until_current_session_clears() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal.set_agent_session_ref(
            "herdr:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("nested-session"),
            Some(21),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal.hook_report_sequences.get("herdr:claude"),
            Some(&21)
        );
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("claude-session")
        );
    }

    #[test]
    fn claude_startup_session_ref_does_not_replace_existing_session_ref() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("nested-session"),
            Some(21),
            Some("startup".into()),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("claude-session")
        );
    }

    #[test]
    fn claude_lifecycle_session_ref_replaces_existing_session_ref() {
        for session_start_source in ["clear", "resume", "compact"] {
            let mut terminal = test_terminal();
            terminal
                .set_agent_session_ref(
                    "herdr:claude".into(),
                    "claude".into(),
                    crate::agent_resume::AgentSessionRef::id("claude-session"),
                    Some(20),
                )
                .expect("initial session should be accepted");

            let next_session = format!("{session_start_source}-session");
            let mutation = terminal
                .set_agent_session_ref_for_session_start(
                    "herdr:claude".into(),
                    "claude".into(),
                    crate::agent_resume::AgentSessionRef::id(&next_session),
                    Some(21),
                    Some(session_start_source.into()),
                )
                .unwrap_or_else(|| panic!("{session_start_source} should replace the session"));

            assert!(
                mutation.session_ref_changed,
                "{session_start_source} should mark the session changed"
            );
            assert_eq!(
                terminal
                    .persisted_agent_session
                    .as_ref()
                    .map(|session| session.session_ref.value.as_str()),
                Some(next_session.as_str()),
                "{session_start_source} should store the replacement session"
            );
        }
    }

    /// Fork (session chains), characterization: the state layer never
    /// takes a Claude `fork` report by itself; the App decides whether a
    /// fork continues the pane's conversation and reports it as a resume.
    #[test]
    fn claude_fork_session_ref_does_not_replace_the_session_by_itself() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(20),
            )
            .expect("initial session should be accepted");
        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("fork-session"),
            Some(21),
            Some("fork".into()),
        );
        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("claude-session")
        );
    }

    /// Fork (session chains): a continued conversation moves every live
    /// record of the old id, and only those.
    #[test]
    fn a_continued_claude_session_moves_every_record_of_the_old_id() {
        let claude = |id: &str| crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id(id).unwrap(),
            transcript_path: None,
        };
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("old"),
                Some(20),
            )
            .expect("initial session should be accepted");
        terminal.set_process_agent_session(Some(claude("old")));
        let next = crate::agent_resume::PersistedAgentSession {
            transcript_path: Some(PathBuf::from("/tmp/p/new.jsonl")),
            ..claude("new")
        };

        assert!(!terminal.follow_continued_agent_session("other", next.clone()));
        assert!(terminal.follow_continued_agent_session("old", next.clone()));
        let current = terminal.persistable_agent_session().unwrap();
        assert_eq!(current.session_ref.value, "new");
        assert_eq!(
            current.transcript_path,
            Some(PathBuf::from("/tmp/p/new.jsonl"))
        );
        assert_eq!(
            terminal.process_agent_session().unwrap().session_ref.value,
            "new"
        );
        assert!(
            !terminal.follow_continued_agent_session("old", next.clone()),
            "nothing names the old id any more"
        );
        let codex = crate::agent_resume::PersistedAgentSession {
            source: "herdr:codex".into(),
            agent: "codex".into(),
            ..claude("codex")
        };
        assert!(!terminal.follow_continued_agent_session("new", codex));
    }

    #[test]
    fn codex_lifecycle_session_ref_replaces_existing_session_ref() {
        for session_start_source in ["startup", "clear", "resume", "compact"] {
            let mut terminal = test_terminal();
            terminal
                .set_agent_session_ref(
                    "herdr:codex".into(),
                    "codex".into(),
                    crate::agent_resume::AgentSessionRef::id("codex-session"),
                    Some(20),
                )
                .expect("initial session should be accepted");

            let next_session = format!("codex-{session_start_source}-session");
            let mutation = terminal
                .set_agent_session_ref_for_session_start(
                    "herdr:codex".into(),
                    "codex".into(),
                    crate::agent_resume::AgentSessionRef::id(&next_session),
                    Some(21),
                    Some(session_start_source.into()),
                )
                .unwrap_or_else(|| panic!("{session_start_source} should replace the session"));

            assert!(mutation.session_ref_changed);
            assert_eq!(
                terminal
                    .persisted_agent_session
                    .as_ref()
                    .map(|session| session.session_ref.value.as_str()),
                Some(next_session.as_str())
            );
        }
    }

    #[test]
    fn qwen_lifecycle_session_ref_replaces_existing_session_ref() {
        for session_start_source in ["startup", "clear", "resume", "compact", "branch"] {
            let mut terminal = test_terminal();
            terminal.set_detected_state(Some(Agent::Qwen), AgentState::Idle);
            terminal
                .set_agent_session_ref(
                    "herdr:qwen".into(),
                    "qwen".into(),
                    crate::agent_resume::AgentSessionRef::id("qwen-session"),
                    Some(20),
                )
                .expect("initial session should be accepted");

            let next_session = format!("qwen-{session_start_source}-session");
            let mutation = terminal
                .set_agent_session_ref_for_session_start(
                    "herdr:qwen".into(),
                    "qwen".into(),
                    crate::agent_resume::AgentSessionRef::id(&next_session),
                    Some(21),
                    Some(session_start_source.into()),
                )
                .unwrap_or_else(|| panic!("{session_start_source} should replace the session"));

            assert!(mutation.session_ref_changed);
            assert_eq!(
                terminal
                    .persisted_agent_session
                    .as_ref()
                    .map(|session| session.session_ref.value.as_str()),
                Some(next_session.as_str())
            );
        }
    }

    #[test]
    fn qwen_session_ref_does_not_replace_without_foreground_qwen() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:qwen".into(),
                "qwen".into(),
                crate::agent_resume::AgentSessionRef::id("qwen-parent"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:qwen".into(),
            "qwen".into(),
            crate::agent_resume::AgentSessionRef::id("qwen-branch"),
            Some(21),
            Some("branch".into()),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("qwen-parent")
        );
    }

    #[test]
    fn grok_new_session_ref_replaces_existing_session_ref() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:grok".into(),
                "grok".into(),
                crate::agent_resume::AgentSessionRef::id("grok-old"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal
            .set_agent_session_ref_for_session_start(
                "herdr:grok".into(),
                "grok".into(),
                crate::agent_resume::AgentSessionRef::id("grok-new"),
                Some(21),
                Some("new".into()),
            )
            .expect("new should replace the grok session");

        assert!(mutation.session_ref_changed);
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("grok-new")
        );
    }

    #[test]
    fn opencode_server_new_does_not_replace_existing_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:opencode".into(),
                "opencode".into(),
                crate::agent_resume::AgentSessionRef::id("opencode-visible"),
                None,
                Some("select".into()),
            )
            .expect("local selection should be accepted");

        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:opencode".into(),
            "opencode".into(),
            crate::agent_resume::AgentSessionRef::id("opencode-attached-client"),
            Some(21),
            Some("new".into()),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("opencode-visible")
        );
    }

    #[test]
    fn opencode_server_resume_does_not_replace_existing_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:opencode".into(),
                "opencode".into(),
                crate::agent_resume::AgentSessionRef::id("opencode-visible"),
                None,
                Some("select".into()),
            )
            .expect("local selection should be accepted");

        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:opencode".into(),
            "opencode".into(),
            crate::agent_resume::AgentSessionRef::id("opencode-attached-client"),
            Some(21),
            Some("resume".into()),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("opencode-visible")
        );
    }

    #[test]
    fn opencode_tui_selection_anchors_after_process_detection() {
        let mut terminal = test_terminal();
        let startup_selection = terminal.set_agent_session_ref_for_session_start(
            "herdr:opencode".into(),
            "opencode".into(),
            crate::agent_resume::AgentSessionRef::id("opencode-startup-selection"),
            None,
            Some("select".into()),
        );
        assert!(startup_selection.is_none());
        assert_eq!(
            terminal
                .suppressed_full_lifecycle_hook_reports
                .get("herdr:opencode")
                .and_then(|suppressed| suppressed.replacement_session_ref.as_ref())
                .map(|session| session.value.as_str()),
            Some("opencode-startup-selection")
        );

        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("opencode-startup-selection")
        );
        assert!(!terminal
            .suppressed_full_lifecycle_hook_reports
            .contains_key("herdr:opencode"));

        terminal.suppressed_full_lifecycle_hook_reports.insert(
            "herdr:opencode".into(),
            SuppressedFullLifecycleHookReport {
                agent_label: "opencode".into(),
                session_ref: None,
                observed_at: Instant::now(),
                reason: FullLifecycleHookSuppressionReason::ProcessExit,
                replacement_session_ref: None,
                pending_replacement_report: None,
            },
        );
        let selected = terminal
            .set_agent_session_ref_for_session_start(
                "herdr:opencode".into(),
                "opencode".into(),
                crate::agent_resume::AgentSessionRef::id("opencode-reselected"),
                None,
                Some("select".into()),
            )
            .expect("local TUI selection should reconcile generation suppression");

        assert!(selected.session_ref_changed);
        assert!(!terminal
            .suppressed_full_lifecycle_hook_reports
            .contains_key("herdr:opencode"));
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("opencode-reselected")
        );
        assert!(!terminal
            .hook_report_sequences
            .contains_key("herdr:opencode"));
    }

    #[test]
    fn opencode_child_prompt_reports_with_root_id_preserve_lifecycle_authority() {
        let mut terminal = test_terminal();
        let root = crate::agent_resume::AgentSessionRef::id("opencode-root").unwrap();
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::OpenCode,
            "herdr:opencode",
            "opencode",
            root.clone(),
        );

        // The plugin projects child permission/question events onto their root.
        for (seq, state) in [
            (20, AgentState::Working),
            (21, AgentState::Blocked),
            (22, AgentState::Working),
            (23, AgentState::Idle),
        ] {
            let mutation = terminal
                .set_hook_authority_with_session_ref(
                    "herdr:opencode".into(),
                    "opencode".into(),
                    state,
                    None,
                    Some(root.clone()),
                    Some(seq),
                )
                .expect("root-scoped lifecycle report should be accepted");
            assert!(!mutation.session_ref_changed);
            assert_eq!(terminal.state, state);
            assert_eq!(
                terminal
                    .hook_authority
                    .as_ref()
                    .unwrap()
                    .session_ref
                    .as_ref(),
                Some(&root)
            );
        }

        let foreign_child_prompt = terminal.set_hook_authority_with_session_ref(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Blocked,
            None,
            crate::agent_resume::AgentSessionRef::id("opencode-other-root"),
            Some(24),
        );
        assert!(foreign_child_prompt.is_none());
        assert_eq!(terminal.state, AgentState::Idle);
    }

    #[test]
    fn opencode_tui_selection_reanchors_full_lifecycle_authority() {
        let mut terminal = test_terminal();
        let old_session = crate::agent_resume::AgentSessionRef::id("opencode-newer").unwrap();
        let selected_session =
            crate::agent_resume::AgentSessionRef::id("opencode-selected-older").unwrap();
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::OpenCode,
            "herdr:opencode",
            "opencode",
            old_session.clone(),
        );
        terminal
            .set_hook_authority_with_session_ref(
                "herdr:opencode".into(),
                "opencode".into(),
                AgentState::Idle,
                None,
                Some(old_session.clone()),
                Some(20),
            )
            .expect("initial session should own lifecycle state");
        let attached_session =
            crate::agent_resume::AgentSessionRef::id("opencode-attached-client").unwrap();
        let attached = terminal.set_hook_authority_with_session_ref(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Working,
            None,
            Some(attached_session.clone()),
            Some(21),
        );
        assert!(attached.is_none());
        assert!(!terminal
            .suppressed_full_lifecycle_hook_reports
            .contains_key("herdr:opencode"));

        let selected = terminal
            .set_agent_session_ref_for_session_start(
                "herdr:opencode".into(),
                "opencode".into(),
                Some(selected_session.clone()),
                None,
                Some("select".into()),
            )
            .expect("selected session should replace the previous session");

        assert!(selected.session_ref_changed);
        assert!(terminal.hook_authority.is_none());
        assert!(!terminal
            .suppressed_full_lifecycle_hook_reports
            .contains_key("herdr:opencode"));
        assert_eq!(
            terminal.hook_report_sequences.get("herdr:opencode"),
            Some(&20)
        );
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| &session.session_ref),
            Some(&selected_session)
        );

        terminal
            .set_hook_authority_with_session_ref(
                "herdr:opencode".into(),
                "opencode".into(),
                AgentState::Working,
                None,
                Some(selected_session.clone()),
                Some(21),
            )
            .expect("selected session should regain lifecycle authority");
        assert_eq!(terminal.state, AgentState::Working);
        assert_eq!(
            terminal
                .hook_authority
                .as_ref()
                .and_then(|authority| authority.session_ref.as_ref()),
            Some(&selected_session)
        );

        let late_old_session = terminal.set_hook_authority_with_session_ref(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Idle,
            None,
            Some(old_session),
            Some(22),
        );
        assert!(late_old_session.is_none());
        assert_eq!(terminal.state, AgentState::Working);
        assert_eq!(
            terminal
                .hook_authority
                .as_ref()
                .and_then(|authority| authority.session_ref.as_ref()),
            Some(&selected_session)
        );

        let late_attached_session = terminal.set_hook_authority_with_session_ref(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Blocked,
            None,
            Some(attached_session),
            Some(23),
        );
        assert!(late_attached_session.is_none());
        assert_eq!(terminal.state, AgentState::Working);

        let final_session =
            crate::agent_resume::AgentSessionRef::id("opencode-final-selection").unwrap();
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:opencode".into(),
                "opencode".into(),
                Some(final_session.clone()),
                None,
                Some("select".into()),
            )
            .expect("another local selection should remain authoritative");
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| &session.session_ref),
            Some(&final_session)
        );
        assert!(!terminal
            .suppressed_full_lifecycle_hook_reports
            .contains_key("herdr:opencode"));
    }

    #[test]
    fn pi_session_replacement_clears_the_previous_sessions_alias() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRef::id("pi-old"),
                Some(20),
                Some("new".into()),
            )
            .expect("initial session should be accepted");
        terminal.set_agent_name("reviewer".into());

        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:pi".into(),
                "pi".into(),
                crate::agent_resume::AgentSessionRef::id("pi-new"),
                Some(21),
                Some("new".into()),
            )
            .expect("new should replace the session");

        assert!(terminal.agent_name.is_none());
    }

    #[test]
    fn managed_agent_name_survives_native_session_replacement() {
        let mut terminal = test_terminal();
        let now = Instant::now();
        terminal.begin_managed_agent(
            "reviewer".into(),
            Agent::OpenCode,
            now,
            Duration::ZERO,
            Duration::from_secs(1),
        );
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        assert!(terminal.reconcile_managed_agent_at(now, false));

        for session in ["opencode-old", "opencode-new"] {
            terminal
                .set_agent_session_ref_for_session_start(
                    "herdr:opencode".into(),
                    "opencode".into(),
                    crate::agent_resume::AgentSessionRef::id(session),
                    None,
                    Some("select".into()),
                )
                .expect("managed session should be accepted");
        }

        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert!(terminal.managed_agent_interactive_ready());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("opencode-new")
        );
    }

    #[test]
    fn opencode_session_ref_without_start_source_does_not_replace_existing() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:opencode".into(),
                "opencode".into(),
                crate::agent_resume::AgentSessionRef::id("opencode-old"),
                None,
                Some("select".into()),
            )
            .expect("local selection should be accepted");

        // session.updated reports carry no session_start_source, so a different
        // id must not displace the established session (cross-talk guard).
        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:opencode".into(),
            "opencode".into(),
            crate::agent_resume::AgentSessionRef::id("opencode-other"),
            Some(21),
            None,
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("opencode-old")
        );
    }

    #[test]
    fn different_owner_session_ref_does_not_replace_existing_session_ref() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:droid".into(),
                "droid".into(),
                crate::agent_resume::AgentSessionRef::id("droid-session"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("claude-session"),
            Some(21),
            Some("resume".into()),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal.persisted_agent_session.as_ref().map(|session| (
                session.source.as_str(),
                session.agent.as_str(),
                session.session_ref.value.as_str()
            )),
            Some(("herdr:droid", "droid", "droid-session"))
        );
    }

    #[test]
    fn grok_new_session_does_not_replace_a_different_owner() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("claude-session").unwrap(),
            transcript_path: None,
        });
        terminal.set_detected_state(Some(Agent::Grok), AgentState::Idle);

        let mutation = terminal.set_agent_session_ref_for_session_start(
            "herdr:grok".into(),
            "grok".into(),
            crate::agent_resume::AgentSessionRef::id("grok-session"),
            Some(21),
            Some("new".into()),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal.persisted_agent_session.as_ref().map(|session| (
                session.source.as_str(),
                session.agent.as_str(),
                session.session_ref.value.as_str()
            )),
            Some(("herdr:claude", "claude", "claude-session"))
        );
    }

    #[test]
    fn foreground_agent_session_replaces_stale_different_owner_session_ref() {
        for session_start_source in ["resume", "startup"] {
            let mut terminal = test_terminal();
            terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
                source: "herdr:codex".into(),
                agent: "codex".into(),
                session_ref: crate::agent_resume::AgentSessionRef::id("codex-session").unwrap(),
                transcript_path: None,
            });
            terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);

            let mutation = terminal
                .set_agent_session_ref_for_session_start(
                    "herdr:claude".into(),
                    "claude".into(),
                    crate::agent_resume::AgentSessionRef::id("claude-session"),
                    Some(21),
                    Some(session_start_source.into()),
                )
                .unwrap_or_else(|| {
                    panic!("{session_start_source} should replace stale codex session")
                });

            assert!(mutation.session_ref_changed);
            assert_eq!(
                terminal.persisted_agent_session.as_ref().map(|session| (
                    session.source.as_str(),
                    session.agent.as_str(),
                    session.session_ref.value.as_str()
                )),
                Some(("herdr:claude", "claude", "claude-session")),
                "{session_start_source} should store claude session"
            );
        }
    }

    #[test]
    fn foreground_agent_session_requires_lifecycle_source_to_replace_different_owner() {
        for session_start_source in [None, Some("other")] {
            let mut terminal = test_terminal();
            terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
                source: "herdr:codex".into(),
                agent: "codex".into(),
                session_ref: crate::agent_resume::AgentSessionRef::id("codex-session").unwrap(),
                transcript_path: None,
            });
            terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);

            let mutation = terminal.set_agent_session_ref_for_session_start(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(21),
                session_start_source.map(str::to_string),
            );

            assert!(
                mutation.is_none(),
                "{session_start_source:?} should not replace"
            );
            assert_eq!(
                terminal.persisted_agent_session.as_ref().map(|session| (
                    session.source.as_str(),
                    session.agent.as_str(),
                    session.session_ref.value.as_str()
                )),
                Some(("herdr:codex", "codex", "codex-session"))
            );
        }
    }

    #[test]
    fn different_owner_session_ref_requires_matching_detected_agent() {
        for session_start_source in ["startup", "resume"] {
            for detected_agent in [None, Some(Agent::Codex)] {
                let mut terminal = test_terminal();
                terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
                    source: "herdr:codex".into(),
                    agent: "codex".into(),
                    session_ref: crate::agent_resume::AgentSessionRef::id("codex-session").unwrap(),
                    transcript_path: None,
                });
                terminal.set_detected_state(detected_agent, AgentState::Idle);

                let mutation = terminal.set_agent_session_ref_for_session_start(
                    "herdr:claude".into(),
                    "claude".into(),
                    crate::agent_resume::AgentSessionRef::id("claude-session"),
                    Some(21),
                    Some(session_start_source.into()),
                );

                assert!(
                    mutation.is_none(),
                    "{session_start_source} with {detected_agent:?} should not replace"
                );
                assert_eq!(
                    terminal.persisted_agent_session.as_ref().map(|session| (
                        session.source.as_str(),
                        session.agent.as_str(),
                        session.session_ref.value.as_str()
                    )),
                    Some(("herdr:codex", "codex", "codex-session"))
                );
            }
        }
    }

    #[test]
    fn custom_session_report_does_not_replace_different_owner_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:codex".into(),
            agent: "codex".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("codex-session").unwrap(),
            transcript_path: None,
        });
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);

        let mutation = terminal.set_agent_session_ref_for_session_start(
            "custom:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("claude-session"),
            Some(21),
            Some("resume".into()),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal.persisted_agent_session.as_ref().map(|session| (
                session.source.as_str(),
                session.agent.as_str(),
                session.session_ref.value.as_str()
            )),
            Some(("herdr:codex", "codex", "codex-session"))
        );
    }

    #[test]
    fn foreground_agent_session_replaces_stale_different_owner_hook_authority() {
        let mut terminal = test_terminal();
        let now = std::time::Instant::now();
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::OpenCode,
            "herdr:opencode",
            "opencode",
            crate::agent_resume::AgentSessionRef::id("opencode-session").unwrap(),
        );
        terminal
            .set_hook_authority_at(
                "herdr:opencode".into(),
                "opencode".into(),
                AgentState::Working,
                None,
                crate::agent_resume::AgentSessionRef::id("opencode-session"),
                Some(20),
                now + Duration::from_millis(1),
            )
            .expect("initial hook authority should be accepted");
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Codex),
            AgentState::Idle,
            false,
            false,
            false,
            false,
            now,
        );

        let mutation = terminal
            .set_agent_session_ref_for_session_start(
                "herdr:codex".into(),
                "codex".into(),
                crate::agent_resume::AgentSessionRef::id("codex-session"),
                Some(21),
                Some("startup".into()),
            )
            .expect("foreground codex should replace stale hook authority");

        assert!(mutation.session_ref_changed);
        assert!(terminal.hook_authority.is_none());
        assert_eq!(
            terminal.current_session_identity_for_persistence(),
            Some((
                "herdr:codex".into(),
                "codex".into(),
                crate::agent_resume::AgentSessionRefKind::Id,
                "codex-session".into()
            ))
        );
        let late_old_session = terminal.set_hook_authority_with_session_ref(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::id("opencode-session"),
            Some(22),
        );
        assert!(late_old_session.is_none());

        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        terminal
            .set_agent_session_ref_for_session_start(
                "herdr:opencode".into(),
                "opencode".into(),
                crate::agent_resume::AgentSessionRef::id("opencode-new-session"),
                None,
                Some("select".into()),
            )
            .expect("fresh local selection");
        let fresh_session = terminal.set_hook_authority_with_session_ref(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::id("opencode-new-session"),
            Some(24),
        );
        assert!(fresh_session.is_some());
    }

    #[test]
    fn different_owner_full_lifecycle_hook_does_not_replace_existing_session_ref() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:droid".into(),
                "droid".into(),
                crate::agent_resume::AgentSessionRef::id("droid-session"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path("/tmp/pi-session.jsonl"),
            Some(21),
        );

        assert!(mutation.is_none());
        assert!(terminal.hook_authority.is_none());
        assert_eq!(
            terminal.persisted_agent_session.as_ref().map(|session| (
                session.source.as_str(),
                session.agent.as_str(),
                session.session_ref.value.as_str()
            )),
            Some(("herdr:droid", "droid", "droid-session"))
        );
    }

    #[test]
    fn repeated_same_agent_session_ref_is_accepted_without_session_change() {
        let mut terminal = test_terminal();
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(21),
            )
            .expect("same session should be accepted");

        assert!(!mutation.session_ref_changed);
    }

    #[test]
    fn hook_authority_rejects_state_from_a_different_session() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::OpenCode,
            "herdr:opencode",
            "opencode",
            crate::agent_resume::AgentSessionRef::id("opencode-session").unwrap(),
        );
        terminal
            .set_hook_authority_with_session_ref(
                "herdr:opencode".into(),
                "opencode".into(),
                AgentState::Working,
                None,
                crate::agent_resume::AgentSessionRef::id("opencode-session"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let mutation = terminal.set_hook_authority_with_session_ref(
            "herdr:opencode".into(),
            "opencode".into(),
            AgentState::Blocked,
            Some("needs approval".into()),
            crate::agent_resume::AgentSessionRef::id("nested-session"),
            Some(21),
        );

        assert!(mutation.is_none());
        assert_eq!(terminal.state, AgentState::Working);
        assert_eq!(
            terminal
                .hook_authority
                .as_ref()
                .and_then(|authority| authority.session_ref.as_ref())
                .map(|session_ref| session_ref.value.as_str()),
            Some("opencode-session")
        );
    }

    #[test]
    fn detected_agent_clear_does_not_clear_current_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Working);
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(20),
            )
            .expect("initial session should be accepted");

        let clear = terminal.set_detected_state_with_mutation(None, AgentState::Unknown);
        assert!(!clear.session_ref_changed);

        let mutation = terminal.set_agent_session_ref(
            "herdr:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("new-session"),
            Some(21),
        );

        assert!(mutation.is_none());
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("claude-session")
        );
    }

    #[test]
    fn clearing_hook_authority_clears_session_ref() {
        let mut terminal = test_terminal();
        let session_path = test_session_path("pi.jsonl");
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(session_path.clone()).unwrap(),
        );
        terminal.set_hook_authority_with_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::path(session_path),
            Some(20),
        );

        let mutation = terminal
            .clear_hook_authority_with_mutation(Some("herdr:pi"), Some(21))
            .expect("accepted clear");

        assert!(mutation.session_ref_changed);
        assert!(terminal.hook_authority.is_none());
    }

    #[test]
    fn a_process_exit_observation_alone_does_not_free_the_name() {
        // The pane keeps reporting the same agent throughout: this models a
        // process-exit observation that is wrong (the agent is still running),
        // which is what `agent_alias_survives_detection_uncertainty_...`
        // already refuses to let destroy the name through the detection path.
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);
        terminal.set_agent_name("reviewer".into());

        // Contract today: losing detection does not cost the pane its name.
        terminal.set_detected_state(None, AgentState::Unknown);
        assert_eq!(
            terminal.agent_name.as_deref(),
            Some("reviewer"),
            "detection uncertainty must not release the name"
        );
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);

        // A single process-exit observation for that same agent destroys it.
        let exit = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            now,
        );
        assert!(exit.agent_released);
        assert_eq!(
            terminal.agent_name.as_deref(),
            Some("reviewer"),
            "a process-exit observation for the still-detected agent must not \
             destroy a name that detection uncertainty is allowed to keep"
        );

        // And the agent proving it is alive again must not leave the pane
        // permanently unreachable by the name its owner assigned.
        terminal.set_detected_agent_process_at(Agent::Pi, now + Duration::from_secs(1));
        assert_eq!(
            terminal.agent_name.as_deref(),
            Some("reviewer"),
            "the name must still resolve once the agent is observed alive again"
        );
        assert_eq!(terminal.detected_agent, Some(Agent::Pi));
    }

    #[test]
    fn a_confirmed_agent_exit_still_frees_the_name_for_reuse() {
        // The other side of `a_process_exit_observation_alone_does_not_free_the_name`:
        // once the agent is actually gone from the pane the name must be
        // released, so `agent start` can reuse it.
        let now = Instant::now();
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);
        terminal.set_agent_name("reviewer".into());

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            now,
        );
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        // The agent really is gone: the next observation finds no agent while
        // the recorded exit still stands.
        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            false,
            false,
            now + Duration::from_secs(1),
        );
        assert_eq!(
            terminal.agent_name, None,
            "a confirmed exit must release the name"
        );
        assert!(!terminal.is_agent_terminal());
    }

    #[test]
    fn agent_alias_survives_detection_uncertainty_and_reported_release_but_not_replacement() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);
        terminal.set_agent_name("reviewer".into());

        terminal.set_detected_state(None, AgentState::Unknown);
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        assert!(terminal.agent_name.is_none());

        terminal.set_agent_name("replacement".into());
        let mutation = terminal
            .release_agent_with_mutation("herdr:codex", "codex", None)
            .expect("detected agent release should be accepted");
        assert!(!mutation.agent_released);
        assert_eq!(terminal.agent_name.as_deref(), Some("replacement"));
        assert_eq!(terminal.detected_agent, Some(Agent::Codex));
    }

    #[test]
    fn custom_release_preserves_process_owned_agent_state() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal
            .set_hook_authority(
                "custom:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                Some(10),
            )
            .expect("custom state should be accepted");

        let mutation = terminal
            .release_agent_with_mutation("custom:pi", "pi", Some(11))
            .expect("custom release should be accepted");

        assert!(!mutation.agent_released);
        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.detected_agent, Some(Agent::Pi));
        assert_eq!(terminal.effective_agent_label(), Some("pi"));
        assert_eq!(terminal.state, AgentState::Idle);
    }

    #[test]
    fn agent_replacement_clears_alias_owned_by_hook_identity() {
        let mut terminal = test_terminal();
        terminal.set_hook_authority(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Working,
            None,
            Some(20),
        );
        terminal.set_agent_name("reviewer".into());

        terminal.set_detected_state(Some(Agent::Grok), AgentState::Idle);

        assert!(terminal.agent_name.is_none());
        assert_eq!(terminal.effective_known_agent(), Some(Agent::Grok));
    }

    #[test]
    fn accepted_hook_replacement_clears_the_previous_agents_alias() {
        let mut terminal = test_terminal();
        terminal
            .set_hook_authority_at(
                "custom:agent".into(),
                "pi".into(),
                AgentState::Working,
                None,
                None,
                Some(20),
                Instant::now(),
            )
            .expect("initial hook should be accepted");
        terminal.set_agent_name("reviewer".into());

        terminal
            .set_hook_authority_at(
                "custom:agent".into(),
                "claude".into(),
                AgentState::Idle,
                None,
                None,
                Some(21),
                Instant::now(),
            )
            .expect("replacement hook should be accepted");

        assert!(terminal.agent_name.is_none());
        assert_eq!(terminal.effective_known_agent(), Some(Agent::Claude));
    }

    #[test]
    fn accepted_same_kind_hook_owner_replacement_clears_the_alias() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("first.jsonl")).unwrap(),
        );
        terminal
            .set_hook_authority_at(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Working,
                None,
                crate::agent_resume::AgentSessionRef::path(test_session_path("first.jsonl")),
                Some(20),
                Instant::now(),
            )
            .expect("initial hook should be accepted");
        terminal.set_agent_name("reviewer".into());
        terminal
            .clear_hook_authority_with_mutation(Some("herdr:pi"), Some(21))
            .expect("hook clear should be accepted");
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        terminal
            .set_hook_authority_at(
                "herdr:pi".into(),
                "pi".into(),
                AgentState::Idle,
                None,
                crate::agent_resume::AgentSessionRef::path(test_session_path("second.jsonl")),
                Some(22),
                Instant::now(),
            )
            .expect("replacement hook should be accepted");

        assert!(terminal.agent_name.is_none());
        assert_eq!(terminal.effective_known_agent(), Some(Agent::Pi));
    }

    #[test]
    fn launch_command_alone_does_not_make_a_terminal_an_agent() {
        let terminal = test_terminal().with_launch_argv(vec!["just".into(), "dev".into()]);

        assert!(!terminal.is_agent_terminal());
    }

    #[test]
    fn release_agent_clears_matching_restored_session_ref_before_detection() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:hermes".into(),
            agent: "hermes".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("hermes-session").unwrap(),
            transcript_path: None,
        });

        let mutation = terminal
            .release_agent_with_mutation("herdr:hermes", "hermes", Some(21))
            .expect("accepted release");

        assert!(mutation.session_ref_changed);
        assert!(mutation.effective_state_change.is_none());
        assert!(terminal.persisted_agent_session.is_none());
    }

    #[test]
    fn release_agent_preserves_foreign_persisted_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("claude-session").unwrap(),
            transcript_path: None,
        });
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);

        let mutation = terminal
            .release_agent_with_mutation("herdr:pi", "pi", Some(21))
            .expect("visible agent release should be accepted");

        assert!(!mutation.session_ref_changed);
        assert_eq!(
            terminal.persisted_agent_session.as_ref().map(|session| (
                session.source.as_str(),
                session.agent.as_str(),
                session.session_ref.value.as_str()
            )),
            Some(("herdr:claude", "claude", "claude-session"))
        );
    }

    #[test]
    fn process_exit_clears_matching_persisted_session_ref() {
        let mut terminal = test_terminal();
        let session_ref =
            crate::agent_resume::AgentSessionRef::path(test_session_path("pi.jsonl")).unwrap();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:pi".into(),
            agent: "pi".into(),
            session_ref: session_ref.clone(),
            transcript_path: None,
        });
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);

        let mutation = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            std::time::Instant::now(),
        );

        assert!(mutation.session_ref_changed);
        assert!(terminal.persisted_agent_session.is_none());

        let delayed = terminal.set_agent_session_ref(
            "herdr:pi".into(),
            "pi".into(),
            Some(session_ref),
            Some(21),
        );
        assert!(delayed.is_none());
        assert!(terminal.persisted_agent_session.is_none());
    }

    #[test]
    fn process_exit_preserves_foreign_persisted_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("claude-session").unwrap(),
            transcript_path: None,
        });
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);

        let mutation = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            std::time::Instant::now(),
        );

        assert!(!mutation.session_ref_changed);
        assert_eq!(
            terminal
                .persisted_agent_session
                .as_ref()
                .map(|session| session.session_ref.value.as_str()),
            Some("claude-session")
        );
    }

    #[test]
    fn respawn_cleanup_resets_restored_agent_status() {
        let mut terminal = test_terminal();
        terminal.respawn_shell_on_exit = true;
        terminal.set_agent_name("codex".into());
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:codex".into(),
            agent: "codex".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("codex-session").unwrap(),
            transcript_path: None,
        });
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        terminal.set_detected_agent_process_at(Agent::Codex, Instant::now());

        terminal.clear_agent_runtime_identity_after_respawn();

        assert_eq!(terminal.state, AgentState::Unknown);
        assert!(terminal.detected_agent.is_none());
        assert!(terminal.agent_name.is_none());
        assert!(terminal.persisted_agent_session.is_none());
        assert!(!terminal.respawn_shell_on_exit);
        assert!(!terminal.finish_agent_process_acquisition());
    }

    #[test]
    fn a_remote_mark_follows_only_the_agent_it_was_reported_with() {
        let ssh = crate::detect::remote::RemoteOrigin {
            client: crate::detect::remote::RemoteClient::Ssh,
            via: crate::detect::remote::RemoteVia::ClientCommand,
            client_process: None,
        };
        let now = std::time::Instant::now();
        let mut terminal = test_terminal();
        terminal.set_agent_remote(Agent::Claude, Some(ssh));
        terminal.set_detected_agent_process_at(Agent::Claude, now);
        assert_eq!(terminal.agent_remote(), Some(ssh));

        // ssh exits: the agent is released and the mark with it.
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            now + Duration::from_secs(1),
        );
        assert_eq!(terminal.agent_remote(), None);

        // Another agent in the pane is not remote because Claude was.
        let mut terminal = test_terminal();
        terminal.set_agent_remote(Agent::Claude, Some(ssh));
        terminal.set_detected_agent_process_at(Agent::Codex, now);
        assert_eq!(terminal.agent_remote(), None);

        // A local Claude identified next clears it.
        let mut terminal = test_terminal();
        terminal.set_agent_remote(Agent::Claude, Some(ssh));
        terminal.set_detected_agent_process_at(Agent::Claude, now);
        terminal.set_agent_remote(Agent::Claude, None);
        assert_eq!(terminal.agent_remote(), None);
    }

    #[test]
    fn agent_process_exit_tracks_recent_respawn_window() {
        let mut terminal = test_terminal();
        let now = std::time::Instant::now();

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::OpenCode),
            AgentState::Idle,
            false,
            false,
            false,
            true,
            now,
        );

        assert!(terminal.agent_process_exited_within(now, Duration::from_secs(2)));
        assert!(!terminal
            .agent_process_exited_within(now + Duration::from_secs(3), Duration::from_secs(2)));

        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::OpenCode),
            AgentState::Working,
            false,
            false,
            true,
            false,
            now + Duration::from_secs(4),
        );

        assert!(!terminal
            .agent_process_exited_within(now + Duration::from_secs(4), Duration::from_secs(2)));
    }

    #[test]
    fn detected_conflict_clears_live_hook_but_preserves_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_hook_authority_with_session_ref(
            "herdr:claude".into(),
            "claude".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::id("claude-session"),
            Some(20),
        );

        let mutation =
            terminal.set_detected_state_with_mutation(Some(Agent::Grok), AgentState::Idle);

        assert!(!mutation.session_ref_changed);
        assert!(terminal.hook_authority.is_none());
        assert_eq!(
            terminal.persisted_agent_session.as_ref().map(|session| (
                session.source.as_str(),
                session.agent.as_str(),
                session.session_ref.value.as_str()
            )),
            Some(("herdr:claude", "claude", "claude-session"))
        );
    }

    #[test]
    fn detected_agent_disappearance_does_not_clear_full_lifecycle_hook_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Kimi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Kimi,
            "herdr:kimi",
            "kimi",
            crate::agent_resume::AgentSessionRef::id("kimi-session").unwrap(),
        );
        terminal.set_hook_authority_with_session_ref(
            "herdr:kimi".into(),
            "kimi".into(),
            AgentState::Working,
            None,
            crate::agent_resume::AgentSessionRef::id("kimi-session"),
            Some(20),
        );

        let mutation = terminal.set_detected_state_with_mutation(None, AgentState::Unknown);

        assert!(!mutation.session_ref_changed);
        assert!(terminal.hook_authority.is_some());
        assert!(terminal.persisted_agent_session.is_none());
        assert_eq!(terminal.effective_agent_label(), Some("kimi"));
    }

    #[test]
    fn detected_agent_disappearance_preserves_matching_persisted_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:opencode".into(),
            agent: "opencode".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("opencode-session").unwrap(),
            transcript_path: None,
        });

        let first =
            terminal.set_detected_state_with_mutation(Some(Agent::OpenCode), AgentState::Idle);
        assert!(!first.session_ref_changed);
        assert!(terminal.persisted_agent_session.is_some());

        let second = terminal.set_detected_state_with_mutation(None, AgentState::Unknown);
        assert!(!second.session_ref_changed);
        assert!(terminal.persisted_agent_session.is_some());
    }

    #[test]
    fn initial_unknown_detection_preserves_restored_session_ref() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(crate::agent_resume::PersistedAgentSession {
            source: "herdr:hermes".into(),
            agent: "hermes".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("hermes-session").unwrap(),
            transcript_path: None,
        });

        let mutation = terminal.set_detected_state_with_mutation(None, AgentState::Unknown);
        assert!(!mutation.session_ref_changed);
        assert!(terminal.persisted_agent_session.is_some());
    }

    #[test]
    fn unsequenced_hook_report_is_ignored_after_source_uses_sequence() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("root.jsonl")).unwrap(),
        );
        terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            Some(20),
        );

        let change = terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            None,
        );

        assert!(change.is_none());
        assert_eq!(terminal.state, AgentState::Working);
    }

    #[test]
    fn stale_clear_all_sequence_is_checked_against_current_authority_source() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        anchor_full_lifecycle_session(
            &mut terminal,
            Agent::Pi,
            "herdr:pi",
            "pi",
            crate::agent_resume::AgentSessionRef::path(test_session_path("root.jsonl")).unwrap(),
        );
        terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            Some(20),
        );

        let change = terminal.clear_hook_authority(None, Some(19));

        assert!(change.is_none());
        assert_eq!(terminal.state, AgentState::Working);
        assert!(terminal.hook_authority.is_some());
    }

    #[test]
    fn same_sequence_from_different_sources_is_independent() {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        terminal.set_hook_authority(
            "herdr:pi".into(),
            "pi".into(),
            AgentState::Working,
            None,
            Some(20),
        );

        terminal.set_hook_authority(
            "custom:pi".into(),
            "pi".into(),
            AgentState::Idle,
            None,
            Some(19),
        );

        assert_eq!(terminal.state, AgentState::Idle);
        assert_eq!(
            terminal.hook_authority.as_ref().unwrap().source,
            "custom:pi"
        );
    }

    fn claude_session(id: &str) -> crate::agent_resume::PersistedAgentSession {
        crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id(id).unwrap(),
            transcript_path: None,
        }
    }

    fn live_named_claude(name: &str, session_id: &str) -> TerminalState {
        let mut terminal = test_terminal();
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id(session_id),
                Some(1),
            )
            .expect("session ref accepted");
        terminal.set_agent_name(name.into());
        terminal
    }

    #[test]
    fn suspendable_session_requires_the_live_agent_to_own_it() {
        let terminal = live_named_claude("reviewer", "claude-session");
        let session = terminal
            .suspendable_agent_session()
            .expect("live claude with a session ref is suspendable");
        assert_eq!(session, claude_session("claude-session"));

        let mut foreign = test_terminal();
        foreign.set_persisted_agent_session(claude_session("stale-session"));
        foreign.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        assert!(
            foreign.suspendable_agent_session().is_none(),
            "a stale session from another occupant must not be captured"
        );
        assert!(test_terminal().suspendable_agent_session().is_none());
    }

    #[test]
    fn reported_transcript_path_follows_the_session_into_every_persisted_record() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let session_ref = crate::agent_resume::AgentSessionRef::id("claude-session").unwrap();
        let path = PathBuf::from("/tmp/claude/projects/slug/claude-session.jsonl");
        terminal.remember_agent_transcript_path(
            "herdr:claude",
            "claude",
            &session_ref,
            path.clone(),
        );

        let suspendable = terminal.suspendable_agent_session().unwrap();
        assert!(suspendable.same_session(&claude_session("claude-session")));
        assert_eq!(suspendable.transcript_path.as_deref(), Some(path.as_path()));
        assert_eq!(
            terminal
                .persistable_agent_session()
                .unwrap()
                .transcript_path,
            Some(path.clone())
        );

        // Parking the agent keeps the path on the suspended record and on
        // the session the snapshot writer picks.
        terminal.begin_agent_suspend(suspendable, Instant::now());
        assert_eq!(
            terminal
                .persistable_agent_session()
                .unwrap()
                .transcript_path,
            Some(path.clone())
        );

        // A session that was never reported with a path stays without one,
        // and an unrelated session's path is never borrowed.
        let mut other = test_terminal();
        other.set_persisted_agent_session(claude_session("other-session"));
        assert_eq!(
            other.persistable_agent_session().unwrap().transcript_path,
            None
        );
        other.remember_agent_transcript_path(
            "herdr:claude",
            "claude",
            &crate::agent_resume::AgentSessionRef::id("third-session").unwrap(),
            PathBuf::from("/tmp/third.jsonl"),
        );
        assert_eq!(
            other.persistable_agent_session().unwrap().transcript_path,
            None
        );
        assert_eq!(
            other.agent_transcript_path(&claude_session("third-session")),
            Some(PathBuf::from("/tmp/third.jsonl"))
        );
    }

    #[test]
    fn remembered_transcript_paths_are_bounded_to_live_sessions() {
        let mut terminal = test_terminal();
        terminal.set_persisted_agent_session(claude_session("kept"));
        let kept_ref = crate::agent_resume::AgentSessionRef::id("kept").unwrap();
        terminal.remember_agent_transcript_path(
            "herdr:claude",
            "claude",
            &kept_ref,
            PathBuf::from("/tmp/kept.jsonl"),
        );
        for index in 0..(AGENT_TRANSCRIPT_PATH_LIMIT * 2) {
            let session_ref =
                crate::agent_resume::AgentSessionRef::id(format!("stale-{index}")).unwrap();
            terminal.remember_agent_transcript_path(
                "herdr:claude",
                "claude",
                &session_ref,
                PathBuf::from(format!("/tmp/stale-{index}.jsonl")),
            );
        }
        assert!(terminal.agent_transcript_paths.len() <= AGENT_TRANSCRIPT_PATH_LIMIT);
        assert_eq!(
            terminal.agent_transcript_path(&claude_session("kept")),
            Some(PathBuf::from("/tmp/kept.jsonl")),
            "the persisted session's path survives eviction"
        );
    }

    #[test]
    fn suspended_record_survives_process_exit_and_keeps_the_name() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let now = Instant::now();
        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            now + Duration::from_secs(5),
        );
        let record = terminal.suspended_agent.as_ref().expect("record stored");
        assert_eq!(record.agent, "claude");
        assert_eq!(record.name.as_deref(), Some("reviewer"));
        assert_eq!(record.escalation, SuspendExitEscalation::Pending);
        assert!(terminal.suspended_agent_exit_deadline().is_some());
        assert!(terminal.is_agent_terminal());

        // The exit publisher reports the last known agent with process_exited.
        let mutation = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_secs(1),
        );
        assert!(mutation.agent_released);
        let record = terminal
            .suspended_agent
            .as_ref()
            .expect("record survives exit");
        assert_eq!(record.session, claude_session("claude-session"));
        assert!(
            record.exit_deadline.is_none(),
            "exit observed ends the wait"
        );
        assert!(record.exit_observed);
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        // The shell prompt comes back with no agent at all.
        terminal.set_detected_state(None, AgentState::Unknown);
        assert!(terminal.suspended_agent.is_some());
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert!(terminal.is_agent_terminal());
        assert!(terminal.suspendable_agent_session().is_none());
    }

    #[test]
    fn same_agent_seen_live_during_the_exit_wait_keeps_the_record() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            Instant::now() + Duration::from_secs(5),
        );
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Working);
        assert!(terminal.suspended_agent.is_some());
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
    }

    #[test]
    fn escalation_clearing_the_deadline_does_not_count_as_an_observed_exit() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            Instant::now() + Duration::from_secs(5),
        );
        // The escalation tick found no agent process and ended the wait, but
        // a detection observation captured just before that is still in flight.
        assert_eq!(
            terminal.advance_suspend_escalation(
                Instant::now() + Duration::from_secs(10),
                Duration::from_secs(2),
                SuspendProbe::Job { agent_pids: vec![] },
            ),
            SuspendEscalationOutcome::NoAgentProcess
        );
        assert!(terminal.suspended_agent_exit_deadline().is_none());
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Working);
        let record = terminal
            .suspended_agent
            .as_ref()
            .expect("a stale live report must not drop the parked session");
        assert!(!record.exit_observed());
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Claude),
            AgentState::Idle,
            false,
            false,
            true,
        );
        assert!(terminal.suspended_agent.as_ref().unwrap().exit_observed());
        terminal.set_detected_state(None, AgentState::Unknown);
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        assert!(terminal.suspended_agent.is_none());
    }

    #[test]
    fn suspend_escalation_steps_pending_terminated_killed_and_bumps_the_revision() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let now = Instant::now();
        let grace = Duration::from_secs(2);
        terminal.begin_agent_suspend(claude_session("claude-session"), now);
        let revision = terminal.revision;

        assert_eq!(
            terminal.advance_suspend_escalation(
                now - Duration::from_secs(1),
                grace,
                SuspendProbe::Job {
                    agent_pids: vec![42]
                },
            ),
            SuspendEscalationOutcome::NotDue,
            "nothing happens before the deadline"
        );
        assert_eq!(terminal.revision, revision);

        assert_eq!(
            terminal.advance_suspend_escalation(
                now,
                grace,
                SuspendProbe::Job {
                    agent_pids: vec![42, 43]
                },
            ),
            SuspendEscalationOutcome::Signal {
                signal: crate::platform::Signal::Terminate,
                pids: vec![42, 43],
            }
        );
        let record = terminal.suspended_agent.as_ref().unwrap();
        assert_eq!(record.escalation(), SuspendExitEscalation::Terminated);
        assert_eq!(record.exit_deadline(), Some(now + grace));
        assert!(terminal.revision > revision);
        let revision = terminal.revision;

        assert_eq!(
            terminal.advance_suspend_escalation(
                now + grace,
                grace,
                SuspendProbe::Job {
                    agent_pids: vec![42]
                },
            ),
            SuspendEscalationOutcome::Signal {
                signal: crate::platform::Signal::Kill,
                pids: vec![42],
            }
        );
        let record = terminal.suspended_agent.as_ref().unwrap();
        assert_eq!(record.escalation(), SuspendExitEscalation::Killed);
        assert!(
            record.exit_deadline().is_none(),
            "the wait ends after SIGKILL"
        );
        assert!(
            !record.exit_observed(),
            "only detection marks the exit seen"
        );
        assert!(terminal.revision > revision);

        // A later tick with a stale deadline is not due any more.
        assert_eq!(
            terminal.advance_suspend_escalation(
                now + grace * 2,
                grace,
                SuspendProbe::Job {
                    agent_pids: vec![42]
                },
            ),
            SuspendEscalationOutcome::NotDue
        );
        assert!(
            terminal.suspended_agent.is_some(),
            "the parked session is kept"
        );
    }

    #[test]
    fn suspend_escalation_retries_a_failed_probe_until_the_cap() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let mut now = Instant::now();
        let grace = Duration::from_secs(2);
        terminal.begin_agent_suspend(claude_session("claude-session"), now);

        for expected in 1..=SUSPEND_PROBE_RETRY_LIMIT {
            assert_eq!(
                terminal.advance_suspend_escalation(now, grace, SuspendProbe::Failed),
                SuspendEscalationOutcome::ProbeRetried { retries: expected }
            );
            let record = terminal.suspended_agent.as_ref().unwrap();
            assert_eq!(record.exit_deadline(), Some(now + grace), "deadline pushed");
            assert_eq!(record.escalation(), SuspendExitEscalation::Pending);
            assert_eq!(record.probe_retries(), expected);
            now += grace;
        }
        assert_eq!(
            terminal.advance_suspend_escalation(now, grace, SuspendProbe::Failed),
            SuspendEscalationOutcome::ProbeGaveUp
        );
        let record = terminal.suspended_agent.as_ref().unwrap();
        assert!(record.exit_deadline().is_none());
        assert!(!record.exit_observed());
        assert_eq!(record.escalation(), SuspendExitEscalation::Pending);

        // A successful probe after retries still escalates normally.
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let now = Instant::now();
        terminal.begin_agent_suspend(claude_session("claude-session"), now);
        assert_eq!(
            terminal.advance_suspend_escalation(now, grace, SuspendProbe::Failed),
            SuspendEscalationOutcome::ProbeRetried { retries: 1 }
        );
        assert_eq!(
            terminal.advance_suspend_escalation(
                now + grace,
                grace,
                SuspendProbe::Job {
                    agent_pids: vec![7]
                },
            ),
            SuspendEscalationOutcome::Signal {
                signal: crate::platform::Signal::Terminate,
                pids: vec![7],
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn resumed_exit_wait_treats_the_same_agent_as_still_exiting() {
        let mut terminal = test_terminal();
        terminal.restore_suspended_agent(
            "claude".into(),
            Some("reviewer".into()),
            claude_session("claude-session"),
        );
        assert!(!test_terminal().resume_suspend_exit_wait(Instant::now()));
        let deadline = Instant::now() + Duration::from_secs(5);
        let revision = terminal.revision;
        assert!(terminal.resume_suspend_exit_wait(deadline));
        assert!(terminal.revision > revision);
        let record = terminal.suspended_agent.as_ref().unwrap();
        assert!(!record.exit_observed());
        assert_eq!(record.exit_deadline(), Some(deadline));

        // The handed-off process is seen live: still the parked one.
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Working);
        assert!(terminal.suspended_agent.is_some());
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
    }

    #[test]
    fn releasing_the_hook_authority_during_the_exit_keeps_a_suspended_name() {
        // The agent's exit hook releases its authority while the screen has
        // already lost the agent, so the process no longer "owns" the label.
        let mut terminal = live_named_claude("reviewer", "claude-session");
        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            Instant::now() + Duration::from_secs(5),
        );
        terminal.set_detected_state(None, AgentState::Unknown);
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        assert!(terminal
            .release_agent_with_mutation("herdr:claude", "claude", Some(2))
            .is_some());
        assert!(terminal.suspended_agent.is_some());
        assert_eq!(
            terminal.agent_name.as_deref(),
            Some("reviewer"),
            "the name stays with the parked session"
        );

        let mut plain = live_named_claude("reviewer", "claude-session");
        plain.set_detected_state(None, AgentState::Unknown);
        assert!(plain
            .release_agent_with_mutation("herdr:claude", "claude", Some(2))
            .is_some());
        assert_eq!(
            plain.agent_name, None,
            "an unparked exit still frees the name"
        );
    }

    #[test]
    fn different_live_agent_clears_the_suspended_record() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            Instant::now() + Duration::from_secs(5),
        );
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        assert!(terminal.suspended_agent.is_none());
        assert_eq!(
            terminal.agent_name, None,
            "the name followed the parked agent"
        );
    }

    #[test]
    fn same_agent_relaunched_manually_after_the_exit_clears_the_record() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let now = Instant::now();
        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            now + Duration::from_secs(5),
        );
        terminal.set_detected_state_with_visible_blocker(
            Some(Agent::Claude),
            AgentState::Idle,
            false,
            false,
            true,
        );
        terminal.set_detected_state(None, AgentState::Unknown);
        assert!(terminal.suspended_agent.is_some());

        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        assert!(
            terminal.suspended_agent.is_none(),
            "a live claude after the observed exit is a manual relaunch, not the parked one"
        );
    }

    #[test]
    fn suspend_ends_the_managed_launch_phase_without_dropping_the_name() {
        let mut terminal = test_terminal();
        terminal.restore_managed_agent("reviewer".into(), Agent::Claude);
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(1),
            )
            .expect("session ref accepted");
        assert!(terminal.managed_agent_interactive_ready());

        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            Instant::now() + Duration::from_secs(5),
        );
        assert!(!terminal.managed_agent_interactive_ready());
        assert!(!terminal.managed_agent_launch_pending());
        assert_eq!(terminal.managed_agent_kind(), None);
        assert!(terminal.reconcile_managed_agent_at(Instant::now(), false));
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));

        let record = terminal.take_suspended_agent().expect("record");
        assert_eq!(record.name.as_deref(), Some("reviewer"));
        assert_eq!(terminal.managed_agent_kind(), None);
        assert!(terminal.suspended_agent.is_none());
    }

    #[test]
    fn restored_suspended_record_has_no_exit_wait_and_resolves_the_name() {
        let mut terminal = test_terminal();
        terminal.restore_suspended_agent(
            "claude".into(),
            Some("reviewer".into()),
            claude_session("claude-session"),
        );
        assert!(terminal.suspended_agent_exit_deadline().is_none());
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert!(terminal.is_agent_terminal());

        terminal.clear_agent_runtime_identity_after_respawn();
        assert!(
            terminal.suspended_agent.is_some(),
            "a respawned shell keeps the parked agent"
        );
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
    }

    #[test]
    fn relaunched_agent_reports_the_same_session_ref_after_a_suspend_cycle() {
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let now = Instant::now();
        terminal.begin_agent_suspend(
            claude_session("claude-session"),
            now + Duration::from_secs(5),
        );
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Claude),
            AgentState::Idle,
            false,
            true,
            false,
            true,
            now + Duration::from_secs(1),
        );
        terminal.set_detected_state(None, AgentState::Unknown);
        assert!(terminal.persisted_agent_session.is_none());

        // Activation: the record is consumed and the same session is relaunched.
        let record = terminal.take_suspended_agent().expect("record");
        terminal.begin_managed_agent(
            record.name.clone().unwrap(),
            Agent::Claude,
            now + Duration::from_secs(2),
            Duration::from_secs(3),
            Duration::from_secs(30),
        );
        terminal.set_managed_agent_launch_session(record.session);
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        let mutation = terminal.set_agent_session_ref(
            "herdr:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("claude-session"),
            Some(2),
        );
        assert!(
            mutation.is_some(),
            "the relaunched agent's identical session ref must not be treated as stale"
        );
        assert_eq!(
            terminal.persisted_agent_session,
            Some(claude_session("claude-session"))
        );
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert!(terminal.suspended_agent.is_none());
    }

    #[test]
    fn hook_confirmed_session_outlives_a_launch_session_that_carried_a_transcript_path() {
        // Activating from suspend relaunches with the record's session, whose
        // transcript path the hook report does not repeat; the report must
        // still consume the launch session so a later name clear does not
        // drop the hook-confirmed session.
        let mut terminal = live_named_claude("reviewer", "claude-session");
        let now = Instant::now();
        let mut parked = claude_session("claude-session");
        parked.transcript_path = Some(std::path::PathBuf::from(
            "/home/user/.claude/projects/slug/claude-session.jsonl",
        ));
        terminal.begin_agent_suspend(parked, now + Duration::from_secs(5));
        terminal.set_detected_state(None, AgentState::Unknown);
        let record = terminal.take_suspended_agent().expect("record");
        assert!(record.session.transcript_path.is_some());
        terminal.begin_managed_agent(
            record.name.clone().unwrap(),
            Agent::Claude,
            now + Duration::from_secs(2),
            Duration::from_secs(3),
            Duration::from_secs(30),
        );
        terminal.set_managed_agent_launch_session(record.session);
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        assert!(terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                crate::agent_resume::AgentSessionRef::id("claude-session"),
                Some(2),
            )
            .is_some());
        assert!(
            terminal.managed_agent_launch_session.is_none(),
            "the hook report consumes the launch session by identity"
        );

        terminal.clear_agent_name();
        assert_eq!(
            terminal.persisted_agent_session,
            Some(claude_session("claude-session")),
            "the hook-confirmed session survives the name clear"
        );
    }
}
