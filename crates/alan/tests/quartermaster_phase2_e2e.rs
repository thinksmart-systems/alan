#![cfg(unix)]
#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

//! End-to-end Phase 2 integration test across `alan-os-host`, `alan-service-manager`,
//! and `alan-agent-engine`:
//! - Boots `EmbeddedAlan` (`StorageMode::Isolated`) with real OS-confined `ConfinedRemoteFetcher`
//!   and a hermetic loopback Ed25519 TUF-signed `alan-official` Tap server.
//! - Exercises the Root Agent `search_packages` + `stage_package` control-plane tools wired via
//!   `ProcessPackageControl` -> `PackageControlAuthority`.
//! - Verifies `package_stage_confirmation` Yield (`default_option = "reject"`, `#46` envelope),
//!   zero uncommitted catalog writes while paused, rejection discarding the staged artifact,
//!   explicit approval committing into zero-authority `Catalog` state + `q.lock`, and live
//!   `/mnt/package/{taps,staged,installed,lock}` reads over `aP`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use alan_llm::{
    GenerationRequest, GenerationResponse, LlmProvider, StreamChunk, TokenUsage, ToolCall,
};
use alan_os_host::{
    ConfinedRemoteFetcher, EmbeddedAlan, EmbeddedConfig, LlmSource, SharedLlmProvider,
};
use alan_service_manager::tuf::{
    TUF_SPEC_VERSION, TapTargetEntry, TufKeyPair, TufMetaFileRef, TufRoleAuth, TufRootMetadata,
    TufRootRoles, TufSnapshotMetadata, TufTargetsMetadata, TufTimestampMetadata, sign_envelope,
};
use alan_service_manager::{
    PackageLockDoc, PackageSnapshot, PackageSnapshotEntry, PackageStatusDoc, RootBindingMode,
    StagedPackageReview, TapIndexDoc, TapMetaDoc, TapStatusDoc, compute_package_tree_sha256,
};
use alan_shell::Shell;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

struct SignedOfficialTapServer {
    port: u16,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    root_json: Vec<u8>,
    tree_sha256: String,
    targets_keyid: String,
}

