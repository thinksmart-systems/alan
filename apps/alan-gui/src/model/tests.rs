use super::*;

#[test]
fn tape_keeps_message_tail_and_marks_commands() {
    let tape = br#"{"version":1,"kind":"message","role":"user","content":"hi"}
{"version":1,"kind":"tool_call","role":"assistant","content":"x"}
{"version":1,"kind":"message","role":"user","content":"ls","input_intent":"command"}
{"version":1,"kind":"message","role":"assistant","content":"done"}
not json
"#;
    let all = parse_tape(tape, 10);
    assert_eq!(all.len(), 3);
    assert_eq!(all[1].role, Role::Command);
    assert_eq!(parse_tape(tape, 1), all[2..]);
}

#[test]
fn confirmation_requests_answer_with_choice_json() {
    let options = r#"{"title":"Run cargo test","options":["approve","allow_session","reject"],
            "default_option":"approve","details":{"capability":"exec","policy":{"reason":"writes target/"}}}"#;
    let req = PendingRequest::from_files("r3", "tool_confirmation\n", "prompt", options);
    assert_eq!(req.kind, RequestKind::Confirmation);
    assert_eq!(req.title, "Run cargo test");
    assert_eq!(req.reason.as_deref(), Some("writes target/"));
    assert_eq!(req.capability.as_deref(), Some("exec"));
    assert_eq!(req.choices().len(), 3);
    assert_eq!(
        req.response_bytes("approve"),
        br#"{"choice":"approve"}"#.to_vec()
    );
    assert!(req.answerable_here());
}

#[test]
fn input_requests_answer_with_text_and_forms_stay_in_terminal() {
    let req = PendingRequest::from_files("r1", "yield", "Which branch?", "");
    assert_eq!(req.kind, RequestKind::Input);
    assert_eq!(req.detail.as_deref(), Some("Which branch?"));
    assert_eq!(req.response_bytes("main"), b"main".to_vec());
    let form = PendingRequest::from_files(
        "r2",
        "structured_input",
        "Fill",
        r#"{"questions":[{"id":"a"},{"id":"b"}]}"#,
    );
    assert!(!form.answerable_here());
    let single = PendingRequest::from_files(
        "r5",
        "structured_input",
        "Pick",
        r#"{"questions":[{"id":"suite","label":"Suite","prompt":"Which suite?",
                "kind":"single_select","options":[{"value":"unit","label":"Unit"}]}]}"#,
    );
    assert!(single.answerable_here());
    assert_eq!(
        single.quick_answers(),
        vec![("unit".to_string(), "Unit".to_string())]
    );
    assert_eq!(
        single.response_bytes("unit"),
        br#"{"suite":"unit"}"#.to_vec()
    );
    let bare = PendingRequest::from_files("r4", "confirmation", "Ok?", "{}");
    assert_eq!(bare.choices(), vec!["approve", "reject"]);
}

#[test]
fn option_labels_are_human_and_ids_stay_wire_values() {
    assert_eq!(option_label("approve"), "Allow once");
    assert_eq!(option_label("allow_session"), "Allow for this session");
    assert_eq!(option_label("extend_budget"), "Extend budget");
    assert!(is_reject("Reject"));
}

