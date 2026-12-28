use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use chrono::{TimeZone, Utc};
use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::rollout::{AgentMachineMeta, EventRecord, RolloutItem, TurnContextItem};
use crate::runtime::memory_recall::search_memory_store;
use crate::tape::{ContentPart, Message};

fn write_jsonl(path: &Path, items: &[RolloutItem]) {
    let mut file = File::create(path).expect("create rollout file");
    for item in items {
        let line = serde_json::to_string(item).expect("serialize rollout item");
        writeln!(file, "{line}").expect("write rollout line");
    }
}

fn sample_meta(dir: &Path, rollout_id: &str, started_at: &str) -> RolloutItem {
    RolloutItem::AgentMachineMeta(AgentMachineMeta {
        rollout_id: rollout_id.to_string(),
        memory_store_id: Some(crate::rollout::memory_store_id(dir)),
        process_path: "/agent/root".to_string(),
        started_at: started_at.to_string(),
        cwd: "/project".to_string(),
        model: "test-model".to_string(),
        reasoning_effort: None,
    })
}

#[tokio::test]
async fn export_finished_rollout_renders_ground_truth_and_scrubs_secrets() {
    let temp = TempDir::new().expect("tempdir");
    let rollout_path = temp.path().join("rollout-20261217-010000-r1.jsonl");
    let items = vec![
        sample_meta(temp.path(), "r1", "2026-12-17T01:00:00Z"),
        RolloutItem::TurnContext(TurnContextItem {
            model: "test-model".to_string(),
            reasoning_effort: None,
            system_prompt: "system prompt noise".to_string(),
            context_items: Vec::new(),
            tools: vec!["bash".to_string()],
            memory_enabled: true,
            active_skills: Vec::new(),
            reference_context: None,
            timestamp: "2026-12-17T01:00:01Z".to_string(),
        }),
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::User,
            content: Some("Run tests with sk-secret1234567890abcdef".to_string()),
            tool_name: None,
            message: None,
            timestamp: "2026-12-17T01:00:02Z".to_string(),
        }),
        RolloutItem::Message(MessageRecord {
            role: RolloutMessageRole::Assistant,
            content: None,
            tool_name: None,
            message: Some(Message::Assistant {
                parts: vec![
                    ContentPart::Thinking {
                        text: "private chain of thought".to_string(),
                        signature: None,
                    },
                    ContentPart::Text {
                        text: "Checking cargo nextest now.".to_string(),
                    },
                ],
                tool_requests: Vec::new(),
            }),
            timestamp: "2026-12-17T01:00:03Z".to_string(),
        }),
        RolloutItem::ToolCall(ToolCallRecord {
            name: "bash".to_string(),
            arguments: json!({"cmd": "cargo nextest run"}),
            result: json!({"stdout": "ok; token=ghp_1234567890abcdefghijklmnopqrstuvwxyz"}),
            result_digest: None,
            result_preview: None,
            redaction: None,
            success: true,
            audit: None,
            timestamp: "2026-12-17T01:00:04Z".to_string(),
        }),
        RolloutItem::Event(EventRecord {
            event_type: "usage".to_string(),
            payload: json!({"tokens": 999}),
            timestamp: "2026-12-17T01:00:05Z".to_string(),
        }),
    ];
    write_jsonl(&rollout_path, &items);

    let exported = export_finished_rollout(&rollout_path)
        .await
        .expect("export rollout")
        .expect("non-empty rollout");

    assert_eq!(exported.rollout_id, "r1");
    assert_eq!(exported.tool_call_count, 1);
    assert!(exported.rendered_text.contains("SESSION r1"));
    assert!(exported.rendered_text.contains("USER:\nRun tests with"));
    assert!(
        exported
            .rendered_text
            .contains("AGENT:\nChecking cargo nextest now.")
    );
    assert!(exported.rendered_text.contains("TOOL CALL bash:"));
    assert!(exported.rendered_text.contains("TOOL RESULT (bash) [ok]:"));
    assert!(!exported.rendered_text.contains("private chain of thought"));
    assert!(!exported.rendered_text.contains("system prompt noise"));
    assert!(!exported.rendered_text.contains("sk-secret1234567890abcdef"));
    assert!(
        !exported
            .rendered_text
            .contains("ghp_1234567890abcdefghijklmnopqrstuvwxyz")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn export_finished_rollout_skips_writer_locked_live_rollout() {
    let temp = TempDir::new().expect("tempdir");
    let rollout_path = temp.path().join("rollout-live.jsonl");
    write_jsonl(
        &rollout_path,
        &[
            sample_meta(temp.path(), "live-1", "2026-12-17T01:00:00Z"),
            RolloutItem::Message(MessageRecord {
                role: RolloutMessageRole::User,
                content: Some("still running".to_string()),
                tool_name: None,
                message: None,
                timestamp: "2026-12-17T01:00:01Z".to_string(),
            }),
        ],
    );

    let live_writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&rollout_path)
        .expect("open live rollout");
    live_writer
        .try_lock()
        .expect("acquire exclusive writer lock");

    let skipped = export_finished_rollout(&rollout_path)
        .await
        .expect("probe live rollout");
    assert!(skipped.is_none(), "writer-locked rollout must be skipped");

    drop(live_writer);
    let unlocked = export_finished_rollout(&rollout_path)
        .await
        .expect("export unlocked rollout");
    assert!(unlocked.is_some(), "unlocked rollout should export");
}

