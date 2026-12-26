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
    bm25_cjk_search, list_memory_entries, read_memory_document, read_revision_count,
    resolve_memory_root, revision_target_key, search_memory, tokenize_bm25_cjk,
};
use super::types::MemoryEntry;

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
                    "id": "personal/notes-cjk.md",
                    "score": 9.42,
                    "recency": 0.98,
                    "snippet": "关于分布式系统的架构设计与持久化内存检索。"
                }]"#
                .as_bytes(),
            )
            .await
            .expect("write recall hit");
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
    let recall_hits = search_memory(&shell, &root, "all", "default", "架构设计", &entries).await;
    assert_eq!(recall_hits.len(), 1);
    assert_eq!(recall_hits[0].domain, "personal");
    assert_eq!(recall_hits[0].relative_path, "notes-cjk.md");
    assert!(recall_hits[0].score > 9.0);

    // Domain filter excludes hits outside the selected domain.
    let filtered_hits =
        search_memory(&shell, &root, "default", "default", "架构设计", &entries).await;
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
async fn bm25_cjk_fallback_ranks_cjk_and_english_queries_without_recall_endpoint() {
    let shell = make_memory_shell(false).await;
    let (_, entries) = list_memory_entries(&shell, "/mnt/mem", "default")
        .await
        .expect("list entries");

    let cjk_hits = search_memory(&shell, "/mnt/mem", "all", "default", "架构设计", &entries).await;
    assert_eq!(cjk_hits.len(), 1);
    assert_eq!(cjk_hits[0].domain, "personal");
    assert_eq!(cjk_hits[0].relative_path, "notes-cjk.md");

    let en_hits = search_memory(
        &shell,
        "/mnt/mem",
        "all",
        "default",
        "Quartermaster",
        &entries,
    )
    .await;
    assert_eq!(en_hits.len(), 1);
    assert_eq!(en_hits[0].domain, "continuity");
    assert_eq!(en_hits[0].relative_path, "session-summary.md");

    let tokens = tokenize_bm25_cjk("Hello 架构设计 world");
    assert!(tokens.contains(&"hello".to_string()));
    assert!(tokens.contains(&"架构".to_string()));
    assert!(tokens.contains(&"构设".to_string()));
    assert!(tokens.contains(&"设计".to_string()));

    let direct = bm25_cjk_search(
        &[(
            MemoryEntry {
                domain: "default".into(),
                relative_path: "a.md".into(),
                ap_path: "/mnt/mem/default/a.md".into(),
                bytes: 20,
                modified_at: None,
                revisions: 0,
            },
            "Deterministic BM25 indexing".into(),
        )],
        "BM25",
    );
    assert_eq!(direct.len(), 1);
    assert!(direct[0].score > 0.0);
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
    let hits = search_memory(
        &shell,
        "/memory",
        "project:proj-alpha",
        "project:proj-alpha",
        "Architecture",
        &entries,
    )
    .await;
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
