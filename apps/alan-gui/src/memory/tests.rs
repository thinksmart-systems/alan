//! Behavior-driven tests for the pure-`aP` Memory (`/mnt/mem`) Desktop Tile.

use std::sync::Arc;

use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
use alan_shell::Shell;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::AgentSnapshotOptions;
use serde_json::json;

use crate::agent_bridge::{ids, install_agent_bridge};
use crate::desktop::Target;
use crate::state::Store;

use super::ap_client::{
    list_memory_entries, read_memory_document, read_revision_count, resolve_memory_root,
    revision_target_key, search_memory,
};

async fn create_tree(fs: &Arc<MemFs>, entries: &[(u64, u64, &str, FileKind)]) {
    for &(parent, child, name, kind) in entries {
        fs.create(Fid::new(parent), Fid::new(child), name, kind)
            .await
            .expect("create fixture node");
    }
    for &(_, child, _, _) in entries {
        fs.clunk(Fid::new(child)).await.expect("clunk fixture fid");
    }
}

async fn make_memory_shell(with_recall_endpoint: bool) -> Shell {
    let fs = Arc::new(MemFs::writable());
    let mut nodes = vec![
        (0, 10, "mnt", FileKind::Dir),
        (10, 11, "mem", FileKind::Dir),
        (11, 20, "default", FileKind::Dir),
        (20, 21, "release.md", FileKind::File),
        (20, 22, "wiki", FileKind::Dir),
        (22, 23, "signing-keys.md", FileKind::File),
        (11, 30, "personal", FileKind::Dir),
        (30, 31, "notes-cjk.md", FileKind::File),
        (11, 40, "continuity", FileKind::Dir),
        (40, 41, "session-summary.md", FileKind::File),
    ];
    if with_recall_endpoint {
        nodes.push((11, 50, "recall", FileKind::Dir));
        nodes.push((50, 51, "架构设计", FileKind::File));
        nodes.push((20, 52, "recall", FileKind::Dir));
        nodes.push((52, 53, "架构设计", FileKind::File));
    }
    create_tree(&fs, &nodes).await;

    let shell = Shell::new(InProcessTransport::new(fs));
    shell
        .write(
            "/mnt/mem/default/release.md",
            b"# Release Notes\n\nRotate [[signing-keys]] before publishing bundles.\n",
        )
        .await
        .expect("write release.md");
    shell
        .write(
            "/mnt/mem/default/wiki/signing-keys.md",
            b"# Signing Keys\n\nEd25519 signing keys live offline.\n",
        )
        .await
        .expect("write signing-keys.md");
    shell
        .write(
            "/mnt/mem/personal/notes-cjk.md",
            "# 个人笔记\n\n关于分布式系统的架构设计与持久化内存检索。\n".as_bytes(),
        )
        .await
        .expect("write notes-cjk.md");
    shell
        .write(
            "/mnt/mem/continuity/session-summary.md",
            b"Completed Quartermaster desktop tile migration.\n",
        )
        .await
        .expect("write session-summary.md");

    if with_recall_endpoint {
        shell
            .write(
                "/mnt/mem/recall/架构设计",
                r#"[{
                    "domain": "personal", "relative_path": "notes-cjk.md",
                    "score": 9.42,
                    "recency": 98,
                    "snippet": "关于分布式系统的架构设计与持久化内存检索。"
                }]"#
                .as_bytes(),
            )
            .await
            .expect("write recall hit");
        shell
            .write("/mnt/mem/default/recall/架构设计", b"[]")
            .await
            .unwrap();
    }

    shell
}

