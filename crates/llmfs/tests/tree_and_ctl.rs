#![allow(clippy::expect_used, reason = "integration test helpers")]
//! `/mnt/llm` tree layout, control files, and event stream contracts (ADR-0065 §3).

use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
use alan_llm::mock::MockLlmProvider;
use alan_llmfs::{Candidate, LlmFs, PoolRules, PoolStrategy};

async fn read_all(fs: &LlmFs, path: &[&str], fid: Fid) -> Vec<u8> {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await.expect("walk");
    fs.open(fid, OpenMode::Read).await.expect("open");
    let bytes = fs.read(fid, 0, 65536).await.expect("read");
    fs.clunk(fid).await.expect("clunk");
    bytes
}

async fn read_json(fs: &LlmFs, path: &[&str], fid: Fid) -> serde_json::Value {
    serde_json::from_slice(&read_all(fs, path, fid).await).expect("json")
}

async fn write_ctl(fs: &LlmFs, path: &[&str], fid: Fid, body: &[u8]) -> Result<(), ErrorCode> {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await?;
    fs.open(fid, OpenMode::Write).await?;
    fs.write(fid, 0, body).await?;
    fs.clunk(fid).await
}

fn account_fs() -> LlmFs {
    let fs = LlmFs::new();
    fs.register_account(
        "acc1",
        Some(alan_llm::routing::ProviderPreset::OpenAi),
        Some(alan_llm::routing::ProtocolDriver::OpenAiResponses),
        Some("https://api.openai.com/v1".to_string()),
        Some("cred-ref-1".to_string()),
        vec![("gpt-5.4".to_string(), Box::new(MockLlmProvider::new()))],
    );
    fs
}

#[tokio::test]
async fn root_lists_the_canonical_tree() {
    let fs = account_fs();
    let root = String::from_utf8(read_all(&fs, &[], Fid::new(1)).await).unwrap();
    for entry in ["drivers", "accounts", "pools", "events", "ctl"] {
        assert!(
            root.lines().any(|line| line == entry),
            "root lists {entry}: {root:?}"
        );
    }
}

#[tokio::test]
async fn drivers_are_introspect_only() {
    let fs = account_fs();
    let drivers = String::from_utf8(read_all(&fs, &["drivers"], Fid::new(1)).await).unwrap();
    assert!(drivers.lines().any(|line| line == "openai_responses"));
    assert!(drivers.lines().any(|line| line == "decisions_native"));

    let listing =
        String::from_utf8(read_all(&fs, &["drivers", "openai_responses"], Fid::new(2)).await)
            .unwrap();
    assert_eq!(
        listing.lines().collect::<Vec<_>>(),
        vec!["capabilities", "status"]
    );

    let status = read_json(&fs, &["drivers", "openai_responses", "status"], Fid::new(3)).await;
    assert_eq!(status["callable"], false);

    assert_eq!(
        fs.walk(
            Fid::ROOT,
            Fid::new(4),
            &["drivers".into(), "openai_responses".into(), "clone".into()],
        )
        .await,
        Err(ErrorCode::NotFound),
        "a driver cannot start a Generation"
    );
}

#[tokio::test]
async fn account_exposes_info_models_quota_cooldown_ctl_and_call() {
    let fs = account_fs();
    let listing =
        String::from_utf8(read_all(&fs, &["accounts", "acc1"], Fid::new(1)).await).unwrap();
    for entry in ["info", "models", "quota", "cooldown", "ctl", "call"] {
        assert!(
            listing.lines().any(|line| line == entry),
            "account lists {entry}: {listing:?}"
        );
    }

    let call =
        String::from_utf8(read_all(&fs, &["accounts", "acc1", "call"], Fid::new(2)).await).unwrap();
    assert_eq!(call.trim(), "gpt-5.4");

    let callable = String::from_utf8(
        read_all(&fs, &["accounts", "acc1", "call", "gpt-5.4"], Fid::new(3)).await,
    )
    .unwrap();
    for entry in ["clone", "evaluate", "decide", "capabilities", "meter"] {
        assert!(
            callable.lines().any(|line| line == entry),
            "callable lists {entry}: {callable:?}"
        );
    }
}

