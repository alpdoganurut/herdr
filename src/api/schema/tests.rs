use std::collections::HashMap;

use super::*;

fn protocol_schema_entry<T: schemars::JsonSchema>(name: &str) -> serde_json::Value {
    let mut schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
    rewrite_schema_refs(&mut schema, name);
    schema
}

fn rewrite_schema_refs(value: &mut serde_json::Value, schema_name: &str) {
    match value {
        serde_json::Value::Object(object) => {
            if let Some(serde_json::Value::String(reference)) = object.get_mut("$ref") {
                if let Some(path) = reference.strip_prefix("#/") {
                    *reference = format!("#/schemas/{schema_name}/{path}");
                }
            }
            for child in object.values_mut() {
                rewrite_schema_refs(child, schema_name);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                rewrite_schema_refs(item, schema_name);
            }
        }
        _ => {}
    }
}

fn protocol_schema_document() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Herdr API",
        "schema_version": 1,
        "protocol": crate::protocol::PROTOCOL_VERSION,
        "schemas": {
            "request": protocol_schema_entry::<Request>("request"),
            "success_response": protocol_schema_entry::<SuccessResponse>("success_response"),
            "error_response": protocol_schema_entry::<ErrorResponse>("error_response"),
            "event": protocol_schema_entry::<EventEnvelope>("event"),
            "subscription_event": protocol_schema_entry::<SubscriptionEventEnvelope>("subscription_event"),
        },
    })
}

#[test]
fn request_uses_dot_method_names() {
    let request = Request {
        id: "req_1".into(),
        method: Method::WorkspaceCreate(WorkspaceCreateParams {
            source_workspace_id: None,
            cwd: Some("/tmp".into()),
            focus: true,
            label: Some("api".into()),
            env: Default::default(),
        }),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "workspace.create");
}

#[test]
fn workspace_close_group_intent_defaults_false_and_round_trips() {
    let request: Request = serde_json::from_value(serde_json::json!({
        "id": "close",
        "method": "workspace.close",
        "params": { "workspace_id": "w1" }
    }))
    .unwrap();
    assert!(matches!(
        request.method,
        Method::WorkspaceClose(WorkspaceCloseParams {
            close_group: false,
            ..
        })
    ));

    let explicit = Request {
        id: "close-group".into(),
        method: Method::WorkspaceClose(WorkspaceCloseParams {
            workspace_id: "w1".into(),
            close_group: true,
        }),
    };
    let json = serde_json::to_value(&explicit).unwrap();
    assert_eq!(json["params"]["close_group"], true);
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), explicit);
}