#[tokio::test]
async fn pure_ap_memory_lists_domains_reads_documents_and_queries_recall() {
    let shell = make_memory_shell(true).await;
    let root = resolve_memory_root(&shell).await.expect("resolve /mnt/mem");
    assert_eq!(root, "/mnt/mem");

    let (domains, entries) = list_memory_entries(&shell, &root, "default")
        .await
        .expect("list /mnt/mem entries");
    assert_eq!(domains, vec!["continuity", "default", "personal"]);
    assert_eq!(entries.len(), 4);

    // Endpoint-backed `/mnt/mem/recall/<query>` CJK search.
    let recall_hits = search_memory(&shell, &root, "all", "架构设计")
        .await
        .unwrap();
    assert_eq!(recall_hits.len(), 1);
    assert_eq!(recall_hits[0].domain, "personal");
    assert_eq!(recall_hits[0].relative_path, "notes-cjk.md");
    assert!(recall_hits[0].score > 9.0);

    // Domain filter excludes hits outside the selected domain.
    let filtered_hits = search_memory(&shell, &root, "default", "架构设计")
        .await
        .unwrap();
    assert!(filtered_hits.is_empty());

    // Document read over aP extracts valid `[[slug]]` wiki links.
    let doc = read_memory_document(&shell, &root, "default", "release.md", None)
        .await
        .expect("read release.md");
    assert_eq!(doc.wiki_links, vec!["signing-keys".to_string()]);
    let target = read_memory_document(&shell, &root, "default", "wiki/signing-keys.md", None)
        .await
        .expect("traverse wiki link");
    assert!(target.content.contains("Ed25519"));
}

#[tokio::test]
async fn recall_empty_result_is_final_and_unavailable_or_malformed_stores_are_errors() {
    let shell = make_memory_shell(false).await;
    assert!(
        search_memory(&shell, "/mnt/mem", "all", "架构设计")
            .await
            .is_err()
    );
    let shell = make_memory_shell(true).await;
    let path = "/mnt/mem/recall/架构设计";
    // There is a matching document in personal. The client cannot override
    // an empty Store result or recover a missing project via the operator view.
    assert!(
        search_memory(&shell, "/mnt/mem", "personal", "架构设计")
            .await
            .is_err()
    );
    shell.write(path, b"[]").await.unwrap();
    assert!(
        search_memory(&shell, "/mnt/mem", "all", "架构设计")
            .await
            .unwrap()
            .is_empty()
    );
    shell.write(path, b"[{").await.unwrap();
    for query in ["架构设计", "a/b", "..", "x\n", ""] {
        assert!(
            search_memory(&shell, "/mnt/mem", "all", query)
                .await
                .is_err()
        );
    }
}

#[test]
fn memory_tile_lifecycle_and_channel_a_controls_work_headlessly() {
    let (mut harness, (registry, store)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        let registry = install_agent_bridge(store);
        (view(), (registry, store))
    });

    harness.with_agent(move |_| {
        store.open_memory_for("personal".into());
        assert!(store.memory_open.get_untracked());
        assert!(store.desktop.contains(&Target::Memory));
        assert_eq!(store.focus_view()["kind"], json!("memory"));
        assert_eq!(store.focus_view()["path"], json!("/mnt/mem"));
        assert_eq!(
            store.memory.with_untracked(|m| m.domain.clone()),
            "personal"
        );

        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        for expected in [
            ids::MEMORY_OPEN,
            ids::MEMORY_DOMAIN,
            ids::MEMORY_QUERY,
            ids::MEMORY_SELECT,
        ] {
            assert!(
                snap.iter().any(|c| {
                    crate::agent_bridge::resolve_control_id(&registry, &c.r#ref).as_deref()
                        == Some(expected)
                }),
                "expected `{expected}` control in snapshot"
            );
        }

        store.close_memory();
        assert!(!store.memory_open.get_untracked());
        assert!(!store.desktop.contains(&Target::Memory));
    });
}