#[test]
fn snapshots_parse_or_report_unknown() {
    assert_eq!(
        Activity::parse(br#"{"version":1,"state":"running"}"#),
        Activity::Running
    );
    assert_eq!(Activity::parse(b"{}"), Activity::Unknown);
    assert_eq!(
        Activity::parse(br#"{"state":"running"}"#),
        Activity::Unknown
    );
    assert_eq!(
        Activity::parse(br#"{"version":0,"state":"running"}"#),
        Activity::Unknown
    );
    let plan = parse_plan(
        br#"{"version":1,"items":[{"id":"1","content":"Scope","status":"completed"},
            {"id":"2","content":"Edit","status":"in_progress"}]}"#,
    );
    assert_eq!(plan.len(), 2);
    assert_eq!(plan_glyph(&plan[1].status), "→");
    assert!(parse_budget(br#"{"version":1}"#).is_none());
    let usage =
        parse_usage(br#"{"version":1,"context_tokens":9900,"context_window":1100000}"#).unwrap();
    assert_eq!(compact_tokens(usage.context_tokens), "9.9k");
    assert_eq!(compact_secs(734), "12m14s");
}

#[test]
fn action_marks_must_not_credit_failed_or_incomplete_attempts() {
    for status in [
        "failed",
        "cancelled",
        "error",
        "paused",
        "unknown",
        "",
        "terminated",
        "timed_out",
    ] {
        let item = ActionReceipt::from_files("a1", "bash", status, "{}");
        assert!(!item.succeeded());
        assert_ne!(item.glyph(), "✓");
    }
    let item = ActionReceipt::from_files(
        "a1",
        "bash",
        "completed",
        r#"{"exit_code":0,"presentation":{"exit_code":1}}"#,
    );
    assert_eq!(item.status, "failed");
    assert_ne!(item.glyph(), "✓");
    let done = ActionReceipt::from_files("a1", "read_file", "completed", "{}");
    assert_eq!(done.glyph(), "✓");
}

#[test]
fn action_title_falls_back_to_name() {
    let a = ActionReceipt::from_files("a1", "bash\n", "completed\n", r#"{"title":"ls -la"}"#);
    assert_eq!(a.title, "ls -la");
    let b = ActionReceipt::from_files("a2", "read_file", "running", "");
    assert_eq!(b.title, "read_file");
    assert!(b.running());
}

#[test]
fn utf8_carry_rejoins_split_code_points() {
    let bytes = "你好".as_bytes();
    let mut carry = Utf8Carry::default();
    assert_eq!(carry.push(&bytes[..2]), "");
    assert_eq!(carry.push(&bytes[2..4]), "你");
    assert_eq!(carry.decoded_end(4), 3);
    assert_eq!(carry.push(&bytes[4..]), "好");
    assert_eq!(carry.decoded_end(6), 6);
    assert_eq!(output_suffix("你好", 6, 4), "好");
}

#[test]
fn rollback_markers_exclude_removed_inputs_and_checkpoints_from_later_targets() {
    let frames = parse_tape_frames(
        br#"{"kind":"message","role":"user","content":"one"}
{"kind":"checkpoint","id":"kept"}
{"kind":"message","role":"user","content":"two"}
{"kind":"checkpoint","id":"gone"}
{"kind":"message","role":"user","content":"three"}
{"kind":"rollback","turns":1}
{"kind":"rollback","turns":1}
{"kind":"message","role":"user","content":"four"}"#,
        32,
    );
    let targets: Vec<_> = frames.iter().map(|f| f.rollback_turns).collect();
    assert_eq!(
        targets,
        [Some(2), Some(1), None, None, None, None, None, Some(1)]
    );
}

#[test]
fn tape_frames_and_route_log_parse_cleanly() {
    let tape = br#"{"version":1,"kind":"message","role":"user","content":"run tests"}
{"version":1,"kind":"tool_call","name":"bash","content":"cargo test"}
{"version":1,"kind":"checkpoint","id":"cp-4","content":"verified baseline"}
"#;
    let frames = parse_tape_frames(tape, 10);
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0].kind, TapeKind::Input);
    assert_eq!(frames[1].label, "Tool · bash");
    assert_eq!(frames[2].checkpoint_id.as_deref(), Some("cp-4"));

    let routes = parse_route_log(
        br#"{"from":"root","port":"worker-42","message_type":"handoff"}
{"version":1,"port":"root","rule":"50-workstream-handoff-result","message":{"kind":"handoff_result","source_stream":"worker-1"}}"#,
        10,
    );
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0].to, "worker-42");
    assert_eq!(routes[1].from, "worker-1");
    assert_eq!(routes[1].to, "root");
    assert_eq!(routes[1].label, "handoff_result");
}

#[test]
fn branch_record_parses_published_status_and_id() {
    let selected = parse_branch_record(
        "cand-1",
        br#"{"version":1,"id":"cand-1","root":"abc","status":"selected"}"#,
    );
    assert_eq!(selected.name, "cand-1");
    assert_eq!(selected.status, "selected");

    let active = parse_branch_record("cand-2", br#"{"status":"active"}"#);
    assert_eq!(active.name, "cand-2");
    assert_eq!(active.status, "active");

    let invalid = parse_branch_record("cand-3", b"");
    assert_eq!(invalid.name, "cand-3");
    assert_eq!(invalid.status, "unknown");
}

#[test]
fn branch_record_extracts_diff_summary_and_changed_files() {
    let branch = parse_branch_record(
        "cand-cow",
        br#"{
                "version": 1,
                "id": "cand-cow",
                "base": "base",
                "status": "selected",
                "backing_kind": "native_cow",
                "workspace_ref": "ws-1",
                "summary": "Refactored telemetry",
                "diff_summary": "2 file(s) changed (+1 ~1 -0): A src/changes_view.rs, M src/model.rs",
                "checks_summary": "cargo test ok"
            }"#,
    );
    assert_eq!(branch.backing_kind, Some(IsolationBacking::Cow));
    assert_eq!(branch.workspace_ref.as_deref(), Some("ws-1"));
    assert_eq!(branch.changed_files.len(), 2);
    assert_eq!(
        branch.changed_files[0],
        ChangedFile {
            kind: "A".into(),
            path: "src/changes_view.rs".into(),
        }
    );
    assert_eq!(
        branch.changed_files[1],
        ChangedFile {
            kind: "M".into(),
            path: "src/model.rs".into(),
        }
    );
    assert!(!branch.diff_lines.is_empty());
}

#[test]
fn honest_turn_telemetry_projects_real_data_only() {
    let empty = build_turn_telemetry(None, None, &[], &[], &[], &[]);
    assert_eq!(empty, TurnTelemetry::default());

    let usage = parse_usage(
        br#"{
                "version": 1,
                "input_tokens": 1200,
                "cached_input_tokens": 400,
                "output_tokens": 350,
                "context_tokens": 1200,
                "context_window": 200000,
                "cost_usd": 0.0125
            }"#,
    )
    .unwrap();
    let budget =
        parse_budget(br#"{"version": 1, "elapsed_secs": 14, "tool_calls": 3, "model_calls": 2}"#)
            .unwrap();
    let tape = br#"{"version":1,"kind":"message","role":"user","content":"cargo test","input_intent":"command"}
{"version":1,"kind":"checkpoint","id":"cp-1","content":"pass"}
{"version":1,"kind":"message","role":"user","content":"summarize"}
"#;
    let frames = parse_tape_frames(tape, 10);
    assert_eq!(frames[0].rollback_turns, Some(2));
    assert_eq!(frames[1].rollback_turns, Some(1));
    assert_eq!(frames[2].rollback_turns, Some(1));
    assert_eq!(turns_to_rollback_to_frame(&frames, 2), Some(1));

    let actions = vec![ActionReceipt::from_files(
        "a1",
        "bash",
        "completed",
        r#"{"title":"Bash git status -s","presentation":{"form":"command","cmdline":"git status -s","exit_code":0}}"#,
    )];
    let branch = parse_branch_record(
        "cand-1",
        br#"{"id":"cand-1","status":"selected","base":"base","root":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","backing_kind":"git_worktree"}"#,
    );
    let telemetry = build_turn_telemetry(
        Some(&usage),
        Some(&budget),
        &frames,
        &actions,
        &[branch],
        &["/mnt/project · read_only".into()],
    );
    assert_eq!(telemetry.elapsed_ms, Some(14_000));
    assert_eq!(telemetry.input_tokens, Some(1200));
    assert_eq!(telemetry.output_tokens, Some(350));
    assert_eq!(telemetry.cache_tokens, Some(400));
    assert_eq!(telemetry.cost_usd, Some(0.0125));
    assert_eq!(telemetry.turns, Some(2));
    assert_eq!(telemetry.tool_count, Some(3));
    assert_eq!(telemetry.isolation, Some(IsolationBacking::GitWorktree));
    assert_eq!(
        telemetry.executed_commands,
        vec!["cargo test".to_string(), "git status -s".to_string()]
    );
    assert_eq!(compact_ms(450), "450ms");
    assert_eq!(compact_ms(14_000), "14s");
    assert_eq!(compact_cost(0.0042), "$0.0042");
    assert_eq!(compact_cost(0.125), "$0.12");

    let zero_usage = parse_usage(
        br#"{
                "version": 1,
                "input_tokens": 0,
                "output_tokens": 0,
                "context_tokens": 0,
                "context_window": 200000,
                "cost_usd": 0.0
            }"#,
    )
    .unwrap();
    let zero_tel = build_turn_telemetry(Some(&zero_usage), None, &[], &[], &[], &[]);
    assert_eq!(zero_tel.cost_usd, None);
    let totals = parse_usage(br#"{"version":1,"session_input_tokens":300,"session_output_tokens":450,"session_cost_usd":1.0,"session_cached_input_tokens":200}"#).unwrap();
    let turn = build_turn_telemetry(
        Some(&totals),
        None,
        &[],
        &[],
        &[],
        &["/mnt/code · rw".into()],
    );
    assert_eq!(turn, TurnTelemetry::default());
    assert_eq!(totals.session_tokens(), 750);
}

#[test]
fn mount_prompt_formatting_never_exposes_host_paths() {
    let chips = vec![
        MountChip::new(PathBuf::from("/Users/alice/secret-docs"), false)
            .with_grant("request-2".into(), "/mnt/project-request-2".into()),
        MountChip::new(PathBuf::from("/Users/alice/private-repo"), true)
            .with_grant("request-3".into(), "/mnt/project-request-3".into()),
        MountChip::new(PathBuf::from("/Users/alice/unresolved"), false),
    ];
    let prompt = format_prompt_with_mounts("Review notes", &chips);
    assert!(prompt.contains("/mnt/project-request-2 (RO, grant: request-2)"));
    assert!(prompt.contains("/mnt/project-request-3 (RW, grant: request-3)"));
    assert!(!prompt.contains("/Users/"));
    assert!(!prompt.contains("secret-docs"));
    assert!(!prompt.contains("private-repo"));
    assert!(!prompt.contains("unresolved"));
    assert_eq!(format_prompt_with_mounts("Plain", &[]), "Plain");
}

#[test]
fn parse_submission_intent_handles_prefixes_and_rejects_empty_command() {
    assert_eq!(
        parse_submission_intent("!pwd"),
        Ok((InputIntent::Command, "pwd".into()))
    );
    assert_eq!(
        parse_submission_intent("   !cargo test"),
        Ok((InputIntent::Command, "cargo test".into()))
    );
    assert_eq!(
        parse_submission_intent("!!literal"),
        Ok((InputIntent::Command, "!literal".into()))
    );
    assert_eq!(
        parse_submission_intent(":force"),
        Ok((InputIntent::ForceAgent, "force".into()))
    );
    assert_eq!(
        parse_submission_intent("  hello agent"),
        Ok((InputIntent::Agent, "hello agent".into()))
    );
    assert!(parse_submission_intent("!").is_err());
    assert!(parse_submission_intent("!   ").is_err());
    assert!(parse_submission_intent("   !   ").is_err());
    assert!(parse_submission_intent(":").is_err());
    assert!(parse_submission_intent(":   ").is_err());
    assert!(parse_submission_intent("   ").is_err());
}

#[test]
fn restored_actions_are_not_checks_for_the_latest_turn() {
    let recovered =
        br#"{"kind":"message","role":"user","content":"cargo test","input_intent":"command"}
{"kind":"message","role":"user","content":"summarize"}
"#;
    let mut actions = vec![ActionReceipt::from_files(
        "a0",
        "bash",
        "completed",
        r#"{"command":"cargo test"}"#,
    )];
    let events = format!("tape:{}\naction:a0\n", recovered.len());
    tag_current_turn_actions(&mut actions, recovered, events.as_bytes());
    assert!(!actions[0].in_current_turn);

    let input = br#"{"kind":"message","role":"user","submission_id":"s4","content":"run tests"}
"#;
    let tape = [recovered.as_slice(), input.as_slice()].concat();
    let events = format!("{events}tape:{}\naction:a1\n", input.len());
    actions.push(ActionReceipt::from_files(
        "a1",
        "bash",
        "failed",
        r#"{"command":"cargo test"}"#,
    ));
    tag_current_turn_actions(&mut actions, &tape, events.as_bytes());
    assert!(!actions[0].in_current_turn);
    assert!(actions[1].in_current_turn);
}

#[test]
fn tag_current_turn_actions_scopes_to_latest_user_input() {
    let u1 =
        br#"{"version":1,"kind":"message","role":"user","submission_id":"s1","content":"run tests"}
"#;
    let a1 = br#"{"version":1,"kind":"message","role":"assistant","content":"tests passed"}
"#;
    let u2 =
        br#"{"version":1,"kind":"message","role":"user","submission_id":"s2","content":"edit file"}
"#;
    let a2 = br#"{"version":1,"kind":"message","role":"assistant","content":"edited"}
"#;
    let mut tape = Vec::new();
    tape.extend_from_slice(u1);
    tape.extend_from_slice(a1);
    tape.extend_from_slice(u2);
    tape.extend_from_slice(a2);

    let events = format!(
        "tape:{}\naction:a0\ntape:{}\ntape:{}\naction:a1\naction:a2\ntape:{}\n",
        u1.len(),
        a1.len(),
        u2.len(),
        a2.len(),
    );
    let mut actions = vec![
        ActionReceipt::from_files("a0", "bash", "completed", r#"{"command":"cargo test"}"#),
        ActionReceipt::from_files("a1", "edit_file", "completed", "{}"),
        ActionReceipt::from_files("a2", "bash", "failed", r#"{"command":"cargo test"}"#),
    ];
    tag_current_turn_actions(&mut actions, &tape, events.as_bytes());
    assert!(!actions[0].in_current_turn);
    assert!(actions[1].in_current_turn);
    assert!(actions[2].in_current_turn);
    assert_eq!(
        actions.iter().map(|a| a.input_number).collect::<Vec<_>>(),
        [Some(1), Some(2), Some(2)]
    );

    // Turn with no actions in the latest turn excludes earlier turn's check.
    let u3 =
        br#"{"version":1,"kind":"message","role":"user","submission_id":"s3","content":"summarize"}
"#;
    tape.extend_from_slice(u3);
    let events_no_new_action = format!("{events}tape:{}\n", u3.len());
    tag_current_turn_actions(&mut actions, &tape, events_no_new_action.as_bytes());
    assert!(actions.iter().all(|a| !a.in_current_turn));

    // Events lagging behind tape fails closed rather than leaking stale turn actions.
    tag_current_turn_actions(&mut actions, &tape, events.as_bytes());
    assert!(actions.iter().all(|a| !a.in_current_turn));
}

#[test]
fn grant_record_matches_checks_active_namespace_path_and_access_mode() {
    let ro_record =
        br#"{"id":"g1","namespace_path":"/mnt/project-g1","access":"read_only","active":true}"#;
    assert!(grant_record_matches(ro_record, "/mnt/project-g1", false));
    assert!(!grant_record_matches(ro_record, "/mnt/project-g1", true));
    assert!(!grant_record_matches(
        ro_record,
        "/mnt/project-other",
        false
    ));

    let inactive_rw =
        br#"{"id":"g1","namespace_path":"/mnt/project-g1","access":"read_write","active":false}"#;
    assert!(!grant_record_matches(inactive_rw, "/mnt/project-g1", true));
}

#[test]
fn passing_branch_check_requires_explicit_success_and_rejects_failures() {
    assert!(is_passing_branch_check("cargo test ok"));
    assert!(is_passing_branch_check("cargo test: 8 passed"));
    assert!(is_passing_branch_check(
        "cargo test -p alan-branchfs: 12 passed, 0 failed"
    ));
    assert!(is_passing_branch_check("all passed"));

    assert!(!is_passing_branch_check("cargo test: 2 failed"));
    assert!(!is_passing_branch_check("cargo test: 1 passed, 2 failed"));
    assert!(!is_passing_branch_check("cargo test failed"));
    assert!(!is_passing_branch_check("cargo test"));
    assert!(!is_passing_branch_check("cargo test: 0 passed"));
    assert!(!is_passing_branch_check("not ok"));
    assert!(!is_passing_branch_check("error running checks"));
}

#[test]
fn checked_output_requires_complete_evidence_and_the_exact_source() {
    let program = serde_json::json!({
        "definitions":{"run":{"input":"list","output":"list","body":{"typescript":"(rows: {id: string, before: string, after: string}[]) => rows.filter(r => r.before === \"pass\" && r.after === \"fail\").map(r => r.id)\n"}}},
        "examples":[{"input":[{"after":"fail","before":"pass","id":"beta"},{"after":"pass","before":"pass","id":"gamma"}],"run":"run","want":["beta"]}],
        "run":"run"
    });
    // Same synthetic pure file, input and revision as the live CLI pilot.
    let revision = "0354b2aee28f6f7cc0bb78b04779ad9f63bd4fc0916d6985e1f007b4246c7ee3";
    let receipt =
        r#"{"call_id":"tool1","submission_id":"s1","exit_code":0,"preview_truncated":true}"#;
    let a = ActionReceipt::from_files("a1", "codemode", "completed", receipt);
    let output = serde_json::json!({"success":true,"truncated":false,"value":["beta"],"command":{
        "example":program["examples"][0],"proposal":program,"verification":{"revision":revision,"result":["beta"]}}});
    let check = |data: &Value| a.checked_output(receipt, data.to_string().as_bytes());
    let observed = check(&output).unwrap();
    assert_eq!(observed.submission, "s1");
    assert_eq!(
        serde_json::from_str::<Value>(&observed.source).unwrap(),
        program
    );
    for (path, bad) in [
        ("/success", Value::Bool(false)),
        ("/truncated", Value::Bool(true)),
        (
            "/command/proposal/definitions/run/body/typescript",
            Value::String("x => []".into()),
        ),
        ("/command/verification/result", Value::Null),
        ("/command/example/input", Value::Null),
    ] {
        let mut altered = output.clone();
        *altered.pointer_mut(path).unwrap() = bad;
        assert!(check(&altered).is_none(), "{path}");
    }
    let bytes = output.to_string();
    assert!(a.checked_output("{}", bytes.as_bytes()).is_none());
    assert!(
        a.checked_output(receipt, &bytes.as_bytes()[..bytes.len() - 1])
            .is_none()
    );
    for (name, status) in [
        ("bash", "completed"),
        ("codemode", "failed"),
        ("codemode", "running"),
    ] {
        let other = ActionReceipt::from_files("a1", name, status, receipt);
        assert!(other.checked_output(receipt, bytes.as_bytes()).is_none());
    }
    assert!(observed.effect_class.allows_pure_replay());
    assert_eq!(observed.revision.as_deref(), Some(revision));
    let dig = observed.input_digest.as_deref();
    assert!(dig.is_some_and(|d| d.starts_with("sha256:")));
    let tainted = r#"{"call_id":"c1","submission_id":"s1","exit_code":0,"taint_provenance":{"kind":"third_party_mcp","source":"mcp_docs_search"}}"#;
    assert!(a.checked_output(tainted, bytes.as_bytes()).is_none());
}

#[test]
fn effect_class_preserves_observed_facets_and_rejects_unverified_output() {
    let mcp = r#"{"call_id":"c","submission_id":"s","exit_code":0,"taint_provenance":{"kind":"third_party_mcp","source":"mcp_docs_search"}}"#;
    let act = ActionReceipt::from_files("a9", "codemode", "completed", mcp);
    let mix = br#"{"success":true,"truncated":false,"value":{"k":1},"proposals":[{"kind":"edit_file"}],"dispatched":false,"stats":{"elapsed_ms":9,"ap_calls":3,"bytes_read":512,"decisions_used":2}}"#;
    assert!(act.checked_output(mcp, mix).is_none());
    let eval = act.observed_output(mcp, mix).unwrap();
    let fx = &eval.effect_class;
    assert_eq!(eval.observed_output, serde_json::json!({"k": 1}));
    assert!(!fx.allows_pure_replay() && fx.has_third_party_mcp_taint());
    assert!(matches!(fx, EffectClass::Observed {
        namespace_reads: Some(ns), budgeted_decisions: Some(2), read_only_mcp: Some(m), proposals: Some(p)
    } if ns.ap_calls == 3 && ns.bytes_read == 512 && m == "mcp_docs_search" && p.count == 1));
    let gh = r#"{"call_id":"c","submission_id":"s","exit_code":0,"taint_provenance":{"kind":"github_mount","source":"/mnt/github/o/r"}}"#;
    let ns_only = br#"{"success":true,"truncated":false,"value":7,"proposals":[],"dispatched":false,"stats":{"ap_calls":2,"bytes_read":120,"decisions_used":0}}"#;
    let ns_eval = act.observed_output(gh, ns_only).unwrap();
    assert!(matches!(&ns_eval.effect_class, EffectClass::Observed {
        namespace_reads: Some(r), budgeted_decisions: None, read_only_mcp: None, proposals: None
    } if r.ap_calls == 2 && r.taint_provenance == Some(("github_mount".into(), "/mnt/github/o/r".into()))));
    let plain = r#"{"call_id":"c","submission_id":"s","exit_code":0}"#;
    for bad in [b"Done: 4 hits.".as_slice(), br#"{"success":true,"truncated":false,"value":4}"#, br#"{"success":true,"truncated":true,"value":4,"stats":{"ap_calls":1}}"#, br#"{"success":true,"truncated":false,"value":4,"effect_status":"unknown","stats":{"ap_calls":1}}"#] {
        assert!(act.checked_output(plain, bad).is_none());
        assert!(act.observed_output(plain, bad).is_none());
    }
    let u = r#"{"call_id":"c","submission_id":"s","exit_code":0,"effect_status":"unknown"}"#;
    let t = r#"{"call_id":"c","submission_id":"s","exit_code":0,"taint_provenance":{"kind":""}}"#;
    assert!(act.observed_output(u, ns_only).is_none());
    assert!(act.observed_output(t, ns_only).is_none());
}

#[test]
fn object_identity_and_provenance_resolution_fail_closed() {
    use {IdentitySourceKind as K, ObjectIdentity as Id, ProvenanceResolution as R};
    let bad = "0 #3 row:2 tile:3 120,45 100x200".split_whitespace();
    assert!(
        bad.chain(["", "Review command"])
            .all(|k| Id::new("/agent/root", k, K::ProviderItem).is_none())
    );
    assert!(Id::new("tile:1", "action:a1", K::ActionReceipt).is_none());
    let mk = |k, rev: &str| {
        let id = Id::new("desktop/running", k, K::BindingSite).unwrap();
        let rec = ProvenanceRecord {
            identity: id.clone(),
            evaluation: None,
            binding_site: Some("desktop/running".into()),
            revision: Some(rev.into()),
            input_digest: json_sha256(&serde_json::json!([k])),
            effect_class: EffectClass::Pure,
        };
        (id, rec)
    };
    let (ia, a) = mk("proc:42", "r1");
    let ((_, a2), (ib, b)) = (mk("proc:42", "r2"), mk("proc:43", "r1"));
    assert_eq!(R::from_candidates(vec![a.clone()]).resolved(), Some(&a));
    let empty = R::from_candidates(vec![]);
    assert!(matches!(empty, R::InsufficientEvidence(_)));
    let mut forged = a.clone();
    forged.identity.stable_item_key = "row:0".into();
    let f_res = R::from_candidates(vec![forged]);
    assert!(matches!(f_res, R::InsufficientEvidence(_)));
    let multi = R::from_candidates(vec![a.clone(), b.clone()]);
    assert_eq!(multi, R::MultiSource(vec![ia.clone(), ib]));
    let amb = R::from_candidates(vec![a, a2]);
    assert_eq!(amb, R::Ambiguous(vec![ia.clone()]));
    let hid = R::resolve_identity(&ia, &[b]);
    assert_eq!(hid, R::HiddenOrRemoved(Some(ia)));
}