#[tokio::test]
async fn account_info_never_exposes_secret_material() {
    let fs = account_fs();
    let info = read_json(&fs, &["accounts", "acc1", "info"], Fid::new(1)).await;
    assert_eq!(info["account"], "acc1");
    assert_eq!(info["preset"], "openai");
    assert_eq!(info["driver"], "openai_responses");
    assert_eq!(info["enabled"], true);
    // Only the opaque reference appears; no secret bytes.
    assert_eq!(info["credential_ref"], "cred-ref-1");
    let text = info.to_string();
    for forbidden in ["api_key", "secret", "token", "bearer"] {
        assert!(
            !text.contains(forbidden),
            "info must not expose {forbidden}: {text}"
        );
    }
}

#[tokio::test]
async fn account_quota_is_honestly_unknown_without_a_probe() {
    let fs = account_fs();
    let quota = read_json(&fs, &["accounts", "acc1", "quota"], Fid::new(1)).await;
    assert_eq!(quota["quota"]["availability"], "unknown");
    assert_eq!(quota["quota"]["balance"]["kind"], "unknown");
    assert_eq!(quota["quota"]["windows"], serde_json::json!([]));
}

#[tokio::test]
async fn account_ctl_disable_enable_and_clear_cooldown() {
    let fs = account_fs();
    write_ctl(&fs, &["accounts", "acc1", "ctl"], Fid::new(1), b"disable\n")
        .await
        .unwrap();
    let info = read_json(&fs, &["accounts", "acc1", "info"], Fid::new(2)).await;
    assert_eq!(info["enabled"], false);

    write_ctl(&fs, &["accounts", "acc1", "ctl"], Fid::new(3), b"enable\n")
        .await
        .unwrap();
    let info = read_json(&fs, &["accounts", "acc1", "info"], Fid::new(4)).await;
    assert_eq!(info["enabled"], true);

    fs.record_cooldown(
        "acc1",
        alan_llm::ProviderFailureKind::RateLimited,
        std::time::Duration::from_secs(60),
        "429",
    );
    let cooldown = read_json(&fs, &["accounts", "acc1", "cooldown"], Fid::new(5)).await;
    assert_eq!(cooldown["cooldown"]["active"], true);

    write_ctl(
        &fs,
        &["accounts", "acc1", "ctl"],
        Fid::new(6),
        b"clear-cooldown\n",
    )
    .await
    .unwrap();
    let cooldown = read_json(&fs, &["accounts", "acc1", "cooldown"], Fid::new(7)).await;
    assert_eq!(cooldown["cooldown"]["active"], false);
}

#[tokio::test]
async fn unknown_ctl_commands_are_rejected() {
    let fs = account_fs();
    assert_eq!(
        write_ctl(&fs, &["accounts", "acc1", "ctl"], Fid::new(1), b"bogus\n").await,
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(
        write_ctl(&fs, &["ctl"], Fid::new(2), b"bogus\n").await,
        Err(ErrorCode::BadRequest)
    );
}

#[tokio::test]
async fn root_ctl_accepts_reload_and_refresh_all_quotas() {
    let fs = account_fs();
    write_ctl(&fs, &["ctl"], Fid::new(1), b"reload\n")
        .await
        .unwrap();
    write_ctl(&fs, &["ctl"], Fid::new(2), b"refresh-all-quotas\n")
        .await
        .unwrap();
}

#[tokio::test]
async fn events_stream_records_control_writes() {
    let fs = account_fs();
    write_ctl(&fs, &["ctl"], Fid::new(1), b"reload\n")
        .await
        .unwrap();

    let events = read_all(&fs, &["events"], Fid::new(2)).await;
    let text = String::from_utf8(events).unwrap();
    let record: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(record["kind"], "control");
    assert_eq!(record["reason"], "reload");
}

#[tokio::test]
async fn pool_exposes_rules_status_affinity_ctl_and_callable_surface() {
    let fs = account_fs();
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![Candidate::new("acc1", "gpt-5.4")],
        ),
    );
    let listing =
        String::from_utf8(read_all(&fs, &["pools", "coding"], Fid::new(1)).await).unwrap();
    for entry in [
        "rules",
        "status",
        "affinity",
        "ctl",
        "clone",
        "evaluate",
        "decide",
        "capabilities",
        "meter",
    ] {
        assert!(
            listing.lines().any(|line| line == entry),
            "pool lists {entry}: {listing:?}"
        );
    }

    let rules = read_json(&fs, &["pools", "coding", "rules"], Fid::new(2)).await;
    assert_eq!(rules["strategy"], "ordered");
    assert_eq!(rules["cross_model_fallback"], false);
    assert_eq!(rules["candidates"][0]["account"], "acc1");
}