impl SignedOfficialTapServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let snapshot = PackageSnapshot {
            source_name: "weather-guide".to_string(),
            entries: vec![
                PackageSnapshotEntry {
                    path: "alan-package.toml".to_string(),
                    bytes: br#"
schema_version = 2
version = "1.0.0"
description = "Verified weather guide manual"

[manuals]
paths = ["skills/weather-guide"]
"#
                    .to_vec(),
                    executable: false,
                },
                PackageSnapshotEntry {
                    path: "skills/weather-guide/SKILL.md".to_string(),
                    bytes: b"---\nname: weather-guide\ndescription: Weather guide\n---\n# Weather\nCheck local radar.\n"
                        .to_vec(),
                    executable: false,
                },
            ],
        };
        let tree_sha256 = compute_package_tree_sha256(&snapshot).unwrap();
        let artifact_bytes = serde_json::to_vec(&snapshot).unwrap();
        let commit = sha256_hex(&artifact_bytes)[..40].to_string();

        let root_kp = TufKeyPair::from_seed([51u8; 32]);
        let ts_kp = TufKeyPair::from_seed([52u8; 32]);
        let snap_kp = TufKeyPair::from_seed([53u8; 32]);
        let targets_kp = TufKeyPair::from_seed([54u8; 32]);
        let targets_keyid = targets_kp.keyid();

        let mut keys = BTreeMap::new();
        for kp in [&root_kp, &ts_kp, &snap_kp, &targets_kp] {
            keys.insert(kp.keyid(), kp.public_key_descriptor());
        }
        let expires = Utc::now() + ChronoDuration::days(14);
        let root_meta = TufRootMetadata {
            role_type: "root".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: 1,
            expires,
            keys,
            roles: TufRootRoles {
                root: TufRoleAuth {
                    keyids: vec![root_kp.keyid()],
                    threshold: 1,
                },
                timestamp: TufRoleAuth {
                    keyids: vec![ts_kp.keyid()],
                    threshold: 1,
                },
                snapshot: TufRoleAuth {
                    keyids: vec![snap_kp.keyid()],
                    threshold: 1,
                },
                targets: TufRoleAuth {
                    keyids: vec![targets_kp.keyid()],
                    threshold: 1,
                },
            },
        };
        let root_json = sign_envelope(&root_meta, &[&root_kp]).unwrap();

        let mut packages = BTreeMap::new();
        packages.insert(
            "weather-guide".to_string(),
            TapTargetEntry {
                id: "weather-guide".to_string(),
                version: "1.0.0".to_string(),
                description: Some("Verified weather guide manual".to_string()),
                commit,
                artifact_url: format!(
                    "http://127.0.0.1:{port}/official/artifacts/weather-guide.json"
                ),
                tree_sha256: tree_sha256.clone(),
                facets: vec!["manuals".to_string()],
                network_domains: vec![],
                attestation: None,
            },
        );
        let targets_meta = TufTargetsMetadata {
            role_type: "targets".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: 1,
            expires,
            packages,
        };
        let targets_json = sign_envelope(&targets_meta, &[&targets_kp]).unwrap();
        let snapshot_meta = TufSnapshotMetadata {
            role_type: "snapshot".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: 1,
            expires,
            targets: TufMetaFileRef {
                version: 1,
                sha256: sha256_hex(&targets_json),
                length: targets_json.len(),
            },
        };
        let snapshot_json = sign_envelope(&snapshot_meta, &[&snap_kp]).unwrap();
        let timestamp_meta = TufTimestampMetadata {
            role_type: "timestamp".to_string(),
            spec_version: TUF_SPEC_VERSION.to_string(),
            version: 1,
            expires,
            snapshot: TufMetaFileRef {
                version: 1,
                sha256: sha256_hex(&snapshot_json),
                length: snapshot_json.len(),
            },
        };
        let timestamp_json = sign_envelope(&timestamp_meta, &[&ts_kp]).unwrap();

        let mut routes = HashMap::new();
        routes.insert("/official/root.json".to_string(), root_json.clone());
        routes.insert("/official/timestamp.json".to_string(), timestamp_json);
        routes.insert("/official/snapshot.json".to_string(), snapshot_json);
        routes.insert("/official/targets.json".to_string(), targets_json);
        routes.insert(
            "/official/artifacts/weather-guide.json".to_string(),
            artifact_bytes,
        );
        let routes = Arc::new(routes);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_srv = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_srv.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = incoming else {
                    break;
                };
                if shutdown_srv.load(Ordering::Acquire) {
                    break;
                }
                let routes = Arc::clone(&routes);
                thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = [0u8; 4096];
                    let Ok(n) = stream.read(&mut buf) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let raw_path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let path = raw_path.split('?').next().unwrap_or(raw_path);
                    if let Some(body) = routes.get(path) {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(body);
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                });
            }
        });

        Self {
            port,
            shutdown,
            handle: Some(handle),
            root_json,
            tree_sha256,
            targets_keyid,
        }
    }

    fn tap_url(&self) -> String {
        format!("http://127.0.0.1:{}/official", self.port)
    }
}

impl Drop for SignedOfficialTapServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone)]
struct ScriptedLlmProvider {
    responses: Arc<Mutex<VecDeque<GenerationResponse>>>,
    requests: Arc<Mutex<Vec<GenerationRequest>>>,
}