#[tokio::test]
async fn discover_unconsolidated_rollouts_respects_watermark_and_since_cutoff() {
    let temp = TempDir::new().expect("tempdir");
    for (name, id, ts) in [
        ("rollout-01.jsonl", "r-old", "2026-12-01T00:00:00Z"),
        ("rollout-02.jsonl", "r-done", "2026-12-16T00:00:00Z"),
        ("rollout-03.jsonl", "r-new", "2026-12-17T00:00:00Z"),
    ] {
        write_jsonl(
            &temp.path().join(name),
            &[
                sample_meta(temp.path(), id, ts),
                RolloutItem::Message(MessageRecord {
                    role: RolloutMessageRole::User,
                    content: Some(format!("work for {id}")),
                    tool_name: None,
                    message: None,
                    timestamp: ts.to_string(),
                }),
            ],
        );
    }

    let mut state = DreamState::default();
    state.processed_rollout_ids.push("r-done".to_string());
    let since = Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0).unwrap();

    let found = discover_unconsolidated_rollouts(temp.path(), temp.path(), &state, Some(since), 10)
        .await
        .expect("discover rollouts");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rollout_id, "r-new");
}

#[test]
fn dream_state_round_trip_thresholds_brief_gating_and_recall_exclusion() {
    let temp = TempDir::new().expect("tempdir");
    let now = Utc.with_ymd_and_hms(2026, 12, 17, 1, 0, 0).unwrap();

    let mut state = load_dream_state(temp.path()).expect("default dream state");
    assert!(!state.should_trigger_dream(0, 0, now));
    assert!(!state.should_trigger_dream(1, 0, now));
    assert!(state.should_trigger_dream(3, 0, now));

    state.record_committed_dream(
        now,
        &["r-1".to_string()],
        vec!["rev-1".to_string()],
        vec!["Integration tests no longer need TIDEWICK_DATA_DIR".to_string()],
        vec![DreamBriefConflict {
            summary: "Deploy branch rule mismatch".to_string(),
            target_path: "topics/deploy.md".to_string(),
        }],
    );
    save_dream_state_atomic(temp.path(), &state).expect("save dream state");

    let reloaded = load_dream_state(temp.path()).expect("reload dream state");
    assert_eq!(reloaded, state);
    assert!(!reloaded.should_trigger_dream(2, 0, now + Duration::hours(2)));
    assert!(reloaded.should_trigger_dream(3, 0, now + Duration::hours(2)));
    assert!(reloaded.should_trigger_dream(0, 1, now + Duration::hours(25)));

    assert!(!reloaded.brief_due_for_local_time("2026-12-17", "08:59", "09:00"));
    assert!(reloaded.brief_due_for_local_time("2026-12-17", "09:00", "09:00"));
    assert!(!reloaded.brief_due_for_local_time("2026-12-17", "09:30", "off"));

    let mut presented = reloaded;
    presented.mark_brief_presented("2026-12-17");
    assert!(!presented.brief_due_for_local_time("2026-12-17", "10:00", "09:00"));

    // `.dream-state.json` must never leak into recallable markdown hits.
    let hits = search_memory_store(temp.path(), "active", "TIDEWICK_DATA_DIR", None, 10);
    assert!(hits.is_empty());
}