#[test]
fn tab_set_color_request_and_tab_color_round_trip() {
    let set = Request {
        id: "color".into(),
        method: Method::TabSetColor(TabSetColorParams {
            tab_id: "w1:t2".into(),
            color: Some(TabColor::Purple),
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "tab.set_color");
    assert_eq!(json["params"]["color"], "purple");
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), set);

    // null and an absent key both clear.
    for raw in [
        r#"{"id":"c","method":"tab.set_color","params":{"tab_id":"w1:t2","color":null}}"#,
        r#"{"id":"c","method":"tab.set_color","params":{"tab_id":"w1:t2"}}"#,
    ] {
        let parsed: Request = serde_json::from_str(raw).unwrap();
        assert_eq!(
            parsed.method,
            Method::TabSetColor(TabSetColorParams {
                tab_id: "w1:t2".into(),
                color: None,
            })
        );
    }

    for color in TabColor::ALL {
        let json = serde_json::to_value(color).unwrap();
        assert_eq!(json, color.name());
        assert_eq!(serde_json::from_value::<TabColor>(json).unwrap(), color);
        assert_eq!(TabColor::from_name(color.name()), Some(color));
    }
    // A color name from a newer peer decodes as the Unknown fallback.
    assert_eq!(
        serde_json::from_str::<TabColor>(r#""magenta""#).unwrap(),
        TabColor::Unknown
    );
    assert_eq!(TabColor::from_name("unknown"), None);
    assert_eq!(TabColor::from_name("magenta"), None);

    let mut cycle = vec![None];
    let mut current = None;
    loop {
        current = TabColor::cycle_next(current);
        cycle.push(current);
        if current.is_none() {
            break;
        }
    }
    assert_eq!(
        cycle,
        [
            None,
            Some(TabColor::Red),
            Some(TabColor::Yellow),
            Some(TabColor::Green),
            Some(TabColor::Purple),
            None,
        ]
    );
    // Colors outside the offered set (and unknown ones) restart the cycle.
    for outside in [
        TabColor::Unknown,
        TabColor::Orange,
        TabColor::Cyan,
        TabColor::Blue,
    ] {
        assert_eq!(TabColor::cycle_next(Some(outside)), Some(TabColor::Red));
    }

    let info: TabInfo = serde_json::from_str(
        r#"{"tab_id":"t","workspace_id":"w","number":1,"label":"x","focused":false,"pane_count":1,"agent_status":"idle","color":"teal"}"#,
    )
    .unwrap();
    assert_eq!(info.color, Some(TabColor::Unknown));
    let info: TabInfo = serde_json::from_str(
        r#"{"tab_id":"t","workspace_id":"w","number":1,"label":"x","focused":false,"pane_count":1,"agent_status":"idle"}"#,
    )
    .unwrap();
    assert_eq!(info.color, None);
    assert!(serde_json::to_value(&info).unwrap().get("color").is_none());
}

#[test]
fn tab_set_remind_request_round_trips() {
    let set = Request {
        id: "remind".into(),
        method: Method::TabSetRemind(TabSetRemindParams {
            tab_id: "w1:t2".into(),
            remind: true,
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "tab.set_remind");
    assert_eq!(json["params"]["remind"], true);
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), set);
    // `remind` is load-bearing: a request without it is rejected.
    assert!(serde_json::from_str::<Request>(
        r#"{"id":"r","method":"tab.set_remind","params":{"tab_id":"w1:t2"}}"#,
    )
    .is_err());
}

#[test]
fn tab_set_pinned_request_round_trips_and_needs_both_params() {
    let set = Request {
        id: "pin".into(),
        method: Method::TabSetPinned(TabSetPinnedParams {
            tab_id: "w1:t2".into(),
            pinned: true,
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "tab.set_pinned");
    assert_eq!(json["params"]["pinned"], true);
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), set);
    for params in [r#"{"tab_id":"t"}"#, r#"{"pinned":true}"#] {
        let request = format!(r#"{{"id":"r","method":"tab.set_pinned","params":{params}}}"#);
        assert!(
            serde_json::from_str::<Request>(&request).is_err(),
            "{request}"
        );
    }
}

#[test]
fn tab_set_muted_request_round_trips_and_needs_both_params() {
    let set = Request {
        id: "mute".into(),
        method: Method::TabSetMuted(TabSetMutedParams {
            tab_id: "w1:t2".into(),
            muted: true,
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "tab.set_muted");
    assert_eq!(json["params"]["muted"], true);
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), set);
    for params in [r#"{"tab_id":"t"}"#, r#"{"muted":true}"#] {
        let request = format!(r#"{{"id":"r","method":"tab.set_muted","params":{params}}}"#);
        assert!(
            serde_json::from_str::<Request>(&request).is_err(),
            "{request}"
        );
    }
}

/// Fork (seen on reply): `tab.set_seen`, both params required.
#[test]
fn tab_set_seen_request_round_trips_and_needs_both_params() {
    let set = Request {
        id: "seen".into(),
        method: Method::TabSetSeen(TabSetSeenParams {
            tab_id: "w1:t2".into(),
            seen: false,
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "tab.set_seen");
    assert_eq!(json["params"]["seen"], false);
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), set);
    for params in [r#"{"tab_id":"t"}"#, r#"{"seen":true}"#] {
        let request = format!(r#"{{"id":"r","method":"tab.set_seen","params":{params}}}"#);
        assert!(
            serde_json::from_str::<Request>(&request).is_err(),
            "{request}"
        );
    }
}

#[test]
fn tab_set_dnd_request_round_trips_and_needs_both_params() {
    let set = Request {
        id: "dnd".into(),
        method: Method::TabSetDnd(TabSetDndParams {
            tab_id: "w1:t2".into(),
            dnd: true,
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "tab.set_dnd");
    assert_eq!(json["params"]["dnd"], true);
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), set);
    for params in [r#"{"tab_id":"t"}"#, r#"{"dnd":true}"#] {
        let request = format!(r#"{{"id":"r","method":"tab.set_dnd","params":{params}}}"#);
        assert!(
            serde_json::from_str::<Request>(&request).is_err(),
            "{request}"
        );
    }
}

#[test]
fn agents_take_quiet_and_send_message_quiet_round_trip() {
    let take = Request {
        id: "q".into(),
        method: Method::AgentsTakeQuiet(crate::api::schema::agents_model::AgentsTakeQuietParams {
            caller_pane: "w1:p2".into(),
        }),
    };
    let json = serde_json::to_value(&take).unwrap();
    assert_eq!(json["method"], "agents.take_quiet");
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), take);
    // `quiet` is optional and absent when false (an older sender's request
    // still parses).
    let plain: Request = serde_json::from_str(
        r#"{"id":"r","method":"agents.send_message","params":{"caller_pane":"w1:p1","to":"x","text":"t"}}"#,
    )
    .unwrap();
    let Method::AgentsSendMessage(params) = &plain.method else {
        panic!("send_message");
    };
    assert!(!params.quiet);
    assert!(serde_json::to_value(&plain).unwrap()["params"]
        .get("quiet")
        .is_none());
    let reply: ResponseResult = serde_json::from_str(
        r#"{"type":"agents_take_quiet","context":"[herdr+ quiet]","taken":2,"shown":1}"#,
    )
    .unwrap();
    assert!(matches!(
        reply,
        ResponseResult::AgentsTakeQuiet {
            taken: 2,
            shown: 1,
            ..
        }
    ));
}

#[test]
fn tab_set_reminder_request_and_tab_reminder_fields_round_trip() {
    let set = Request {
        id: "reminder".into(),
        method: Method::TabSetReminder(TabSetReminderParams {
            tab_id: "w1:t2".into(),
            important: Some(true),
            every: Some(TabRemindEvery::Daily),
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "tab.set_reminder");
    assert_eq!(json["params"]["important"], true);
    assert_eq!(json["params"]["every"], "daily");
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), set);

    // Either field alone; both names of every interval and `off`.
    let parsed: Request = serde_json::from_str(
        r#"{"id":"r","method":"tab.set_reminder","params":{"tab_id":"t","every":"off"}}"#,
    )
    .unwrap();
    assert_eq!(
        parsed.method,
        Method::TabSetReminder(TabSetReminderParams {
            tab_id: "t".into(),
            important: None,
            every: Some(TabRemindEvery::Off),
        })
    );
    for interval in TabRemindInterval::ALL {
        let json = serde_json::to_value(interval).unwrap();
        assert_eq!(json, interval.name());
        assert_eq!(
            serde_json::from_value::<TabRemindInterval>(json.clone()).unwrap(),
            interval
        );
        let every = serde_json::from_value::<TabRemindEvery>(json).unwrap();
        assert_eq!(every.interval(), Some(interval));
        assert_eq!(TabRemindEvery::from_name(interval.name()), Some(every));
    }
    // The request side is closed; the record side falls back to Unknown.
    assert!(serde_json::from_str::<Request>(
        r#"{"id":"r","method":"tab.set_reminder","params":{"tab_id":"t","every":"2h"}}"#,
    )
    .is_err());
    assert_eq!(
        serde_json::from_str::<TabRemindInterval>(r#""2h""#).unwrap(),
        TabRemindInterval::Unknown
    );

    let info: TabInfo = serde_json::from_str(
        r#"{"tab_id":"t","workspace_id":"w","number":1,"label":"x","focused":false,"pane_count":1,"agent_status":"idle","important":true,"remind_every":"6h"}"#,
    )
    .unwrap();
    assert!(info.important);
    assert_eq!(info.remind_every, Some(TabRemindInterval::H6));
    let info: TabInfo = serde_json::from_str(
        r#"{"tab_id":"t","workspace_id":"w","number":1,"label":"x","focused":false,"pane_count":1,"agent_status":"idle"}"#,
    )
    .unwrap();
    assert!(!info.important);
    let json = serde_json::to_value(&info).unwrap();
    assert!(json.get("important").is_none());
    assert!(json.get("remind_every").is_none());
}

#[test]
fn pane_report_subagent_request_round_trips() {
    let report = Request {
        id: "subagent".into(),
        method: Method::PaneReportSubagent(PaneReportSubagentParams {
            pane_id: "p_1".into(),
            agent: "claude".into(),
            event: SubagentEvent::Start,
            subagent_id: "a1b2".into(),
            subagent_ids: Vec::new(),
            background_task_ids: None,
            waiting_on: None,
            description: None,
            crons: None,
            task_details: None,
        }),
    };
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["method"], "pane.report_subagent");
    assert_eq!(json["params"]["event"], "start");
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), report);
    let stop: Request = serde_json::from_str(
        r#"{"id":"s","method":"pane.report_subagent","params":{"pane_id":"p_1","agent":"claude","event":"stop","subagent_id":"a1b2"}}"#,
    )
    .unwrap();
    assert!(matches!(
        stop.method,
        Method::PaneReportSubagent(PaneReportSubagentParams {
            event: SubagentEvent::Stop,
            ..
        })
    ));
    // A snapshot needs no subagent_id and carries the running set.
    let snapshot: Request = serde_json::from_str(
        r#"{"id":"s","method":"pane.report_subagent","params":{"pane_id":"p_1","agent":"claude","event":"snapshot","subagent_ids":["a","b"]}}"#,
    )
    .unwrap();
    let Method::PaneReportSubagent(params) = &snapshot.method else {
        panic!("{snapshot:?}");
    };
    assert_eq!(params.event, SubagentEvent::Snapshot);
    assert_eq!(params.subagent_id, "");
    assert_eq!(params.subagent_ids, ["a", "b"]);
    assert!(params.background_task_ids.is_none(), "absent before v16");
    let snapshot: Request = serde_json::from_str(
        r#"{"id":"s","method":"pane.report_subagent","params":{"pane_id":"p_1","agent":"claude","event":"snapshot","background_task_ids":["b1","cron:c1"]}}"#,
    )
    .unwrap();
    let Method::PaneReportSubagent(params) = &snapshot.method else {
        panic!("{snapshot:?}");
    };
    assert!(params.subagent_ids.is_empty());
    assert_eq!(
        params.background_task_ids.as_deref(),
        Some(&["b1".to_string(), "cron:c1".to_string()][..])
    );
    let json = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(json["params"]["background_task_ids"][1], "cron:c1");
    // Fork (Claude integration v18): `tasks` carries only the task set.
    let tasks: Request = serde_json::from_str(
        r#"{"id":"s","method":"pane.report_subagent","params":{"pane_id":"p_1","agent":"claude","event":"tasks","background_task_ids":["s1"]}}"#,
    )
    .unwrap();
    let Method::PaneReportSubagent(params) = &tasks.method else {
        panic!("{tasks:?}");
    };
    assert_eq!(params.event, SubagentEvent::Tasks);
    assert_eq!(
        params.background_task_ids.as_deref(),
        Some(&["s1".to_string()][..])
    );
    assert_eq!(
        serde_json::to_value(&tasks).unwrap()["params"]["event"],
        "tasks"
    );
    // Fork: a subagent's stop may carry the session's tasks and the ones it
    // started; an empty `waiting_on` (none of its own) stays present.
    let stop: Request = serde_json::from_str(
        r#"{"id":"s","method":"pane.report_subagent","params":{"pane_id":"p_1","agent":"claude","event":"stop","subagent_id":"a1","background_task_ids":["s1"],"waiting_on":[],"description":"lane a"}}"#,
    )
    .unwrap();
    let Method::PaneReportSubagent(params) = &stop.method else {
        panic!("{stop:?}");
    };
    assert_eq!(params.waiting_on.as_deref(), Some(&[][..]));
    assert_eq!(params.description.as_deref(), Some("lane a"));
    let json = serde_json::to_value(&stop).unwrap();
    assert_eq!(json["params"]["waiting_on"], serde_json::json!([]));
    assert!(serde_json::to_value(&report).unwrap()["params"]
        .get("waiting_on")
        .is_none());
}

// Fork (timers): the session crons and task details ride on a snapshot or
// `tasks`; a request without them (older hooks) leaves both absent.
#[test]
fn pane_report_subagent_carries_session_crons_and_task_details() {
    let snapshot: Request = serde_json::from_str(
        r#"{"id":"s","method":"pane.report_subagent","params":{"pane_id":"p_1","agent":"claude","event":"snapshot","background_task_ids":["bz9","cron:9d64"],"crons":[{"id":"9d64","schedule":"6 15 * * *","recurring":false,"prompt":"look at lane R","loop":true}],"task_details":[{"id":"bz9","type":"shell","description":"sleep 200","command":"sleep 200"}]}}"#,
    )
    .unwrap();
    let Method::PaneReportSubagent(params) = &snapshot.method else {
        panic!("{snapshot:?}");
    };
    let crons = params.crons.as_deref().unwrap();
    assert!(crons[0].is_loop);
    assert_eq!(crons[0].schedule, "6 15 * * *");
    let details = params.task_details.as_deref().unwrap();
    assert_eq!(details[0].kind.as_deref(), Some("shell"));
    let json = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(json["params"]["crons"][0]["loop"], true);
    assert_eq!(json["params"]["task_details"][0]["type"], "shell");
    let plain: Request = serde_json::from_str(
        r#"{"id":"s","method":"pane.report_subagent","params":{"pane_id":"p_1","agent":"claude","event":"snapshot"}}"#,
    )
    .unwrap();
    let json = serde_json::to_value(&plain).unwrap();
    assert!(json["params"].get("crons").is_none());
    assert!(json["params"].get("task_details").is_none());
}

#[test]
fn pane_report_timers_and_agents_timers_round_trip() {
    let created: Request = serde_json::from_str(
        r#"{"id":"t","method":"pane.report_timers","params":{"pane_id":"p_1","agent":"claude","event":"created","jobs":[{"id":"ca70578d","cron":"*/30 * * * *","human":"Every 30 minutes","prompt":"check","recurring":true,"next_fire_at_ms":1797163911699}]}}"#,
    )
    .unwrap();
    let Method::PaneReportTimers(params) = &created.method else {
        panic!("{created:?}");
    };
    assert_eq!(params.event, TimerReportEvent::Created);
    assert_eq!(params.jobs[0].next_fire_at_ms, Some(1_797_163_911_699));
    let wake: Request = serde_json::from_str(
        r#"{"id":"t","method":"pane.report_timers","params":{"pane_id":"p_1","agent":"claude","event":"wakeup","wake":{"scheduled_for_ms":1797163560000,"reason":"check lane R merge"}}}"#,
    )
    .unwrap();
    let Method::PaneReportTimers(params) = &wake.method else {
        panic!("{wake:?}");
    };
    assert_eq!(
        params.wake.as_ref().map(|wake| wake.scheduled_for_ms),
        Some(1_797_163_560_000)
    );
    assert_eq!(
        serde_json::from_value::<Request>(serde_json::to_value(&wake).unwrap()).unwrap(),
        wake
    );
    let all: Request =
        serde_json::from_str(r#"{"id":"t","method":"agents.timers","params":{}}"#).unwrap();
    assert!(matches!(
        &all.method,
        Method::AgentsTimers(AgentsTimersParams { target: None })
    ));
    let result = ResponseResult::AgentTimers {
        agents: vec![AgentTimersInfo {
            pane_id: "w1:p1".into(),
            tab_id: "w1:t1".into(),
            workspace_id: "w1".into(),
            name: None,
            tab_label: None,
            group_label: None,
            schedules: vec![AgentTimerCron {
                id: Some("ca70578d".into()),
                kind: AgentTimerKind::Loop,
                schedule: "*/30 * * * *".into(),
                human: Some("every 30m".into()),
                next_fire_at_ms: Some(1),
                approx: true,
                prompt: None,
                reason: None,
            }],
            waits: Vec::new(),
        }],
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["type"], "agent_timers");
    assert_eq!(json["agents"][0]["schedules"][0]["kind"], "loop");
    assert_eq!(json["agents"][0]["schedules"][0]["approx"], true);
}

#[test]
fn agent_restart_request_and_response_round_trip() {
    let restart = Request {
        id: "restart".into(),
        method: Method::AgentRestart(AgentRestartParams {
            target: "reviewer".into(),
        }),
    };
    let restart_json = serde_json::to_value(&restart).unwrap();
    assert_eq!(restart_json["method"], "agent.restart");
    assert_eq!(restart_json["params"]["target"], "reviewer");
    assert_eq!(
        serde_json::from_value::<Request>(restart_json).unwrap(),
        restart
    );
    let parsed: Request =
        serde_json::from_str(r#"{"id":"r","method":"agent.restart","params":{"target":"w1:p2"}}"#)
            .unwrap();
    assert_eq!(
        parsed.method,
        Method::AgentRestart(AgentRestartParams {
            target: "w1:p2".into(),
        })
    );

    let restarted = ResponseResult::AgentRestarted {
        pane_id: "w1:p2".into(),
    };
    let restarted_json = serde_json::to_value(&restarted).unwrap();
    assert_eq!(restarted_json["type"], "agent_restarted");
    assert_eq!(restarted_json["pane_id"], "w1:p2");
    assert_eq!(
        serde_json::from_value::<ResponseResult>(restarted_json).unwrap(),
        restarted
    );
}

#[test]
fn agent_suspend_and_activate_requests_round_trip() {
    let suspend = Request {
        id: "suspend".into(),
        method: Method::AgentSuspend(AgentSuspendParams {
            target: "reviewer".into(),
        }),
    };
    let suspend_json = serde_json::to_value(&suspend).unwrap();
    assert_eq!(suspend_json["method"], "agent.suspend");
    assert_eq!(suspend_json["params"]["target"], "reviewer");
    assert_eq!(
        serde_json::from_value::<Request>(suspend_json).unwrap(),
        suspend
    );

    let activate = Request {
        id: "activate".into(),
        method: Method::AgentActivate(AgentActivateParams {
            target: "w1:p2".into(),
        }),
    };
    let activate_json = serde_json::to_value(&activate).unwrap();
    assert_eq!(activate_json["method"], "agent.activate");
    assert_eq!(
        serde_json::from_value::<Request>(activate_json).unwrap(),
        activate
    );

    let suspended = serde_json::to_value(ResponseResult::AgentSuspended {
        pane_id: "w1:p2".into(),
    })
    .unwrap();
    assert_eq!(suspended["type"], "agent_suspended");
    assert_eq!(suspended["pane_id"], "w1:p2");
    let activated = serde_json::to_value(ResponseResult::AgentActivated {
        pane_id: "w1:p2".into(),
    })
    .unwrap();
    assert_eq!(activated["type"], "agent_activated");

    assert_eq!(
        serde_json::to_value(AgentStatus::Suspended).unwrap(),
        "suspended"
    );
    assert_eq!(
        serde_json::from_value::<AgentStatus>(serde_json::json!("suspended")).unwrap(),
        AgentStatus::Suspended
    );
}

#[test]
fn agent_start_and_prompt_requests_round_trip() {
    let start = Request {
        id: "start".into(),
        method: Method::AgentStart(AgentStartParams {
            name: "reviewer".into(),
            kind: "pi".into(),
            pane_id: "w1:p2".into(),
            args: vec!["--no-session".into()],
            timeout_ms: Some(30_000),
        }),
    };
    let start_json = serde_json::to_value(&start).unwrap();
    assert_eq!(start_json["method"], "agent.start");
    assert_eq!(start_json["params"]["pane_id"], "w1:p2");
    assert_eq!(
        serde_json::from_value::<Request>(start_json).unwrap(),
        start
    );

    let prompt = Request {
        id: "prompt".into(),
        method: Method::AgentPrompt(AgentPromptParams {
            target: "reviewer".into(),
            text: "review this".into(),
            wait: None,
            guard_user_typing: false,
        }),
    };
    let prompt_json = serde_json::to_value(&prompt).unwrap();
    assert_eq!(prompt_json["method"], "agent.prompt");
    // Fork: the typing guard is optional and absent unless set.
    assert!(prompt_json["params"].get("guard_user_typing").is_none());
    assert_eq!(
        serde_json::from_value::<Request>(prompt_json).unwrap(),
        prompt
    );
    let guarded = Request {
        id: "guarded".into(),
        method: Method::AgentPrompt(AgentPromptParams {
            target: "reviewer".into(),
            text: "review this".into(),
            wait: None,
            guard_user_typing: true,
        }),
    };
    let guarded_json = serde_json::to_value(&guarded).unwrap();
    assert_eq!(guarded_json["params"]["guard_user_typing"], true);
    assert_eq!(
        serde_json::from_value::<Request>(guarded_json).unwrap(),
        guarded
    );

    let prompt_and_wait = Request {
        id: "prompt-and-wait".into(),
        method: Method::AgentPrompt(AgentPromptParams {
            target: "reviewer".into(),
            text: "review this".into(),
            wait: Some(AgentPromptWaitOptions {
                until: vec![AgentStatus::Idle, AgentStatus::Done],
                timeout_ms: Some(120_000),
                submission_deadline: None,
            }),
            guard_user_typing: false,
        }),
    };
    let prompt_and_wait_json = serde_json::to_value(&prompt_and_wait).unwrap();
    assert_eq!(
        prompt_and_wait_json["params"]["wait"]["until"],
        serde_json::json!(["idle", "done"])
    );
    assert_eq!(
        prompt_and_wait_json["params"]["wait"]["timeout_ms"],
        120_000
    );
    assert_eq!(
        serde_json::from_value::<Request>(prompt_and_wait_json).unwrap(),
        prompt_and_wait
    );
}

#[test]
fn bundled_protocol_schema_refs_resolve_inside_bundle() {
    fn assert_no_standalone_refs(value: &serde_json::Value) {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(serde_json::Value::String(reference)) = object.get("$ref") {
                    assert!(
                        !reference.starts_with("#/$defs/"),
                        "schema bundle contains standalone ref {reference}"
                    );
                }
                for child in object.values() {
                    assert_no_standalone_refs(child);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    assert_no_standalone_refs(item);
                }
            }
            _ => {}
        }
    }

    assert_no_standalone_refs(&protocol_schema_document());
}

#[test]
fn generated_protocol_schema_artifact_is_current() {
    let actual = format!(
        "{}\n",
        serde_json::to_string_pretty(&protocol_schema_document()).unwrap()
    );
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/next/api/herdr-api.schema.json");

    if std::env::var_os("HERDR_UPDATE_API_SCHEMA").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
        return;
    }

    let expected = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "failed to read {}; run `HERDR_UPDATE_API_SCHEMA=1 just test-one generated_protocol_schema_artifact_is_current`: {err}",
            path.display()
        )
    });
    assert_eq!(
        expected, actual,
        "generated API schema artifact is stale; run `HERDR_UPDATE_API_SCHEMA=1 just test-one generated_protocol_schema_artifact_is_current`"
    );
}

