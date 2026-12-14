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
    assert_eq!(run(RESUME, resume).await, UiInputStatus::Completed);
    let after = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let v = read().await;
            // A dispatch can settle between reading the Ledger and the receipts.
            if v["recent"].as_array().unwrap().len() >= 2
                && v["active"] == json!([])
                && v["streams"][0]["state"] == "idle"
            {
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
}
