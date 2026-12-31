#![allow(clippy::unwrap_used, reason = "test fixtures fail fast")]

use std::path::Path;

use alan_agent_engine::{InboxDigestStatus, bind_project_dir, list_unread_inbox_digests};

use super::command::{
    MAX_COMMAND_ARG_BYTES, MAX_COMMAND_ARGS, MAX_COMMAND_PROGRAM_BYTES, WorkflowCommandSpec,
};
use super::draft::{WorkflowDraftRequest, draft_workflow_from_natural_language};
use super::logs::read_run_logs;
use super::manifest::{
    ReleaseGatePolicy, TriggerAllowlist, WorkflowCronStreamSpec, WorkflowFileserverSpec,
    WorkflowManifest, WorkflowStore, WorkflowTrustPosture,
};
use super::runner::{build_dry_run_plan, execute_workflow_run_cancellable};
use super::schedule::{ScheduleTarget, render_cron_entry, render_launchd_plist};
use super::tests::write_mock_script;
use super::{WorkflowAction, WorkflowArgs, run_with_store};

fn sample_command_manifest(program: &str, args: Vec<String>) -> WorkflowManifest {
    WorkflowManifest {
        schema_version: 1,
        id: "daily-eval".to_string(),
        schedule: "0 6 * * *".to_string(),
        prompt: String::new(),
        command: Some(WorkflowCommandSpec {
            program: program.to_string(),
            args,
        }),
        model_profile: None,
        project_key: None,
        mounts: vec![],
        packages: vec![],
        fileservers: vec![],
        trust: WorkflowTrustPosture::HostAccountTrusted,
        json: false,
        timeout_secs: Some(30),
        trigger_allowlist: None,
        release_gate: None,
        cron_stream: None,
    }
}