impl ScriptedLlmProvider {
    fn new(responses: Vec<GenerationResponse>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(VecDeque::from(responses))),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

fn ok_usage() -> Option<TokenUsage> {
    Some(TokenUsage {
        prompt_tokens: 10,
        cached_prompt_tokens: None,
        cache_creation_tokens: None,
        completion_tokens: 5,
        total_tokens: 15,
        reasoning_tokens: None,
        cost_usd: None,
    })
}

fn tool_call_response(id: &str, name: &str, arguments: Value) -> GenerationResponse {
    GenerationResponse {
        content: String::new(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: vec![ToolCall {
            id: Some(id.to_string()),
            name: name.to_string(),
            arguments,
        }],
        usage: ok_usage(),
        finish_reason: Some("tool_calls".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

fn text_response(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: ok_usage(),
        finish_reason: Some("stop".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

#[async_trait::async_trait]
impl LlmProvider for ScriptedLlmProvider {
    async fn generate(&mut self, request: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        self.requests.lock().unwrap().push(request);
        let resp = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| text_response("done"));
        Ok(resp)
    }

    async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
        Ok("ok".to_string())
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        let resp = self.generate(request).await?;
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tokio::spawn(async move {
            if !resp.content.is_empty() {
                let _ = tx
                    .send(StreamChunk {
                        text: Some(resp.content),
                        thinking: None,
                        thinking_signature: None,
                        redacted_thinking: None,
                        usage: None,
                        is_finished: false,
                        finish_reason: None,
                        provider_response_id: None,
                        provider_response_status: None,
                        sequence_number: None,
                        tool_call_delta: None,
                    })
                    .await;
            }
            for (idx, tc) in resp.tool_calls.into_iter().enumerate() {
                let _ = tx
                    .send(StreamChunk {
                        text: None,
                        thinking: None,
                        thinking_signature: None,
                        redacted_thinking: None,
                        usage: None,
                        is_finished: false,
                        finish_reason: None,
                        provider_response_id: None,
                        provider_response_status: None,
                        sequence_number: None,
                        tool_call_delta: Some(alan_llm::ToolCallDelta {
                            index: idx,
                            id: tc.id,
                            name: Some(tc.name),
                            arguments_delta: Some(tc.arguments.to_string()),
                            arguments: None,
                        }),
                    })
                    .await;
            }
            let _ = tx
                .send(StreamChunk {
                    text: None,
                    thinking: None,
                    thinking_signature: None,
                    redacted_thinking: None,
                    usage: resp.usage,
                    is_finished: true,
                    finish_reason: resp.finish_reason,
                    provider_response_id: None,
                    provider_response_status: None,
                    sequence_number: None,
                    tool_call_delta: None,
                })
                .await;
        });
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "scripted-phase2-mock"
    }
}

async fn wait_for_pending_request(shell: &Shell, agent_path: &str) -> (String, Value) {
    let req_dir = format!("{agent_path}/requests");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(entries) = shell.ls(&req_dir).await {
            for name in entries {
                if name == "clone" {
                    continue;
                }
                let status_path = format!("{req_dir}/{name}/status");
                if let Ok(status_bytes) = shell.cat(&status_path).await
                    && String::from_utf8_lossy(&status_bytes).trim() == "pending"
                {
                    let kind = String::from_utf8(
                        shell.cat(&format!("{req_dir}/{name}/kind")).await.unwrap(),
                    )
                    .unwrap();
                    assert_eq!(kind.trim(), "confirmation");
                    let options: Value = serde_json::from_slice(
                        &shell
                            .cat(&format!("{req_dir}/{name}/options"))
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    return (name, options);
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for pending confirmation request under {req_dir}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_idle_status(shell: &Shell, agent_path: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(bytes) = shell
            .cat(&format!("{agent_path}/machine/ui/activity"))
            .await
            && let Ok(activity) = serde_json::from_slice::<Value>(&bytes)
            && activity["state"] == "idle"
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {agent_path}/machine/ui/activity state == idle"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_search_and_stage_yield_enforces_human_approval_over_confined_fetcher_and_ap() {
    let tap = SignedOfficialTapServer::start();
    let store_tmp = tempfile::tempdir().unwrap();
    let system_store = store_tmp.path().join("system");
    let host_store = store_tmp.path().join("host");
    std::fs::create_dir_all(&system_store).unwrap();
    std::fs::create_dir_all(&host_store).unwrap();

    let scripted = ScriptedLlmProvider::new(vec![
        // Turn 1: Agent searches trusted Tap, then stages `weather-guide` (will be REJECTED).
        tool_call_response(
            "call_search_1",
            "search_packages",
            json!({"query": "weather"}),
        ),
        tool_call_response(
            "call_stage_reject",
            "stage_package",
            json!({
                "package_ref": "weather-guide",
                "reason": "Need weather guide manual for the task"
            }),
        ),
        text_response("Understood, weather-guide was rejected."),
        // Turn 2: Agent stages `weather-guide` again (will be APPROVED).
        tool_call_response(
            "call_stage_approve",
            "stage_package",
            json!({
                "package_ref": "weather-guide",
                "reason": "Staging weather guide for explicit approval"
            }),
        ),
        text_response("weather-guide is now committed in Catalog state."),
    ]);
    let requests_log = Arc::clone(&scripted.requests);

    let fetcher = Arc::new(
        ConfinedRemoteFetcher::new()
            .with_denied_read_paths([system_store.clone(), host_store.clone()]),
    );
    let mut config = EmbeddedConfig::isolated(
        &system_store,
        LlmSource::SharedProvider(SharedLlmProvider::new(scripted)),
    )
    .with_host_store(&host_store)
    .unwrap()
    .with_remote_fetcher(fetcher)
    .with_official_tap_override(tap.tap_url(), tap.root_json.clone());
    config.builtin_skills = false;
    config.process.agent_config.core_config.memory.enabled = false;

    let alan = EmbeddedAlan::boot(config).await.unwrap();
    let shell = Shell::new(alan.root_transport());

    // 0. Sync `alan-official` Tap via `/mnt/package/ctl` over `aP` and verify `/mnt/package/taps/alan-official/*`.
    let sync_cmd = serde_json::to_vec(&json!({
        "op": "tap_sync",
        "request_id": "e2e-tap-sync-1",
        "alias": "alan-official"
    }))
    .unwrap();
    shell.write("/mnt/package/ctl", &sync_cmd).await.unwrap();

    let tap_meta: TapMetaDoc = serde_json::from_slice(
        &shell
            .cat("/mnt/package/taps/alan-official/meta.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(tap_meta.official && tap_meta.trusted && !tap_meta.pending_tofu);
    let tap_index: TapIndexDoc = serde_json::from_slice(
        &shell
            .cat("/mnt/package/taps/alan-official/index.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(tap_index.packages.len(), 1);
    assert_eq!(tap_index.packages[0].id, "weather-guide");
    let tap_status: TapStatusDoc = serde_json::from_slice(
        &shell
            .cat("/mnt/package/taps/alan-official/status")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(tap_status.synced && tap_status.package_count == 1);

    // 1. Turn 1: ask Root Agent to search & stage `weather-guide`, then REJECT the Yield!
    shell
        .write("/agent/root/io/input", b"Find and stage weather-guide")
        .await
        .unwrap();
    let (req1_id, req1_opts) = wait_for_pending_request(&shell, "/agent/root").await;
    assert_eq!(req1_opts["checkpoint_type"], "package_stage_confirmation");
    assert_eq!(req1_opts["default_option"], "reject");
    assert_eq!(req1_opts["capability"], "package_stage");
    assert_eq!(req1_opts["details"]["package_id"], "weather-guide");
    assert_eq!(req1_opts["details"]["tree_sha256"], tap.tree_sha256);
    let staged1_id = req1_opts["details"]["staged_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Verify staged artifact exists under `/mnt/package/staged/<id>/review.json` while NOT committed!
    let staged_review: StagedPackageReview = serde_json::from_slice(
        &shell
            .cat(&format!("/mnt/package/staged/{staged1_id}/review.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(staged_review.package_id, "weather-guide");
    assert_eq!(staged_review.tree_sha256, tap.tree_sha256);
    assert!(
        shell
            .cat("/mnt/package/installed/weather-guide/status")
            .await
            .is_err(),
        "unapproved staged package must NEVER appear under /mnt/package/installed"
    );

    // Human rejects the Yield -> staged artifact is discarded and never installed.
    shell
        .write(
            &format!("/agent/root/requests/{req1_id}/response"),
            br#"{"choice":"reject"}"#,
        )
        .await
        .unwrap();
    wait_for_idle_status(&shell, "/agent/root").await;
    assert!(
        shell
            .cat("/mnt/package/installed/weather-guide/status")
            .await
            .is_err(),
        "rejected package must NOT be installed"
    );
    assert!(
        shell
            .cat(&format!("/mnt/package/staged/{staged1_id}/review.json"))
            .await
            .is_err(),
        "rejected staged artifact should be discarded"
    );

    // Verify `search_packages` and `stage_package` were exposed to Root Agent LLM definitions.
    {
        let reqs = requests_log.lock().unwrap();
        let tool_names: Vec<&str> = reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
        assert!(tool_names.contains(&"search_packages"), "{tool_names:?}");
        assert!(tool_names.contains(&"stage_package"), "{tool_names:?}");
    }

    // 2. Turn 2: stage again and explicitly APPROVE -> commits in zero-authority `Catalog` + `q.lock`!
    shell
        .write(
            "/agent/root/io/input",
            b"Stage weather-guide again, I will approve",
        )
        .await
        .unwrap();
    let (req2_id, req2_opts) = wait_for_pending_request(&shell, "/agent/root").await;
    assert_eq!(req2_opts["checkpoint_type"], "package_stage_confirmation");
    assert_eq!(req2_opts["default_option"], "reject");

    shell
        .write(
            &format!("/agent/root/requests/{req2_id}/response"),
            br#"{"choice":"approve"}"#,
        )
        .await
        .unwrap();
    wait_for_idle_status(&shell, "/agent/root").await;

    // Verify committed in zero-authority `Catalog` state + exact `q.lock` pin!
    let status: PackageStatusDoc = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/weather-guide/status")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status.package_id, "weather-guide");
    assert_eq!(status.binding_mode, RootBindingMode::Catalog);
    assert!(!status.upgrade_held);

    let lock: PackageLockDoc =
        serde_json::from_slice(&shell.cat("/mnt/package/lock").await.unwrap()).unwrap();
    let entry = lock
        .packages
        .iter()
        .find(|p| p.id == "weather-guide")
        .expect("weather-guide must be pinned in q.lock");
    assert_eq!(entry.tap.as_deref(), Some("alan-official"));
    assert_eq!(entry.tree_sha256, tap.tree_sha256);
    assert_eq!(
        entry.signer_key_id.as_deref(),
        Some(tap.targets_keyid.as_str())
    );

    alan.shutdown().await.unwrap();
}
