use super::*;
use alan_ap::reference::MemFs;
use std::sync::Arc;

#[test]
fn parse_agentfs_event_id_decodes_colon_delimited_records() {
    assert_eq!(parse_agentfs_event_id("created:a1"), Some("a1"));
    assert_eq!(parse_agentfs_event_id("a1:status"), Some("a1"));
    assert_eq!(parse_agentfs_event_id("created:r42"), Some("r42"));
    assert_eq!(parse_agentfs_event_id("r42:prompt"), Some("r42"));
    assert_eq!(parse_agentfs_event_id("   "), None);
}

#[test]
fn thinking_delta_handles_sliding_windows_and_full_completion_snapshots() {
    assert_eq!(thinking_delta("", "hello"), "hello");
    assert_eq!(thinking_delta("hello", "hello world"), " world");
    // Sliding window shifted forward (overlap "lo world"):
    assert_eq!(thinking_delta("hello world", "lo world!"), "!");
    // Completion snapshot contains the previous trailing window plus a final suffix:
    assert_eq!(thinking_delta("lo world!", "hello world! done"), " done");
    // Exact replay at completion emits empty delta:
    assert_eq!(thinking_delta("lo world!", "hello world!"), "");
}

#[tokio::test]
async fn event_stream_drains_preceding_output_before_turn_finished() {
    let fs = Arc::new(MemFs::writable());
    let client = ApClient::new(fs);

    let root_fid = alan_ap::Fid::new(100);
    for dir in [
        vec!["agent"],
        vec!["agent", "root"],
        vec!["agent", "root", "io"],
        vec!["agent", "root", "actions"],
        vec!["agent", "root", "requests"],
        vec!["agent", "root", "machine"],
        vec!["agent", "root", "machine", "ui"],
    ] {
        let (name, parent) = dir.split_last().unwrap();
        let parent_parts: Vec<String> = parent.iter().map(|s| s.to_string()).collect();
        client
            .server()
            .walk(alan_ap::Fid::ROOT, root_fid, &parent_parts)
            .await
            .unwrap();
        let new_fid = alan_ap::Fid::new(101);
        client
            .server()
            .create(root_fid, new_fid, name, alan_ap::FileKind::Dir)
            .await
            .unwrap();
        client.server().clunk(new_fid).await.unwrap();
        client.server().clunk(root_fid).await.unwrap();
    }

    client
        .create_and_write("/agent/root/io/output", b"hello world")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/actions/events", b"")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/requests/events", b"")
        .await
        .unwrap();
    client
        .create_and_write(
            "/agent/root/machine/ui/events",
            b"{\"type\":\"input_completed\",\"submission_ids\":[\"sub-1\"],\"status\":\"completed\"}\n",
        )
        .await
        .unwrap();

    let mut stream = AppEventStream::open(client, "/agent/root").await.unwrap();
    let mut received = Vec::new();
    for _ in 0..3 {
        received.push(stream.next_event().await.unwrap());
    }

    assert_eq!(
        received,
        vec![
            AppEvent::TextDelta {
                submission_id: None,
                chunk: "hello world".to_string(),
                is_final: false,
            },
            AppEvent::TextDelta {
                submission_id: Some("sub-1".to_string()),
                chunk: String::new(),
                is_final: true,
            },
            AppEvent::TurnFinished {
                submission_id: "sub-1".to_string(),
                status: "completed".to_string(),
                error: None,
            },
        ]
    );
}

