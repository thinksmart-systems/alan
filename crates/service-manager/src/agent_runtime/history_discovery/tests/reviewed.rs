use super::*;

#[test]
fn reviewed_reply_needs_its_request_content_and_successful_terminal_record() {
    use alan_agent_engine::DecisionRef;
    use serde_json::json;

    let temp = TempDir::new().unwrap();
    let stores = test_stores(temp.path());
    let locator = DecisionRef {
        scope: HistoryProjectScope::default()
            .session("original")
            .project_fingerprint
            .unwrap(),
        project_key: "alpha".into(),
        rollout_id: uuid::Uuid::new_v4().to_string(),
        submission: "in1".into(),
        request: "r0".into(),
    };
    let dir = stores.rollouts.join("sessions").join(&locator.scope);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("rollout-test-{}.jsonl", locator.rollout_id));
    record_session_scope(&path, &locator.scope).unwrap();
    let event = |name: &str, payload| {
        serde_json::to_string(&RolloutItem::Event(EventRecord {
            event_type: name.to_string(),
            payload,
            timestamp: "now".into(),
        }))
        .unwrap()
    };
    let ask = json!({"type":"tool_call","name":"request_user_input","timestamp":"now","success":true,
        "arguments":{"title":"Project","prompt":"Details","questions":[{"id":"title","label":"Title","kind":"text","prompt":"Title?"}]},
        "result":{"status":"pending_structured_input","request_id":"r0"}});
    let open = [
        meta_line(&locator.rollout_id, "/", "now"),
        event(
            "machine_input_dispatched_v1",
            json!({"submission_id":"in1"}),
        ),
        user_line("goal", "now"),
        ask.to_string(),
    ]
    .join("\n")
        + "\n";
    let question = || recorded_project_question(&stores, "original", &locator);
    fs::write(&path, &open).unwrap();
    assert_eq!(question().as_deref(), Some("Title?"));
    let single = event(
        "machine_input_dispatched_v1",
        json!({"submission_id":"in1"}),
    );
    let batch = |ids| {
        event(
            "machine_inputs_dispatched_v1",
            json!({"submission_ids":ids}),
        )
    };
    for ids in [json!(["in1", "also"]), json!(["also", "in1"])] {
        let grouped = open.replace(&single, &batch(ids));
        fs::write(&path, &grouped).unwrap();
        assert_eq!(question().as_deref(), Some("Title?"));
        let resumed = event("decision_resume", json!({"input":"also","request":"r0"}));
        fs::write(&path, format!("{grouped}{resumed}\n")).unwrap();
        assert!(question().is_none());
    }
    for unrelated in [json!(["else", "other"]), json!(["in1", 42]), json!(null)] {
        fs::write(&path, open.replace(&single, &batch(unrelated))).unwrap();
        assert!(question().is_none());
    }
    fs::write(
        &path,
        format!("{open}{}\n", batch(json!(["other", "else"]))),
    )
    .unwrap();
    assert!(question().is_none());
    // A tool can omit kind. The recorded arguments have not been normalized.
    let mut implicit = ask.clone();
    implicit["arguments"]["questions"][0]
        .as_object_mut()
        .unwrap()
        .remove("kind");
    let earlier = ask
        .to_string()
        .replace("r0", "previous")
        .replace("Title?", "Earlier?");
    let answered = event(
        "decision_resume",
        json!({"input":"in1","request":"previous"}),
    );
    let follow_up = open.replace(
        &ask.to_string(),
        &format!("{earlier}\n{answered}\n{implicit}"),
    );
    fs::write(&path, &follow_up).unwrap();
    assert_eq!(question().as_deref(), Some("Title?"));
    fs::write(&path, format!("{follow_up}{earlier}\n")).unwrap();
    assert!(question().is_none());
    let mut selection = implicit.clone();
    selection["arguments"]["questions"][0]["options"] = json!([{"value":"a","label":"A"}]);
    fs::write(
        &path,
        open.replace(&ask.to_string(), &selection.to_string()),
    )
    .unwrap();
    assert!(question().is_none());
    let mut multiple = implicit.clone();
    multiple["arguments"]["questions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"two","label":"Other","prompt":"Second?"}));
    fs::write(&path, open.replace(&ask.to_string(), &multiple.to_string())).unwrap();
    assert!(question().is_none());
    let maximum = "x".repeat(1024);
    fs::write(&path, open.replace("Title?", &maximum)).unwrap();
    assert_eq!(question(), Some(maximum));
    assert!(recorded_project_reply(&stores, "original", &locator).is_none());
    assert!(recorded_project_question(&stores, "rebound", &locator).is_none());
    for bad in [
        open.replace("in1", "other"),
        open.replace("r0", "r9"),
        open.replace("Title?", " "),
        open.replace("Title?", &"a".repeat(1025)),
        open.replace("text", "boolean"),
        open.replace("true", "false"),
        open.replace("pending_structured_input", "other"),
        open.replace("request_user_input", "request_confirmation"),
        format!("{open}{ask}\n"),
        format!("{open}{{"),
        format!(
            "{open}{}\n",
            event("decision_resume", json!({"input":"in1","request":"r0"}))
        ),
        format!(
            "{open}{}\n",
            event(
                "machine_input_dispatched_v1",
                json!({"submission_id":"other"})
            )
        ),
        format!("{open}{}\n", user_line("later", "now")),
        format!(
            "{open}{}\n",
            event(
                "input_terminal",
                json!({"inputs":["in1"],"status":"cancelled"})
            )
        ),
    ] {
        fs::write(&path, bad).unwrap();
        assert!(question().is_none());
    }
    let text = serde_json::to_string(&RolloutItem::Message(MessageRecord {
        role: RolloutMessageRole::Assistant,
        content: Some("original".into()),
        tool_name: None,
        message: None,
        timestamp: "now".into(),
    }))
    .unwrap();
    let history = [
        meta_line(&locator.rollout_id, "/", "now"),
        event("decision_resume", json!({"input":"past","request":"r0"})),
        event(
            "machine_input_dispatched_v1",
            json!({"submission_id":"in1"}),
        ),
        event("decision_resume", json!({"input":"in1","request":"other"})),
        event("decision_resume", json!({"input":"in1","request":"r0"})),
        text,
        event(
            "final_response",
            json!({"input":"in1","sha256":hex::encode(Sha256::digest(b"original"))}),
        ),
        event(
            "input_terminal",
            json!({"inputs":["in1"],"status":"completed"}),
        ),
        event(
            "machine_input_dispatched_v1",
            json!({"submission_id":"next"}),
        ),
        user_line("later", "now"),
    ]
    .join("\n")
        + "\n";
    fs::write(&path, &history).unwrap();
    let read = || recorded_project_reply(&stores, "original", &locator);
    assert_eq!(read().as_deref(), Some("original"));
    assert_eq!(recorded_project_reply(&stores, "rebound", &locator), None);
    // No decision took place on a direct dispatch or a fresh continuation.
    let direct = DecisionRef {
        request: String::new(),
        ..locator.clone()
    };
    let result = || recorded_project_reply(&stores, "original", &direct);
    fs::write(&path, open.replace("r0", "")).unwrap();
    assert!(recorded_project_question(&stores, "original", &direct).is_none());
    fs::write(&path, &history).unwrap();
    assert!(result().is_none(), "a decision requires its exact request");
    let plain = history
        .lines()
        .filter(|s| !s.contains("decision_resume"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&path, &plain).unwrap();
    assert_eq!(result().as_deref(), Some("original"));
    assert!(read().is_none());
    assert!(recorded_project_question(&stores, "original", &direct).is_none());
    // Unrelated turns cannot claim a reply or invalidate it.
    let previous = [
        batch(json!(["other"])),
        event("decision_resume", json!({"input":"other","request":"prev"})),
        event(
            "final_response",
            json!({"input":"other","sha256":"irrelevant"}),
        ),
    ]
    .join("\n");
    fs::write(
        &path,
        plain.replace(&single, &format!("{previous}\n{single}")),
    )
    .unwrap();
    assert_eq!(result().as_deref(), Some("original"));
    let resume = event("decision_resume", json!({"input":"in1","request":"r0"}));
    let final_line = plain
        .lines()
        .find(|s| s.contains("final_response"))
        .unwrap();
    let answer = history.replace(&single, &format!("{single}\n{single}"));
    fs::write(&path, answer).unwrap();
    assert_eq!(read().as_deref(), Some("original"));
    let empty = DecisionRef {
        submission: String::new(),
        ..direct.clone()
    };
    fs::write(&path, plain.replace("in1", "")).unwrap();
    assert!(recorded_project_reply(&stores, "original", &empty).is_none());
    fs::write(&path, open.replace(&single, &format!("{single}\n{resume}"))).unwrap();
    assert!(question().is_none());
    let messages = user_line("later", "now");
    for bad in [
        plain.replace(&single, ""),
        plain.replace(&single, &format!("{single}\n{resume}")),
        plain.replace(final_line, &format!("{final_line}\n{final_line}")),
        plain.replace(&single, &batch(json!(["in1", "other"]))),
        plain.replace(&single, &format!("{single}\n{single}")),
        plain.replace(&single, &format!("{single}\n{}", batch(json!(["other"])))),
        plain.replace(&messages, &single),
        plain.replace("original", "changed"),
        plain.replace("completed", "failed"),
        plain.replace("final_response", "commentary"),
        plain.replace("input_terminal", "unconfirmed"),
    ] {
        fs::write(&path, &bad).unwrap();
        assert!(result().is_none(), "{bad}");
    }
    for bad in [
        history.replace("r0", "r1"),
        history.replace("other", "r0"),
        history.replace("original", "edited"),
        history.replace("final_response", "commentary"),
        history.replace("completed", "failed"),
        history.replace("completed", "cancelled"),
        history.replace("input_terminal", "unconfirmed"),
        history.replace("in1", "other"),
        format!("{history}{{"),
    ] {
        fs::write(&path, bad).unwrap();
        assert_eq!(read(), None);
    }
}