#[test]
fn validate_organize_plan_blocks_user_owned_files_traversal_and_oversized_writes() {
    let user_write = DreamOrganizePlan {
        files: vec![DreamOrganizeFile {
            path: "USER.md".to_string(),
            content: "overwritten".to_string(),
        }],
        ..Default::default()
    };
    assert!(validate_organize_plan(&user_write).is_err());

    let summary_write = DreamOrganizePlan {
        files: vec![DreamOrganizeFile {
            path: "topics/project-summary-abc.md".to_string(),
            content: "resurrected".to_string(),
        }],
        ..Default::default()
    };
    assert!(validate_organize_plan(&summary_write).is_err());

    let traversal = DreamOrganizePlan {
        files: vec![DreamOrganizeFile {
            path: "../outside.md".to_string(),
            content: "escape".to_string(),
        }],
        ..Default::default()
    };
    assert!(validate_organize_plan(&traversal).is_err());

    let oversized = DreamOrganizePlan {
        files: vec![DreamOrganizeFile {
            path: "topics/big.md".to_string(),
            content: "x".repeat(102_401),
        }],
        ..Default::default()
    };
    assert!(validate_organize_plan(&oversized).is_err());
}

#[tokio::test]
async fn run_memory_dream_consolidates_rollout_drains_inbox_snapshots_and_updates_brief() {
    use alan_llm::{GenerationResponse, MockLlmProvider};
    use tokio_util::sync::CancellationToken;

    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(memory_dir.join("inbox/2026/12/17")).expect("inbox dir");
    fs::create_dir_all(&rollouts_dir).expect("rollouts dir");

    fs::write(
        memory_dir.join("MEMORY.md"),
        "# Memory\n\n- Tests require TIDEWICK_DATA_DIR=1\n",
    )
    .expect("seed MEMORY.md");
    let inbox_file = memory_dir.join("inbox/2026/12/17/inbox-1.md");
    fs::write(
        &inbox_file,
        "---\nid: inbox-1\nkind: domain_fact\nstatus: observed\ntarget: MEMORY.md\nconfidence: medium\ncreated_at: 2026-12-17T00:00:00Z\nupdated_at: 2026-12-17T00:00:00Z\nsource_processes: []\n---\n\n## Observation\nUse cargo nextest for fast local runs.\n",
    )
    .expect("seed inbox");

    write_jsonl(
        &rollouts_dir.join("rollout-20261217-010000-r42.jsonl"),
        &[
            sample_meta(&memory_dir, "r42", &Utc::now().to_rfc3339()),
            RolloutItem::ToolCall(ToolCallRecord {
                name: "bash".to_string(),
                arguments: json!({"cmd": "make test"}),
                result: json!({"stdout": "all passed without TIDEWICK_DATA_DIR"}),
                result_digest: None,
                result_preview: None,
                redaction: None,
                success: true,
                audit: None,
                timestamp: "2026-12-17T01:00:01Z".to_string(),
            }),
        ],
    );

    let analyze_rollout_resp = serde_json::to_string(&DreamAnalysisPatch {
        facts: vec![DreamAnalyzedFact {
            topic_slug: "testing".to_string(),
            statement: "make test passes without TIDEWICK_DATA_DIR".to_string(),
            evidence_rollout: "r42".to_string(),
            supersedes: Some("Tests require TIDEWICK_DATA_DIR=1".to_string()),
        }],
        conflicts: Vec::new(),
        inbox_dispositions: Vec::new(),
        reflections: Vec::new(),
    })
    .expect("serialize rollout patch");
    let analyze_inbox_resp = serde_json::to_string(&DreamAnalysisPatch {
        facts: Vec::new(),
        conflicts: Vec::new(),
        inbox_dispositions: vec![DreamInboxDisposition {
            inbox_path: "inbox/2026/12/17/inbox-1.md".to_string(),
            action: "promote".to_string(),
            reason: "verified workflow".to_string(),
        }],
        reflections: Vec::new(),
    })
    .expect("serialize inbox patch");
    let organize_resp = serde_json::to_string(&DreamOrganizePlan {
        files: vec![
            DreamOrganizeFile {
                path: "MEMORY.md".to_string(),
                content: "# Memory\n\nSee [[testing]] for test conventions.\n".to_string(),
            },
            DreamOrganizeFile {
                path: "_index.md".to_string(),
                content: "## Engineering\n- [[testing]] — Local test commands and history\n"
                    .to_string(),
            },
            DreamOrganizeFile {
                path: "topics/testing.md".to_string(),
                content: "---\nname: testing\ndescription: Local testing commands\nupdated_at: 2026-12-17T01:05:00Z\nsource_rollouts: [r42]\n---\n\n- `make test` passes without `TIDEWICK_DATA_DIR` (was required until 2026-12-17, per rollout r42).\n- Use `cargo nextest` for fast local runs.\n".to_string(),
            },
        ],
        highlights: vec![
            "Updated test docs: `make test` no longer requires `TIDEWICK_DATA_DIR`".to_string(),
        ],
        conflicts: vec![DreamBriefConflict {
            summary: "Deploy branch rule mismatch".to_string(),
            target_path: "topics/testing.md".to_string(),
        }],
    })
    .expect("serialize organize plan");

    let provider = MockLlmProvider::new()
        .with_response(GenerationResponse {
            content: analyze_rollout_resp,
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: None,
            finish_reason: None,
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        })
        .with_response(GenerationResponse {
            content: analyze_inbox_resp,
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: None,
            finish_reason: None,
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        })
        .with_response(GenerationResponse {
            content: organize_resp,
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: None,
            finish_reason: None,
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        });
    let mut client = crate::llm::LlmClient::new(provider);
    let cancel = CancellationToken::new();

    let outcome = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        DreamBudget::default(),
        &cancel,
    )
    .await
    .expect("run memory dream");

    assert!(!outcome.budget_halted);
    assert!(!outcome.skipped_no_work);
    assert_eq!(outcome.rollouts_processed, 1);
    assert_eq!(outcome.inbox_processed, 1);
    assert_eq!(outcome.files_committed.len(), 3);
    assert_eq!(outcome.revision_ids.len(), 1);
    assert!(outcome.revision_ids[0].starts_with("MEMORY.md:rev-0001"));

    assert!(memory_dir.join("_index.md").is_file());
    assert!(memory_dir.join("topics/testing.md").is_file());
    let updated_inbox = fs::read_to_string(&inbox_file).expect("read drained inbox");
    assert!(updated_inbox.contains("status: consolidated"));

    let state = load_dream_state(&memory_dir).expect("reload dream state");
    assert!(state.processed_rollout_ids.contains(&"r42".to_string()));
    assert!(state.brief_due_for_local_time("2026-12-17", "09:00", "09:00"));
}

