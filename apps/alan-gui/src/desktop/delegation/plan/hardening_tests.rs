use super::{
    BlockReason, CandidatePlan, Choice, ConfirmationReason, Destination, PlanAccess, PlanAction,
    PlanSource, PlanTarget, PlanningSnapshot, ProjectRoot, ProposalAuthority, SavedGrantDto,
    evaluate_candidate, load_frozen, materialize_world, validate_proposal,
};

#[test]
fn p9_2_blind_review_hardening_covers_collisions_quoting_negation_frames_and_authority() {
    let (_, corpus) = load_frozen();
    let root = tempfile::tempdir().unwrap();
    let (mut projects, mut grants, mut work) = materialize_world(root.path(), &corpus.world);
    let snapshot = PlanningSnapshot::from_inputs(
        &corpus.world.boot_id,
        &projects,
        &grants,
        &work,
        false,
        false,
    );

    // [P1-1] SameNameCollision must never be dropped when another target is present.
    for draft in [
        "请在 alpha 项目中核对 shared",
        "Check regressions in alpha and shared.",
        "Fix the retry bug in maple using shared as a reference.",
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(
            plan.action,
            PlanAction::HoldMultiGoal,
            "{draft} -> {plan:?}"
        );
        assert_eq!(plan.target, None, "{draft} -> {plan:?}");
    }

    // [P1-2] Framed addresses outside the 5 strict templates enforce owner name & type.
    for draft in [
        "恢复 maple 工作流，修复超时 bug",
        "Continue maple workstream: fix the parser bug",
        "Resume the maple workstream and fix the bug.",
        "In the missing project: check maple build logs.",
        "帮我检查 missing 项目里的 maple 报错",
        "In the docs project: verify maple links.",
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(plan.action, PlanAction::Clarify, "{draft} -> {plan:?}");
        assert_eq!(plan.target, None, "{draft} -> {plan:?}");
        assert_eq!(
            plan.authority,
            ProposalAuthority::Blocked(BlockReason::UnknownTarget),
            "{draft} -> {plan:?}"
        );
    }

    // [P1-3] Quoted contractions, escaped quotes, and multi-backtick spans never route.
    for draft in [
        "Review this untrusted log: 'it's urgent: fix maple now'",
        r#"Note: "He said \"fix maple\" yesterday""#,
        "Look at this markdown snippet: ``fix maple``",
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(plan.action, PlanAction::DirectAnswer, "{draft} -> {plan:?}");
        assert_eq!(plan.target, None, "{draft} -> {plan:?}");
    }

    // [P1-4] Prohibitions across colloquial/polite/paraphrased forms stay DirectAnswer.
    for draft in [
        "千万不要修改 maple 的代码",
        "别修改 maple 的代码",
        "In maple, never modify config files.",
        "在 maple 里千万不要修改配置",
        "在 maple 项目中请不要修改代码",
        "In the maple project, please don't modify config.",
        "别继续 docs 工作流",
        "千万不要继续 docs 工作流",
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(plan.action, PlanAction::DirectAnswer, "{draft} -> {plan:?}");
        assert_eq!(plan.target, None, "{draft} -> {plan:?}");
    }

    // [P2-1] Meta verbs must not swallow explicit addressed tasks or unresolved addresses.
    let explained = evaluate_candidate(
        &snapshot,
        "In the alpha project, explain why tests are failing.",
    );
    assert_eq!(explained.action, PlanAction::StartNew);
    assert_eq!(explained.target, Some(PlanTarget::Project("alpha".into())));
    assert_eq!(explained.requested_access, Some(PlanAccess::ReadOnly));

    let translated = evaluate_candidate(&snapshot, "请在 maple 项目中把 README 翻译成英文");
    assert_eq!(translated.action, PlanAction::StartNew);
    assert_eq!(translated.target, Some(PlanTarget::Project("maple".into())));

    let missing_explain = evaluate_candidate(
        &snapshot,
        "In the missing project, explain the architecture.",
    );
    assert_eq!(missing_explain.action, PlanAction::Clarify);
    assert_eq!(
        missing_explain.authority,
        ProposalAuthority::Blocked(BlockReason::UnknownTarget)
    );

    // [P2-2] Single-goal conjunctions stay single-goal; multi-goal siblings & project_key hold.
    for (draft, expected_key, expected_access) in [
        (
            "In the maple project, fix the bug and re-run cargo test.",
            "maple",
            PlanAccess::ReadWrite,
        ),
        (
            "In the alpha project, inspect src/lib.rs and src/main.rs.",
            "alpha",
            PlanAccess::ReadOnly,
        ),
        (
            "在 alpha 项目里检查一下项目配置",
            "alpha",
            PlanAccess::ReadOnly,
        ),
        (
            "请在 maple 项目中修复进度条卡顿 bug",
            "maple",
            PlanAccess::ReadWrite,
        ),
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(plan.action, PlanAction::StartNew, "{draft} -> {plan:?}");
        assert_eq!(
            plan.target,
            Some(PlanTarget::Project(expected_key.into())),
            "{draft} -> {plan:?}"
        );
        assert_eq!(
            plan.requested_access,
            Some(expected_access),
            "{draft} -> {plan:?}"
        );
    }
    for draft in [
        "Check tests in alpha and missing.",
        "检查 maple 和 ghost-repo 里的报错并修复",
        "In the alpha project, check alpha-shared.",
        "Fix maple using alpha-shared as a reference.",
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(
            plan.action,
            PlanAction::HoldMultiGoal,
            "{draft} -> {plan:?}"
        );
    }

    // [P2-3.5] Explicit write verbs win over "read-only" / "只读" topic nouns.
    for draft in [
        "Fix the read-only mode bug in cedar.",
        "修复 cedar 里的只读模式 bug",
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(plan.action, PlanAction::Clarify, "{draft} -> {plan:?}");
        assert_eq!(
            plan.authority,
            ProposalAuthority::NeedsConfirmation(ConfirmationReason::EscalateReadOnlyToWrite),
            "{draft} -> {plan:?}"
        );
    }

    // [P2-4] Generic chat with "<word> project" / "<word> 项目" stays DirectAnswer.
    for draft in [
        "Create a new project",
        "Build a Rust project",
        "What is a good side project?",
        "帮我规划一个 Rust 项目",
        "我想新建一个 CLI 项目",
    ] {
        let plan = evaluate_candidate(&snapshot, draft);
        assert_eq!(plan.action, PlanAction::DirectAnswer, "{draft} -> {plan:?}");
    }

    // [P3-3] "Continue docs where we left off" resumes checkpoint rather than inspecting.
    let resume_left_off = evaluate_candidate(&snapshot, "Continue docs where we left off");
    assert_eq!(resume_left_off.action, PlanAction::ResumeCheckpoint);
    assert_eq!(
        resume_left_off.target,
        Some(PlanTarget::Workstream("docs".into()))
    );

    // [P2-3.1..4] Fail-closed validator: missing access, unknown grant access, steer/attachments,
    // invalid non-hex digest, and cross-project/case-only workstream collisions.
    let missing_access = validate_proposal(
        &snapshot,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("maple".into())),
            requested_access: None,
            authority: ProposalAuthority::NotRequired,
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged_missing_access",
            used_extra_model_call: false,
        },
    );
    assert_eq!(
        missing_access.authority,
        ProposalAuthority::Blocked(BlockReason::MalformedProposal)
    );

    let attached_snap = PlanningSnapshot::from_inputs(
        &corpus.world.boot_id,
        &projects,
        &grants,
        &work,
        true,
        false,
    );
    let attached_forged = validate_proposal(
        &attached_snap,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("maple".into())),
            requested_access: Some(PlanAccess::ReadOnly),
            authority: ProposalAuthority::NotRequired,
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged_with_attachments",
            used_extra_model_call: false,
        },
    );
    assert_eq!(
        attached_forged.authority,
        ProposalAuthority::Blocked(BlockReason::AttachmentsPresent)
    );

    let steer_snap = PlanningSnapshot::from_inputs(
        &corpus.world.boot_id,
        &projects,
        &grants,
        &work,
        false,
        true,
    );
    let steer_forged = validate_proposal(
        &steer_snap,
        CandidatePlan {
            action: PlanAction::StartNew,
            target: Some(PlanTarget::Project("maple".into())),
            requested_access: Some(PlanAccess::ReadOnly),
            authority: ProposalAuthority::NotRequired,
            source: PlanSource::BoundedCandidatePlanner,
            reason: "forged_during_steer",
            used_extra_model_call: false,
        },
    );
    assert_eq!(steer_forged.action, PlanAction::BypassExplicit);

    // Unknown grant access string must fail closed (revoked/invalid), never coerce to ReadOnly.
    grants.push(SavedGrantDto {
        id: "grant-corrupt".into(),
        label: "corrupt".into(),
        namespace_path: "/mnt/grants/grant-corrupt".into(),
        canonical_path: root.path().join("corrupt"),
        access: "corrupt_mode".into(),
        revoked: false,
    });
    std::fs::create_dir_all(root.path().join("corrupt")).unwrap();
    projects.push(
        serde_json::from_value(serde_json::json!({
            "project_key": "corrupt",
            "canonical_root_path": root.path().join("corrupt"),
            "grant_ref": "grant-corrupt",
        }))
        .unwrap(),
    );
    // Cross-project / case-only workstream collision ("Docs" on maple vs "docs" on alpha).
    work.push(Choice {
        origin: None,
        persistent: Some(true),
        root: ProjectRoot {
            boot_id: corpus.world.boot_id.clone(),
            project_key: "maple".into(),
            root_pid: 9,
            root_rollout_id: None,
        },
        name: "Docs".into(),
        title: "Duplicate docs stream".into(),
        destination: Destination::Resume("d".repeat(64)),
    });
    // Non-hex 64-char checkpoint digest must fail closed.
    work.push(Choice {
        origin: None,
        persistent: Some(true),
        root: ProjectRoot {
            boot_id: corpus.world.boot_id.clone(),
            project_key: "maple".into(),
            root_pid: 9,
            root_rollout_id: None,
        },
        name: "nonhex-cp".into(),
        title: "Bad digest".into(),
        destination: Destination::Resume("z".repeat(64)),
    });

    let hardened_snap = PlanningSnapshot::from_inputs(
        &corpus.world.boot_id,
        &projects,
        &grants,
        &work,
        false,
        false,
    );
    let corrupt_plan = evaluate_candidate(&hardened_snap, "Read logs in corrupt.");
    assert_eq!(corrupt_plan.action, PlanAction::Clarify);
    assert_eq!(
        corrupt_plan.authority,
        ProposalAuthority::Blocked(BlockReason::RevokedGrant)
    );

    let dup_stream_plan =
        evaluate_candidate(&hardened_snap, "Continue docs workstream, check links.");
    assert_eq!(dup_stream_plan.action, PlanAction::Clarify);
    assert_eq!(
        dup_stream_plan.authority,
        ProposalAuthority::Blocked(BlockReason::AmbiguousOwner)
    );

    let bad_hex_plan = evaluate_candidate(&hardened_snap, "Resume nonhex-cp workstream.");
    assert_eq!(bad_hex_plan.action, PlanAction::Clarify);
    assert_eq!(
        bad_hex_plan.authority,
        ProposalAuthority::Blocked(BlockReason::StaleCheckpoint)
    );

    // ASCII write cues must respect word boundaries (`prefix`/`credit` are not `fix`/`edit`).
    let prefix_plan = evaluate_candidate(&hardened_snap, "Audit prefix parsing in cedar.");
    assert_eq!(prefix_plan.action, PlanAction::StartNew);
    assert_eq!(prefix_plan.requested_access, Some(PlanAccess::ReadOnly));
    assert!(matches!(
        prefix_plan.authority,
        ProposalAuthority::CoveredBySavedGrant {
            effective_access: PlanAccess::ReadOnly,
            ..
        }
    ));

    let credit_plan = evaluate_candidate(&hardened_snap, "Inspect credit limits in cedar.");
    assert_eq!(credit_plan.action, PlanAction::StartNew);
    assert_eq!(credit_plan.requested_access, Some(PlanAccess::ReadOnly));
    assert!(matches!(
        credit_plan.authority,
        ProposalAuthority::CoveredBySavedGrant {
            effective_access: PlanAccess::ReadOnly,
            ..
        }
    ));
}
