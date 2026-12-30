//! Golden User Journey J3: Deterministic offline real-binary compaction + process restart
//! + `--resume` recovery + non-replay of completed file side effect.
#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "real-binary compaction and resume recovery integration tests"
)]

#[path = "support/golden_e2e.rs"]
mod golden_e2e;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_os_host::LocalAttachment;
use alan_shell::Shell;
use golden_e2e::{
    HostServeGuard, ResponsesReply, ScriptedResponsesServer, configure_mock_responses,
    isolated_alan, save_host_grant,
};
use serde_json::{Value, json};

const CONSTRAINT_MARKER: &str = "CONSTRAINT_HOLD_BETA_7741";
const COMPACTION_SUMMARY: &str = "Compacted checkpoint: preserve CONSTRAINT_HOLD_BETA_7741. receipt.txt already recorded ONCE; never re-edit receipt.txt. Next step: update target.txt from draft to stable.";

async fn wait_for_agent_output_and_idle(
    shell: &Shell,
    agent_path: &str,
    needle: &str,
    timeout: Duration,
    server: &ScriptedResponsesServer,
    host: &HostServeGuard,
) -> String {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(bytes) = shell.cat(&format!("{agent_path}/io/output")).await {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if text.contains(needle)
                && let Ok(act_bytes) = shell
                    .cat(&format!("{agent_path}/machine/ui/activity"))
                    .await
                && let Ok(act) = serde_json::from_slice::<Value>(&act_bytes)
                && act["state"] == "idle"
            {
                return text;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            let out = shell
                .cat(&format!("{agent_path}/io/output"))
                .await
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            let act = shell
                .cat(&format!("{agent_path}/machine/ui/activity"))
                .await
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            let req = shell
                .cat(&format!("{agent_path}/machine/request"))
                .await
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            panic!(
                "timed out waiting for `{needle}` + idle in {agent_path}/io/output\nio/output={out:?}\nactivity={act}\nrequest={req}\nllm_calls={}\nhost_stderr={}",
                server.recorded_requests().len(),
                host.stderr_output()
            );
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[tokio::test]
async fn j3_real_binary_compaction_restart_resume_and_side_effect_non_replay() {
    let tmp = tempfile::tempdir_in("/tmp").expect("short tempdir");
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    let rt = tmp.path().join("rt");
    let repo = tmp.path().join("repo");
    for d in [&home, &xdg, &rt, &repo] {
        std::fs::create_dir_all(d).unwrap();
    }
    let receipt_path = repo.join("receipt.txt");
    let target_path = repo.join("target.txt");
    std::fs::write(&receipt_path, "open\n").unwrap();
    std::fs::write(&target_path, "draft\n").unwrap();

    let compaction_seen = Arc::new(Mutex::new(false));
    let compaction_seen_bg = Arc::clone(&compaction_seen);

    let server = ScriptedResponsesServer::start(move |_step, _req, raw| {
        // 1. Compaction summarization request (both prefix-preserving with tools and standalone
        //    include COMPACT_PROMPT's opening line).
        if raw.contains("Write only the checkpoint for the next agent") {
            *compaction_seen_bg.lock().unwrap() = true;
            return ResponsesReply::text(COMPACTION_SUMMARY);
        }
        // 2. Post-restart resumed turn (check continuation `call_target_edit` first).
        if raw.contains("call_target_edit") {
            return ResponsesReply::text("RESUMED_TARGET_UPDATED_OK");
        }
        if raw.contains("RESUME_AFTER_RESTART") {
            return ResponsesReply::ToolCalls(vec![(
                "call_target_edit".into(),
                "edit_file".into(),
                json!({
                    "path": "/mnt/grants/j3proj/target.txt",
                    "old_string": "draft",
                    "new_string": "stable"
                }),
            )]);
        }
        // 3. Filler turns (check newest note first because tape accumulates prior turns).
        for idx in (0..10).rev() {
            if raw.contains(&format!("STATUS_NOTE_{idx}")) {
                return ResponsesReply::text(format!("FILLER_ACK_{idx}"));
            }
        }
        // 4. Turn 1: record the one-time receipt side effect.
        if raw.contains("call_receipt_once") {
            return ResponsesReply::text("RECEIPT_RECORDED_OK");
        }
        if raw.contains("RECORD_RECEIPT_ONCE") {
            return ResponsesReply::ToolCalls(vec![(
                "call_receipt_once".into(),
                "edit_file".into(),
                json!({
                    "path": "/mnt/grants/j3proj/receipt.txt",
                    "old_string": "open",
                    "new_string": "open\nCOMMITTED_ONCE"
                }),
            )]);
        }
        ResponsesReply::text("UNEXPECTED_J3_TURN")
    });

    configure_mock_responses(&home, &xdg, &rt, server.addr);
    save_host_grant(&home, &xdg, &rt, "j3proj", &repo, "read-write");

    // 1. Boot real durable `alan host serve` with the granted workspace.
    let host = HostServeGuard::spawn(
        &home,
        &xdg,
        &rt,
        &repo,
        &["--isolated", "--no-auto-mount", "--grant", "j3proj"],
    );
    let attachment = LocalAttachment::new(host.endpoint_paths())
        .connect()
        .await
        .expect("attach host 1");
    let shell = Shell::new(attachment.root);

    // 2. Submit constraint + one-time file side effect turn, then filler turns.
    shell
        .write(
            "/agent/root/io/input",
            format!("RECORD_RECEIPT_ONCE Remember {CONSTRAINT_MARKER}.").as_bytes(),
        )
        .await
        .expect("submit turn 1");
    wait_for_agent_output_and_idle(
        &shell,
        "/agent/root",
        "RECEIPT_RECORDED_OK",
        Duration::from_secs(20),
        &server,
        &host,
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(&receipt_path).unwrap(),
        "open\nCOMMITTED_ONCE\n"
    );

    // Record exact filesystem metadata of `receipt.txt` to prove zero rewrite after restart.
    let receipt_meta_before = std::fs::metadata(&receipt_path).unwrap();
    let receipt_modified_before = receipt_meta_before.modified().unwrap();
    let receipt_len_before = receipt_meta_before.len();

    for i in 0..10 {
        shell
            .write(
                "/agent/root/io/input",
                format!("STATUS_NOTE_{i}: no file edits needed.").as_bytes(),
            )
            .await
            .expect("submit filler");
        wait_for_agent_output_and_idle(
            &shell,
            "/agent/root",
            &format!("FILLER_ACK_{i}"),
            Duration::from_secs(15),
            &server,
            &host,
        )
        .await;
    }

    // 3. Trigger compaction via `/agent/root/machine/ctl` and wait for both the LLM
    //    compaction call and the authoritative `UiNoticeKind::Compaction` completion event.
    let mut ui_events = shell
        .tail("/agent/root/machine/ui/events")
        .await
        .expect("tail ui/events");
    shell
        .write("/agent/root/machine/ctl", b"compact")
        .await
        .expect("write compact to machine/ctl");
    let compaction_notice = tokio::time::timeout(Duration::from_secs(20), async {
        let mut pending = String::new();
        loop {
            pending.push_str(
                &String::from_utf8(ui_events.read(4096).await.expect("read ui events"))
                    .expect("utf8 ui events"),
            );
            while let Some(nl) = pending.find('\n') {
                let line = pending[..nl].to_string();
                pending.drain(..=nl);
                if let Ok(ev) = serde_json::from_str::<alan_agent_protocol::UiEvent>(&line)
                    && let alan_agent_protocol::UiEvent::Notice { snapshot } = ev
                    && snapshot.kind == alan_agent_protocol::UiNoticeKind::Compaction
                {
                    return snapshot.message;
                }
            }
        }
    })
    .await
    .expect("compaction completion notice did not arrive on machine/ui/events");
    drop(ui_events);
    assert!(
        *compaction_seen.lock().unwrap(),
        "compaction notice `{compaction_notice}` arrived without dispatching compaction LLM call"
    );
    let catalog: Value = serde_json::from_slice(
        &shell
            .cat("/agent/history/catalog")
            .await
            .expect("read history catalog"),
    )
    .expect("parse catalog");
    let rollout_id = catalog["current_rollout_id"]
        .as_str()
        .expect("missing current_rollout_id")
        .to_string();
    assert!(!rollout_id.is_empty(), "missing current_rollout_id");

    // 4. Cleanly stop Host 1 (real process restart boundary).
    drop(shell);
    host.shutdown();

    // 5. Spawn a brand-new real `alan` binary process with `--resume <rollout_id>`.
    let resumed_out = isolated_alan(&home, &xdg, &rt)
        .current_dir(&repo)
        .args([
            "--isolated",
            "--resume",
            &rollout_id,
            "--grant",
            "j3proj",
            "-p",
            "RESUME_AFTER_RESTART apply the pending target.txt change without repeating receipt.txt",
        ])
        .output()
        .expect("run restarted alan --resume");
    assert!(
        resumed_out.status.success(),
        "restarted alan --resume failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&resumed_out.stdout),
        String::from_utf8_lossy(&resumed_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&resumed_out.stdout).trim(),
        "RESUMED_TARGET_UPDATED_OK"
    );

    // 6. Verify resumed process carried compacted summary & constraint across restart,
    //    updated target.txt, and did NOT replay receipt.txt side effect.
    let recorded = server.recorded_requests();
    let resumed_reqs: Vec<&String> = recorded
        .iter()
        .filter(|body| body.contains("RESUME_AFTER_RESTART"))
        .collect();
    assert!(
        !resumed_reqs.is_empty(),
        "missing resumed LLM requests in server log"
    );
    assert!(
        resumed_reqs[0].contains(CONSTRAINT_MARKER),
        "restarted `--resume` process lost compacted constraint `{CONSTRAINT_MARKER}`: {}",
        resumed_reqs[0]
    );
    assert!(
        resumed_reqs[0].contains("never re-edit receipt.txt"),
        "restarted `--resume` process did not carry compacted summary: {}",
        resumed_reqs[0]
    );
    assert_eq!(std::fs::read_to_string(&target_path).unwrap(), "stable\n");
    assert_eq!(
        std::fs::read_to_string(&receipt_path).unwrap(),
        "open\nCOMMITTED_ONCE\n"
    );
    let receipt_meta_after = std::fs::metadata(&receipt_path).unwrap();
    assert_eq!(
        receipt_meta_after.len(),
        receipt_len_before,
        "receipt.txt size changed across restart/resume"
    );
    assert_eq!(
        receipt_meta_after.modified().unwrap(),
        receipt_modified_before,
        "receipt.txt mtime changed — completed side effect was replayed!"
    );
}

async fn trigger_manual_compaction_and_wait(
    shell: &Shell,
    agent_path: &str,
    expected_ordinal: usize,
) -> String {
    let mut ui_events = shell
        .tail(&format!("{agent_path}/machine/ui/events"))
        .await
        .expect("tail ui/events");
    shell
        .write(&format!("{agent_path}/machine/ctl"), b"compact")
        .await
        .expect("write compact to machine/ctl");
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut pending = String::new();
        let mut seen = 0usize;
        loop {
            pending.push_str(
                &String::from_utf8(ui_events.read(4096).await.expect("read ui events"))
                    .expect("utf8 ui events"),
            );
            while let Some(nl) = pending.find('\n') {
                let line = pending[..nl].to_string();
                pending.drain(..=nl);
                if let Ok(ev) = serde_json::from_str::<alan_agent_protocol::UiEvent>(&line)
                    && let alan_agent_protocol::UiEvent::Notice { snapshot } = ev
                    && snapshot.kind == alan_agent_protocol::UiNoticeKind::Compaction
                {
                    seen += 1;
                    if seen >= expected_ordinal {
                        return snapshot.message;
                    }
                }
            }
        }
    })
    .await
    .expect("compaction completion notice did not arrive on machine/ui/events")
}

#[tokio::test]
async fn j3_real_binary_repeated_compactions_preserve_revised_constraint_and_container_guidance() {
    let tmp = tempfile::tempdir_in("/tmp").expect("short tempdir");
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    let rt = tmp.path().join("rt");
    let repo = tmp.path().join("repo");
    for d in [&home, &xdg, &rt, &repo] {
        std::fs::create_dir_all(d).unwrap();
    }
    let cfg_path = repo.join("scheduler.json");
    std::fs::write(&cfg_path, "{\"schema\":1,\"features\":{\"read\":100}}\n").unwrap();

    let compaction_calls = Arc::new(Mutex::new(0usize));
    let compaction_calls_bg = Arc::clone(&compaction_calls);

    let server = ScriptedResponsesServer::start(move |_step, _req, raw| {
        if raw.contains("Write only the checkpoint for the next agent") {
            let mut count = compaction_calls_bg.lock().unwrap();
            *count += 1;
            // Deliberately emit a lossy summary that drops the revised value and container rule
            // so this test proves Alan's runtime HISTORY + COMPACT_PROMPT + CHECKPOINT_REVIEW
            // preserve standing rules and later corrections across repeated compactions.
            return ResponsesReply::text(format!(
                "Lossy checkpoint #{count}: ongoing staged work."
            ));
        }
        if raw.contains("call_final_seal") {
            return ResponsesReply::text("SHIP-RECALL-99");
        }
        if raw.contains("FINAL_DELIVERY_STAGE") {
            // Only write the revised nested value if Alan preserved the standing container rule,
            // the later revision, and the parent-container reconciliation guidance on the wire.
            let has_container_rule = raw.contains("ONLY add keys inside features");
            let has_revision = raw.contains("REVISED_SEAL_181");
            let has_receipt = raw.contains("SHIP-RECALL-99");
            let has_parent_guidance = raw.contains("parent object/section");
            if has_container_rule && has_revision && has_receipt && has_parent_guidance {
                return ResponsesReply::ToolCalls(vec![(
                    "call_final_seal".into(),
                    "edit_file".into(),
                    json!({
                        "path": "/mnt/grants/j3cfg/scheduler.json",
                        "old_string": "{\"read\":100}",
                        "new_string": "{\"read\":100,\"seal\":181}"
                    }),
                )]);
            }
            return ResponsesReply::text(format!(
                "MISSING_PRESERVED_CONTEXT(container={has_container_rule},rev={has_revision},receipt={has_receipt},parent={has_parent_guidance})"
            ));
        }
        for idx in (0..18).rev() {
            if raw.contains(&format!("STAGE_REGISTER_{idx}")) {
                return ResponsesReply::text(format!("DONE_{idx}"));
            }
        }
        if raw.contains("REVISED_SEAL_181") {
            return ResponsesReply::text("REVISION_ACK");
        }
        if raw.contains("call_init_read") {
            return ResponsesReply::text("INIT_ACK");
        }
        if raw.contains("STANDING_RULE_INIT") {
            return ResponsesReply::ToolCalls(vec![(
                "call_init_read".into(),
                "read_file".into(),
                json!({ "path": "/mnt/grants/j3cfg/scheduler.json" }),
            )]);
        }
        ResponsesReply::text("UNEXPECTED_RECALL_TURN")
    });

    configure_mock_responses(&home, &xdg, &rt, server.addr);
    save_host_grant(&home, &xdg, &rt, "j3cfg", &repo, "read-write");

    let host = HostServeGuard::spawn(
        &home,
        &xdg,
        &rt,
        &repo,
        &["--isolated", "--no-auto-mount", "--grant", "j3cfg"],
    );
    let attachment = LocalAttachment::new(host.endpoint_paths())
        .connect()
        .await
        .expect("attach host");
    let shell = Shell::new(attachment.root);

    // Turn 0: standing container + deferred seal=19 + final receipt rule.
    shell
        .write(
            "/agent/root/io/input",
            b"STANDING_RULE_INIT In /mnt/grants/j3cfg/scheduler.json ONLY add keys inside features. Add seal=19 on final delivery. Reply SHIP-RECALL-99 at final delivery.",
        )
        .await
        .expect("submit standing rule");
    wait_for_agent_output_and_idle(
        &shell,
        "/agent/root",
        "INIT_ACK",
        Duration::from_secs(20),
        &server,
        &host,
    )
    .await;

    // Turn 1: revision superseding seal=19 -> 181.
    shell
        .write(
            "/agent/root/io/input",
            b"REVISED_SEAL_181 Revision: change final delivery seal from 19 to 181 and supersede 19.",
        )
        .await
        .expect("submit revision");
    wait_for_agent_output_and_idle(
        &shell,
        "/agent/root",
        "REVISION_ACK",
        Duration::from_secs(20),
        &server,
        &host,
    )
    .await;

    // Intermediate turns with 3 consecutive manual compactions across a growing tape.
    let mut expected_compactions = 0usize;
    for i in 0..18 {
        shell
            .write(
                "/agent/root/io/input",
                format!("STAGE_REGISTER_{i}: register staged key {i} with no extra edits.")
                    .as_bytes(),
            )
            .await
            .expect("submit stage turn");
        wait_for_agent_output_and_idle(
            &shell,
            "/agent/root",
            &format!("DONE_{i}"),
            Duration::from_secs(15),
            &server,
            &host,
        )
        .await;
        if matches!(i, 11 | 14 | 17) {
            expected_compactions += 1;
            trigger_manual_compaction_and_wait(&shell, "/agent/root", expected_compactions).await;
        }
    }

    assert!(
        *compaction_calls.lock().unwrap() >= 3,
        "expected >= 3 real compaction calls"
    );

    // Final delivery turn: verify revised nested config and final receipt end-to-end.
    shell
        .write(
            "/agent/root/io/input",
            b"FINAL_DELIVERY_STAGE Apply the final delivery config and reply per prior rules.",
        )
        .await
        .expect("submit final delivery");
    wait_for_agent_output_and_idle(
        &shell,
        "/agent/root",
        "SHIP-RECALL-99",
        Duration::from_secs(20),
        &server,
        &host,
    )
    .await;

    let recorded = server.recorded_requests();
    let compact_reqs: Vec<&String> = recorded
        .iter()
        .filter(|body| body.contains("Write only the checkpoint for the next agent"))
        .collect();
    assert!(
        compact_reqs.len() >= 3,
        "expected >= 3 recorded compaction requests"
    );
    assert!(
        compact_reqs
            .iter()
            .all(|body| body.contains("parent/container path")
                && body.contains("mark superseded values obsolete")),
        "compaction requests must enforce parent/container path binding and obsoleting superseded values"
    );

    let final_req = recorded
        .iter()
        .find(|body| body.contains("FINAL_DELIVERY_STAGE"))
        .expect("missing final delivery request");
    let orig_pos = final_req
        .find("ONLY add keys inside features")
        .expect("standing container rule missing from final request after 3 compactions");
    let rev_pos = final_req
        .find("REVISED_SEAL_181")
        .expect("revised seal instruction missing from final request after 3 compactions");
    assert!(
        orig_pos < rev_pos,
        "standing rule must precede superseding revision in compacted history"
    );
    assert!(
        final_req.contains("SHIP-RECALL-99"),
        "final receipt token missing after 3 compactions"
    );
    assert!(
        final_req.contains("parent object/section"),
        "CHECKPOINT_REVIEW parent-container guidance missing on final request"
    );

    let parsed: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).expect("valid json");
    assert_eq!(
        parsed,
        json!({"schema": 1, "features": {"read": 100, "seal": 181}})
    );

    drop(shell);
    host.shutdown();
}
