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
