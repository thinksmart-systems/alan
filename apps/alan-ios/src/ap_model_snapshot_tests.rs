//! Run real Shell and ImportedFileServer calls with controllable aP response latency.
#![allow(clippy::unwrap_used, reason = "fixture setup and test assertions")]

use std::sync::Arc;

use alan_agent_protocol::UiModelSnapshot;
use alan_ap::reference::MemFs;
use alan_ap::{
    Fid, FileKind, FileServer, ImportedFileServer, InProcessTransport, Request,
    read_tagged_request_frame, write_tagged_response_frame,
};
use tokio::io::{BufReader, duplex, split};
use tokio::time::Instant;

use super::*;

fn known_models() -> UiModelSnapshot {
    UiModelSnapshot {
        process_path: "/proc/1".into(),
        known: true,
        publication_version: 1,
        ..Default::default()
    }
}

async fn delayed_client(delay: fn(&str) -> Duration) -> MobileApClient {
    let fs = Arc::new(MemFs::writable());
    for (parent, id, name, kind) in [
        (0, 10, "agent", FileKind::Dir),
        (10, 11, "1", FileKind::Dir),
        (11, 12, "io", FileKind::Dir),
        (12, 13, "output", FileKind::File),
        (10, 14, "2", FileKind::Dir),
        (11, 15, "machine", FileKind::Dir),
        (15, 16, "ui", FileKind::Dir),
        (16, 17, "models", FileKind::File),
    ] {
        fs.create(Fid::new(parent), Fid::new(id), name, kind)
            .await
            .unwrap();
    }
    let transport = InProcessTransport::new(fs);
    Shell::new(transport.clone())
        .write("/agent/1/io/output", b"hello")
        .await
        .unwrap();

    Shell::new(transport.clone())
        .write(
            "/agent/1/machine/ui/models",
            &serde_json::to_vec(&known_models()).unwrap(),
        )
        .await
        .unwrap();

    let (client, server) = duplex(8192);
    let (reader, writer) = split(server);
    let mut reader = BufReader::new(reader);
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
    tokio::spawn(async move {
        while let Ok(Some((tag, request))) = read_tagged_request_frame(&mut reader).await {
            // Delay only the first operation of each Shell read. Each response
            // keeps its original tag, so concurrent reads can finish out of order.
            let latency = match &request {
                Request::Walk { names, .. } => delay(&names.join("/")),
                _ => Duration::ZERO,
            };
            let result = transport.call(request).await;
            let writer = Arc::clone(&writer);
            tokio::spawn(async move {
                if !latency.is_zero() {
                    tokio::time::sleep(latency).await;
                }
                let mut writer = writer.lock().await;
                let _ = write_tagged_response_frame(&mut *writer, tag, &result).await;
            });
        }
    });
    let (read, write) = split(client);
    let imported = ImportedFileServer::new(BufReader::new(read), write);
    MobileApClient::new(Shell::new(InProcessTransport::new(Arc::new(imported))))
}

#[tokio::test(start_paused = true)]
async fn slow_successful_reads_overlap_and_outlive_the_old_snapshot_deadline() {
    let client = delayed_client(|_| Duration::from_secs(2)).await;
    let mut offsets = HashMap::new();
    let start = Instant::now();
    let snapshot = client.refresh_snapshot(&mut offsets).await.unwrap();
    // Directory discovery, first agent fields, its output range and second agent fields.
    assert_eq!(start.elapsed(), Duration::from_secs(8));
    assert!(snapshot.workstreams[0].no_model);
    assert!(!snapshot.workstreams[1].no_model); // No models file on the second agent.
    assert_eq!(snapshot.workstreams[0].new_output_delta, "hello");
    assert_eq!(offsets["/agent/1"], 5);
    let next = client.refresh_snapshot(&mut offsets).await.unwrap();
    assert!(next.workstreams[0].new_output_delta.is_empty());
}

#[tokio::test(start_paused = true)]
async fn stalled_directory_or_late_agent_times_out_without_consuming_output() {
    for client in [
        delayed_client(|path| Duration::from_secs(if path == "agent" { 60 } else { 0 })).await,
        delayed_client(|path| {
            Duration::from_secs(if path == "agent/2/machine/ui/activity" {
                60
            } else {
                0
            })
        })
        .await,
    ] {
        let initial = HashMap::from([("/agent/1".to_owned(), 1)]);
        let mut offsets = initial.clone();
        let start = Instant::now();
        let err = client.refresh_snapshot(&mut offsets).await.unwrap_err();
        assert_eq!(err.to_string(), "remote host poll timed out");
        assert_eq!(start.elapsed(), Duration::from_secs(6));
        assert_eq!(offsets, initial);
    }
}

#[tokio::test(start_paused = true)]
async fn unavailable_model_status_never_blocks_output_or_claims_a_missing_model() {
    let client = delayed_client(|path| {
        Duration::from_secs(if path.ends_with("machine/ui/models") {
            60
        } else {
            0
        })
    })
    .await;
    let snapshot = client.refresh_snapshot(&mut HashMap::new()).await.unwrap();
    assert!(snapshot.workstreams.iter().all(|ws| !ws.no_model));
    assert_eq!(snapshot.workstreams[0].new_output_delta, "hello");
}

#[test]
fn model_hint_requires_a_valid_unbound_snapshot_for_the_current_process() {
    use alan_agent_protocol::{UiModelBinding, UiModelControlSource};
    use serde_json::json;

    let known = serde_json::to_value(known_models()).unwrap();
    let binding = UiModelBinding {
        profile: "fixture".into(),
        provider: "fixture".into(),
        model: "test".into(),
        reasoning: Default::default(),
        control_source: UiModelControlSource::AgentConfig,
    };
    assert!(confirms_no_model(1, &known.to_string()));
    assert!(!confirms_no_model(2, &known.to_string()));
    assert!(!confirms_no_model(1, "not JSON"));
    for (field, value) in [
        ("known", json!(false)),
        ("version", json!(0)),
        ("publication_version", json!(0)),
        ("selected_next", json!(binding)),
        ("active", json!(binding)),
        (
            "admitted",
            json!([{"submission_id":"pending", "binding":binding}]),
        ),
    ] {
        let mut snapshot = known.clone();
        snapshot[field] = value;
        assert!(!confirms_no_model(1, &snapshot.to_string()), "{field}");
    }
    for field in ["active", "selected_next"] {
        let mut incomplete = known.clone();
        incomplete.as_object_mut().unwrap().remove(field);
        assert!(!confirms_no_model(1, &incomplete.to_string()));
    }
}