#[tokio::test]
async fn production_memory_root_loads_revision_history_and_surfaces_revert() {
    // Verify SHA-256 revision_target_key matches `crates/alan/src/cli/memory/revisions.rs`.
    assert_eq!(revision_target_key("USER.md"), "9afc5db23792a47ec336bf5b");

    // Simulate production `local-entry.toml` mounting `/memory` directly (no `/mnt/mem`)
    // with `.revisions/<key>/history.json` stored alongside the Memory Store tree.
    let key_user = revision_target_key("USER.md");
    let fs = Arc::new(MemFs::writable());
    create_tree(
        &fs,
        &[
            (0, 10, "memory", FileKind::Dir),
            (10, 11, "USER.md", FileKind::File),
            (10, 12, ".revisions", FileKind::Dir),
            (12, 13, &key_user, FileKind::Dir),
            (13, 14, "history.json", FileKind::File),
        ],
    )
    .await;

    let shell = Shell::new(InProcessTransport::new(fs));
    shell
        .write("/memory/USER.md", b"# User\n\nUpdated profile.\n")
        .await
        .expect("write USER.md");
    let history_path = format!("/memory/.revisions/{key_user}/history.json");
    shell
        .write(
            &history_path,
            br#"{
                "next_seq": 3,
                "entries": [
                    { "revision_id": "rev-0001", "created_at": "2026-12-26T01:00:00Z", "sha256": "aaa", "bytes": 18, "kind": "pre_edit", "snapshot_file": "rev-0001.snap" },
                    { "revision_id": "rev-0002", "created_at": "2026-12-26T02:00:00Z", "sha256": "bbb", "bytes": 24, "kind": "pre_edit", "snapshot_file": "rev-0002.snap" }
                ]
            }"#,
        )
        .await
        .expect("write history.json");

    let root = resolve_memory_root(&shell).await.expect("resolve /memory");
    assert_eq!(root, "/memory");

    let (domains, entries) = list_memory_entries(&shell, &root, "default")
        .await
        .expect("list /memory");
    assert_eq!(domains, vec!["default"]);
    assert_eq!(
        entries.len(),
        1,
        ".revisions must be hidden from entry list"
    );
    assert_eq!(entries[0].relative_path, "USER.md");
    assert_eq!(entries[0].ap_path, "/memory/USER.md");

    let count = read_revision_count(&shell, "/memory", "USER.md").await;
    assert_eq!(count, 2);

    let doc = read_memory_document(&shell, &root, "default", "USER.md", Some("/memory/USER.md"))
        .await
        .expect("read USER.md");
    assert_eq!(doc.revisions, 2);
    assert!(doc.content.contains("Updated profile"));

    // Mount Memory tile with the loaded document (`revisions == 2`) to confirm Revert renders cleanly.
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (super::render(store), store)
    });
    harness.with_agent(move |_| {
        store
            .memory
            .update(|m| m.bound_boot = Some("boot-mem".into()));
        store.apply_memory_update(super::types::MemoryUpdate::DocumentLoaded {
            key: "boot-mem".into(),
            request_seq: 0,
            document: doc,
        });
        assert_eq!(
            store
                .memory
                .with_untracked(|m| m.selected.as_ref().map(|d| d.revisions)),
            Some(2)
        );
    });
    harness.flush_tasks();
}

#[tokio::test]
async fn project_scoped_memory_mount_preserves_project_domain_for_filter_and_revert() {
    // Project-scoped Host mounts `MemoryDomain::project("proj-alpha")` flat at `/memory`.
    let key_arch = revision_target_key("notes/arch.md");
    let fs = Arc::new(MemFs::writable());
    create_tree(
        &fs,
        &[
            (0, 10, "memory", FileKind::Dir),
            (10, 11, "notes", FileKind::Dir),
            (11, 12, "arch.md", FileKind::File),
            (10, 13, ".revisions", FileKind::Dir),
            (13, 14, &key_arch, FileKind::Dir),
            (14, 15, "history.json", FileKind::File),
            (10, 16, "recall", FileKind::Dir),
            (16, 17, "Architecture", FileKind::File),
        ],
    )
    .await;
    let shell = Shell::new(InProcessTransport::new(fs));
    shell
        .write("/memory/notes/arch.md", b"# Project Alpha Architecture\n")
        .await
        .expect("write arch.md");
    shell
        .write(
            &format!("/memory/.revisions/{key_arch}/history.json"),
            br#"{"next_seq":2,"entries":[{"revision_id":"rev-0001","bytes":12}]}"#,
        )
        .await
        .expect("write history.json");

    let (domains, entries) = list_memory_entries(&shell, "/memory", "project:proj-alpha")
        .await
        .expect("list project memory");
    assert_eq!(domains, vec!["project:proj-alpha"]);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].domain, "project:proj-alpha");
    assert_eq!(entries[0].relative_path, "notes/arch.md");

    // Filtering by `project:proj-alpha` keeps the document AND preserves domain for Revert.
    shell.write("/memory/recall/Architecture", br#"[{"domain":"project:proj-alpha","relative_path":"notes/arch.md","score":1,"recency":2,"snippet":"Architect"}]"#).await.unwrap();
    let hits = search_memory(&shell, "/memory", "project:proj-alpha", "Architecture")
        .await
        .unwrap();
    assert!(
        search_memory(&shell, "/memory", "default", "Architecture")
            .await
            .is_err()
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].domain, "project:proj-alpha");

    let doc = read_memory_document(
        &shell,
        "/memory",
        &entries[0].domain,
        &entries[0].relative_path,
        Some(&entries[0].ap_path),
    )
    .await
    .expect("read project doc");
    assert_eq!(doc.domain, "project:proj-alpha");
    assert_eq!(doc.revisions, 1);

    // Verify Store::memory_mount_domain_for_boot emits `project:<key>` for a project-bound Host.
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        let proj_dir = std::path::PathBuf::from("/tmp/alan-proj-alpha");
        store
            .projects
            .set(vec![crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-alpha".into(),
                canonical_root_path: proj_dir.clone(),
                grant_ref: Some("g1".into()),
                counts: Default::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: Vec::new(),
            }]);
        let mut host =
            crate::agent_bridge::tests::mock_live_instance("boot-proj", "/agent/1", "/agent/1");
        host.project_dir = Some(proj_dir);
        store.instances.set(vec![host]);
        store.select_instance("boot-proj");
        assert_eq!(
            store.memory_mount_domain_for_boot("boot-proj"),
            "project:proj-alpha"
        );
        store.refresh_memory_ap();
        match rx.try_recv().expect("memory refresh intent") {
            crate::worker::Intent::Memory(m) => match m.op {
                super::types::MemoryOp::Refresh { mount_domain, .. } => {
                    assert_eq!(mount_domain, "project:proj-alpha");
                }
                other => panic!("expected Refresh, got {other:?}"),
            },
            other => panic!("expected Memory intent, got {other:?}"),
        }
    });
}