#[test]
fn agent_transcripts_request_and_response_round_trip() {
    let request = Request {
        id: "transcripts".into(),
        method: Method::AgentTranscripts(EmptyParams::default()),
    };
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "agent.transcripts");
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);

    let result = ResponseResult::AgentTranscripts {
        store_dir: "/tmp/herdr/agent-transcripts".into(),
        enabled: true,
        sessions: 3,
        native_missing: 1,
        transcript_bytes: 4096,
        disk_bytes: 8192,
        last_pass: Some(AgentTranscriptBackupPass {
            finished_unix: 1_700_000_000,
            duration_ms: 12,
            updated: 1,
            unchanged: 2,
            skipped: 0,
            failed: 0,
        }),
        next_pass_in_ms: Some(250_000),
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["type"], "agent_transcripts");
    assert_eq!(json["sessions"], 3);
    assert_eq!(json["last_pass"]["updated"], 1);
    assert_eq!(
        serde_json::from_value::<ResponseResult>(json).unwrap(),
        result
    );

    // The optional fields stay absent until a pass has run.
    let idle = serde_json::to_value(ResponseResult::AgentTranscripts {
        store_dir: String::new(),
        enabled: false,
        sessions: 0,
        native_missing: 0,
        transcript_bytes: 0,
        disk_bytes: 0,
        last_pass: None,
        next_pass_in_ms: None,
    })
    .unwrap();
    assert!(idle.get("last_pass").is_none());
    assert!(idle.get("next_pass_in_ms").is_none());
}

