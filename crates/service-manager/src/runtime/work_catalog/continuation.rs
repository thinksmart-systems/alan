//! End-to-end checks for the same child after automatic archival.
use super::*;
use alan_shell::Shell;
use serde_json::Value;

pub(super) async fn check(
    shell: &Shell,
    agent: &Shell,
    request: &Value,
    last: &Value,
    file: &std::path::Path,
    branch: bool,
) {
    let name = &last["streams"][0]["name"];
    let read = async || -> Value {
        serde_json::from_slice(&shell.cat("/mnt/work/catalog").await.unwrap()).unwrap()
    };
    use alan_agent_protocol::{UiEvent, UiInputStatus};
    use serde_json::json;
    const KEEP: &str = "/mnt/work/promote";
    let child = &last["recent"][0];
    let keep = json!({
        "version":1,"id":Uuid::new_v4(),"boot_id":request["boot_id"],"root_pid":request["root_pid"],
        "project_key":request["project_key"],"stream_name":name,
        "child_run_id":child["child_run_id"],"child_pid":child["child_pid"],
        "action_id":child["action_id"],"rollout_ref":child["rollout_ref"],"display_name":"Docs review"
    });
    assert!(
        agent
            .write(KEEP, keep.to_string().as_bytes())
            .await
            .is_err()
    );
    for (key, bad) in [
        ("boot_id", json!(Uuid::new_v4())),
        ("display_name", json!("  ")),
        ("write_mode", json!("shared_queue")),
    ] {
        let mut stale = keep.clone();
        stale[key] = bad;
        assert!(
            shell
                .write(KEEP, stale.to_string().as_bytes())
                .await
                .is_err()
        );
    }
    let run = async |path: &str, r: serde_json::Value| {
        shell.write(path, r.to_string().as_bytes()).await.unwrap();
        let id = r["id"].as_str().unwrap().to_string();
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            loop {
                let events = shell.cat("/agent/root/machine/ui/events").await.unwrap();
                for line in events.split(|b| *b == b'\n') {
                    if let Ok(UiEvent::InputCompleted {
                        submission_ids,
                        status,
                        ..
                    }) = serde_json::from_slice(line)
                        && submission_ids.contains(&id)
                    {
                        return status;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap()
    };
    for (key, bad) in [
        ("child_run_id", json!(Uuid::new_v4())),
        ("action_id", json!("a77")),
        ("rollout_ref", json!(format!("sha256:{}", "a".repeat(64)))),
    ] {
        let mut stale = keep.clone();
        stale[key] = bad;
        stale["id"] = json!(Uuid::new_v4());
        assert_eq!(run(KEEP, stale).await, UiInputStatus::Failed);
        assert_eq!(read().await["streams"], last["streams"]);
    }
    let original = std::fs::read(file).unwrap();
    std::fs::write(file, b"changed").unwrap();
    let mut changed = keep.clone();
    changed["id"] = json!(Uuid::new_v4());
    assert_eq!(run(KEEP, changed).await, UiInputStatus::Failed);
    assert_eq!(read().await["streams"], last["streams"]);
    std::fs::write(file, original).unwrap();
    assert_eq!(run(KEEP, keep.clone()).await, UiInputStatus::Completed);
    assert_eq!(run(KEEP, keep).await, UiInputStatus::Completed);
    let current = read().await;
    assert_eq!(current["recent"], last["recent"]);
    assert_eq!(current["active"], json!([]));
    assert_eq!(current["streams"].as_array().unwrap().len(), 1);
    let row = &current["streams"][0];
    assert_eq!(row["display_name"], "Docs review");
    assert_eq!(row["persistence"], "persistent");
    assert_eq!(row["state"], "idle");
    for k in [
        "name",
        "scope",
        "write_mode",
        "last_checkpoint_ref",
        "rollout_ref",
        "checkpoint_evidence",
    ] {
        assert_eq!(row[k], last["streams"][0][k], "{k}");
    }

    const RESUME: &str = "/mnt/work/resume";
    let resume = json!({"version":1,"id":Uuid::new_v4(),"boot_id":request["boot_id"],"root_pid":request["root_pid"],
          "project_key":request["project_key"],"stream_name":name,"checkpoint_sha256":row["checkpoint_evidence"]["sha256"],"task":"continue this review"});
    let bytes = resume.to_string();
    assert!(agent.write(RESUME, bytes.as_bytes()).await.is_err());
    for (k, v) in [
        ("boot_id", json!(Uuid::new_v4())),
        ("project_key", json!("different")),
        ("root_pid", json!(99999)),
        ("path", json!("/tmp/other")),
    ] {
        let mut wrong = resume.clone();
        wrong[k] = v;
        assert!(
            shell
                .write(RESUME, wrong.to_string().as_bytes())
                .await
                .is_err()
        );
    }
    let mut stale = resume.clone();
    stale["id"] = json!(Uuid::new_v4());
    stale["checkpoint_sha256"] = json!("0".repeat(64));
    assert_eq!(run(RESUME, stale).await, UiInputStatus::Failed);
    assert_eq!(read().await["streams"], current["streams"]);
    assert_eq!(run(RESUME, resume.clone()).await, UiInputStatus::Completed);
    assert_eq!(run(RESUME, resume.clone()).await, UiInputStatus::Completed);
    // Durable rows and in-memory dispatch receipts are separate
    // observations. Either can settle between the two reads.
    let settled = |v: &serde_json::Value, count: usize| {
        v["recent"].as_array().unwrap().len() >= count
            && v["active"] == json!([])
            && v["streams"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["state"] == "idle")
    };
    let after = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let v = read().await;
            if settled(&v, 2) {
                break v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(after["recent"].as_array().unwrap().len(), 2);
    assert_ne!(
        after["recent"][0]["child_pid"],
        after["recent"][1]["child_pid"]
    );
    assert_eq!(after["streams"].as_array().unwrap().len(), 1);
    let updated = &after["streams"][0];
    for field in [
        "name",
        "scope",
        "write_mode",
        "display_name",
        "state",
        "persistence",
    ] {
        assert_eq!(updated[field], row[field], "{field}");
    }
    assert!(updated["checkpoint_evidence"]["sha256"].is_string());
    assert_ne!(updated["checkpoint_evidence"], row["checkpoint_evidence"]);

    if branch {
        const BRANCH: &str = "/mnt/work/branch";
        assert_eq!(
            updated["tape_points"].as_array().map(Vec::len),
            Some(2),
            "{updated}"
        );
        let mut request = resume;
        request["id"] = json!(Uuid::new_v4());
        request["fork_title"] = json!("Historical alternative");
        request["checkpoint_sha256"] = row["tape_points"][0]["root"].clone();
        request["task"] = json!("explore the earlier decision");
        assert!(
            shell
                .write(BRANCH, request.to_string().as_bytes())
                .await
                .is_err()
        );
        request["version"] = json!(2);
        for path in [RESUME, "/mnt/work/fork"] {
            assert!(
                shell
                    .write(path, request.to_string().as_bytes())
                    .await
                    .is_err()
            );
        }
        assert!(
            agent
                .write(BRANCH, request.to_string().as_bytes())
                .await
                .is_err()
        );
        let mut unknown = request.clone();
        unknown["id"] = json!(Uuid::new_v4());
        unknown["checkpoint_sha256"] = updated["checkpoint_evidence"]["sha256"].clone();
        assert_eq!(run(BRANCH, unknown).await, UiInputStatus::Failed);
        assert_eq!(read().await["streams"], after["streams"]);
        assert_eq!(run(BRANCH, request.clone()).await, UiInputStatus::Completed);
        assert_eq!(run(BRANCH, request.clone()).await, UiInputStatus::Completed);
        let catalog = tokio::time::timeout(std::time::Duration::from_secs(12), async {
            loop {
                let v = read().await;
                if settled(&v, 3) {
                    break v;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let records = catalog["streams"].as_array().unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.contains(updated));
        let child = records.iter().find(|r| r["name"] != *name).unwrap();
        assert_eq!(child["forked_from"]["tape"], true);
        assert_eq!(
            child["forked_from"]["checkpoint_sha256"],
            row["tape_points"][0]["root"]
        );
        assert_eq!(child["tape_points"].as_array().map(Vec::len), Some(1));
        return;
    }

    const FORK: &str = "/mnt/work/fork";
    let mut fork = resume;
    fork["checkpoint_sha256"] = updated["checkpoint_evidence"]["sha256"].clone();
    fork["id"] = json!(Uuid::new_v4());
    fork["task"] = json!("explore alternatives");
    assert!(
        shell
            .write(FORK, fork.to_string().as_bytes())
            .await
            .is_err()
    );
    fork["fork_title"] = json!("Alternative");
    assert!(
        shell
            .write(RESUME, fork.to_string().as_bytes())
            .await
            .is_err()
    );
    assert!(
        agent
            .write(FORK, fork.to_string().as_bytes())
            .await
            .is_err()
    );
    let mut stale = fork.clone();
    stale["id"] = json!(Uuid::new_v4());
    stale["checkpoint_sha256"] = row["checkpoint_evidence"]["sha256"].clone();
    assert_eq!(run(FORK, stale).await, UiInputStatus::Failed);
    assert_eq!(read().await["streams"], after["streams"]);
    assert_eq!(run(FORK, fork.clone()).await, UiInputStatus::Completed);
    assert_eq!(run(FORK, fork.clone()).await, UiInputStatus::Completed);
    let records = tokio::time::timeout(std::time::Duration::from_secs(12), async {
        loop {
            let v = read().await;
            if settled(&v, 3) {
                break v["streams"].as_array().unwrap().clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(records.len(), 2);
    assert!(records.contains(updated));
    let other = records.iter().find(|r| r["name"] != *name).unwrap();
    assert_eq!(other["display_name"], "Alternative");
    assert_eq!(other["forked_from"]["stream_name"], *name);
    assert_eq!(
        other["forked_from"]["checkpoint_sha256"],
        fork["checkpoint_sha256"]
    );
    assert_eq!(other["state"], "idle");
    assert_eq!(other["write_mode"], "read_only");
    assert_ne!(other["rollout_ref"], updated["rollout_ref"]);
}