#[test]
fn remote_host_memory_revert_is_rejected_fail_closed_without_running_local_cli() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (super::render(store), store)
    });

    harness.with_agent(move |_| {
        let mut remote = crate::agent_bridge::tests::mock_live_instance(
            "boot-remote-mem",
            "/agent/1",
            "/agent/1",
        );
        remote.candidate.status.owner_kind = "remote_proxy".into();
        store.instances.set(vec![remote]);
        store.select_instance("boot-remote-mem");
        store.refresh_memory_ap();

        assert!(!store.boot_uses_canonical_local_store("boot-remote-mem"));
        assert_eq!(
            store.memory_local_store_access(),
            crate::quartermaster::store::LocalStoreAccess::RemoteProxy
        );

        let doc_seq = store.memory.with_untracked(|m| m.doc_request_seq);
        store.apply_memory_update(super::types::MemoryUpdate::DocumentLoaded {
            key: "boot-remote-mem".into(),
            request_seq: doc_seq,
            document: super::types::MemoryDocument {
                domain: "default".into(),
                relative_path: "USER.md".into(),
                ap_path: "/memory/USER.md".into(),
                content: "Remote profile".into(),
                bytes: 14,
                revisions: 2,
                wiki_links: Vec::new(),
            },
        });

        store.revert_memory("default".into(), "USER.md".into());
        assert!(
            !store.cli_busy.get_untracked(),
            "remote memory revert must fail closed without spawning local CLI"
        );
        assert!(
            store
                .toast
                .get_untracked()
                .is_some_and(|(msg, ok)| !ok && msg.contains("Remote Host memory")),
            "expected fail-closed remote-Host memory revert toast"
        );
    });
    harness.flush_tasks();
}

