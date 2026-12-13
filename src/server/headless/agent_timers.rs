//! Agents' schedules and waits on the wire (fork, timers): the
//! `endpoint.agent-timers.v1` control message every client shell receives
//! (src/app/agent_timers.rs has the server side).
//!
//! Each payload is the whole list of agents with a schedule or a wait
//! (idempotent; a client replaces its list for that endpoint when `boot_id`
//! differs or `revision` is higher), with the server's clock so a client
//! measures every fire on it (an SSH server's clock may differ). The push
//! is a revision compare in the render pass
//! (`AppState::agent_timers_view_rev`): equal revisions cost one comparison
//! and no allocation, and the list is projected and framed at most once
//! per pass, only when some client is behind. It rides the JSON control
//! channel, so the bincode shell snapshot (and `PROTOCOL_VERSION`) is
//! unchanged.
//!
//! A server that never saw a timer (revision 0) sends nothing; an older
//! client ignores the unknown kind.

use serde::{Deserialize, Serialize};

use crate::api::schema::AgentTimersInfo;
use crate::protocol::ServerMessage;
use crate::server::clients::ClientConnection;

use super::HeadlessServer;

/// The `ServerMessage::EndpointControl` kind of the timers list.
pub const AGENT_TIMERS_KIND: &str = "endpoint.agent-timers.v1";

/// Every agent's schedules and waits, as pushed to client shells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentTimersPayload {
    /// The server boot (the endpoint snapshot's `boot_id`).
    pub boot_id: String,
    /// The server's timers view revision; higher replaces lower for one `boot_id`.
    pub revision: u64,
    /// The server's clock when the list was built, Unix milliseconds.
    #[serde(default)]
    pub server_now_unix_ms: u64,
    /// Every agent with a schedule or a wait; an agent not listed has none.
    #[serde(default)]
    pub agents: Vec<AgentTimersInfo>,
}

impl AgentTimersPayload {
    /// The control message carrying this payload.
    pub fn message(&self) -> serde_json::Result<ServerMessage> {
        Ok(ServerMessage::EndpointControl {
            kind: AGENT_TIMERS_KIND.into(),
            data: serde_json::to_string(self)?,
        })
    }

    /// The payload of an `endpoint.agent-timers.v1` control message; `None`
    /// for malformed data.
    pub fn decode(data: &str) -> Option<Self> {
        serde_json::from_str(data).ok()
    }
}

/// The framed payload of one render pass, built on first use.
#[derive(Default)]
pub(super) struct PassFrame {
    framed: Option<Vec<u8>>,
}

/// Send `client` the timers list when its last sent revision is behind.
/// `Err` when the client's writer is gone or framing failed (the caller
/// drops the client).
pub(super) fn sync_client(
    app: &crate::app::App,
    boot_id: &str,
    client: &mut ClientConnection,
    frame: &mut PassFrame,
) -> Result<(), String> {
    let revision = app.state.agent_timers_view_rev;
    if revision == 0 || client.shell_agent_timers_sent == Some(revision) {
        return Ok(());
    }
    if frame.framed.is_none() {
        let payload = AgentTimersPayload {
            boot_id: boot_id.to_owned(),
            revision,
            server_now_unix_ms: crate::agent_timers::unix_now_ms(),
            agents: app.agent_timers_infos(None),
        };
        let message = payload.message().map_err(|err| err.to_string())?;
        frame.framed =
            Some(HeadlessServer::frame_server_message(&message).map_err(|err| err.to_string())?);
    }
    let Some(framed) = frame.framed.as_ref() else {
        return Err("agent timers frame missing".into());
    };
    let Some(writer) = client.writer.as_ref() else {
        return Err("client writer gone".into());
    };
    writer
        .control
        .send(framed.clone())
        .map_err(|_| "client control channel closed".to_string())?;
    client.shell_agent_timers_sent = Some(revision);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{AgentTimerCron, AgentTimerKind, AgentTimerWait};

    #[test]
    fn payload_round_trips_garbage_is_rejected_and_lists_default() {
        let payload = AgentTimersPayload {
            boot_id: "boot".into(),
            revision: 3,
            server_now_unix_ms: 1_797_169_920_000,
            agents: vec![AgentTimersInfo {
                pane_id: "w1:p2".into(),
                tab_id: "w1:t1".into(),
                workspace_id: "w1".into(),
                name: Some("kr-lead".into()),
                tab_label: None,
                group_label: None,
                schedules: vec![AgentTimerCron {
                    id: Some("ca70578d".into()),
                    kind: AgentTimerKind::Loop,
                    schedule: "*/30 * * * *".into(),
                    human: Some("Every 30 minutes".into()),
                    next_fire_at_ms: Some(1_797_170_100_000),
                    approx: false,
                    prompt: Some("roll up lane reports into notes".into()),
                    reason: None,
                }],
                waits: vec![AgentTimerWait {
                    id: "bz9".into(),
                    kind: "monitor".into(),
                    description: Some("CI for PR #812".into()),
                    command: None,
                    since_ms: 1_797_165_120_000,
                }],
            }],
        };
        let ServerMessage::EndpointControl { kind, data } = payload.message().unwrap() else {
            panic!("expected a control message");
        };
        assert_eq!(kind, AGENT_TIMERS_KIND);
        assert!(data.contains(r#""kind":"loop""#), "{data}");
        assert_eq!(AgentTimersPayload::decode(&data).unwrap(), payload);
        assert_eq!(AgentTimersPayload::decode("{not json"), None);
        let bare = AgentTimersPayload::decode(r#"{"boot_id":"b","revision":1}"#).unwrap();
        assert!(bare.agents.is_empty());
        // Fields and kinds a newer server adds are ignored.
        let newer = AgentTimersPayload::decode(
            r#"{"boot_id":"b","revision":2,"extra":1,"agents":[{"pane_id":"w1:p1","tab_id":"w1:t1","workspace_id":"w1","schedules":[{"kind":"relay","schedule":"","extra":2}],"waits":[]}]}"#,
        )
        .unwrap();
        assert_eq!(newer.agents[0].schedules[0].kind, AgentTimerKind::Unknown);
    }
}
