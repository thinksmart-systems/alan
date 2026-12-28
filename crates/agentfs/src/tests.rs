use super::*;

#[tokio::test]
async fn tape_checkpoint_appends_one_delta_node_per_write() {
    let fs = AgentFs::new();
    let mut state = fs.state.lock().await;
    let initial_nodes = state.knowledge.node_count();

    state.append_tape_block(b"turn-1\n").unwrap();
    let after_first = state.knowledge.node_count();
    state.append_tape_block(b"turn-2\n").unwrap();
    let after_second = state.knowledge.node_count();

    assert_eq!(after_first, initial_nodes + 1);
    assert_eq!(after_second, after_first + 1);
    assert_eq!(state.materialized_tape().unwrap(), b"turn-1\nturn-2\n");
}

#[tokio::test]
async fn competing_devices_settle_once_and_changed_review_is_rejected() {
    use alan_ap::InProcessTransport;
    use alan_shell::Shell;
    use serde_json::{Value, json};
    let agent = std::sync::Arc::new(AgentFs::new());
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };
    let generation = Arc::new(AtomicU32::new(7));
    let current_generation = generation.clone();
    agent
        .bind_continuity(move || {
            json!({"boot_id":"one","pid":7,"mounts":1,
            "namespace_generation":current_generation.load(Ordering::SeqCst)})
        })
        .await;
    agent
        .restore_pending_request("r7", "confirmation", "approve A?", "{}")
        .await
        .unwrap();
    let desktop = Shell::new(InProcessTransport::new(agent.clone()));
    let phone = Shell::new(InProcessTransport::new(agent));
    let review = async || {
        let bytes = phone.cat("/requests/r7/review").await.unwrap();
        let review: Value = serde_json::from_slice(&bytes).unwrap();
        format!("\0review-v1 {}\n", review["token"].as_str().unwrap())
    };
    let response = "/requests/r7/response";
    let first = review().await;
    desktop
        .write("/requests/r7/prompt", b"approve B?")
        .await
        .unwrap();
    assert!(
        phone
            .write(response, format!("{first}approve").as_bytes())
            .await
            .is_err()
    );
    assert_eq!(phone.cat("/requests/r7/status").await.unwrap(), b"pending");
    let old_scope = review().await;
    generation.fetch_add(1, Ordering::SeqCst);
    assert!(
        desktop
            .write(response, format!("{old_scope}approve").as_bytes())
            .await
            .is_err()
    );
    assert_eq!(phone.cat("/requests/r7/status").await.unwrap(), b"pending");
    let current = review().await;
    assert_ne!(old_scope, current);
    assert_ne!(first, current);
    let yes = format!("{current}approve");
    let no = format!("{current}reject");
    let (left, right) = tokio::join!(
        desktop.write(response, yes.as_bytes()),
        phone.write(response, no.as_bytes())
    );
    assert_ne!(left.is_ok(), right.is_ok());
    // Discard the winner's acknowledgment. A second reader only reconciles status.
    assert_eq!(phone.cat("/requests/r7/status").await.unwrap(), b"answered");
    let settled = desktop.cat(response).await.unwrap();
    assert!(settled == b"approve" || settled == b"reject");
    assert!(phone.write(response, no.as_bytes()).await.is_err());
    assert_eq!(desktop.cat(response).await.unwrap(), settled);
    assert!(desktop.write("/requests/r7/review", b"new").await.is_err());
}

#[tokio::test]
async fn bounded_continuity_read_includes_exactly_one_artifact_observation() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let agent = Arc::new(AgentFs::new());
    agent
        .bind_continuity(|| serde_json::json!({"boot_id":"one","pid":7}))
        .await;
    agent.bind_artifacts(move || {
        count.fetch_add(1, Ordering::Relaxed);
        async { "changed_after_pass" }
    });
    let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(agent));
    let bytes = shell
        .read_range_bounded(
            "/machine/ui/continuity",
            0,
            None,
            16384,
            std::time::Duration::from_secs(3),
        )
        .await
        .unwrap();
    let observation: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(observation["artifacts"], "changed_after_pass");
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn engine_request_is_invisible_until_the_whole_document_commits() {
    use alan_ap::InProcessTransport;
    use alan_shell::Shell;
    let fs = std::sync::Arc::new(AgentFs::new());
    let client = Shell::new(InProcessTransport::new(fs.clone()));
    let path = ["machine".into(), "request".into()];
    for complete in [false, true] {
        let fid = Fid::fresh();
        fs.walk(Fid::ROOT, fid, &path).await.unwrap();
        fs.open(fid, OpenMode::ReadWrite).await.unwrap();
        let id = String::from_utf8(fs.read(fid, 0, 128).await.unwrap()).unwrap();
        let root = format!("/requests/{id}");
        let prefix = br#"["confirmation","Publish?","#;
        fs.write(fid, 0, prefix).await.unwrap();
        assert!(!client.ls("/requests").await.unwrap().contains(&id));
        assert!(client.cat(&format!("{root}/status")).await.is_err());
        assert!(
            client
                .write(&format!("{root}/response"), b"approve")
                .await
                .is_err()
        );
        if !complete {
            assert_eq!(fs.clunk(fid).await, Err(ErrorCode::BadRequest));
            assert!(!client.ls("/requests").await.unwrap().contains(&id));
            continue;
        }
        fs.write(fid, prefix.len() as u64, br#""{}"]"#)
            .await
            .unwrap();
        assert!(client.cat(&format!("{root}/status")).await.is_err());
        fs.clunk(fid).await.unwrap();
        for (field, value) in [
            ("status", "pending"),
            ("kind", "confirmation"),
            ("prompt", "Publish?"),
            ("options", "{}"),
        ] {
            assert_eq!(
                client.cat(&format!("{root}/{field}")).await.unwrap(),
                value.as_bytes()
            );
        }
        client
            .write(&format!("{root}/response"), b"reject")
            .await
            .unwrap();
        assert_eq!(
            client.cat(&format!("{root}/status")).await.unwrap(),
            b"answered"
        );
    }
}