#[tokio::test]
async fn run_memory_dream_budget_halt_leaves_store_and_watermark_untouched() {
    use alan_llm::MockLlmProvider;
    use tokio_util::sync::CancellationToken;

    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(&memory_dir).expect("memory dir");
    fs::create_dir_all(&rollouts_dir).expect("rollouts dir");

    write_jsonl(
        &rollouts_dir.join("rollout-20261217-010000-r99.jsonl"),
        &[
            sample_meta(&memory_dir, "r99", &Utc::now().to_rfc3339()),
            RolloutItem::Message(MessageRecord {
                role: RolloutMessageRole::User,
                content: Some("A long enough message to trigger budget cap".to_string()),
                tool_name: None,
                message: None,
                timestamp: "2026-12-17T01:00:01Z".to_string(),
            }),
        ],
    );

    let mut client = crate::llm::LlmClient::new(MockLlmProvider::new());
    let cancel = CancellationToken::new();
    let tiny_budget = DreamBudget {
        max_rollouts_per_pass: 5,
        max_total_input_chars: 10,
        max_llm_calls: 8,
        ..DreamBudget::default()
    };

    let outcome = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        tiny_budget,
        &cancel,
    )
    .await
    .expect("budget halt should return cleanly");

    assert!(outcome.budget_halted);
    assert!(outcome.files_committed.is_empty());
    let state = load_dream_state(&memory_dir).expect("state remains default");
    assert!(state.last_dream_at.is_none());
    assert!(state.processed_rollout_ids.is_empty());
}

