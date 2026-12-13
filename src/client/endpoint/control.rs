use super::ClientEndpointId;

pub(crate) struct DecodedAgentViewProjection {
    pub(crate) boot_id: String,
    pub(crate) revision: u64,
    pub(crate) view: Result<Option<crate::api::schema::AgentViewSetParams>, ()>,
}

pub(crate) enum EndpointControlMessage {
    HealthPong,
    AgentViewProjection(DecodedAgentViewProjection),
    AgentCompletions(crate::protocol::endpoint::EndpointAgentCompletions),
    /// Fork: the endpoint's agent cards (`endpoint.agent-notices.v1`).
    AgentNotices(crate::server::headless::agent_notices::AgentNoticesPayload),
    /// Fork: the endpoint's teams (`endpoint.teams.v1`).
    Teams(crate::server::headless::teams::TeamsPayload),
    /// Fork: the endpoint's panes in voice mode (`endpoint.voice.v1`).
    Voice(crate::server::headless::voice::VoicePayload),
    /// Fork (sidebar v2): when each agent entered its state (`endpoint.agent-times.v1`).
    AgentTimes(crate::server::headless::agent_times::AgentTimesPayload),
    /// Fork (sidebar v3): the endpoint's pinned tabs (`endpoint.tab-pins.v1`).
    TabPins(crate::server::headless::tab_pins::TabPinsPayload),
    /// Fork: the endpoint's muted tabs (`endpoint.tab-mutes.v1`).
    TabMutes(crate::server::headless::tab_mutes::TabMutesPayload),
    /// Fork: the endpoint's do-not-disturb tabs and quiet message counts
    /// (`endpoint.quiet.v1`).
    Quiet(crate::server::headless::quiet::QuietPayload),
    /// Fork: the endpoint's agents' context use (`endpoint.agent-context.v1`).
    AgentContext(crate::server::headless::agent_context::AgentContextPayload),
    /// Fork (timers): the endpoint's agents' schedules and waits
    /// (`endpoint.agent-timers.v1`).
    AgentTimers(crate::server::headless::agent_timers::AgentTimersPayload),
    /// Fork: show a tab's info pane (`endpoint.notes-reveal.v1`).
    NotesReveal(crate::server::headless::notes_reveal::NotesRevealPayload),
    /// Fork (compact bar): the browser host's ask on this client's placement
    /// (`endpoint.placement-action.v1`).
    PlacementAction(crate::server::headless::placement_action::PlacementActionPayload),
    /// Fork (browser keys): the browser host's cycle key for this client
    /// (`endpoint.view-cycle.v1`).
    ViewCycle(crate::server::headless::view_cycle::ViewCyclePayload),
    Snapshot(Box<crate::protocol::ClientShellSnapshot>),
    Ignored,
}