#[test]
fn command_manifest_validation_fails_closed_on_trust_xor_paths_and_prompt_only_fields() {
    let valid = sample_command_manifest(
        "/usr/bin/env",
        vec!["node".to_string(), "/tmp/eval.mjs".to_string()],
    );
    valid.validate().unwrap();

    // 1. Must require explicit `host_account_trusted`.
    for bad_trust in [
        WorkflowTrustPosture::Governed,
        WorkflowTrustPosture::ConfinedTrusted,
    ] {
        let mut m = valid.clone();
        m.trust = bad_trust;
        let err = m.validate().unwrap_err().to_string();
        assert!(
            err.contains("host_account_trusted"),
            "expected host_account_trusted error for {bad_trust:?}: {err}"
        );
    }

    // 2. Strict XOR: reject both prompt + command, whitespace prompt + command, and neither.
    let mut both = valid.clone();
    both.prompt = "Also run LLM".to_string();
    assert!(both.validate().is_err());

    let mut whitespace_prompt = valid.clone();
    whitespace_prompt.prompt = "   ".to_string();
    assert!(whitespace_prompt.validate().is_err());

    let mut neither = valid.clone();
    neither.command = None;
    assert!(neither.validate().is_err());

    // 3. Reject relative paths, bare names, parent traversal, whitespace, and control/NUL chars.
    for bad_program in [
        "",
        "   ",
        "node",
        "./run.sh",
        "../run.sh",
        " /usr/bin/env",
        "/usr/bin/env ",
        "/usr/bin/../bin/env",
        "/usr/bin/env\0bad",
        "/usr/bin/env\nbad",
    ] {
        let mut m = valid.clone();
        m.command = Some(WorkflowCommandSpec {
            program: bad_program.to_string(),
            args: vec![],
        });
        assert!(m.validate().is_err(), "expected error for `{bad_program}`");
    }

    // 4. Reject oversized program / args / NUL inside arg.
    let mut huge_program = valid.clone();
    huge_program.command = Some(WorkflowCommandSpec {
        program: format!("/{}", "a".repeat(MAX_COMMAND_PROGRAM_BYTES)),
        args: vec![],
    });
    assert!(huge_program.validate().is_err());

    let mut nul_arg = valid.clone();
    nul_arg.command = Some(WorkflowCommandSpec {
        program: "/usr/bin/env".to_string(),
        args: vec!["ok".to_string(), "bad\0arg".to_string()],
    });
    assert!(nul_arg.validate().is_err());

    let mut too_many_args = valid.clone();
    too_many_args.command = Some(WorkflowCommandSpec {
        program: "/usr/bin/env".to_string(),
        args: vec!["x".to_string(); MAX_COMMAND_ARGS + 1],
    });
    assert!(too_many_args.validate().is_err());

    let mut huge_arg = valid.clone();
    huge_arg.command = Some(WorkflowCommandSpec {
        program: "/usr/bin/env".to_string(),
        args: vec!["x".repeat(MAX_COMMAND_ARG_BYTES + 1)],
    });
    assert!(huge_arg.validate().is_err());

    // 5. Reject prompt-only fields on command workflows.
    let mut with_profile = valid.clone();
    with_profile.model_profile = Some("openai-main".to_string());
    assert!(with_profile.validate().is_err());

    let mut with_mount = valid.clone();
    with_mount.mounts = vec!["repo-grant".to_string()];
    assert!(with_mount.validate().is_err());

    let mut with_pkg = valid.clone();
    with_pkg.packages = vec!["github-fileserver".to_string()];
    assert!(with_pkg.validate().is_err());

    let mut with_fs = valid.clone();
    with_fs.fileservers = vec![WorkflowFileserverSpec {
        package_id: "github-fileserver".to_string(),
        access: alan_service_manager::FileserverMountAccess::ReadOnly,
        allow_network: false,
    }];
    assert!(with_fs.validate().is_err());

    let mut with_stream = valid.clone();
    with_stream.project_key = Some("proj-1".to_string());
    with_stream.cron_stream = Some(WorkflowCronStreamSpec {
        stream_name: "daily".to_string(),
        scope: None,
        max_consecutive_failures: 3,
        compaction_threshold_tokens: None,
        per_run_budget_usd: None,
    });
    assert!(with_stream.validate().is_err());

    let mut with_allowlist = valid.clone();
    with_allowlist.trigger_allowlist = Some(TriggerAllowlist {
        repo: "owner/repo".to_string(),
        allowed_actors: vec!["alice".to_string()],
        required_labels: vec!["alan:auto".to_string()],
        ignored_actors: vec![],
        max_retries: 1,
        max_concurrent: 1,
    });
    assert!(with_allowlist.validate().is_err());

    let mut with_gate = valid;
    with_gate.release_gate = Some(ReleaseGatePolicy::enforced());
    assert!(with_gate.validate().is_err());

    // 6. Reject unknown fields inside `[command]`.
    let unknown_field_toml = r#"
schema_version = 1
id = "bad-cmd"
schedule = "every 1h"
trust = "host_account_trusted"
[command]
program = "/usr/bin/env"
shell = true
"#;
    assert!(toml::from_str::<WorkflowManifest>(unknown_field_toml).is_err());
}

#[test]
fn legacy_prompt_only_json_and_toml_manifests_remain_backward_compatible() {
    let legacy_json = r#"{
        "schema_version": 1,
        "id": "legacy-brief",
        "schedule": "0 9 * * 1-5",
        "prompt": "Summarize unread notes",
        "mounts": ["notes"],
        "trust": "governed",
        "json": true
    }"#;
    let parsed_json: WorkflowManifest = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(parsed_json.mode_str(), "prompt");
    assert!(parsed_json.command.is_none());
    parsed_json.validate().unwrap();

    let legacy_toml = r#"
schema_version = 1
id = "legacy-toml"
schedule = "every 30m"
prompt = "Check unread alerts"
trust = "governed"
"#;
    let parsed_toml: WorkflowManifest = toml::from_str(legacy_toml).unwrap();
    assert_eq!(parsed_toml.mode_str(), "prompt");
    assert!(parsed_toml.command.is_none());
    parsed_toml.validate().unwrap();

    // Command manifest omits `prompt` cleanly and round-trips through TOML & JSON.
    let cmd_manifest = sample_command_manifest("/usr/bin/env", vec!["true".to_string()]);
    let encoded_toml = toml::to_string_pretty(&cmd_manifest).unwrap();
    assert!(
        !encoded_toml.contains("prompt ="),
        "command TOML should omit empty prompt:\n{encoded_toml}"
    );
    let round_tripped: WorkflowManifest = toml::from_str(&encoded_toml).unwrap();
    assert_eq!(round_tripped, cmd_manifest);
    round_tripped.validate().unwrap();
}