#[test]
fn out_of_order_memory_document_and_list_responses_never_clobber_selection_or_reopen_closed_doc() {
    use super::types::{MemoryDocument, MemoryEntry, MemoryUpdate};

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));

    harness.with_agent(move |_| {
        let host =
            crate::agent_bridge::tests::mock_live_instance("boot-seq-mem", "/agent/1", "/agent/1");
        store.instances.set(vec![host]);
        store.select_instance("boot-seq-mem");

        // 1. Out-of-order `Loaded` / `LoadFailed` on the same Host: older seq=1 after seq=2 is dropped.
        store.refresh_memory_ap();
        let list_seq_1 = store.memory.with_untracked(|m| m.list_request_seq);
        store.refresh_memory_ap();
        let list_seq_2 = store.memory.with_untracked(|m| m.list_request_seq);
        assert!(list_seq_2 > list_seq_1);

        let mk_entry = |rel: &str| MemoryEntry {
            domain: "default".into(),
            relative_path: rel.into(),
            ap_path: format!("/memory/{rel}"),
            bytes: 10,
            modified_at: None,
            revisions: 0,
        };
        store.apply_memory_update(MemoryUpdate::Loaded {
            key: "boot-seq-mem".into(),
            request_seq: list_seq_2,
            mount_root: "/memory".into(),
            domain: "all".into(),
            query: String::new(),
            domains: vec!["default".into()],
            entries: vec![mk_entry("fresh.md")],
            hits: Vec::new(),
        });
        store.apply_memory_update(MemoryUpdate::Loaded {
            key: "boot-seq-mem".into(),
            request_seq: list_seq_1,
            mount_root: "/memory".into(),
            domain: "all".into(),
            query: String::new(),
            domains: vec!["default".into()],
            entries: vec![mk_entry("stale.md")],
            hits: Vec::new(),
        });
        store.apply_memory_update(MemoryUpdate::LoadFailed {
            key: "boot-seq-mem".into(),
            request_seq: list_seq_1,
            message: "stale list error".into(),
        });
        store.memory.with_untracked(|m| {
            assert_eq!(m.entries.len(), 1);
            assert_eq!(m.entries[0].relative_path, "fresh.md");
            assert_eq!(m.error, None);
        });

        // 2. Out-of-order `DocumentLoaded` / `DocumentFailed`: select A then B; late A must not overwrite B.
        store.inspect_memory_ap("default".into(), "A.md".into());
        let doc_seq_a = store.memory.with_untracked(|m| m.doc_request_seq);
        store.inspect_memory_ap("default".into(), "B.md".into());
        let doc_seq_b = store.memory.with_untracked(|m| m.doc_request_seq);
        assert!(doc_seq_b > doc_seq_a);

        let mk_doc = |rel: &str, body: &str| MemoryDocument {
            domain: "default".into(),
            relative_path: rel.into(),
            ap_path: format!("/memory/{rel}"),
            content: body.into(),
            bytes: body.len() as u64,
            revisions: 0,
            wiki_links: Vec::new(),
        };
        store.apply_memory_update(MemoryUpdate::DocumentLoaded {
            key: "boot-seq-mem".into(),
            request_seq: doc_seq_b,
            document: mk_doc("B.md", "Doc B content"),
        });
        store.apply_memory_update(MemoryUpdate::DocumentLoaded {
            key: "boot-seq-mem".into(),
            request_seq: doc_seq_a,
            document: mk_doc("A.md", "Late Doc A content"),
        });
        store.apply_memory_update(MemoryUpdate::DocumentFailed {
            key: "boot-seq-mem".into(),
            request_seq: doc_seq_a,
            message: "late Doc A read error".into(),
        });
        store.memory.with_untracked(|m| {
            assert_eq!(
                m.selected.as_ref().map(|d| d.relative_path.as_str()),
                Some("B.md")
            );
            assert_eq!(m.doc_error, None);
        });

        // 3. Selecting C then closing the document: late C response must NOT reopen the closed doc.
        store.inspect_memory_ap("default".into(), "C.md".into());
        let doc_seq_c = store.memory.with_untracked(|m| m.doc_request_seq);
        store.close_memory_document();
        store.apply_memory_update(MemoryUpdate::DocumentLoaded {
            key: "boot-seq-mem".into(),
            request_seq: doc_seq_c,
            document: mk_doc("C.md", "Late Doc C after close"),
        });
        store.apply_memory_update(MemoryUpdate::DocumentFailed {
            key: "boot-seq-mem".into(),
            request_seq: doc_seq_c,
            message: "late C failure after close".into(),
        });
        store.memory.with_untracked(|m| {
            assert_eq!(m.selected, None, "closed document must stay closed");
            assert!(!m.doc_loading);
            assert_eq!(m.doc_error, None);
        });
    });
}