#[test]
fn request_round_trips_for_server_stop() {
    let request = Request {
        id: "req_stop".into(),
        method: Method::ServerStop(EmptyParams::default()),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "server.stop");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn request_round_trips_for_server_reload_config() {
    let request = Request {
        id: "req_reload".into(),
        method: Method::ServerReloadConfig(EmptyParams::default()),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "server.reload_config");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn request_round_trips_for_server_reload_agent_manifests() {
    let request = Request {
        id: "req_reload_agent_manifests".into(),
        method: Method::ServerReloadAgentManifests(EmptyParams::default()),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "server.reload_agent_manifests");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn request_round_trips_for_server_agent_manifests() {
    let request = Request {
        id: "req_agent_manifests".into(),
        method: Method::ServerAgentManifests(EmptyParams::default()),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "server.agent_manifests");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn request_round_trips_for_agent_explain() {
    let request = Request {
        id: "req_agent_explain".into(),
        method: Method::AgentExplain(AgentTarget {
            target: "agent-1".into(),
        }),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "agent.explain");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn integration_list_request_and_response_round_trip() {
    let request = Request {
        id: "req_integrations".into(),
        method: Method::IntegrationList(EmptyParams::default()),
    };
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "integration.list");
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);

    let response = SuccessResponse {
        id: "req_integrations".into(),
        result: ResponseResult::IntegrationList {
            integrations: vec![IntegrationInfo {
                target: IntegrationTarget::Codex,
                label: "codex".into(),
                command: "codex".into(),
                available: true,
                state: IntegrationState::Outdated,
            }],
        },
    };
    let json = serde_json::to_value(&response).unwrap();
    assert_eq!(json["result"]["type"], "integration_list");
    assert_eq!(json["result"]["integrations"][0]["state"], "outdated");
    assert_eq!(
        serde_json::from_value::<SuccessResponse>(json).unwrap(),
        response
    );
}

#[test]
fn command_invoke_request_round_trips_without_command_text() {
    let request = Request {
        id: "req_command".into(),
        method: Method::CommandInvoke(CommandInvokeParams {
            command_id: "cmd_0123456789abcdef0123456789abcdef".into(),
            workspace_id: Some("w1".into()),
            tab_id: Some("w1:t1".into()),
            pane_id: Some("w1:p1".into()),
            selection: None,
        }),
    };
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "command.invoke");
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
}

#[test]
fn notification_show_request_parses() {
    let json = r#"{"id":"req_1","method":"notification.show","params":{"title":"build failed","body":"api workspace","position":"top-left","sound":"request"}}"#;
    let request: Request = serde_json::from_str(json).unwrap();
    let Method::NotificationShow(params) = request.method else {
        panic!("wrong method parsed");
    };
    assert_eq!(params.title, "build failed");
    assert_eq!(params.body.as_deref(), Some("api workspace"));
    assert_eq!(
        params.position,
        Some(crate::config::ToastHerdrPosition::TopLeft)
    );
    assert_eq!(params.sound, NotificationShowSound::Request);
}

#[test]
fn notification_show_sound_defaults_to_none() {
    let json = r#"{"id":"req_1","method":"notification.show","params":{"title":"build failed"}}"#;
    let request: Request = serde_json::from_str(json).unwrap();
    let Method::NotificationShow(params) = request.method else {
        panic!("wrong method parsed");
    };

    assert_eq!(params.sound, NotificationShowSound::None);
}

#[test]
fn client_window_title_requests_round_trip() {
    let set = Request {
        id: "req_title_set".into(),
        method: Method::ClientWindowTitleSet(ClientWindowTitleSetParams {
            title: "herdr api".into(),
        }),
    };
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["method"], "client.window_title.set");
    assert_eq!(json["params"]["title"], "herdr api");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, set);

    let clear = Request {
        id: "req_title_clear".into(),
        method: Method::ClientWindowTitleClear(EmptyParams::default()),
    };
    let json = serde_json::to_value(&clear).unwrap();
    assert_eq!(json["method"], "client.window_title.clear");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, clear);
}

#[test]
fn agent_view_requests_round_trip() {
    let set_json = serde_json::json!({
        "id": "view-set",
        "method": "agent.view.set",
        "params": {
            "source": "example.views",
            "label": "current + attention",
            "filter": {
                "op": "any",
                "filters": [
                    {
                        "op": "eq",
                        "field": "workspace_id",
                        "value": {"context": "current_workspace_id"}
                    },
                    {
                        "op": "in",
                        "field": "status",
                        "values": ["blocked", "done"]
                    }
                ]
            },
            "sort": [
                {"field": "attention", "order": "desc"},
                {"field": "state_change_seq", "order": "desc"}
            ]
        }
    });
    let request: Request = serde_json::from_value(set_json.clone()).unwrap();
    assert!(matches!(request.method, Method::AgentViewSet(_)));
    assert_eq!(serde_json::to_value(request).unwrap(), set_json);

    let clear_json = serde_json::json!({
        "id": "view-clear",
        "method": "agent.view.clear",
        "params": {"source": "example.views"}
    });
    let request: Request = serde_json::from_value(clear_json.clone()).unwrap();
    assert!(matches!(request.method, Method::AgentViewClear(_)));
    assert_eq!(serde_json::to_value(request).unwrap(), clear_json);
}

#[test]
fn unknown_method_is_rejected() {
    let json = r#"{"id":"req_1","method":"nope","params":{}}"#;
    let err = serde_json::from_str::<Request>(json)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown variant"));
}

#[test]
fn missing_required_params_are_rejected() {
    let json = r#"{"id":"req_1","method":"pane.send_text","params":{"pane_id":"p_1"}}"#;
    let err = serde_json::from_str::<Request>(json)
        .unwrap_err()
        .to_string();
    assert!(err.contains("text"));
}

#[test]
fn pane_send_input_defaults_to_empty_text_and_keys() {
    let json = r#"
    {
        "id": "req_1",
        "method": "pane.send_input",
        "params": {
            "pane_id": "p_1"
        }
    }
    "#;

    let request: Request = serde_json::from_str(json).unwrap();
    let Method::PaneSendInput(params) = request.method else {
        panic!("wrong method parsed");
    };
    assert_eq!(params.pane_id, "p_1");
    assert!(params.text.is_empty());
    assert!(params.keys.is_empty());
}

#[test]
fn pane_wait_for_output_defaults_strip_ansi_to_true() {
    let json = r#"
    {
        "id": "req_1",
        "method": "pane.wait_for_output",
        "params": {
            "pane_id": "p_1",
            "source": "recent",
            "match": { "type": "substring", "value": "ready" }
        }
    }
    "#;

    let request: Request = serde_json::from_str(json).unwrap();
    let Method::PaneWaitForOutput(params) = request.method else {
        panic!("wrong method parsed");
    };
    assert!(params.strip_ansi);
}

#[test]
fn pane_read_defaults_to_text_format() {
    let json = r#"
    {
        "id": "req_1",
        "method": "pane.read",
        "params": {
            "pane_id": "p_1",
            "source": "visible"
        }
    }
    "#;

    let request: Request = serde_json::from_str(json).unwrap();
    let serialized = serde_json::to_value(&request).unwrap();
    assert!(serialized["params"].get("intent").is_none());
    let Method::PaneRead(params) = request.method else {
        panic!("wrong method parsed");
    };
    assert_eq!(params.format, ReadFormat::Text);
    assert_eq!(params.intent, ReadIntent::Interactive);
}