#[test]
fn workflow_draft_stays_strictly_prompt_only_and_never_generates_command_mode() {
    let temp = tempfile::tempdir().unwrap();
    let store = WorkflowStore::from_root(temp.path().join("workflows")).unwrap();
    let summary = draft_workflow_from_natural_language(
        &WorkflowDraftRequest {
            description: "Run /usr/bin/env bash /tmp/script.sh every day at 06:00".to_string(),
            id: Some("drafted-daily".to_string()),
            project_key: None,
            mounts: vec![],
            stream_name: None,
        },
        &store,
        Path::new("/usr/local/bin/alan"),
        ScheduleTarget::Launchd,
    )
    .unwrap();
    assert!(summary.manifest.command.is_none());
    assert_eq!(summary.manifest.trust, WorkflowTrustPosture::Governed);
    assert_eq!(summary.manifest.mode_str(), "prompt");
}

#[test]
fn command_dry_run_plan_and_schedule_rendering_match_contract() {
    let temp = tempfile::tempdir().unwrap();
    let store = WorkflowStore::from_root(temp.path().join("workflows")).unwrap();
    let manifest = sample_command_manifest(
        "/usr/bin/env",
        vec![
            "node".to_string(),
            "/opt/eval/run.mjs".to_string(),
            "--live".to_string(),
        ],
    );
    let plan = build_dry_run_plan(&manifest, Path::new("/nonexistent/alan")).unwrap();
    assert_eq!(plan.mode, "command");
    assert_eq!(plan.binary, Path::new("/usr/bin/env"));
    assert_eq!(
        plan.args,
        vec!["node", "/opt/eval/run.mjs", "--live"]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
    );
    assert!(!plan.ephemeral);
    assert!(!plan.json_stream);
    assert_eq!(plan.trust, "host_account_trusted");

    let plist = render_launchd_plist(&manifest, Path::new("/usr/local/bin/alan"), &store).unwrap();
    assert!(plist.contains("<string>app.alanworks.workflow.daily-eval</string>"));
    assert!(plist.contains("<string>/usr/local/bin/alan</string>"));
    assert!(plist.contains("<string>workflow</string>"));
    assert!(plist.contains("<string>run</string>"));
    assert!(plist.contains("<string>daily-eval</string>"));

    let cron = render_cron_entry(&manifest, Path::new("/usr/local/bin/alan")).unwrap();
    assert!(cron.contains("0 6 * * * /usr/local/bin/alan workflow run daily-eval"));

    // Separate CLI option/value secret args are redacted before joining into target_summary.
    let redaction_fixture = WorkflowCommandSpec {
        program: "/usr/bin/env".to_string(),
        args: vec![
            "--live".to_string(),
            "--password".to_string(),
            "ordinary-credential".to_string(),
            "--api-key".to_string(),
            "plain-secret-val".to_string(),
            "--token=inline-secret".to_string(),
        ],
    };
    let rendered_target = redaction_fixture.display_target();
    for (idx, fixture) in ["ordinary-credential", "plain-secret-val", "inline-secret"]
        .into_iter()
        .enumerate()
    {
        assert!(
            !rendered_target.contains(fixture),
            "redacted argv fixture #{idx} leaked into target_summary"
        );
    }
    assert!(
        rendered_target.contains("--live --password [REDACTED] --api-key [REDACTED]"),
        "expected separate sensitive CLI option values to be redacted in target_summary"
    );
    assert!(
        rendered_target.contains("--token="),
        "expected inline token flag prefix to remain visible after redaction"
    );
}

