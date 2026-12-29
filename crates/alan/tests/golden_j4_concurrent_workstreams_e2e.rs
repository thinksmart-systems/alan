//! Golden User Journey J4: Real-binary two concurrent workstreams on ONE live Host writing
//! concurrently without cross-clobbering + explicit tape & BranchFS rollback.
#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "real-binary concurrent workstreams and rollback integration tests"
)]

#[path = "support/golden_e2e.rs"]
mod golden_e2e;

use std::time::Duration;

use alan_os_host::{
    HostCommandPlane, HostMountAccess, LocalAttachment, OpenSessionRequest, SessionMountSpec,
};
use alan_shell::Shell;
use golden_e2e::{
    HostServeGuard, ResponsesReply, ScriptedResponsesServer, configure_mock_responses, run_alan_ok,
    save_host_grant,
};
use serde_json::{Value, json};

async fn send_and_wait(
    shell: &Shell,
    agent_path: &str,
    prompt: &str,
    expected_marker: &str,
    server: &ScriptedResponsesServer,
    host: &HostServeGuard,
) -> String {
    shell
        .write(&format!("{agent_path}/io/input"), prompt.as_bytes())
        .await
        .expect("write agent io/input");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        if let Ok(bytes) = shell.cat(&format!("{agent_path}/io/output")).await {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if text.contains(expected_marker)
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
                "timed out waiting for `{expected_marker}` on {agent_path}\nio/output={out:?}\nactivity={act}\nrequest={req}\nllm_calls={}\nhost_stderr={}",
                server.recorded_requests().len(),
                host.stderr_output()
            );
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
}