#[test]
fn pane_current_request_round_trips() {
    let request = Request {
        id: "req_current".into(),
        method: Method::PaneCurrent(PaneCurrentParams {
            caller_pane_id: Some("w1-1".into()),
        }),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "pane.current");
    assert_eq!(json["params"]["caller_pane_id"], "w1-1");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn pane_process_info_request_round_trips() {
    let request = Request {
        id: "req_process_info".into(),
        method: Method::PaneProcessInfo(PaneProcessInfoParams {
            pane_id: Some("w1-1".into()),
        }),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "pane.process_info");
    assert_eq!(json["params"]["pane_id"], "w1-1");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn event_envelope_round_trips() {
    let events = [
        EventEnvelope {
            event: EventKind::PaneOutputChanged,
            data: EventData::PaneOutputChanged {
                pane_id: "p_1".into(),
                workspace_id: "w_1".into(),
                revision: 42,
            },
        },
        EventEnvelope {
            event: EventKind::WorkspaceMoved,
            data: EventData::WorkspaceMoved {
                workspace_id: "w_1".into(),
                insert_index: 2,
                workspaces: vec![],
            },
        },
        EventEnvelope {
            event: EventKind::WorkspaceReordered,
            data: EventData::WorkspaceReordered {
                workspace_ids: vec!["w_1".into(), "w_2".into()],
                before_workspace_id: Some("w_3".into()),
                workspaces: vec![],
            },
        },
        EventEnvelope {
            event: EventKind::TabMoved,
            data: EventData::TabMoved {
                tab_id: "w_1:1".into(),
                workspace_id: "w_1".into(),
                insert_index: 1,
                tabs: vec![],
            },
        },
        EventEnvelope {
            event: EventKind::LayoutUpdated,
            data: EventData::LayoutUpdated {
                layout: PaneLayoutSnapshot {
                    workspace_id: "w_1".into(),
                    tab_id: "w_1:1".into(),
                    zoomed: false,
                    area: PaneLayoutRect {
                        x: 0,
                        y: 0,
                        width: 100,
                        height: 24,
                    },
                    focused_pane_id: "w_1-1".into(),
                    panes: vec![PaneLayoutPane {
                        pane_id: "w_1-1".into(),
                        focused: true,
                        rect: PaneLayoutRect {
                            x: 0,
                            y: 0,
                            width: 100,
                            height: 24,
                        },
                    }],
                    splits: vec![],
                },
            },
        },
    ];

    for event in events {
        let json = serde_json::to_string(&event).unwrap();
        let restored: EventEnvelope = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, event);
    }
}

#[test]
fn subscribe_request_parses_parameterized_subscriptions() {
    let json = r#"
    {
        "id": "sub_1",
        "method": "events.subscribe",
        "params": {
            "subscriptions": [
                {
                    "type": "pane.output_matched",
                    "pane_id": "p_1_1",
                    "source": "recent",
                    "lines": 200,
                    "match": { "type": "substring", "value": "auth: received" }
                },
                {
                    "type": "pane.agent_status_changed",
                    "pane_id": "p_1_1",
                    "agent_status": "done"
                },
                {
                    "type": "pane.scroll_changed",
                    "pane_id": "p_1_1"
                }
            ]
        }
    }
    "#;

    let request: Request = serde_json::from_str(json).unwrap();
    let Method::EventsSubscribe(params) = request.method else {
        panic!("wrong method parsed");
    };
    assert_eq!(params.subscriptions.len(), 3);
    assert!(matches!(
        &params.subscriptions[0],
        Subscription::PaneOutputMatched {
            pane_id,
            source: ReadSource::Recent,
            lines: Some(200),
            r#match: OutputMatch::Substring { value },
            strip_ansi: true,
        } if pane_id == "p_1_1" && value == "auth: received"
    ));
    assert!(matches!(
        &params.subscriptions[1],
        Subscription::PaneAgentStatusChanged {
            pane_id,
            agent_status: Some(AgentStatus::Done),
        } if pane_id == "p_1_1"
    ));
    assert!(matches!(
        &params.subscriptions[2],
        Subscription::PaneScrollChanged { pane_id } if pane_id == "p_1_1"
    ));
}

#[test]
fn subscription_event_envelope_round_trips() {
    let event = SubscriptionEventEnvelope {
        event: SubscriptionEventKind::PaneOutputMatched,
        data: SubscriptionEventData::PaneOutputMatched(PaneOutputMatchedEvent {
            pane_id: "p_1_1".into(),
            matched_line: "auth: received".into(),
            read: PaneReadResult {
                pane_id: "p_1_1".into(),
                workspace_id: "w_1".into(),
                tab_id: "t_1_1".into(),
                source: ReadSource::Recent,
                format: ReadFormat::Text,
                text: "auth: received\n".into(),
                revision: 0,
                truncated: false,
            },
        }),
    };

    let json = serde_json::to_string(&event).unwrap();
    assert!(json.contains("\"event\":\"pane.output_matched\""));
    let restored: SubscriptionEventEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, event);
}

#[test]
fn scroll_changed_subscription_event_round_trips() {
    let event = SubscriptionEventEnvelope {
        event: SubscriptionEventKind::ScrollChanged,
        data: SubscriptionEventData::ScrollChanged(PaneScrollChangedEvent {
            pane_id: "p_1_1".into(),
            workspace_id: "w_1".into(),
            scroll: PaneScrollInfo {
                offset_from_bottom: 12,
                max_offset_from_bottom: 240,
                viewport_rows: 30,
            },
        }),
    };

    let json = serde_json::to_string(&event).unwrap();
    assert!(json.contains("\"event\":\"pane.scroll_changed\""));
    let restored: SubscriptionEventEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, event);
}