#[tokio::test]
async fn command_workflow_executes_directly_scrubs_secrets_writes_inbox_and_handles_failure_timeout_cancel()
 {
    let temp = tempfile::tempdir().unwrap();
    let services_root = temp.path().join("services");
    let store = WorkflowStore::from_root(services_root.join("workflows")).unwrap();
    let projects_root = services_root.join("projects");
    let workspace = temp.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    let binding = bind_project_dir(&projects_root, &workspace, None).unwrap();

    // 1. Deterministic exit 0 script verifying literal argv (no shell expansion) & secret scrubbing.
    let sentinel = temp.path().join("shell-injection-sentinel");
    let args_out = temp.path().join("captured-args.txt");
    let ok_script = write_mock_script(
        temp.path(),
        "ok-command.sh",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$@" > "{}"
printf '12/12 eval passed; leaked sk-proj-cmdsecret987654321 and api_key=cmdraw999\n'
"#,
            args_out.display()
        ),
    );
    let injected_arg = format!("$(touch {})", sentinel.display());
    let (init_out, init_err) = run_with_store(
        &store,
        WorkflowArgs {
            action: WorkflowAction::Init {
                id: "cmd-ok".to_string(),
                schedule: "0 6 * * *".to_string(),
                prompt: None,
                command: Some(ok_script.display().to_string()),
                command_args: vec!["--flag".to_string(), injected_arg.clone()],
                model_profile: None,
                project_key: Some(binding.project_key.clone()),
                mounts: vec![],
                packages: vec![],
                fileservers: vec![],
                trust: WorkflowTrustPosture::HostAccountTrusted,
                no_stream_json: false,
                timeout_secs: Some(30),
                force: false,
                json: false,
            },
        },
        None,
        None,
    )
    .await
    .unwrap();
    assert!(init_err.is_none());
    assert!(init_out.contains("mode: command"), "{init_out}");

    // Prove `alan` binary is never spawned by passing a nonexistent override path.
    let nonexistent_alan = temp.path().join("alan-must-not-be-invoked");
    let (run_out, run_err) = run_with_store(
        &store,
        WorkflowArgs {
            action: WorkflowAction::Run {
                id: "cmd-ok".to_string(),
                dry_run: false,
                json: true,
            },
        },
        None,
        Some(&nonexistent_alan),
    )
    .await
    .unwrap();
    assert!(run_err.is_none(), "{run_err:?}");
    assert!(
        !sentinel.exists(),
        "command args must be passed as literal argv with zero shell interpolation"
    );
    let captured_args = std::fs::read_to_string(&args_out).unwrap();
    assert_eq!(
        captured_args.lines().collect::<Vec<_>>(),
        vec!["--flag", injected_arg.as_str()]
    );

    let run_json: serde_json::Value = serde_json::from_str(&run_out).unwrap();
    assert_eq!(run_json["entry"]["exit_code"], 0);
    assert_eq!(run_json["entry"]["status"], "completed");
    assert_eq!(run_json["entry"]["ephemeral"], false);
    assert_eq!(run_json["entry"]["tool_calls"], 0);
    assert!(run_json["entry"]["usage"].is_null());
    let summary = run_json["entry"]["summary"].as_str().unwrap();
    assert!(summary.contains("12/12 eval passed"), "{summary}");
    assert!(!summary.contains("sk-proj-cmdsecret987654321"), "{summary}");
    assert!(!summary.contains("cmdraw999"), "{summary}");
    assert!(summary.contains("[REDACTED]"), "{summary}");

    // Verify scrubbed Project inbox/ digest was emitted.
    let unread = list_unread_inbox_digests(&projects_root, &binding.project_key).unwrap();
    assert_eq!(unread.len(), 1);
    assert_eq!(unread[0].workflow_id, "cmd-ok");
    assert_eq!(unread[0].status, InboxDigestStatus::Ok);
    assert!(!unread[0].summary.contains("sk-proj-cmdsecret987654321"));
    assert!(unread[0].summary.contains("[REDACTED]"));

    // Verify `list` (plain & JSON) exposes `mode: "command"` and `target_summary`.
    let (list_plain, _) = run_with_store(
        &store,
        WorkflowArgs {
            action: WorkflowAction::List { json: false },
        },
        None,
        None,
    )
    .await
    .unwrap();
    assert!(list_plain.contains("MODE"), "{list_plain}");
    assert!(list_plain.contains("command"), "{list_plain}");
    assert!(list_plain.contains("cmd-ok"), "{list_plain}");

    let (list_json_str, _) = run_with_store(
        &store,
        WorkflowArgs {
            action: WorkflowAction::List { json: true },
        },
        None,
        None,
    )
    .await
    .unwrap();
    let list_json: serde_json::Value = serde_json::from_str(&list_json_str).unwrap();
    assert_eq!(list_json["workflows"][0]["mode"], "command");
    assert!(
        list_json["workflows"][0]["target_summary"]
            .as_str()
            .unwrap()
            .contains("ok-command.sh")
    );

    // 2. Non-zero exit writes scrubbed `failed` log and Warning inbox digest.
    let fail_script = write_mock_script(
        temp.path(),
        "fail-command.sh",
        "#!/bin/sh\necho 'eval failed: Authorization: Bearer secret-cmd-bearer-777' >&2\nexit 7\n",
    );
    let mut fail_manifest = sample_command_manifest(&fail_script.display().to_string(), vec![]);
    fail_manifest.id = "cmd-fail".to_string();
    fail_manifest.project_key = Some(binding.project_key.clone());
    store.save_manifest(&fail_manifest, false).unwrap();

    let (fail_out, fail_err) = run_with_store(
        &store,
        WorkflowArgs {
            action: WorkflowAction::Run {
                id: "cmd-fail".to_string(),
                dry_run: false,
                json: true,
            },
        },
        None,
        Some(&nonexistent_alan),
    )
    .await
    .unwrap();
    assert!(fail_err.is_some());
    let fail_json: serde_json::Value = serde_json::from_str(&fail_out).unwrap();
    assert_eq!(fail_json["entry"]["exit_code"], 7);
    assert_eq!(fail_json["entry"]["status"], "failed");
    assert!(fail_json["entry"]["usage"].is_null());
    assert!(
        !fail_json["entry"]["stderr_excerpt"]
            .as_str()
            .unwrap()
            .contains("secret-cmd-bearer-777")
    );

    let unread_after = list_unread_inbox_digests(&projects_root, &binding.project_key).unwrap();
    assert_eq!(unread_after.len(), 2);
    let fail_digest = unread_after
        .iter()
        .find(|d| d.workflow_id == "cmd-fail")
        .unwrap();
    assert_eq!(fail_digest.status, InboxDigestStatus::Warning);
    assert!(!fail_digest.summary.contains("secret-cmd-bearer-777"));

    // 3. Timeout exits 124 and records `timed_out` in `runs.ndjson`.
    let slow_script = write_mock_script(temp.path(), "slow-command.sh", "#!/bin/sh\nsleep 5\n");
    let mut slow_manifest = sample_command_manifest(&slow_script.display().to_string(), vec![]);
    slow_manifest.id = "cmd-timeout".to_string();
    slow_manifest.timeout_secs = Some(1);
    store.save_manifest(&slow_manifest, false).unwrap();

    let (slow_out, slow_err) = run_with_store(
        &store,
        WorkflowArgs {
            action: WorkflowAction::Run {
                id: "cmd-timeout".to_string(),
                dry_run: false,
                json: true,
            },
        },
        None,
        Some(&nonexistent_alan),
    )
    .await
    .unwrap();
    assert!(slow_err.is_some());
    let slow_json: serde_json::Value = serde_json::from_str(&slow_out).unwrap();
    assert_eq!(slow_json["entry"]["exit_code"], 124);
    assert_eq!(slow_json["entry"]["status"], "timed_out");
    assert!(slow_json["entry"]["usage"].is_null());

    // 4. Cooperative cancellation exits 130 and rejects prompt_override fail-closed.
    let mut cancel_manifest = sample_command_manifest(&slow_script.display().to_string(), vec![]);
    cancel_manifest.id = "cmd-cancel".to_string();
    cancel_manifest.timeout_secs = Some(30);
    store.save_manifest(&cancel_manifest, false).unwrap();

    assert!(
        execute_workflow_run_cancellable(
            &store,
            &cancel_manifest,
            &nonexistent_alan,
            Some("unexpected prompt override"),
            None,
        )
        .await
        .is_err()
    );

    let (_cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(true);
    let cancel_outcome = execute_workflow_run_cancellable(
        &store,
        &cancel_manifest,
        &nonexistent_alan,
        None,
        Some(&mut cancel_rx),
    )
    .await
    .unwrap();
    assert_eq!(cancel_outcome.entry.exit_code, 130);
    assert_eq!(cancel_outcome.entry.status, "cancelled");
    assert!(!cancel_outcome.entry.ephemeral);
    assert!(cancel_outcome.entry.usage.is_none());

    let logs = read_run_logs(&store, "cmd-ok", 10).unwrap();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].usage.is_none());
}