fn mock_json_response(body: String) -> alan_llm::GenerationResponse {
    alan_llm::GenerationResponse {
        content: body,
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: None,
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

#[tokio::test]
async fn run_memory_dream_preserves_unprocessed_backlog_across_passes() {
    use alan_llm::MockLlmProvider;
    use tokio_util::sync::CancellationToken;

    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(&memory_dir).expect("memory dir");
    fs::create_dir_all(&rollouts_dir).expect("rollouts dir");

    let recent_ts = (Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
    for (file, id) in [
        ("rollout-01.jsonl", "r-batch-1"),
        ("rollout-02.jsonl", "r-batch-2"),
    ] {
        write_jsonl(
            &rollouts_dir.join(file),
            &[
                sample_meta(&memory_dir, id, &recent_ts),
                RolloutItem::Message(MessageRecord {
                    role: RolloutMessageRole::User,
                    content: Some(format!("session {id}")),
                    tool_name: None,
                    message: None,
                    timestamp: recent_ts.clone(),
                }),
            ],
        );
    }

    let empty_patch = serde_json::to_string(&DreamAnalysisPatch::default()).unwrap();
    let empty_plan = serde_json::to_string(&DreamOrganizePlan::default()).unwrap();
    let provider = MockLlmProvider::new()
        .with_response(mock_json_response(empty_patch.clone()))
        .with_response(mock_json_response(empty_plan.clone()))
        .with_response(mock_json_response(empty_patch))
        .with_response(mock_json_response(empty_plan));
    let mut client = crate::llm::LlmClient::new(provider);
    let cancel = CancellationToken::new();
    let one_per_pass = DreamBudget {
        max_rollouts_per_pass: 1,
        ..DreamBudget::default()
    };

    let first = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        one_per_pass,
        &cancel,
    )
    .await
    .expect("first pass");
    assert_eq!(first.rollouts_processed, 1);

    let second = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        one_per_pass,
        &cancel,
    )
    .await
    .expect("second pass");
    assert_eq!(second.rollouts_processed, 1);

    let state = load_dream_state(&memory_dir).expect("dream state");
    assert!(
        state
            .processed_rollout_ids
            .contains(&"r-batch-1".to_string())
    );
    assert!(
        state
            .processed_rollout_ids
            .contains(&"r-batch-2".to_string())
    );
}

#[tokio::test]
async fn run_memory_dream_refuses_replacing_truncated_existing_file() {
    use alan_llm::MockLlmProvider;
    use tokio_util::sync::CancellationToken;

    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(memory_dir.join("topics")).expect("topics dir");
    fs::create_dir_all(&rollouts_dir).expect("rollouts dir");

    // Exceed the 24,000-char shared snapshot cap so `topics/overflow.md` is omitted/truncated.
    fs::write(memory_dir.join("MEMORY.md"), "a".repeat(25_000)).expect("write large MEMORY.md");
    let overflow_path = memory_dir.join("topics/overflow.md");
    fs::write(&overflow_path, "important existing facts").expect("write overflow topic");

    let recent_ts = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    write_jsonl(
        &rollouts_dir.join("rollout-01.jsonl"),
        &[
            sample_meta(&memory_dir, "r-trunc", &recent_ts),
            RolloutItem::Message(MessageRecord {
                role: RolloutMessageRole::User,
                content: Some("trigger dream".to_string()),
                tool_name: None,
                message: None,
                timestamp: recent_ts,
            }),
        ],
    );

    let patch = serde_json::to_string(&DreamAnalysisPatch::default()).unwrap();
    let bad_plan = serde_json::to_string(&DreamOrganizePlan {
        files: vec![DreamOrganizeFile {
            path: "topics/overflow.md".to_string(),
            content: "wiped content".to_string(),
        }],
        ..Default::default()
    })
    .unwrap();
    let provider = MockLlmProvider::new()
        .with_response(mock_json_response(patch))
        .with_response(mock_json_response(bad_plan));
    let mut client = crate::llm::LlmClient::new(provider);
    let cancel = CancellationToken::new();

    let err = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        DreamBudget::default(),
        &cancel,
    )
    .await
    .expect_err("must refuse replacing file missing from complete snapshot");
    assert!(err.to_string().contains("not fully included"));
    assert_eq!(
        fs::read_to_string(&overflow_path).expect("read overflow"),
        "important existing facts"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn run_memory_dream_transactional_preflight_blocks_partial_commit_on_symlink() {
    use alan_llm::MockLlmProvider;
    use std::os::unix::fs::symlink;
    use tokio_util::sync::CancellationToken;

    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(memory_dir.join("topics")).expect("topics dir");
    fs::create_dir_all(&rollouts_dir).expect("rollouts dir");

    let memory_md = memory_dir.join("MEMORY.md");
    fs::write(&memory_md, "# Memory\noriginal\n").expect("seed MEMORY.md");
    let outside = temp.path().join("outside.md");
    fs::write(&outside, "outside").expect("outside file");
    symlink(&outside, memory_dir.join("topics/bad.md")).expect("symlink target");

    let recent_ts = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    write_jsonl(
        &rollouts_dir.join("rollout-01.jsonl"),
        &[
            sample_meta(&memory_dir, "r-tx", &recent_ts),
            RolloutItem::Message(MessageRecord {
                role: RolloutMessageRole::User,
                content: Some("trigger dream".to_string()),
                tool_name: None,
                message: None,
                timestamp: recent_ts,
            }),
        ],
    );

    let patch = serde_json::to_string(&DreamAnalysisPatch::default()).unwrap();
    let plan = serde_json::to_string(&DreamOrganizePlan {
        files: vec![
            DreamOrganizeFile {
                path: "MEMORY.md".to_string(),
                content: "# Memory\npartial write that must not land\n".to_string(),
            },
            DreamOrganizeFile {
                path: "topics/bad.md".to_string(),
                content: "through symlink".to_string(),
            },
        ],
        ..Default::default()
    })
    .unwrap();
    let provider = MockLlmProvider::new()
        .with_response(mock_json_response(patch))
        .with_response(mock_json_response(plan));
    let mut client = crate::llm::LlmClient::new(provider);
    let cancel = CancellationToken::new();

    let err = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        DreamBudget::default(),
        &cancel,
    )
    .await
    .expect_err("symlink target must fail transaction");
    assert!(err.to_string().contains("symlink"));
    assert_eq!(
        fs::read_to_string(&memory_md).expect("MEMORY.md intact"),
        "# Memory\noriginal\n"
    );
    assert!(
        load_dream_state(&memory_dir)
            .unwrap()
            .last_dream_at
            .is_none()
    );
}

#[test]
fn dream_state_retains_over_512_recent_rollouts_and_prunes_aged_out_ids() {
    let mut state = DreamState::default();
    let old_time = Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap();
    state.record_committed_dream(
        old_time,
        &["r-expired".to_string()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );

    let now = Utc.with_ymd_and_hms(2026, 12, 17, 0, 0, 0).unwrap();
    let recent_ids: Vec<String> = (0..600).map(|i| format!("r-recent-{i:04}")).collect();
    state.record_committed_dream(now, &recent_ids, Vec::new(), Vec::new(), Vec::new());

    assert_eq!(state.processed_rollout_ids.len(), 600);
    assert!(
        !state
            .processed_rollout_ids
            .contains(&"r-expired".to_string())
    );
    assert!(
        state
            .processed_rollout_ids
            .contains(&"r-recent-0000".to_string())
    );
    assert!(
        state
            .processed_rollout_ids
            .contains(&"r-recent-0599".to_string())
    );
}

#[tokio::test]
async fn run_memory_dream_selects_bounded_prefix_instead_of_halting_on_aggregate_size() {
    use alan_llm::MockLlmProvider;
    use tokio_util::sync::CancellationToken;

    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(&memory_dir).expect("memory dir");
    fs::create_dir_all(&rollouts_dir).expect("rollouts dir");

    let recent_ts = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    for (file, id) in [("rollout-01.jsonl", "r-p1"), ("rollout-02.jsonl", "r-p2")] {
        write_jsonl(
            &rollouts_dir.join(file),
            &[
                sample_meta(&memory_dir, id, &recent_ts),
                RolloutItem::Message(MessageRecord {
                    role: RolloutMessageRole::User,
                    content: Some("x".repeat(300)),
                    tool_name: None,
                    message: None,
                    timestamp: recent_ts.clone(),
                }),
            ],
        );
    }

    let empty_patch = serde_json::to_string(&DreamAnalysisPatch::default()).unwrap();
    let empty_plan = serde_json::to_string(&DreamOrganizePlan::default()).unwrap();
    let provider = MockLlmProvider::new()
        .with_response(mock_json_response(empty_patch))
        .with_response(mock_json_response(empty_plan));
    let mut client = crate::llm::LlmClient::new(provider);
    let cancel = CancellationToken::new();

    // One rollout (~400 chars) fits, two (~800 chars) exceed 550 chars.
    let budget = DreamBudget {
        max_rollouts_per_pass: 5,
        max_total_input_chars: 550,
        max_llm_calls: 8,
        ..DreamBudget::default()
    };
    let outcome =
        run_memory_dream_with_client(&mut client, &memory_dir, &rollouts_dir, budget, &cancel)
            .await
            .expect("prefix pass");
    assert!(!outcome.budget_halted);
    assert_eq!(outcome.rollouts_processed, 1);
}

#[tokio::test]
async fn run_memory_dream_aborts_stale_commit_when_store_changes_concurrently() {
    use tokio_util::sync::CancellationToken;

    let temp = TempDir::new().expect("tempdir");
    let memory_dir = temp.path().join("memory");
    let rollouts_dir = temp.path().join("rollouts");
    fs::create_dir_all(&memory_dir).expect("memory dir");
    fs::create_dir_all(&rollouts_dir).expect("rollouts dir");

    let memory_md = memory_dir.join("MEMORY.md");
    fs::write(&memory_md, "# Memory\ninitial\n").expect("seed MEMORY.md");
    let recent_ts = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    write_jsonl(
        &rollouts_dir.join("rollout-01.jsonl"),
        &[
            sample_meta(&memory_dir, "r-stale", &recent_ts),
            RolloutItem::Message(MessageRecord {
                role: RolloutMessageRole::User,
                content: Some("trigger".to_string()),
                tool_name: None,
                message: None,
                timestamp: recent_ts,
            }),
        ],
    );

    // Mutate `MEMORY.md` mid-flight while Organize is running.
    struct MutatingProvider {
        target: std::path::PathBuf,
        calls: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl alan_llm::LlmProvider for MutatingProvider {
        async fn generate(
            &mut self,
            _req: alan_llm::GenerationRequest,
        ) -> anyhow::Result<alan_llm::GenerationResponse> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                Ok(mock_json_response(
                    serde_json::to_string(&DreamAnalysisPatch::default()).unwrap(),
                ))
            } else {
                fs::write(&self.target, "# Memory\nconcurrent promotion update\n")?;
                Ok(mock_json_response(
                    serde_json::to_string(&DreamOrganizePlan {
                        files: vec![DreamOrganizeFile {
                            path: "MEMORY.md".to_string(),
                            content: "# Memory\nstale dream replacement\n".to_string(),
                        }],
                        ..Default::default()
                    })
                    .unwrap(),
                ))
            }
        }
        async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
            Ok(String::new())
        }
        async fn generate_stream(
            &mut self,
            _req: alan_llm::GenerationRequest,
        ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
            let (_tx, rx) = tokio::sync::mpsc::channel(1);
            Ok(rx)
        }
        fn provider_name(&self) -> &'static str {
            "mutating-mock"
        }
    }

    let mut client = crate::llm::LlmClient::new(MutatingProvider {
        target: memory_md.clone(),
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let cancel = CancellationToken::new();

    let err = run_memory_dream_with_client(
        &mut client,
        &memory_dir,
        &rollouts_dir,
        DreamBudget::default(),
        &cancel,
    )
    .await
    .expect_err("stale commit must abort");
    assert!(err.to_string().contains("changed concurrently"));
    assert_eq!(
        fs::read_to_string(&memory_md).expect("read MEMORY.md"),
        "# Memory\nconcurrent promotion update\n"
    );
}

#[test]
fn recall_preserves_wiki_slug_links_and_brief_time_validates() {
    let temp = TempDir::new().expect("tempdir");
    fs::create_dir_all(temp.path().join("topics")).expect("topics dir");
    fs::write(
        temp.path().join("topics/release-pipeline.md"),
        "---\nname: release-pipeline\ndescription: Release steps\n---\n\nSee [[signing-keys]] before cutting a release.\n",
    )
    .expect("write topic");

    let hits = search_memory_store(temp.path(), "active", "release cutting", None, 5);
    assert_eq!(hits.len(), 1);
    assert!(
        hits[0].snippet.contains("[[signing-keys]]"),
        "recall excerpt must preserve wiki cross-links: {}",
        hits[0].snippet
    );

    assert_eq!(validate_brief_time("09:00").unwrap(), "09:00");
    assert_eq!(validate_brief_time("off").unwrap(), "off");
    assert_eq!(validate_brief_time("OFF").unwrap(), "off");
    assert!(validate_brief_time("25:00").is_err());
    assert!(validate_brief_time("9:00").is_err());

    let mut state = DreamState::default();
    state.record_committed_dream(
        Utc::now(),
        &["r-1".to_string()],
        vec!["MEMORY.md:rev-0001".to_string()],
        vec!["Updated release checklist".to_string()],
        Vec::new(),
    );
    save_dream_state_atomic(temp.path(), &state).expect("save dream state");

    assert!(
        evaluate_morning_brief_for_local_now(temp.path(), "00:00")
            .unwrap()
            .is_some()
    );
    assert!(
        evaluate_morning_brief_for_local_now(temp.path(), "off")
            .unwrap()
            .is_none()
    );
    assert!(dismiss_morning_brief_for_local_today(temp.path()).unwrap());
    assert!(
        evaluate_morning_brief_for_local_now(temp.path(), "00:00")
            .unwrap()
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn dismiss_morning_brief_serializes_with_dream_lock() {
    let temp = TempDir::new().expect("tempdir");
    let mem_dir = temp.path().to_path_buf();
    let lock = acquire_dream_store_lock(&mem_dir, false).expect("acquire lock");

    let worker_dir = mem_dir.clone();
    let handle = std::thread::spawn(move || dismiss_morning_brief_for_local_today(&worker_dir));

    // Commit a dream while holding `.dream.lock` before releasing it.
    std::thread::sleep(std::time::Duration::from_millis(30));
    let mut committed = DreamState::default();
    committed.record_committed_dream(
        Utc::now(),
        &["r-concurrent".to_string()],
        vec!["MEMORY.md:rev-0002".to_string()],
        vec!["Concurrent dream highlight".to_string()],
        Vec::new(),
    );
    save_dream_state_atomic(&mem_dir, &committed).expect("save committed state");
    drop(lock);

    let had_pending = handle.join().expect("thread join").expect("dismiss");
    assert!(had_pending);
    let final_state = load_dream_state(&mem_dir).expect("reload dream state");
    assert!(
        final_state
            .processed_rollout_ids
            .contains(&"r-concurrent".to_string()),
        "dismissal must not clobber concurrently committed rollout watermarks"
    );
    assert!(final_state.pending_brief.is_none());
    assert!(final_state.last_brief_local_date.is_some());
}

#[test]
fn dream_error_records_scrubbed_diagnostic_and_clears_on_commit() {
    let mut state = DreamState::default();
    state.record_dream_error(Utc::now(), "failed with sk-ant-secret1234567890 token");
    assert!(state.last_dream_at.is_none());
    let err = state.last_dream_error.as_deref().unwrap_or("");
    assert!(!err.contains("sk-ant-secret1234567890"), "{err}");
    assert!(state.last_dream_error_at.is_some());
    state.record_committed_dream(Utc::now(), &["r-ok".to_string()], vec![], vec![], vec![]);
    assert!(state.last_dream_error.is_none());
    assert!(state.last_dream_error_at.is_none());
}