#[test]
fn agent_status_request_values_remain_strict() {
    assert!(serde_json::from_str::<AgentStatus>(r#""working""#).is_ok());
    assert!(serde_json::from_str::<AgentStatus>(r#""future_status""#).is_err());
}

#[test]
fn success_response_round_trips() {
    let response = SuccessResponse {
        id: "req_1".into(),
        result: ResponseResult::Pong {
            version: "0.1.2".into(),
            protocol: 6,
            capabilities: Some(ServerCapabilities {
                live_handoff: true,
                detached_server_daemon: true,
                endpoint_protocol_generation: Some(1),
                surface_interest: true,
                health_check: true,
                ssh_agent_registration: false,
            }),
        },
    };

    let json = serde_json::to_string(&response).unwrap();
    let restored: SuccessResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);
}

#[test]
fn session_snapshot_request_and_response_round_trip() {
    let request = Request {
        id: "req_snapshot".into(),
        method: Method::SessionSnapshot(EmptyParams::default()),
    };
    let json = serde_json::to_string(&request).unwrap();
    assert!(json.contains("\"method\":\"session.snapshot\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, request);

    let response = SuccessResponse {
        id: "req_snapshot".into(),
        result: ResponseResult::SessionSnapshot {
            snapshot: Box::new(SessionSnapshot {
                version: "0.1.2".into(),
                protocol: 16,
                focused_workspace_id: None,
                focused_tab_id: None,
                focused_pane_id: None,
                workspaces: Vec::new(),
                tabs: Vec::new(),
                panes: Vec::new(),
                layouts: Vec::new(),
                agents: Vec::new(),
            }),
        },
    };
    let json = serde_json::to_string(&response).unwrap();
    assert!(json.contains("\"type\":\"session_snapshot\""));
    let restored: SuccessResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);
}

#[test]
fn worktree_request_and_response_round_trip() {
    let request = Request {
        id: "req_worktree".into(),
        method: Method::WorktreeCreate(WorktreeCreateParams {
            workspace_id: Some("1".into()),
            branch: Some("worktree/api".into()),
            base: Some("HEAD".into()),
            focus: true,
            trust_repository: true,
            ..WorktreeCreateParams::default()
        }),
    };
    let json = serde_json::to_string(&request).unwrap();
    assert!(json.contains("\"trust_repository\":true"));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, request);

    let response = SuccessResponse {
        id: "req_worktree".into(),
        result: ResponseResult::WorktreeCreated {
            workspace: WorkspaceInfo {
                workspace_id: "w_1".into(),
                number: 2,
                label: "herdr".into(),
                focused: true,
                pane_count: 1,
                tab_count: 1,
                active_tab_id: "w_1:1".into(),
                agent_status: AgentStatus::Unknown,
                tokens: HashMap::new(),
                worktree: Some(WorkspaceWorktreeInfo {
                    repo_key: "/repo/herdr/.git".into(),
                    repo_name: "herdr".into(),
                    repo_root: "/repo/herdr".into(),
                    checkout_path: "/worktrees/herdr/worktree-api".into(),
                    is_linked_worktree: true,
                }),
            },
            tab: TabInfo {
                tab_id: "w_1:1".into(),
                workspace_id: "w_1".into(),
                number: 1,
                label: "herdr".into(),
                focused: true,
                pane_count: 1,
                agent_status: AgentStatus::Unknown,
                color: None,
                important: false,
                remind_every: None,
                pinned: false,
                muted: false,
                dnd: false,
            },
            root_pane: PaneInfo {
                pane_id: "w_1-1".into(),
                terminal_id: "term_1".into(),
                workspace_id: "w_1".into(),
                tab_id: "w_1:1".into(),
                focused: true,
                cwd: Some("/worktrees/herdr/worktree-api".into()),
                foreground_cwd: None,
                restore_error: None,
                label: None,
                agent: None,
                title: None,
                terminal_title: None,
                terminal_title_stripped: None,
                display_agent: None,
                agent_status: AgentStatus::Unknown,
                state_labels: HashMap::new(),
                tokens: HashMap::new(),
                agent_session: None,
                scroll: None,
                revision: 0,
                terminal_released: false,
            },
            worktree: WorktreeInfo {
                path: "/worktrees/herdr/worktree-api".into(),
                branch: Some("worktree/api".into()),
                is_bare: false,
                is_detached: false,
                is_prunable: false,
                is_linked_worktree: true,
                open_workspace_id: Some("w_1".into()),
                label: "herdr".into(),
            },
        },
    };
    let json = serde_json::to_string(&response).unwrap();
    assert!(json.contains("\"type\":\"worktree_created\""));
    assert!(json.contains("\"worktree\""));
    let restored: SuccessResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);
}

#[test]
fn worktree_lifecycle_events_round_trip() {
    let subscription = Request {
        id: "sub_worktrees".into(),
        method: Method::EventsSubscribe(EventsSubscribeParams {
            subscriptions: vec![
                Subscription::WorktreeCreated {},
                Subscription::WorktreeOpened {},
                Subscription::WorktreeRemoved {},
            ],
        }),
    };
    let json = serde_json::to_string(&subscription).unwrap();
    assert!(json.contains("\"type\":\"worktree.created\""));
    assert!(json.contains("\"type\":\"worktree.opened\""));
    assert!(json.contains("\"type\":\"worktree.removed\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, subscription);

    let workspace = WorkspaceInfo {
        workspace_id: "w_2".into(),
        number: 2,
        label: "herdr".into(),
        focused: true,
        pane_count: 1,
        tab_count: 1,
        active_tab_id: "w_2:1".into(),
        agent_status: AgentStatus::Unknown,
        tokens: HashMap::new(),
        worktree: Some(WorkspaceWorktreeInfo {
            repo_key: "/repo/herdr/.git".into(),
            repo_name: "herdr".into(),
            repo_root: "/repo/herdr".into(),
            checkout_path: "/worktrees/herdr/worktree-api".into(),
            is_linked_worktree: true,
        }),
    };
    let worktree = WorktreeInfo {
        path: "/worktrees/herdr/worktree-api".into(),
        branch: Some("worktree/api".into()),
        is_bare: false,
        is_detached: false,
        is_prunable: false,
        is_linked_worktree: true,
        open_workspace_id: Some("w_2".into()),
        label: "herdr".into(),
    };

    for event in [
        EventEnvelope {
            event: EventKind::WorktreeCreated,
            data: EventData::WorktreeCreated {
                workspace: workspace.clone(),
                worktree: worktree.clone(),
            },
        },
        EventEnvelope {
            event: EventKind::WorktreeOpened,
            data: EventData::WorktreeOpened {
                workspace: workspace.clone(),
                worktree: worktree.clone(),
                already_open: false,
            },
        },
        EventEnvelope {
            event: EventKind::WorktreeRemoved,
            data: EventData::WorktreeRemoved {
                workspace_id: "w_2".into(),
                workspace: Some(workspace.clone()),
                worktree: WorktreeInfo {
                    open_workspace_id: None,
                    ..worktree.clone()
                },
                forced: false,
            },
        },
        EventEnvelope {
            event: EventKind::WorkspaceClosed,
            data: EventData::WorkspaceClosed {
                workspace_id: "w_2".into(),
                workspace: Some(workspace.clone()),
            },
        },
    ] {
        let json = serde_json::to_string(&event).unwrap();
        let restored: EventEnvelope = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, event);
    }
}

#[test]
fn plugin_link_list_unlink_round_trip() {
    let link = Request {
        id: "plugin_link".into(),
        method: Method::PluginLink(PluginLinkParams {
            path: "/plugins/worktree-bootstrap".into(),
            enabled: true,
            source: None,
        }),
    };
    let json = serde_json::to_string(&link).unwrap();
    assert!(json.contains("\"method\":\"plugin.link\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, link);

    let list = Request {
        id: "plugin_list".into(),
        method: Method::PluginList(PluginListParams {
            plugin_id: Some("example.worktree-bootstrap".into()),
        }),
    };
    let json = serde_json::to_string(&list).unwrap();
    assert!(json.contains("\"method\":\"plugin.list\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, list);

    let unlink = Request {
        id: "plugin_unlink".into(),
        method: Method::PluginUnlink(PluginUnlinkParams {
            plugin_id: "example.worktree-bootstrap".into(),
        }),
    };
    let json = serde_json::to_string(&unlink).unwrap();
    assert!(json.contains("\"method\":\"plugin.unlink\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, unlink);

    let plugin = InstalledPluginInfo {
        plugin_id: "example.worktree-bootstrap".into(),
        name: "Worktree Bootstrap".into(),
        version: "0.1.0".into(),
        min_herdr_version: crate::build_info::BASE_VERSION.into(),
        description: Some("Prepare new worktrees".into()),
        manifest_path: "/plugins/worktree-bootstrap/herdr-plugin.toml".into(),
        plugin_root: "/plugins/worktree-bootstrap".into(),
        enabled: true,
        platforms: None,
        build: vec![PluginManifestBuild {
            platforms: None,
            command: vec!["bun".into(), "install".into()],
        }],
        startup: vec![],
        actions: vec![PluginManifestAction {
            id: "bootstrap".into(),
            title: "Bootstrap worktree".into(),
            description: None,
            contexts: vec![PluginActionContext::Workspace],
            platforms: None,
            command: vec!["bun".into(), "run".into(), "bootstrap.ts".into()],
        }],
        events: vec![PluginManifestEventHook {
            on: "worktree.created".into(),
            platforms: None,
            command: vec!["bun".into(), "run".into(), "bootstrap.ts".into()],
        }],
        panes: vec![PluginManifestPane {
            id: "board".into(),
            title: "Board".into(),
            description: None,
            platforms: None,
            placement: PluginPanePlacement::Overlay,
            width: None,
            height: None,
            command: vec!["bun".into(), "run".into(), "board.ts".into()],
        }],
        link_handlers: vec![PluginManifestLinkHandler {
            id: "github-pr".into(),
            title: "Open GitHub PR".into(),
            pattern: "^https://github.com/[^/]+/[^/]+/(issues|pull)/[0-9]+$".into(),
            action: "bootstrap".into(),
            platforms: None,
        }],
        source: Default::default(),
        warnings: vec![],
    };

    for response in [
        SuccessResponse {
            id: "plugin_link".into(),
            result: ResponseResult::PluginLinked {
                plugin: plugin.clone(),
            },
        },
        SuccessResponse {
            id: "plugin_list".into(),
            result: ResponseResult::PluginList {
                plugins: vec![plugin.clone()],
            },
        },
        SuccessResponse {
            id: "plugin_unlink".into(),
            result: ResponseResult::PluginUnlinked {
                plugin_id: plugin.plugin_id.clone(),
                removed: true,
            },
        },
    ] {
        let json = serde_json::to_string(&response).unwrap();
        let restored: SuccessResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, response);
    }
}

#[test]
fn layout_export_apply_round_trip() {
    let root = LayoutNode::Split {
        direction: SplitDirection::Right,
        ratio: 0.6,
        first: Box::new(LayoutNode::Pane {
            pane: LayoutPane {
                label: Some("editor".into()),
                cwd: Some("/repo".into()),
                ..Default::default()
            },
        }),
        second: Box::new(LayoutNode::Pane {
            pane: LayoutPane {
                label: Some("tests".into()),
                command: Some(vec!["sh".into(), "-c".into(), "just test".into()]),
                env: HashMap::from([("HERDR_ROLE".into(), "tests".into())]),
                ..Default::default()
            },
        }),
    };

    let export = Request {
        id: "layout_export".into(),
        method: Method::LayoutExport(LayoutExportParams {
            tab_id: Some("w1:1".into()),
            pane_id: None,
        }),
    };
    let json = serde_json::to_string(&export).unwrap();
    assert!(json.contains("\"method\":\"layout.export\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, export);

    let apply = Request {
        id: "layout_apply".into(),
        method: Method::LayoutApply(LayoutApplyParams {
            workspace_id: Some("w1".into()),
            tab_id: None,
            tab_label: Some("dev".into()),
            focus: true,
            root: root.clone(),
        }),
    };
    let json = serde_json::to_string(&apply).unwrap();
    assert!(json.contains("\"method\":\"layout.apply\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, apply);

    let response = SuccessResponse {
        id: "layout_export".into(),
        result: ResponseResult::LayoutExport {
            layout: LayoutDescription {
                workspace_id: "w1".into(),
                tab_id: "w1:1".into(),
                zoomed: false,
                focused_pane_id: "w1-1".into(),
                root,
            },
        },
    };
    let json = serde_json::to_string(&response).unwrap();
    let restored: SuccessResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);

    let response = SuccessResponse {
        id: "layout_ratio".into(),
        result: ResponseResult::LayoutSplitRatioSet {
            layout: LayoutDescription {
                workspace_id: "w1".into(),
                tab_id: "w1:1".into(),
                zoomed: false,
                focused_pane_id: "w1-1".into(),
                root: LayoutNode::Pane {
                    pane: LayoutPane {
                        pane_id: Some("w1-1".into()),
                        ..Default::default()
                    },
                },
            },
        },
    };
    let json = serde_json::to_string(&response).unwrap();
    assert!(json.contains("\"type\":\"layout_split_ratio_set\""));
    let restored: SuccessResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);
}

#[test]
fn authority_mutation_requests_round_trip() {
    let workspace_move = Request {
        id: "move_ws".into(),
        method: Method::WorkspaceMove(WorkspaceMoveParams {
            workspace_id: "w1".into(),
            insert_index: 2,
        }),
    };
    let json = serde_json::to_value(&workspace_move).unwrap();
    assert_eq!(json["method"], "workspace.move");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, workspace_move);

    let workspace_move_block = Request {
        id: "move_ws_block".into(),
        method: Method::WorkspaceMoveBlock(WorkspaceMoveBlockParams {
            workspace_ids: vec!["w1".into(), "w2".into()],
            before_workspace_id: Some("w3".into()),
        }),
    };
    let json = serde_json::to_value(&workspace_move_block).unwrap();
    assert_eq!(json["method"], "workspace.move_block");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, workspace_move_block);

    let tab_move = Request {
        id: "move_tab".into(),
        method: Method::TabMove(TabMoveParams {
            tab_id: "w1:1".into(),
            insert_index: 1,
        }),
    };
    let json = serde_json::to_value(&tab_move).unwrap();
    assert_eq!(json["method"], "tab.move");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, tab_move);

    let pane_focus = Request {
        id: "focus_pane".into(),
        method: Method::PaneFocus(PaneTarget {
            pane_id: "w1:1".into(),
        }),
    };
    let json = serde_json::to_value(&pane_focus).unwrap();
    assert_eq!(json["method"], "pane.focus");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, pane_focus);

    let split_ratio = Request {
        id: "set_ratio".into(),
        method: Method::LayoutSetSplitRatio(LayoutSetSplitRatioParams {
            tab_id: Some("w1:1".into()),
            pane_id: None,
            path: vec![false, true],
            ratio: 0.6,
        }),
    };
    let json = serde_json::to_value(&split_ratio).unwrap();
    assert_eq!(json["method"], "layout.set_split_ratio");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, split_ratio);

    let subscription = Request {
        id: "sub_moves".into(),
        method: Method::EventsSubscribe(EventsSubscribeParams {
            subscriptions: vec![
                Subscription::WorkspaceMoved {},
                Subscription::WorkspaceReordered {},
                Subscription::TabMoved {},
                Subscription::LayoutUpdated {},
            ],
        }),
    };
    let json = serde_json::to_string(&subscription).unwrap();
    assert!(json.contains("\"type\":\"workspace.moved\""));
    assert!(json.contains("\"type\":\"workspace.reordered\""));
    assert!(json.contains("\"type\":\"tab.moved\""));
    assert!(json.contains("\"type\":\"layout.updated\""));
    let restored: Request = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, subscription);
}

#[test]
fn create_response_round_trips_with_root_pane() {
    let response = SuccessResponse {
        id: "req_2".into(),
        result: ResponseResult::TabCreated {
            tab: TabInfo {
                tab_id: "w_1:2".into(),
                workspace_id: "w_1".into(),
                number: 2,
                label: "review".into(),
                focused: false,
                pane_count: 1,
                agent_status: AgentStatus::Unknown,
                color: None,
                important: false,
                remind_every: None,
                pinned: false,
                muted: false,
                dnd: false,
            },
            root_pane: PaneInfo {
                pane_id: "w_1-3".into(),
                terminal_id: "term_example".into(),
                workspace_id: "w_1".into(),
                tab_id: "w_1:2".into(),
                focused: false,
                cwd: Some("/tmp/review".into()),
                foreground_cwd: None,
                restore_error: None,
                label: None,
                agent: None,
                title: None,
                terminal_title: None,
                terminal_title_stripped: None,
                display_agent: None,
                agent_status: AgentStatus::Unknown,
                state_labels: HashMap::new(),
                tokens: HashMap::new(),
                agent_session: None,
                scroll: None,
                revision: 0,
                terminal_released: false,
            },
        },
    };

    let json = serde_json::to_string(&response).unwrap();
    assert!(json.contains("\"type\":\"tab_created\""));
    assert!(json.contains("\"root_pane\""));
    let restored: SuccessResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);
}

#[test]
fn error_response_round_trips() {
    let response = ErrorResponse {
        id: "req_1".into(),
        error: ErrorBody {
            code: "pane_not_found".into(),
            message: "pane p_1 not found".into(),
        },
    };

    let json = serde_json::to_string(&response).unwrap();
    let restored: ErrorResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);
}

#[test]
fn event_wait_parses_typed_match() {
    let json = r#"
    {
        "id": "req_9",
        "method": "events.wait",
        "params": {
            "match_event": {
                "event": "pane_agent_status_changed",
                "pane_id": "p_1",
                "agent_status": "done"
            },
            "timeout_ms": 30000
        }
    }
    "#;

    let request: Request = serde_json::from_str(json).unwrap();
    let Method::EventsWait(params) = request.method else {
        panic!("wrong method parsed");
    };
    assert_eq!(
        params.match_event,
        EventMatch::PaneAgentStatusChanged {
            pane_id: "p_1".into(),
            agent_status: AgentStatus::Done,
        }
    );
}

#[test]
fn pane_link_activate_round_trips() {
    let request = Request {
        id: "req_pane_link".into(),
        method: Method::PaneLinkActivate(PaneLinkActivateParams {
            pane_id: "w1:p1".into(),
            viewport_row: 3,
            col: 7,
            content_revision: Some(42),
            offset_from_bottom: Some(5),
        }),
    };
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "pane.link.activate");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);

    let response = ResponseResult::PaneLinkActivated {
        url: Some("https://example.test".into()),
        handled: false,
    };
    let json = serde_json::to_string(&response).unwrap();
    let restored: ResponseResult = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, response);
}

