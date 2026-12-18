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