#[tokio::test]
async fn event_stream_decodes_action_result_json_and_updates_pending_requests() {
    let fs = Arc::new(MemFs::writable());
    let client = ApClient::new(fs);
    let root_fid = alan_ap::Fid::new(200);
    for dir in [
        vec!["agent"],
        vec!["agent", "root"],
        vec!["agent", "root", "io"],
        vec!["agent", "root", "actions"],
        vec!["agent", "root", "actions", "a1"],
        vec!["agent", "root", "requests"],
        vec!["agent", "root", "requests", "r1"],
        vec!["agent", "root", "machine"],
        vec!["agent", "root", "machine", "ui"],
    ] {
        let (name, parent) = dir.split_last().unwrap();
        let parent_parts: Vec<String> = parent.iter().map(|s| s.to_string()).collect();
        client
            .server()
            .walk(alan_ap::Fid::ROOT, root_fid, &parent_parts)
            .await
            .unwrap();
        let new_fid = alan_ap::Fid::new(201);
        client
            .server()
            .create(root_fid, new_fid, name, alan_ap::FileKind::Dir)
            .await
            .unwrap();
        client.server().clunk(new_fid).await.unwrap();
        client.server().clunk(root_fid).await.unwrap();
    }

    client
        .create_and_write("/agent/root/io/output", b"")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/actions/events", b"")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/requests/events", b"")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/machine/ui/events", b"")
        .await
        .unwrap();

    let mut stream = AppEventStream::open(client.clone(), "/agent/root")
        .await
        .unwrap();

    client
        .create_and_write("/agent/root/actions/a1/name", b"bash")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/actions/a1/status", b"running")
        .await
        .unwrap();
    client
        .create_and_write(
            "/agent/root/actions/a1/result",
            br#"{"title":"Run tests","result_preview":"running 3 tests..."}"#,
        )
        .await
        .unwrap();
    stream.handle_action_event("created:a1").await;
    assert_eq!(
        stream.queued.pop_front(),
        Some(AppEvent::ToolStarted {
            call_id: "a1".to_string(),
            name: "bash".to_string(),
            title: "Run tests".to_string(),
        })
    );
    assert_eq!(
        stream.queued.pop_front(),
        Some(AppEvent::ToolProgress {
            call_id: "a1".to_string(),
            preview: "running 3 tests...".to_string(),
        })
    );

    stream.handle_request_event("created:r1").await;
    assert!(stream.queued.is_empty());

    client
        .create_and_write("/agent/root/requests/r1/kind", b"structured_input")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/requests/r1/prompt", b"Approve merge?")
        .await
        .unwrap();
    client
        .create_and_write(
            "/agent/root/requests/r1/options",
            br#"{"options":["approve","deny"],"default_option":"approve","questions":[{"id":"q1","prompt":"Target?"}],"capability":"git.merge","reason":"merge PR"}"#,
        )
        .await
        .unwrap();
    stream.handle_request_event("r1:options").await;
    assert_eq!(
        stream.queued.pop_front(),
        Some(AppEvent::PendingRequest {
            request_id: "r1".to_string(),
            kind: "structured_input".to_string(),
            title: None,
            prompt: "Approve merge?".to_string(),
            options: vec!["approve".to_string(), "deny".to_string()],
            default_option: Some("approve".to_string()),
            questions: Some(vec![serde_json::json!({"id":"q1","prompt":"Target?"})]),
            capability: Some("git.merge".to_string()),
            reason: Some("merge PR".to_string()),
        })
    );

    client
        .create_and_write("/agent/root/requests/r1/status", b"answered")
        .await
        .unwrap();
    stream.handle_request_event("r1:status").await;
    assert_eq!(
        stream.queued.pop_front(),
        Some(AppEvent::YieldResolved {
            request_id: "r1".to_string(),
            status: "answered".to_string(),
        })
    );
    assert!(is_terminal_request_status("closed"));
}

#[test]
fn parse_request_options_envelope_extracts_nested_smart_approval_and_policy_reasons() {
    let smart = parse_request_options_envelope(Some(
        r#"{"options":["approve","reject"],"details":{"capability":"unknown","smart_approval":{"outcome":"escalate_human","reason":"unclassified shell pipeline requires review"},"reason":"fallback reason"}}"#,
    ));
    assert_eq!(smart.capability.as_deref(), Some("unknown"));
    assert_eq!(
        smart.reason.as_deref(),
        Some("unclassified shell pipeline requires review")
    );

    let details_reason = parse_request_options_envelope(Some(
        r#"{"options":["approve","reject"],"details":{"capability":"write","reason":"writes outside workspace"}}"#,
    ));
    assert_eq!(details_reason.capability.as_deref(), Some("write"));
    assert_eq!(
        details_reason.reason.as_deref(),
        Some("writes outside workspace")
    );

    let policy_reason = parse_request_options_envelope(Some(
        r#"{"options":["approve","reject"],"details":{"policy_reason":"recursive delete requires review"}}"#,
    ));
    assert_eq!(
        policy_reason.reason.as_deref(),
        Some("recursive delete requires review")
    );

    let top_level_precedence = parse_request_options_envelope(Some(
        r#"{"options":["approve"],"capability":"network","reason":"top-level reason","details":{"capability":"write","smart_approval":{"reason":"nested reason"}}}"#,
    ));
    assert_eq!(top_level_precedence.capability.as_deref(), Some("network"));
    assert_eq!(
        top_level_precedence.reason.as_deref(),
        Some("top-level reason")
    );
}