#[test]
fn plugin_action_list_and_invoke_round_trips() {
    let list = Request {
        id: "req_plugin_action_list".into(),
        method: Method::PluginActionList(PluginActionListParams {
            plugin_id: Some("example.issue-flow".into()),
        }),
    };
    let json = serde_json::to_value(&list).unwrap();
    assert_eq!(json["method"], "plugin.action.list");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, list);

    let invoke = Request {
        id: "req_plugin_action_invoke".into(),
        method: Method::PluginActionInvoke(PluginActionInvokeParams {
            plugin_id: Some("example.issue-flow".into()),
            action_id: "assign-issue".into(),
            context: None,
        }),
    };
    let json = serde_json::to_value(&invoke).unwrap();
    assert_eq!(json["method"], "plugin.action.invoke");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, invoke);

    let action_info = PluginActionInfo {
        plugin_id: "example.issue-flow".into(),
        action_id: "assign-issue".into(),
        title: "Assign Issue".into(),
        description: Some("Open the issue assignment UI".into()),
        contexts: vec![PluginActionContext::Workspace, PluginActionContext::Pane],
        command: vec!["assign".into(), "--issue".into()],
        platforms: Some(vec![PluginPlatform::Linux, PluginPlatform::Macos]),
    };
    assert_eq!(
        action_info.qualified_id(),
        "example.issue-flow.assign-issue"
    );
    let json = serde_json::to_string(&action_info).unwrap();
    let restored: PluginActionInfo = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, action_info);
}

#[test]
fn plugin_pane_open_request_round_trips() {
    let request = Request {
        id: "req_plugin_pane".into(),
        method: Method::PluginPaneOpen(PluginPaneOpenParams {
            plugin_id: "example.board".into(),
            entrypoint: "board".into(),
            placement: Some(PluginPanePlacement::Popup),
            width: Some(crate::popup_size::PopupSize::Cells(90)),
            height: Some(crate::popup_size::PopupSize::Percent(80)),
            workspace_id: None,
            target_pane_id: None,
            direction: None,
            cwd: Some("/tmp".into()),
            focus: true,
            env: [("HERDR_ROLE".to_string(), "board".to_string())].into(),
        }),
    };

    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["method"], "plugin.pane.open");
    assert_eq!(json["params"]["placement"], "popup");
    assert_eq!(json["params"]["width"], 90);
    assert_eq!(json["params"]["height"], "80%");
    assert_eq!(json["params"]["env"]["HERDR_ROLE"], "board");
    let restored: Request = serde_json::from_value(json).unwrap();
    assert_eq!(restored, request);
}

#[test]
fn popup_close_request_round_trips() {
    let request = Request {
        id: "popup-close".into(),
        method: Method::PopupClose(EmptyParams::default()),
    };

    let json = serde_json::to_value(request).unwrap();

    assert_eq!(json["method"], "popup.close");
    assert_eq!(json["params"], serde_json::json!({}));
}

#[test]
fn pane_link_resolve_round_trips() {
    let request: Request = serde_json::from_value(serde_json::json!({
        "id": "hover", "method": "pane.link.resolve",
        "params": {"pane_id": "pane-1", "viewport_row": 2, "col": 3}
    }))
    .unwrap();
    assert!(matches!(request.method, Method::PaneLinkResolve(_)));
    let result = ResponseResult::PaneLinkResolved {
        regions: vec![PaneLinkRegion {
            row: 2,
            start_col: 3,
            end_col: 9,
        }],
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["type"], "pane_link_resolved");
    assert_eq!(json["regions"][0]["end_col"], 9);
    assert_eq!(
        serde_json::from_value::<ResponseResult>(json).unwrap(),
        result
    );
}

#[test]
fn read_choices_cover_every_api_value() {
    crate::cli::projection::assert_choices_cover_api_enum(READ_SOURCES);
    crate::cli::projection::assert_choices_cover_api_enum(READ_FORMATS);
}

/// Fork: the method-name constants of the fork's schema modules are the wire
/// names in the define_operations! table (the old api_method_name arms named
/// them directly).
#[test]
fn fork_method_constants_match_the_operations_table() {
    for name in [
        super::agent_messages::method::MESSAGE_SEND,
        super::agent_messages::method::MESSAGE_CLAIM,
        super::agent_history::method::HISTORY,
        super::agent_change_dir::method::CHANGE_DIR,
        super::agent_rebind::method::REBIND,
        super::agent_notices::method::NOTIFY,
        super::agent_notices::method::NOTICES,
        super::agent_notices::method::NOTICE_DISMISS,
        super::messages::method::SEND_EXTERNAL,
        super::messages::method::STATUS,
        super::messages::method::NOTIFY_EXTERNAL,
        super::agent_wrap::method::SETTINGS,
        super::agent_wrap::method::SETTINGS_SET,
        super::agent_wrap::method::FIX,
        super::agents_model::method::ACTOR,
        super::agents_model::method::DIRECTORY,
        super::agents_model::method::READ,
        super::agents_model::method::OPEN_TAB,
        super::agents_model::method::SEND_MESSAGE,
        super::agents_model::method::RENAME_TAB,
        super::agents_model::method::MOVE_TAB,
        super::agents_model::method::SET_META,
        super::agents_model::method::CLOSE_TAB,
        super::agents_model::method::REOPEN_TAB,
        super::agents_model::method::NOTES_APPEND,
        super::agents_model::method::CHECKPOINT,
        super::agents_model::method::ACTIONS,
        super::agents_model::method::CHECK,
        super::agents_model::method::SUSPEND,
        super::agents_model::method::ACTIVATE,
        super::agents_model::method::RESTART,
        super::agents_model::method::READ_MESSAGES,
        super::agents_model::method::REORDER_GROUP,
        super::agents_model::method::REORDER_TAB,
        super::agents_model::method::QUEUED,
        super::agents_model::method::INBOX,
        super::agents_model::method::HANDOFF,
        super::agents_model::method::REPORT_WAIT,
        super::coordinator::method::GET,
        super::coordinator::method::OPEN,
        super::coordinator::method::OPEN_DASHBOARD,
        super::coordinator::method::WAKE,
        super::coordinator::method::START,
        super::coordinator::method::SET_ENABLED,
        super::coordinator::method::SET_WAKE_CAPS,
        super::coordinator::method::SET_MODEL,
        super::coordinator::method::SET_NOTIFY,
        super::notes::method::GET,
        super::notes::method::SET,
        super::notes::method::APPEND,
        super::notes::method::CP_LIST,
        super::notes::method::CP_ADD,
        super::notes::method::CP_UPDATE,
        super::notes::method::CP_REMOVE,
        super::notes::method::CP_CONTEXT,
        super::notes::method::REVEAL,
        super::team::method::LIST,
        super::team::method::GET,
        super::team::method::MAKE,
        super::team::method::DISBAND,
        super::team::method::SET_PURPOSE,
        super::team::method::SET_ROLE,
        super::team::method::JOIN,
        super::team::method::LEAVE,
        super::team::method::CONTEXT,
    ] {
        assert!(
            super::Method::OPERATIONS
                .iter()
                .any(|operation| operation.name == name),
            "{name} is not in the operations table"
        );
    }
}