pub(crate) fn decode_endpoint_control(
    kind: &str,
    data: &str,
) -> Result<EndpointControlMessage, String> {
    if kind == crate::protocol::endpoint::HEALTH_PONG_KIND {
        return Ok(EndpointControlMessage::HealthPong);
    }
    if kind == crate::protocol::endpoint::AGENT_COMPLETIONS_KIND {
        return Ok(serde_json::from_str(data)
            .map(EndpointControlMessage::AgentCompletions)
            .unwrap_or(EndpointControlMessage::Ignored));
    }
    // Fork: an optional control; malformed data is ignored like any unknown
    // optional control, never an endpoint failure.
    if kind == crate::server::headless::agent_notices::AGENT_NOTICES_KIND {
        return Ok(
            crate::server::headless::agent_notices::AgentNoticesPayload::decode(data)
                .map(EndpointControlMessage::AgentNotices)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork: teams, optional like agent notices.
    if kind == crate::server::headless::teams::TEAMS_KIND {
        return Ok(crate::server::headless::teams::TeamsPayload::decode(data)
            .map(EndpointControlMessage::Teams)
            .unwrap_or(EndpointControlMessage::Ignored));
    }
    // Fork: voice modes, optional like teams.
    if kind == crate::server::headless::voice::VOICE_KIND {
        return Ok(crate::server::headless::voice::VoicePayload::decode(data)
            .map(EndpointControlMessage::Voice)
            .unwrap_or(EndpointControlMessage::Ignored));
    }
    // Fork (sidebar v2): agent state times, optional like voice.
    if kind == crate::server::headless::agent_times::AGENT_TIMES_KIND {
        return Ok(
            crate::server::headless::agent_times::AgentTimesPayload::decode(data)
                .map(EndpointControlMessage::AgentTimes)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork (sidebar v3): pinned tabs, optional like agent times.
    if kind == crate::server::headless::tab_pins::TAB_PINS_KIND {
        return Ok(
            crate::server::headless::tab_pins::TabPinsPayload::decode(data)
                .map(EndpointControlMessage::TabPins)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork: muted tabs, optional like pinned tabs.
    if kind == crate::server::headless::tab_mutes::TAB_MUTES_KIND {
        return Ok(
            crate::server::headless::tab_mutes::TabMutesPayload::decode(data)
                .map(EndpointControlMessage::TabMutes)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork: quiet messages and do-not-disturb, optional like muted tabs.
    if kind == crate::server::headless::quiet::QUIET_KIND {
        return Ok(crate::server::headless::quiet::QuietPayload::decode(data)
            .map(EndpointControlMessage::Quiet)
            .unwrap_or(EndpointControlMessage::Ignored));
    }
    // Fork: agents' context use, optional like pinned tabs.
    if kind == crate::server::headless::agent_context::AGENT_CONTEXT_KIND {
        return Ok(
            crate::server::headless::agent_context::AgentContextPayload::decode(data)
                .map(EndpointControlMessage::AgentContext)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork (timers): agents' schedules and waits, optional likewise.
    if kind == crate::server::headless::agent_timers::AGENT_TIMERS_KIND {
        return Ok(
            crate::server::headless::agent_timers::AgentTimersPayload::decode(data)
                .map(EndpointControlMessage::AgentTimers)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork: a notes reveal, optional like agents' context use.
    if kind == crate::server::headless::notes_reveal::NOTES_REVEAL_KIND {
        return Ok(
            crate::server::headless::notes_reveal::NotesRevealPayload::decode(data)
                .map(EndpointControlMessage::NotesReveal)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork (compact bar): a placement action, optional like a notes reveal.
    if kind == crate::server::headless::placement_action::PLACEMENT_ACTION_KIND {
        return Ok(
            crate::server::headless::placement_action::PlacementActionPayload::decode(data)
                .map(EndpointControlMessage::PlacementAction)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    // Fork (browser keys): a view cycle, optional likewise.
    if kind == crate::server::headless::view_cycle::VIEW_CYCLE_KIND {
        return Ok(
            crate::server::headless::view_cycle::ViewCyclePayload::decode(data)
                .map(EndpointControlMessage::ViewCycle)
                .unwrap_or(EndpointControlMessage::Ignored),
        );
    }
    if kind == crate::protocol::endpoint::AGENT_VIEW_PROJECTION_KIND {
        let Ok(projection): Result<crate::protocol::endpoint::EndpointAgentViewProjection, _> =
            serde_json::from_str(data)
        else {
            return Ok(EndpointControlMessage::Ignored);
        };
        let view = match projection.view {
            Some(value) => serde_json::from_value(value)
                .map(Some)
                .map_err(|_| ())
                .and_then(|mut view| {
                    view.as_mut()
                        .map(crate::app::agent_view::validate_agent_view)
                        .transpose()
                        .map(|_| view)
                        .map_err(|_| ())
                }),
            None => Ok(None),
        };
        return Ok(EndpointControlMessage::AgentViewProjection(
            DecodedAgentViewProjection {
                boot_id: projection.boot_id,
                revision: projection.revision,
                view,
            },
        ));
    }
    if kind == crate::protocol::endpoint::ENDPOINT_SNAPSHOT_KIND {
        let snapshot = serde_json::from_str(data)
            .map_err(|error| format!("invalid endpoint snapshot: {error}"))?;
        return Ok(EndpointControlMessage::Snapshot(Box::new(snapshot)));
    }
    if kind.starts_with("shell.snapshot.") {
        return Err(format!(
            "unsupported mandatory endpoint snapshot codec {kind:?}"
        ));
    }
    Ok(EndpointControlMessage::Ignored)
}

pub(crate) fn protocol_failure_is_fatal(endpoint_id: &ClientEndpointId) -> bool {
    endpoint_id.is_local()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::endpoint::ProfileId;

    #[test]
    fn unknown_optional_controls_are_ignored() {
        assert!(matches!(
            decode_endpoint_control("future.optional", "not json").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn completion_guard_optional_control_round_trips_without_changing_snapshot_codec() {
        let projection = crate::protocol::endpoint::EndpointAgentCompletions {
            boot_id: "boot".into(),
            revision: 3,
            completions: [("pane".into(), 7)].into_iter().collect(),
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            crate::protocol::endpoint::agent_completions_message(&projection).unwrap()
        else {
            panic!("expected optional control");
        };
        let EndpointControlMessage::AgentCompletions(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("expected completion projection");
        };
        assert_eq!(decoded, projection);
        assert!(matches!(
            decode_endpoint_control(&kind, "invalid").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn agent_notices_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::agent_notices::{AgentNoticesPayload, AGENT_NOTICES_KIND};
        let payload = AgentNoticesPayload {
            boot_id: "boot".into(),
            revision: 2,
            notices: vec![crate::api::schema::AgentNoticeInfo {
                id: "n1".into(),
                kind: crate::api::schema::AgentNoticeKind::Question,
                title: "need a decision".into(),
                name: "api".into(),
                pane_id: "w1:p2".into(),
                unix: 5,
                ..Default::default()
            }],
            initial: true,
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            payload.message().unwrap()
        else {
            panic!("expected optional control");
        };
        assert_eq!(kind, AGENT_NOTICES_KIND);
        let EndpointControlMessage::AgentNotices(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("expected agent notices");
        };
        assert_eq!(decoded, payload);
        for garbage in ["not json", "{}", r#"{"boot_id":1}"#, "[]"] {
            assert!(
                matches!(
                    decode_endpoint_control(AGENT_NOTICES_KIND, garbage).unwrap(),
                    EndpointControlMessage::Ignored
                ),
                "{garbage}"
            );
        }
    }

    #[test]
    fn teams_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::teams::{TeamsPayload, TEAMS_KIND};
        let data = serde_json::json!({
            "boot_id": "boot",
            "revision": 4,
            "teams": [{
                "workspace_id": "w2",
                "workspace_label": "search-it",
                "purpose": "fix calendar sync",
                "members": [{"pane_id": "w2:p1", "tab_id": "w2:t1", "role": "fixer"}],
            }],
        })
        .to_string();
        let EndpointControlMessage::Teams(decoded) =
            decode_endpoint_control(TEAMS_KIND, &data).unwrap()
        else {
            panic!("expected teams");
        };
        let expected: TeamsPayload = serde_json::from_str(&data).unwrap();
        assert_eq!(decoded.boot_id, "boot");
        assert_eq!(decoded.revision, 4);
        assert_eq!(decoded.teams, expected.teams);
        assert_eq!(decoded.teams[0].members[0].role.as_deref(), Some("fixer"));
        // Re-encoded and decoded again, the payload is unchanged.
        let again = serde_json::to_string(&decoded).unwrap();
        let EndpointControlMessage::Teams(twice) =
            decode_endpoint_control(TEAMS_KIND, &again).unwrap()
        else {
            panic!("expected teams");
        };
        assert_eq!(twice.teams, decoded.teams);
        for garbage in ["not json", "{}", r#"{"boot_id":1}"#, "[]"] {
            assert!(
                matches!(
                    decode_endpoint_control(TEAMS_KIND, garbage).unwrap(),
                    EndpointControlMessage::Ignored
                ),
                "{garbage}"
            );
        }
    }

    #[test]
    fn agent_view_projection_decodes_and_validates_the_view() {
        let view = crate::api::schema::AgentViewSetParams {
            source: "example.views".into(),
            label: Some("focus".into()),
            filter: None,
            sort: Vec::new(),
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            crate::protocol::endpoint::agent_view_projection_message("boot", 4, Some(&view))
                .unwrap()
        else {
            panic!("projection control");
        };
        let EndpointControlMessage::AgentViewProjection(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("decoded projection");
        };
        assert_eq!(decoded.boot_id, "boot");
        assert_eq!(decoded.revision, 4);
        assert_eq!(decoded.view, Ok(Some(view)));
    }

    #[test]
    fn unsupported_agent_view_payload_falls_back_without_rejecting_endpoint() {
        let projection = crate::protocol::endpoint::EndpointAgentViewProjection {
            boot_id: "boot".into(),
            revision: 5,
            view: Some(serde_json::json!({
                "source": "example.views",
                "filter": {"op": "future_filter"}
            })),
        };
        let decoded = decode_endpoint_control(
            crate::protocol::endpoint::AGENT_VIEW_PROJECTION_KIND,
            &serde_json::to_string(&projection).unwrap(),
        )
        .unwrap();
        let EndpointControlMessage::AgentViewProjection(decoded) = decoded else {
            panic!("decoded projection");
        };
        assert_eq!(decoded.view, Err(()));
    }

    #[test]
    fn malformed_agent_view_envelope_is_ignored() {
        assert!(matches!(
            decode_endpoint_control(
                crate::protocol::endpoint::AGENT_VIEW_PROJECTION_KIND,
                "not json"
            )
            .unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn unknown_snapshot_codecs_are_rejected() {
        assert_eq!(
            decode_endpoint_control("shell.snapshot.v2", "{}")
                .err()
                .as_deref(),
            Some("unsupported mandatory endpoint snapshot codec \"shell.snapshot.v2\"")
        );
    }

    #[test]
    fn only_local_protocol_failures_end_the_client() {
        let remote =
            ClientEndpointId::Ssh(ProfileId::parse("0123456789abcdef0123456789abcdef").unwrap());
        assert!(protocol_failure_is_fatal(&ClientEndpointId::Local));
        assert!(!protocol_failure_is_fatal(&remote));
    }

    #[test]
    fn agent_times_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::agent_times::{AgentTimesPayload, AGENT_TIMES_KIND};
        let payload = AgentTimesPayload {
            boot_id: "boot".into(),
            revision: 3,
            server_now_unix_ms: 10_000,
            panes: vec![crate::app::agent_times::AgentTimePane {
                pane_id: "w1:p1".into(),
                state_change_seq: 2,
                since_unix_ms: 4_000,
                auto_suspended: false,
                ..Default::default()
            }],
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            payload.message().unwrap()
        else {
            panic!("expected a control message");
        };
        let EndpointControlMessage::AgentTimes(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("decoded agent times");
        };
        assert_eq!(decoded, payload);
        assert!(matches!(
            decode_endpoint_control(AGENT_TIMES_KIND, "{garbage").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn tab_pins_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::tab_pins::{TabPinsPayload, TAB_PINS_KIND};
        let payload = TabPinsPayload {
            boot_id: "boot".into(),
            revision: 2,
            tab_ids: vec!["w1:t1".into()],
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            payload.message().unwrap()
        else {
            panic!("expected a control message");
        };
        let EndpointControlMessage::TabPins(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("decoded tab pins");
        };
        assert_eq!(decoded, payload);
        assert!(matches!(
            decode_endpoint_control(TAB_PINS_KIND, "{garbage").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn tab_mutes_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::tab_mutes::{TabMutesPayload, TAB_MUTES_KIND};
        let payload = TabMutesPayload {
            boot_id: "boot".into(),
            revision: 2,
            tab_ids: vec!["w1:t1".into()],
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            payload.message().unwrap()
        else {
            panic!("expected a control message");
        };
        let EndpointControlMessage::TabMutes(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("decoded tab mutes");
        };
        assert_eq!(decoded, payload);
        assert!(matches!(
            decode_endpoint_control(TAB_MUTES_KIND, "{garbage").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn agent_context_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::agent_context::{AgentContextPayload, AGENT_CONTEXT_KIND};
        let payload = AgentContextPayload {
            boot_id: "boot".into(),
            revision: 2,
            panes: vec![crate::app::agent_context::AgentContextPane {
                pane_id: "w1:p1".into(),
                used: 164_000,
                window: 200_000,
                handoff_unix: None,
            }],
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            payload.message().unwrap()
        else {
            panic!("expected a control message");
        };
        let EndpointControlMessage::AgentContext(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("decoded agent context");
        };
        assert_eq!(decoded, payload);
        assert!(matches!(
            decode_endpoint_control(AGENT_CONTEXT_KIND, "{garbage").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn agent_timers_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::agent_timers::{AgentTimersPayload, AGENT_TIMERS_KIND};
        let payload = AgentTimersPayload {
            boot_id: "boot".into(),
            revision: 2,
            server_now_unix_ms: 5,
            agents: Vec::new(),
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            payload.message().unwrap()
        else {
            panic!("expected a control message");
        };
        let EndpointControlMessage::AgentTimers(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("decoded agent timers");
        };
        assert_eq!(decoded, payload);
        assert!(matches!(
            decode_endpoint_control(AGENT_TIMERS_KIND, "{garbage").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }

    #[test]
    fn notes_reveal_round_trip_and_garbage_is_ignored() {
        use crate::server::headless::notes_reveal::{NotesRevealPayload, NOTES_REVEAL_KIND};
        let payload = NotesRevealPayload {
            boot_id: "boot".into(),
            revision: 3,
            tab_id: "w1:t2".into(),
        };
        let crate::protocol::ServerMessage::EndpointControl { kind, data } =
            payload.message().unwrap()
        else {
            panic!("expected a control message");
        };
        let EndpointControlMessage::NotesReveal(decoded) =
            decode_endpoint_control(&kind, &data).unwrap()
        else {
            panic!("decoded notes reveal");
        };
        assert_eq!(decoded, payload);
        assert!(matches!(
            decode_endpoint_control(NOTES_REVEAL_KIND, "{garbage").unwrap(),
            EndpointControlMessage::Ignored
        ));
    }
}