#[tokio::test]
async fn event_stream_propagates_nested_details_reason_into_pending_request() {
    let fs = Arc::new(MemFs::writable());
    let client = ApClient::new(fs);
    let root_fid = alan_ap::Fid::new(300);
    for dir in [
        vec!["agent"],
        vec!["agent", "root"],
        vec!["agent", "root", "io"],
        vec!["agent", "root", "actions"],
        vec!["agent", "root", "requests"],
        vec!["agent", "root", "requests", "r1"],
        vec!["agent", "root", "requests", "r2"],
        vec!["agent", "root", "machine"],
        vec!["agent", "root", "machine", "ui"],
    ] {
        let (name, parent) = dir.split_last().unwrap();
        let parent_parts: Vec<String> = parent.iter().map(|s| s.to_string()).collect();
        client
            .server()
            .walk(alan_ap::Fid::ROOT, root_fid, &parent_parts)
            .await
            .unwrap();
        let new_fid = alan_ap::Fid::new(301);
        client
            .server()
            .create(root_fid, new_fid, name, alan_ap::FileKind::Dir)
            .await
            .unwrap();
        client.server().clunk(new_fid).await.unwrap();
        client.server().clunk(root_fid).await.unwrap();
    }

    for path in [
        "/agent/root/io/output",
        "/agent/root/actions/events",
        "/agent/root/requests/events",
        "/agent/root/machine/ui/events",
    ] {
        client.create_and_write(path, b"").await.unwrap();
    }

    let mut stream = AppEventStream::open(client.clone(), "/agent/root")
        .await
        .unwrap();

    client
        .create_and_write("/agent/root/requests/r1/kind", b"confirmation")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/requests/r1/prompt", b"Approve bash?")
        .await
        .unwrap();
    client
        .create_and_write(
            "/agent/root/requests/r1/options",
            br#"{"options":["approve","reject"],"default_option":"approve","details":{"capability":"unknown","smart_approval":{"outcome":"escalate_human","reason":"needs human review"}}}"#,
        )
        .await
        .unwrap();
    stream.handle_request_event("r1:options").await;
    assert_eq!(
        stream.queued.pop_front(),
        Some(AppEvent::PendingRequest {
            request_id: "r1".to_string(),
            kind: "confirmation".to_string(),
            title: None,
            prompt: "Approve bash?".to_string(),
            options: vec!["approve".to_string(), "reject".to_string()],
            default_option: Some("approve".to_string()),
            questions: None,
            capability: Some("unknown".to_string()),
            reason: Some("needs human review".to_string()),
        })
    );

    client
        .create_and_write("/agent/root/requests/r2/kind", b"confirmation")
        .await
        .unwrap();
    client
        .create_and_write("/agent/root/requests/r2/prompt", b"Approve rm?")
        .await
        .unwrap();
    client
        .create_and_write(
            "/agent/root/requests/r2/options",
            br#"{"options":["approve","reject"],"details":{"reason":"policy requires approval"}}"#,
        )
        .await
        .unwrap();
    stream.handle_request_event("r2:options").await;
    assert_eq!(
        stream.queued.pop_front(),
        Some(AppEvent::PendingRequest {
            request_id: "r2".to_string(),
            kind: "confirmation".to_string(),
            title: None,
            prompt: "Approve rm?".to_string(),
            options: vec!["approve".to_string(), "reject".to_string()],
            default_option: None,
            questions: None,
            capability: None,
            reason: Some("policy requires approval".to_string()),
        })
    );
}