/// Fork (companion browser): the browser host methods are not client-shell
/// methods (no digest, not advertised to the TUI); the existing digests
/// stay as they were (the frozen digest tests).
#[test]
fn new_browser_host_methods_are_not_client_shell_and_old_digests_hold() {
    let names = [
        "browser.host_register",
        "browser.host_heartbeat",
        "browser.host_unregister",
        "browser.host_state",
        "browser.host_sync",
        "browser.host_report",
        "browser.send_page",
        "browser.page_message",
        "browser.link_open",
    ];
    for name in names {
        let operation = Method::OPERATIONS
            .iter()
            .find(|operation| operation.name == name)
            .unwrap_or_else(|| panic!("{name} is a method"));
        assert!(!operation.client_shell, "{name} is not client-shell");
        assert!(!operation.changes_ui, "{name} does not change the UI");
        assert!(
            !super::operations::client_shell_method_names().contains(&name),
            "{name} is not advertised to the client shell"
        );
    }
    let request: Request = serde_json::from_value(serde_json::json!({
        "id": "c1",
        "method": "browser.host_register",
        "params": {
            "instance": "i",
            "cdp": { "host": "127.0.0.1", "port": 1 },
            "nonce": "n",
            "protocol": 1
        }
    }))
    .expect("parses with the optional fields absent");
    assert!(
        matches!(request.method, Method::BrowserHostRegister(ref p) if p.kind == BrowserHostKind::Companion)
    );
}

/// Fork (companion launcher): `browser.companion` is a client-shell method
/// (the Browser row and overlay) that changes nothing the TUI draws by
/// itself; its params are frozen by the endpoint shape digest
/// (`server::client_commands::tests::advertised_client_shell_method_shapes_stay_at_the_v1_contract`,
/// FORK §5); an action this server does not know reads as `Unknown`.
#[test]
fn browser_companion_is_a_client_shell_method_with_a_frozen_digest() {
    let operation = Method::OPERATIONS
        .iter()
        .find(|operation| operation.name == "browser.companion")
        .expect("browser.companion is a method");
    assert!(operation.client_shell);
    assert!(!operation.changes_ui);
    assert!(super::operations::client_shell_method_names().contains(&"browser.companion"));
    let request: Request = serde_json::from_value(serde_json::json!({
        "id": "c1",
        "method": "browser.companion",
        "params": { "action": "restart", "caller": { "pane_id": "w1:p2" } }
    }))
    .expect("parses");
    match request.method {
        Method::BrowserCompanion(params) => {
            assert_eq!(params.action, BrowserCompanionAction::Restart);
            assert_eq!(
                params.caller.map(|caller| caller.pane_id).as_deref(),
                Some("w1:p2")
            );
        }
        other => panic!("{other:?}"),
    }
    let later: Request = serde_json::from_value(serde_json::json!({
        "id": "c2", "method": "browser.companion", "params": { "action": "dock" }
    }))
    .expect("an unknown action still parses");
    assert!(matches!(
        later.method,
        Method::BrowserCompanion(BrowserCompanionParams {
            action: BrowserCompanionAction::Unknown,
            caller: None
        })
    ));
    // the caller is omitted when absent (an old server never sees it)
    let plain = serde_json::to_value(BrowserCompanionParams {
        action: BrowserCompanionAction::Status,
        caller: None,
    })
    .unwrap();
    assert_eq!(plain, serde_json::json!({ "action": "status" }));
}

/// Fork (companion launcher): `browser.placement.set` is a client-shell
/// method (an attached client's placement; the headless server stores it)
/// that changes nothing the TUI draws by itself, frozen by the endpoint
/// shape digest (FORK §5); the host's `browser.placements` and
/// `browser.placement_report` are not client shell. Optional fields may be
/// absent, a kind this server does not know reads as `Unknown`, and an
/// absent placement clears.
#[test]
fn browser_placement_set_is_a_client_shell_method_with_a_frozen_digest() {
    let operation = Method::OPERATIONS
        .iter()
        .find(|operation| operation.name == "browser.placement.set")
        .expect("browser.placement.set is a method");
    assert!(operation.client_shell);
    assert!(!operation.changes_ui);
    assert!(super::operations::client_shell_method_names().contains(&"browser.placement.set"));
    for name in ["browser.placements", "browser.placement_report"] {
        let operation = Method::OPERATIONS
            .iter()
            .find(|operation| operation.name == name)
            .unwrap_or_else(|| panic!("{name} is a method"));
        assert!(!operation.client_shell, "{name} is the host's");
        assert!(!super::operations::client_shell_method_names().contains(&name));
    }
    let request: Request = serde_json::from_value(serde_json::json!({
        "id": "p1",
        "method": "browser.placement.set",
        "params": { "placement": {
            "id": "pl-1", "kind": "side", "tab_id": "w1:t1",
            "area": { "x": 66, "y": 1, "width": 54, "height": 35 },
            "grid": { "cols": 120, "rows": 36 }
        } }
    }))
    .expect("parses with the optional fields absent");
    match request.method {
        Method::BrowserPlacementSet(params) => {
            let placement = params.placement.expect("a placement");
            assert_eq!(placement.kind, BrowserPlacementKind::Side);
            assert!(!placement.shown && placement.pids.is_empty());
            assert_eq!(placement.cell_px, BrowserPxSize::default());
        }
        other => panic!("{other:?}"),
    }
    let later: Request = serde_json::from_value(serde_json::json!({
        "id": "p2", "method": "browser.placement.set",
        "params": { "placement": { "id": "pl-1", "kind": "floating", "tab_id": "t",
            "area": { "x": 0, "y": 0, "width": 1, "height": 1 }, "grid": { "cols": 1, "rows": 1 } } }
    }))
    .expect("an unknown kind still parses");
    assert!(matches!(
        later.method,
        Method::BrowserPlacementSet(BrowserPlacementSetParams { placement: Some(ref p) })
            if p.kind == BrowserPlacementKind::Unknown
    ));
    let clear: Request = serde_json::from_value(serde_json::json!({
        "id": "p3", "method": "browser.placement.set", "params": {}
    }))
    .expect("a clear");
    assert!(matches!(
        clear.method,
        Method::BrowserPlacementSet(BrowserPlacementSetParams { placement: None })
    ));
    assert_eq!(
        serde_json::to_value(BrowserPlacementSetParams::default()).unwrap(),
        serde_json::json!({})
    );
}

/// Fork (external sources): the messages.* methods are App-lane socket
/// methods, never advertised to the client shell (so no digest), and their
/// token never shows in a Debug print (request logs).
#[test]
fn external_source_methods_are_not_client_shell_and_hide_the_token() {
    for (name, changes_ui) in [
        ("messages.send_external", true),
        ("messages.status", false),
        ("messages.notify_external", false),
    ] {
        let operation = Method::OPERATIONS
            .iter()
            .find(|operation| operation.name == name)
            .unwrap_or_else(|| panic!("{name} is a method"));
        assert!(!operation.client_shell, "{name} is not client-shell");
        assert_eq!(operation.changes_ui, changes_ui, "{name}");
        assert!(!super::operations::client_shell_method_names().contains(&name));
    }
    let request: Request = serde_json::from_value(serde_json::json!({
        "id": "x1",
        "method": "messages.send_external",
        "params": { "source": "slack-relay", "token": "s3cret-token", "to": "lead", "text": "hi" }
    }))
    .expect("parses with the optional fields absent");
    let Method::MessagesSendExternal(ref params) = request.method else {
        panic!("send_external");
    };
    assert_eq!(params.token.0, "s3cret-token");
    assert!(!params.quiet);
    assert_eq!(params.data, None);
    assert!(!format!("{request:?}").contains("s3cret-token"));
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["params"]["token"], "s3cret-token");
    assert!(json["params"].get("quiet").is_none());
    assert_eq!(serde_json::from_value::<Request>(json).unwrap(), request);
    let state: super::messages::ExternalMessageState =
        serde_json::from_value(serde_json::json!("later")).unwrap();
    assert_eq!(state, super::messages::ExternalMessageState::Unknown);
}