#[tokio::test]
async fn j4_real_binary_concurrent_workstreams_write_isolation_and_explicit_rollback() {
    let tmp = tempfile::tempdir_in("/tmp").expect("short tempdir");
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    let rt = tmp.path().join("rt");
    let proj_alpha = tmp.path().join("proj-alpha");
    let proj_beta = tmp.path().join("proj-beta");
    for d in [&home, &xdg, &rt, &proj_alpha, &proj_beta] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(proj_alpha.join("shared.txt"), "alpha-baseline\n").unwrap();
    std::fs::write(proj_beta.join("shared.txt"), "beta-baseline\n").unwrap();

    // Initialize git repo in proj_alpha so `/mnt/branch` CoW rollback check has a clean base tree.
    // Isolate git config & repo-override env vars so ambient user signing/hooks cannot break tests.
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.name", "Alan J4"],
        vec!["config", "user.email", "j4@alan.local"],
        vec!["add", "."],
        vec!["commit", "-qm", "init"],
    ] {
        let mut cmd = std::process::Command::new("git");
        cmd.args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(&args)
        .current_dir(&proj_alpha)
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1");
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_PREFIX",
            "GIT_CONFIG_GLOBAL",
        ] {
            cmd.env_remove(var);
        }
        let status = cmd.status().expect("git init proj_alpha");
        assert!(status.success(), "git {args:?} failed");
    }

    let server = ScriptedResponsesServer::start(move |_step, _req, raw| {
        if raw.contains("VERIFY_POST_ROLLBACK") {
            return ResponsesReply::text("ALPHA_POST_ROLLBACK_OK");
        }
        // Turn 2 on Workstream A (checked before Turn 1 tool call IDs because tape accumulates).
        if raw.contains("STREAM_ALPHA_TURN2") {
            return ResponsesReply::text("ALPHA_TURN2_DISCARDABLE");
        }
        // Handle Responses API tool-result continuations (which carry `call_id` via
        // `previous_response_id` without repeating the original user prompt).
        if raw.contains("alpha_probe_beta") {
            return ResponsesReply::text("ALPHA_CONCURRENT_DONE");
        }
        if raw.contains("alpha_write_own") {
            return ResponsesReply::ToolCalls(vec![(
                "alpha_probe_beta".into(),
                "write_file".into(),
                json!({ "path": "/mnt/grants/beta/clobber.txt", "content": "cross-clobber" }),
            )]);
        }
        if raw.contains("beta_probe_alpha") {
            return ResponsesReply::text("BETA_CONCURRENT_DONE");
        }
        if raw.contains("beta_write_own") {
            return ResponsesReply::ToolCalls(vec![(
                "beta_probe_alpha".into(),
                "write_file".into(),
                json!({ "path": "/mnt/grants/alpha/clobber.txt", "content": "cross-clobber" }),
            )]);
        }
        if raw.contains("STREAM_ALPHA_CONCURRENT") {
            return ResponsesReply::ToolCalls(vec![(
                "alpha_write_own".into(),
                "write_file".into(),
                json!({ "path": "work.txt", "content": "written-by-alpha\n" }),
            )]);
        }
        if raw.contains("STREAM_BETA_CONCURRENT") {
            return ResponsesReply::ToolCalls(vec![(
                "beta_write_own".into(),
                "write_file".into(),
                json!({ "path": "work.txt", "content": "written-by-beta\n" }),
            )]);
        }
        ResponsesReply::text("UNEXPECTED_PROMPT")
    });

    configure_mock_responses(&home, &xdg, &rt, server.addr);
    save_host_grant(&home, &xdg, &rt, "alpha", &proj_alpha, "read-write");
    save_host_grant(&home, &xdg, &rt, "beta", &proj_beta, "read-write");
    run_alan_ok(&home, &xdg, &rt, Some(&proj_alpha), &["project", "bind"]);
    run_alan_ok(&home, &xdg, &rt, Some(&proj_beta), &["project", "bind"]);

    // Boot ONE live canonical `alan host serve` process.
    let host = HostServeGuard::spawn(
        &home,
        &xdg,
        &rt,
        &proj_alpha,
        &["--no-auto-mount", "--ephemeral"],
    );
    let paths = host.endpoint_paths();
    let command_plane = HostCommandPlane::new(paths.clone());
    let shell_a = Shell::new(
        LocalAttachment::new(paths.clone())
            .connect()
            .await
            .expect("attach A")
            .root,
    );
    let shell_b = Shell::new(
        LocalAttachment::new(paths.clone())
            .connect()
            .await
            .expect("attach B")
            .root,
    );

    // Open two concurrent scoped workstream Agent Processes on the same Host.
    let sess_a = command_plane
        .open_session(OpenSessionRequest {
            ephemeral_rollout: Some(true),
            cwd: Some("/mnt/grants/alpha".into()),
            host_mounts: vec![SessionMountSpec {
                host_path: proj_alpha.clone(),
                access: HostMountAccess::ReadWrite,
                saved_grant_id: Some("alpha".into()),
                saved_grant_revision: None,
            }],
            ..Default::default()
        })
        .await
        .expect("open workstream A");
    let sess_b = command_plane
        .open_session(OpenSessionRequest {
            ephemeral_rollout: Some(true),
            cwd: Some("/mnt/grants/beta".into()),
            host_mounts: vec![SessionMountSpec {
                host_path: proj_beta.clone(),
                access: HostMountAccess::ReadWrite,
                saved_grant_id: Some("beta".into()),
                saved_grant_revision: None,
            }],
            ..Default::default()
        })
        .await
        .expect("open workstream B");
    assert_eq!(sess_a.boot_id.to_string(), host.boot_id);
    assert_eq!(sess_b.boot_id.to_string(), host.boot_id);
    assert_ne!(sess_a.pid, sess_b.pid);

    // Run both workstreams CONCURRENTLY (barrier in mock server enforces true overlap).
    let (out_a, out_b) = tokio::join!(
        send_and_wait(
            &shell_a,
            &sess_a.agent_path,
            "STREAM_ALPHA_CONCURRENT",
            "ALPHA_CONCURRENT_DONE",
            &server,
            &host,
        ),
        send_and_wait(
            &shell_b,
            &sess_b.agent_path,
            "STREAM_BETA_CONCURRENT",
            "BETA_CONCURRENT_DONE",
            &server,
            &host,
        ),
    );
    assert!(out_a.contains("ALPHA_CONCURRENT_DONE"));
    assert!(out_b.contains("BETA_CONCURRENT_DONE"));

    // Verify each workstream wrote cleanly to its own mount with ZERO cross-clobbering.
    assert_eq!(
        std::fs::read_to_string(proj_alpha.join("work.txt")).unwrap(),
        "written-by-alpha\n"
    );
    assert_eq!(
        std::fs::read_to_string(proj_beta.join("work.txt")).unwrap(),
        "written-by-beta\n"
    );
    assert!(
        !proj_alpha.join("clobber.txt").exists(),
        "workstream B clobbered workstream A's directory!"
    );
    assert!(
        !proj_beta.join("clobber.txt").exists(),
        "workstream A clobbered workstream B's directory!"
    );

    // Explicit rollback on Workstream A (`rollback 1`) leaves Workstream B completely intact.
    send_and_wait(
        &shell_a,
        &sess_a.agent_path,
        "STREAM_ALPHA_TURN2",
        "ALPHA_TURN2_DISCARDABLE",
        &server,
        &host,
    )
    .await;
    let mut ui_events_a = shell_a
        .tail(&format!("{}/machine/ui/events", sess_a.agent_path))
        .await
        .expect("tail ui/events A");
    shell_a
        .write(&format!("{}/machine/ctl", sess_a.agent_path), b"rollback 1")
        .await
        .expect("rollback workstream A turn 2");

    // Wait for the authoritative Rollback notice on Workstream A's UI stream.
    let rollback_notice = tokio::time::timeout(Duration::from_secs(10), async {
        let mut pending = String::new();
        loop {
            pending.push_str(
                &String::from_utf8(ui_events_a.read(4096).await.expect("read ui events"))
                    .expect("utf8 ui events"),
            );
            while let Some(nl) = pending.find('\n') {
                let line = pending[..nl].to_string();
                pending.drain(..=nl);
                if let Ok(ev) = serde_json::from_str::<alan_agent_protocol::UiEvent>(&line)
                    && let alan_agent_protocol::UiEvent::Notice { snapshot } = ev
                    && snapshot.kind == alan_agent_protocol::UiNoticeKind::Rollback
                {
                    return snapshot.message;
                }
            }
        }
    })
    .await
    .expect("workstream A did not emit Rollback notice");
    assert!(
        rollback_notice.contains("rolled back 1"),
        "unexpected rollback notice: {rollback_notice}"
    );
    drop(ui_events_a);

    // Send a follow-up turn on Workstream A and verify the rolled-back turn is GONE from its LLM context,
    // while Turn 1 remains intact and Workstream B's tape is completely unaffected.
    send_and_wait(
        &shell_a,
        &sess_a.agent_path,
        "VERIFY_POST_ROLLBACK",
        "ALPHA_POST_ROLLBACK_OK",
        &server,
        &host,
    )
    .await;
    let post_rollback_req = server
        .recorded_requests()
        .into_iter()
        .rev()
        .find(|body| body.contains("VERIFY_POST_ROLLBACK"))
        .expect("missing post-rollback LLM request");
    assert!(
        !post_rollback_req.contains("ALPHA_TURN2_DISCARDABLE")
            && !post_rollback_req.contains("STREAM_ALPHA_TURN2"),
        "rolled-back turn leaked into Workstream A post-rollback LLM context: {post_rollback_req}"
    );
    assert!(
        post_rollback_req.contains("STREAM_ALPHA_CONCURRENT"),
        "rollback removed Turn 1 from Workstream A context: {post_rollback_req}"
    );

    let tape_b = String::from_utf8_lossy(
        &shell_b
            .cat(&format!("{}/machine/tape", sess_b.agent_path))
            .await
            .expect("read tape B"),
    )
    .into_owned();
    assert!(
        tape_b.contains("BETA_CONCURRENT_DONE"),
        "rolling back workstream A unexpectedly altered workstream B tape"
    );

    // Real `/mnt/branch/ctl` explicit fork + discard rollback on the live Host.
    let entries = shell_a.ls("/mnt/branch").await.expect("ls /mnt/branch");
    assert!(entries.iter().any(|e| e == "ctl"));
    shell_a
        .write(
            "/mnt/branch/ctl",
            br#"{"op":"fork","id":"j4-rollback-cand","from":"base","delta":"discardable candidate","workspace_ref":"ws-j4-cand"}"#,
        )
        .await
        .expect("fork branch candidate");
    let branch_doc: Value = serde_json::from_slice(
        &shell_a
            .cat("/mnt/branch/branches/j4-rollback-cand")
            .await
            .expect("read forked branch"),
    )
    .expect("parse branch record");
    assert_eq!(branch_doc["id"], "j4-rollback-cand");

    shell_a
        .write(
            "/mnt/branch/ctl",
            br#"{"op":"discard","id":"j4-rollback-cand"}"#,
        )
        .await
        .expect("discard branch candidate");
    assert!(
        shell_a
            .cat("/mnt/branch/branches/j4-rollback-cand")
            .await
            .is_err(),
        "discarded branch must not remain accessible"
    );
    assert_eq!(
        std::fs::read_to_string(proj_alpha.join("shared.txt")).unwrap(),
        "alpha-baseline\n"
    );

    command_plane
        .close_session(sess_a.pid)
        .await
        .expect("close session A");
    command_plane
        .close_session(sess_b.pid)
        .await
        .expect("close session B");
    host.shutdown();
}