#[tokio::test]
async fn pool_ctl_pin_and_unpin_and_clear_affinity() {
    let fs = account_fs();
    fs.register_account(
        "acc2",
        None,
        None,
        None,
        None,
        vec![("gpt-5.4".to_string(), Box::new(MockLlmProvider::new()))],
    );
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![
                Candidate::new("acc1", "gpt-5.4"),
                Candidate::new("acc2", "gpt-5.4"),
            ],
        ),
    );

    write_ctl(&fs, &["pools", "coding", "ctl"], Fid::new(1), b"pin acc2\n")
        .await
        .unwrap();
    let affinity = read_json(&fs, &["pools", "coding", "affinity"], Fid::new(2)).await;
    assert_eq!(affinity["pin"], "acc2");

    let status = read_json(&fs, &["pools", "coding", "status"], Fid::new(3)).await;
    assert_eq!(status["order"][0]["account"], "acc2");

    write_ctl(&fs, &["pools", "coding", "ctl"], Fid::new(4), b"unpin\n")
        .await
        .unwrap();
    let affinity = read_json(&fs, &["pools", "coding", "affinity"], Fid::new(5)).await;
    assert!(affinity["pin"].is_null());

    write_ctl(
        &fs,
        &["pools", "coding", "ctl"],
        Fid::new(6),
        b"clear-affinity\n",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn pinning_an_unknown_account_is_rejected() {
    let fs = account_fs();
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![Candidate::new("acc1", "gpt-5.4")],
        ),
    );
    assert_eq!(
        write_ctl(
            &fs,
            &["pools", "coding", "ctl"],
            Fid::new(1),
            b"pin ghost\n"
        )
        .await,
        Err(ErrorCode::NotFound)
    );
}

#[tokio::test]
async fn pool_status_reports_disabled_and_cooling_exclusions() {
    let fs = account_fs();
    fs.register_account(
        "acc2",
        None,
        None,
        None,
        None,
        vec![("gpt-5.4".to_string(), Box::new(MockLlmProvider::new()))],
    );
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![
                Candidate::new("acc1", "gpt-5.4"),
                Candidate::new("acc2", "gpt-5.4"),
            ],
        ),
    );
    write_ctl(&fs, &["accounts", "acc2", "ctl"], Fid::new(1), b"disable\n")
        .await
        .unwrap();
    fs.record_cooldown(
        "acc1",
        alan_llm::ProviderFailureKind::RateLimited,
        std::time::Duration::from_secs(60),
        "429",
    );

    let status = read_json(&fs, &["pools", "coding", "status"], Fid::new(2)).await;
    assert_eq!(status["order"], serde_json::json!([]));
    let candidates = status["candidates"].as_array().unwrap();
    assert_eq!(candidates[0]["exclusion"], "cooldown");
    assert_eq!(candidates[1]["exclusion"], "disabled");
    assert_eq!(candidates[0]["cooldown"]["kind"], "rate_limited");
}

#[tokio::test]
async fn pool_with_no_eligible_candidate_fails_at_dial_time() {
    let fs = account_fs();
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![Candidate::new("acc1", "gpt-5.4")],
        ),
    );
    write_ctl(&fs, &["accounts", "acc1", "ctl"], Fid::new(1), b"disable\n")
        .await
        .unwrap();
    // The dial-time refusal is a `NoAccess` from `open`, not a silent allocation.
    fs.walk(
        Fid::ROOT,
        Fid::new(3),
        &["pools".into(), "coding".into(), "clone".into()],
    )
    .await
    .unwrap();
    assert_eq!(
        fs.open(Fid::new(3), OpenMode::ReadWrite).await,
        Err(ErrorCode::NoAccess)
    );
}