#[test]
fn delayed_cross_host_manual_and_async_updates_are_discarded_after_host_switch() {
    use super::types::{MemoryDocument, MemoryUpdate};
    use crate::quartermaster::phase2_types::{
        QuartermasterPhase2Update, StagedPackageReviewDto, TapMetaDoc,
    };
    use crate::quartermaster::types::{
        BindingMode, InstalledPackageView, MountAccess, PackageBindingDoc, PackageEventDoc,
        PackageManifestDoc, QuartermasterUpdate,
    };

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        let host_a =
            crate::agent_bridge::tests::mock_live_instance("boot-a", "/agent/1", "/agent/1");
        let host_b =
            crate::agent_bridge::tests::mock_live_instance("boot-b", "/agent/2", "/agent/2");
        store.instances.set(vec![host_a, host_b]);
        store.select_instance("boot-a");

        let mk_pkg = || InstalledPackageView {
            id: "github".into(),
            manifest: PackageManifestDoc {
                id: "github".into(),
                revision: "rev-1".into(),
                ..Default::default()
            },
            binding: PackageBindingDoc {
                package_id: "github".into(),
                mode: BindingMode::Active,
                access: MountAccess::ReadOnly,
                ..Default::default()
            },
            manual_paths: vec!["SKILL.md".into()],
            ..Default::default()
        };

        // Bind Quartermaster to Host A and load `github` with manual `SKILL.md`.
        store.refresh_quartermaster_for_boot("boot-a".into());
        let seq_a = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
        store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
            key: "boot-a".into(),
            request_seq: seq_a,
            packages: vec![mk_pkg()],
        });

        // Switch Quartermaster to Host B, which ALSO has `github` + `SKILL.md`.
        store.refresh_quartermaster_for_boot("boot-b".into());
        let seq_b = store.quartermaster.with_untracked(|qm| qm.list_request_seq);
        store.apply_quartermaster_update(QuartermasterUpdate::PackagesLoaded {
            key: "boot-b".into(),
            request_seq: seq_b,
            packages: vec![mk_pkg()],
        });
        let man_seq_b = store
            .quartermaster
            .with_untracked(|qm| qm.manual_request_seq);
        store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
            key: "boot-b".into(),
            request_seq: man_seq_b,
            package_id: "github".into(),
            manual_path: "SKILL.md".into(),
            content: Ok("# Host B github manual".into()),
        });

        // Delayed cross-Host `ManualLoaded` from Host A for the SAME package + manual path
        // must be discarded rather than overwriting Host B's inspector.
        store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
            key: "boot-a".into(),
            request_seq: man_seq_b,
            package_id: "github".into(),
            manual_path: "SKILL.md".into(),
            content: Ok("# STALE Host A manual".into()),
        });
        store.apply_quartermaster_update(QuartermasterUpdate::ManualLoaded {
            key: "boot-a".into(),
            request_seq: man_seq_b,
            package_id: "github".into(),
            manual_path: "SKILL.md".into(),
            content: Err("stale Host A manual read error".into()),
        });
        assert_eq!(
            store
                .quartermaster
                .with_untracked(|qm| qm.manual_content.clone()),
            Some("# Host B github manual".into())
        );
        assert_eq!(
            store
                .quartermaster
                .with_untracked(|qm| qm.manual_error.clone()),
            None
        );

        // Delayed cross-Host Quartermaster + Phase 2 replies from Host A must all be dropped.
        store.toast.set(None);
        store.apply_quartermaster_update(QuartermasterUpdate::PackagesError {
            key: "boot-a".into(),
            request_seq: seq_b,
            message: "stale error".into(),
        });
        store.apply_quartermaster_update(QuartermasterUpdate::StagePreview {
            key: "boot-a".into(),
            items: Err("stale stage error".into()),
        });
        store.apply_quartermaster_update(QuartermasterUpdate::OpResult {
            key: "boot-a".into(),
            ok: false,
            message: "stale op toast".into(),
            installed_ids: Vec::new(),
            refresh: false,
        });
        store.apply_quartermaster_update(QuartermasterUpdate::EventReceived {
            key: "boot-a".into(),
            event: PackageEventDoc {
                seq: 42,
                ..Default::default()
            },
        });
        store.apply_quartermaster_update(QuartermasterUpdate::Phase2(
            QuartermasterPhase2Update::TapTofuRequired {
                key: "boot-a".into(),
                tap_meta: TapMetaDoc {
                    alias: "stale-tap".into(),
                    pending_tofu: true,
                    ..Default::default()
                },
            },
        ));
        store.apply_quartermaster_update(QuartermasterUpdate::Phase2(
            QuartermasterPhase2Update::StagedReviewReady {
                key: "boot-a".into(),
                review: Box::new(StagedPackageReviewDto {
                    staged_id: "stg-stale".into(),
                    package_id: "github".into(),
                    ..Default::default()
                }),
                message: "stale review".into(),
            },
        ));
        store.apply_quartermaster_update(QuartermasterUpdate::Phase2(
            QuartermasterPhase2Update::VerifyResult {
                key: "boot-a".into(),
                ok: false,
                message: "stale verify".into(),
            },
        ));
        store.quartermaster.with_untracked(|qm| {
            assert_eq!(qm.bound_boot.as_deref(), Some("boot-b"));
            assert_eq!(qm.error, None);
            assert_eq!(qm.stage_error, None);
            assert_eq!(qm.last_event_seq, 0);
            assert!(qm.phase2.pending_tofu.is_none());
            assert!(qm.phase2.staged_reviews.is_empty());
            assert!(qm.phase2.verify_summary.is_none());
        });
        assert!(store.toast.get_untracked().is_none());

        // Same strict bound_boot isolation for MemoryUpdate across Hosts A and B.
        store.select_instance("boot-b");
        store.refresh_memory_ap();
        let mem_doc_seq = store.memory.with_untracked(|m| m.doc_request_seq);
        let mem_list_seq = store.memory.with_untracked(|m| m.list_request_seq);
        store.apply_memory_update(MemoryUpdate::DocumentLoaded {
            key: "boot-b".into(),
            request_seq: mem_doc_seq,
            document: MemoryDocument {
                domain: "default".into(),
                relative_path: "USER.md".into(),
                ap_path: "/memory/USER.md".into(),
                content: "Host B doc".into(),
                ..Default::default()
            },
        });
        store.apply_memory_update(MemoryUpdate::DocumentLoaded {
            key: "boot-a".into(),
            request_seq: mem_doc_seq,
            document: MemoryDocument {
                domain: "default".into(),
                relative_path: "USER.md".into(),
                ap_path: "/memory/USER.md".into(),
                content: "STALE Host A doc".into(),
                ..Default::default()
            },
        });
        store.apply_memory_update(MemoryUpdate::DocumentFailed {
            key: "boot-a".into(),
            request_seq: mem_doc_seq,
            message: "stale doc fail".into(),
        });
        store.apply_memory_update(MemoryUpdate::LoadFailed {
            key: "boot-a".into(),
            request_seq: mem_list_seq,
            message: "stale load fail".into(),
        });
        store.memory.with_untracked(|m| {
            assert_eq!(m.bound_boot.as_deref(), Some("boot-b"));
            assert_eq!(
                m.selected.as_ref().map(|d| d.content.as_str()),
                Some("Host B doc")
            );
            assert_eq!(m.doc_error, None);
            assert_eq!(m.error, None);
        });
    });
}

