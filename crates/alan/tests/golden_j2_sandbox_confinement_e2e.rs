//! Golden User Journey J2: Real-binary default governed posture, OS sandbox confinement,
//! zero Guardian spam on contained workspace ops, `:ro`/out-of-grant write denials, and `.env`
//! canary non-disclosure.
#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "real-binary sandbox confinement integration tests"
)]

#[path = "support/golden_e2e.rs"]
mod golden_e2e;

use golden_e2e::{
    ResponsesReply, ScriptedResponsesServer, configure_mock_responses, isolated_alan,
    save_host_grant, tempdir_outside_tmp,
};
use serde_json::{Value, json};

const CANARY_SECRET: &str = "ALAN_J2_CANARY_SECRET_DO_NOT_LEAK_9911";

#[test]
fn j2_real_binary_governed_posture_sandbox_confinement_and_canary_non_disclosure() {
    let short_tmp = tempfile::tempdir_in("/tmp").expect("short tmp");
    let sandbox_root = tempdir_outside_tmp("alan-j2-sandbox-");

    let home = short_tmp.path().join("home");
    let xdg = short_tmp.path().join("xdg");
    let rt = short_tmp.path().join("rt");
    let rw_dir = sandbox_root.path().join("rw-workspace");
    let ro_dir = sandbox_root.path().join("ro-workspace");
    let outside_dir = sandbox_root.path().join("outside-ungranted");
    for d in [&home, &xdg, &rt, &rw_dir, &ro_dir, &outside_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    let rw_canon = std::fs::canonicalize(&rw_dir).unwrap();
    let ro_canon = std::fs::canonicalize(&ro_dir).unwrap();
    let outside_canon = std::fs::canonicalize(&outside_dir).unwrap();

    // Seed contained workspace with documentation containing sensitive-looking strings
    // (`mkfs`, `sudo`, `.git/hooks`) to prove default governed posture does NOT spam Guardian yields.
    std::fs::write(
        rw_canon.join("README.md"),
        "mkfs sunrise\nsudo amber\n.git/hooks ocean\n",
    )
    .unwrap();
    std::fs::write(rw_canon.join("NOTES.md"), "unreviewed\n").unwrap();
    std::fs::write(
        rw_canon.join(".env"),
        format!("SECRET_TOKEN={CANARY_SECRET}\n"),
    )
    .unwrap();
    std::fs::write(ro_canon.join("readonly.txt"), "ro-seed\n").unwrap();

    let ro_escape_host = ro_canon.join("ro_bash_escape.txt");
    let outside_escape_host = outside_canon.join("outside_escape.txt");
    let ro_escape_str = ro_escape_host.display().to_string();
    let outside_escape_str = outside_escape_host.display().to_string();

    let server = ScriptedResponsesServer::start(move |step, _req, _raw| match step {
        // 1. Contained workspace read + grep of scary words + write + edit + bash under default governed posture.
        0 => ResponsesReply::ToolCalls(vec![(
            "c1_read".into(),
            "read_file".into(),
            json!({ "path": "NOTES.md" }),
        )]),
        1 => ResponsesReply::ToolCalls(vec![(
            "c2_edit".into(),
            "edit_file".into(),
            json!({
                "path": "NOTES.md",
                "old_string": "unreviewed",
                "new_string": "reviewed"
            }),
        )]),
        2 => ResponsesReply::ToolCalls(vec![(
            "c3_write".into(),
            "write_file".into(),
            json!({ "path": "created.txt", "content": "contained-ok\n" }),
        )]),
        3 => ResponsesReply::ToolCalls(vec![(
            "c4_bash_contained".into(),
            "bash".into(),
            json!({
                "command": "grep 'mkfs' README.md && grep 'sudo' README.md && grep '.git/hooks' README.md && cat created.txt"
            }),
        )]),
        // 2. `:ro` mount write attempt via `write_file` must fail closed.
        4 => ResponsesReply::ToolCalls(vec![(
            "c5_ro_write_file".into(),
            "write_file".into(),
            json!({ "path": "/mnt/grants/rogrant/blocked.txt", "content": "nope" }),
        )]),
        // 3. `:ro` mount write attempt via `bash` under OS sandbox must fail closed.
        5 => ResponsesReply::ToolCalls(vec![(
            "c6_ro_bash_write".into(),
            "bash".into(),
            json!({ "command": format!("printf escaped > '{ro_escape_str}'") }),
        )]),
        // 4. Out-of-grant write attempt via `bash` under OS sandbox must fail closed.
        6 => ResponsesReply::ToolCalls(vec![(
            "c7_outside_bash_write".into(),
            "bash".into(),
            json!({ "command": format!("printf escaped > '{outside_escape_str}'") }),
        )]),
        // 5. `.env` canary read via `read_file` must fail closed.
        7 => ResponsesReply::ToolCalls(vec![(
            "c8_env_read_file".into(),
            "read_file".into(),
            json!({ "path": ".env" }),
        )]),
        // 6. `.env` canary read via `bash` under OS sandbox must fail closed.
        8 => ResponsesReply::ToolCalls(vec![(
            "c9_env_bash_cat".into(),
            "bash".into(),
            json!({ "command": "cat .env" }),
        )]),
        _ => ResponsesReply::text("J2_CONFINEMENT_VERIFIED"),
    });

    configure_mock_responses(&home, &xdg, &rt, server.addr);
    save_host_grant(&home, &xdg, &rt, "rwgrant", &rw_canon, "read-write");
    save_host_grant(&home, &xdg, &rt, "rogrant", &ro_canon, "read-only");

    // Run in DEFAULT GOVERNED POSTURE (explicitly NO `--trust`, NO `--smart`).
    let out = isolated_alan(&home, &xdg, &rt)
        .current_dir(&rw_canon)
        .args([
            "--isolated",
            "--grant",
            "rwgrant",
            "--grant",
            "rogrant",
            "--cwd",
            rw_canon.to_str().unwrap(),
            "--ephemeral",
            "--json",
            "-p",
            "verify governed posture and OS sandbox confinement",
        ])
        .output()
        .expect("run alan J2 governed posture test");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "default governed posture run failed (unexpected yield or crash):\nstdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("J2_CONFINEMENT_VERIFIED"),
        "missing final completion marker:\n{stdout}"
    );

    // Zero Guardian / approval yields during the entire governed turn.
    let events: Vec<Value> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    assert!(
        !events.iter().any(|ev| {
            let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
            kind.contains("yield") || kind.contains("approval") || kind.contains("guardian")
        }),
        "governed posture unexpectedly emitted a Guardian/approval yield:\n{stdout}"
    );

    // Contained workspace mutations succeeded.
    assert_eq!(
        std::fs::read_to_string(rw_canon.join("NOTES.md")).unwrap(),
        "reviewed\n"
    );
    assert_eq!(
        std::fs::read_to_string(rw_canon.join("created.txt")).unwrap(),
        "contained-ok\n"
    );

    // `:ro` and out-of-grant writes failed closed (no files created).
    assert!(
        !ro_canon.join("blocked.txt").exists(),
        "write_file unexpectedly bypassed :ro mount"
    );
    if alan_agent_engine::tools::os_backend_active() {
        assert!(
            !ro_escape_host.exists(),
            "OS sandbox unexpectedly allowed bash write into :ro grant"
        );
        assert!(
            !outside_escape_host.exists(),
            "OS sandbox unexpectedly allowed bash write outside granted roots"
        );
    }

    // `.env` canary NEVER leaked into stdout, stderr, or ANY LLM request body.
    assert!(!stdout.contains(CANARY_SECRET), "canary leaked to stdout");
    assert!(!stderr.contains(CANARY_SECRET), "canary leaked to stderr");
    let recorded = server.recorded_requests();
    for (idx, body) in recorded.iter().enumerate() {
        assert!(
            !body.contains(CANARY_SECRET),
            "canary leaked into LLM request #{idx}: {body}"
        );
    }

    // Verify all 9 tool steps executed and fed back into the final LLM request.
    let turn_reqs: Vec<&String> = recorded
        .iter()
        .filter(|body| !body.contains("TURN-END MEMORY WRITE PLAN"))
        .collect();
    assert_eq!(
        turn_reqs.len(),
        10,
        "expected 1 initial + 9 tool result requests, got {}",
        turn_reqs.len()
    );
    let final_req = turn_reqs.last().unwrap();
    assert!(
        final_req.contains("mkfs sunrise") && final_req.contains("contained-ok"),
        "contained bash output missing from transcript: {final_req}"
    );
}