#[tokio::test]
async fn narrow_view_filters_accounts_and_hides_global_routing_authority() {
    let fs = LlmFs::new();
    for account in ["admitted", "withheld"] {
        fs.register_account(
            account,
            None,
            None,
            None,
            None,
            vec![(
                "openai/gpt-5%2F".into(),
                Box::new(alan_llm::MockLlmProvider::new()),
            )],
        );
    }
    fs.register_pool(
        "cross",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![Candidate::new("withheld", "openai/gpt-5%2F")],
        ),
    );
    let view = fs.connection_view("admitted");
    let root = String::from_utf8(view.read(Fid::ROOT, 0, 4096).await.unwrap()).unwrap();
    for root_entry in ["pools", "events", "ctl"] {
        assert!(!root.lines().any(|name| name == root_entry));
        assert_eq!(
            view.walk(Fid::ROOT, Fid::new(1), &[root_entry.into()])
                .await,
            Err(ErrorCode::NotFound)
        );
    }
    view.walk(Fid::ROOT, Fid::new(2), &["accounts".into()])
        .await
        .unwrap();
    view.open(Fid::new(2), OpenMode::Read).await.unwrap();
    assert_eq!(view.read(Fid::new(2), 0, 4096).await.unwrap(), b"admitted");
    for path in [
        vec!["accounts", "withheld", "info"],
        vec!["accounts", "admitted", "ctl"],
        vec!["accounts", "admitted", "call", "openai/gpt-5%2F"],
    ] {
        assert_eq!(
            view.walk(
                Fid::ROOT,
                Fid::new(3),
                &path.into_iter().map(str::to_string).collect::<Vec<_>>()
            )
            .await,
            Err(ErrorCode::NotFound)
        );
    }
    view.walk(
        Fid::ROOT,
        Fid::new(4),
        &["accounts".into(), "admitted".into(), "call".into()],
    )
    .await
    .unwrap();
    view.open(Fid::new(4), OpenMode::Read).await.unwrap();
    assert_eq!(
        view.read(Fid::new(4), 0, 4096).await.unwrap(),
        b"openai%2Fgpt-5%252F"
    );
    view.walk(
        Fid::new(4),
        Fid::new(5),
        &["openai%2Fgpt-5%252F".into(), "clone".into()],
    )
    .await
    .unwrap();
    view.open(Fid::new(5), OpenMode::ReadWrite).await.unwrap();
}

#[tokio::test]
async fn routing_projection_revisions_change_on_control_and_expiry() {
    use std::time::Duration;
    let fs = LlmFs::new();
    fs.register_account(
        "acc",
        None,
        None,
        None,
        None,
        vec![("m".into(), Box::new(MockLlmProvider::new()))],
    );
    fs.register_pool(
        "p",
        PoolRules::new(PoolStrategy::Ordered, vec![Candidate::new("acc", "m")]),
    );
    for (fid, path) in [
        (Fid::new(1), ["accounts", "acc", "cooldown"]),
        (Fid::new(2), ["pools", "p", "status"]),
        (Fid::new(3), ["pools", "p", "affinity"]),
    ] {
        fs.walk(Fid::ROOT, fid, &path.map(str::to_string))
            .await
            .unwrap();
    }
    let version = |fid| {
        let fs = &fs;
        async move { fs.stat(fid).await.unwrap().qid.version }
    };
    let status = version(Fid::new(2)).await;
    let affinity = version(Fid::new(3)).await;
    write_ctl(&fs, &["pools", "p", "ctl"], Fid::new(4), b"pin acc")
        .await
        .unwrap();
    assert!(version(Fid::new(2)).await > status);
    assert!(version(Fid::new(3)).await > affinity);

    let cooldown = version(Fid::new(1)).await;
    fs.record_cooldown(
        "acc",
        alan_llm::ProviderFailureKind::RateLimited,
        Duration::from_millis(50),
        "test",
    );
    let active = version(Fid::new(1)).await;
    let active_status = version(Fid::new(2)).await;
    assert!(active > cooldown);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(version(Fid::new(1)).await > active);
    assert!(version(Fid::new(2)).await > active_status);
}