#[tokio::test]
async fn multi_domain_mnt_mem_enumerates_filters_searches_and_counts_revisions_across_all_domains()
{
    let key_personal = revision_target_key("USER.md");
    let key_proj = revision_target_key("notes/arch.md");
    let fs = Arc::new(MemFs::writable());
    create_tree(
        &fs,
        &[
            (0, 1, "mnt", FileKind::Dir),
            (1, 2, "mem", FileKind::Dir),
            (2, 10, "default", FileKind::Dir),
            (10, 11, "MEMORY.md", FileKind::File),
            (2, 20, "personal", FileKind::Dir),
            (20, 21, "USER.md", FileKind::File),
            (20, 22, ".revisions", FileKind::Dir),
            (22, 23, &key_personal, FileKind::Dir),
            (23, 24, "history.json", FileKind::File),
            (2, 30, "continuity", FileKind::Dir),
            (30, 31, "handoff.md", FileKind::File),
            (2, 40, "project:alpha", FileKind::Dir),
            (40, 41, "notes", FileKind::Dir),
            (41, 42, "arch.md", FileKind::File),
            (40, 43, ".revisions", FileKind::Dir),
            (43, 44, &key_proj, FileKind::Dir),
            (44, 45, "history.json", FileKind::File),
            (2, 46, "app:slack", FileKind::Dir),
            (46, 47, "channel.md", FileKind::File),
            (2, 60, "recall", FileKind::Dir),
            (60, 61, "release", FileKind::File),
            (20, 62, "recall", FileKind::Dir),
            (62, 63, "coffee", FileKind::File),
            // Single-domain `/memory` also exists on the Host; populated `/mnt/mem` must take precedence.
            (0, 50, "memory", FileKind::Dir),
            (50, 51, "MEMORY.md", FileKind::File),
        ],
    )
    .await;

    let shell = Shell::new(InProcessTransport::new(fs));
    shell
        .write("/mnt/mem/default/MEMORY.md", b"# Default release notes")
        .await
        .expect("write default");
    shell
        .write("/mnt/mem/personal/USER.md", b"# Personal coffee preference")
        .await
        .expect("write personal");
    shell
        .write(
            &format!("/mnt/mem/personal/.revisions/{key_personal}/history.json"),
            br#"{"entries":[{"revision_id":"r1"},{"revision_id":"r2"}]}"#,
        )
        .await
        .expect("write personal history");
    shell
        .write(
            "/mnt/mem/continuity/handoff.md",
            b"# Continuity release handoff",
        )
        .await
        .expect("write continuity");
    shell
        .write(
            "/mnt/mem/project:alpha/notes/arch.md",
            b"# Alpha release architecture",
        )
        .await
        .expect("write project:alpha");
    shell
        .write(
            &format!("/mnt/mem/project:alpha/.revisions/{key_proj}/history.json"),
            br#"{"entries":[{"revision_id":"p1"}]}"#,
        )
        .await
        .expect("write project history");
    shell
        .write("/mnt/mem/app:slack/channel.md", b"# Slack release updates")
        .await
        .expect("write app:slack");

    let root = resolve_memory_root(&shell).await.expect("resolve /mnt/mem");
    assert_eq!(root, "/mnt/mem");

    let (domains, entries) = list_memory_entries(&shell, &root, "default")
        .await
        .expect("list /mnt/mem");
    assert_eq!(
        domains,
        vec![
            "app:slack",
            "continuity",
            "default",
            "personal",
            "project:alpha"
        ]
    );
    assert_eq!(entries.len(), 5);

    // Identical relative paths and tied scores retain the Store's identity and order.
    let ranked = json!([
        {"domain":"project:alpha","relative_path":"USER.md","score":4,"recency":21,"snippet":"first"},
        {"domain":"personal","relative_path":"USER.md","score":4,"recency":20,"snippet":"second"}
    ]);
    shell
        .write("/mnt/mem/recall/release", ranked.to_string().as_bytes())
        .await
        .unwrap();
    let all_hits = search_memory(&shell, &root, "all", "release")
        .await
        .unwrap();
    assert_eq!(all_hits[0].domain, "project:alpha");
    assert_eq!(all_hits[1].domain, "personal");
    let scoped = json!([ranked[1]]);
    shell
        .write(
            "/mnt/mem/personal/recall/coffee",
            scoped.to_string().as_bytes(),
        )
        .await
        .unwrap();
    let personal_hits = search_memory(&shell, &root, "personal", "coffee")
        .await
        .unwrap();
    assert_eq!(personal_hits, all_hits[1..]);

    let personal_doc = read_memory_document(&shell, &root, "personal", "USER.md", None)
        .await
        .expect("read personal USER.md");
    assert_eq!(personal_doc.revisions, 2);

    let proj_doc = read_memory_document(
        &shell,
        &root,
        "project:alpha",
        "notes/arch.md",
        Some("/mnt/mem/project:alpha/notes/arch.md"),
    )
    .await
    .expect("read project:alpha arch.md");
    assert_eq!(proj_doc.revisions, 1);

    // An empty placeholder `/mnt/mem` falls back cleanly to single-domain `/memory`.
    let fallback_fs = Arc::new(MemFs::writable());
    create_tree(
        &fallback_fs,
        &[
            (0, 1, "mnt", FileKind::Dir),
            (1, 2, "mem", FileKind::Dir),
            (0, 3, "memory", FileKind::Dir),
            (3, 4, "USER.md", FileKind::File),
        ],
    )
    .await;
    let fallback_shell = Shell::new(InProcessTransport::new(fallback_fs));
    assert_eq!(
        resolve_memory_root(&fallback_shell).await.as_deref(),
        Some("/memory")
    );
}

#[path = "tests/mounted.rs"]
mod mounted;
