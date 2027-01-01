#![allow(clippy::expect_used, reason = "integration test helpers")]
//! Property-based tests for kernel namespace path normalization, mount
//! precedence, union ordering, and capability confinement.

use std::sync::Arc;

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Request, Stat,
};
use alan_kernel::{Access, Namespace, Unreachable};
use async_trait::async_trait;
use proptest::prelude::*;

/// Minimal tagged in-process server that identifies itself via `Qid.path`.
struct TaggedServer {
    id: u64,
}

#[async_trait]
impl FileServer for TaggedServer {
    async fn walk(&self, _fid: Fid, _newfid: Fid, _names: &[String]) -> Result<Qid, ErrorCode> {
        Ok(Qid {
            kind: FileKind::File,
            version: 1,
            path: self.id,
        })
    }

    async fn open(&self, _fid: Fid, _mode: OpenMode) -> Result<Qid, ErrorCode> {
        Ok(Qid {
            kind: FileKind::File,
            version: 1,
            path: self.id,
        })
    }

    async fn read(&self, _fid: Fid, _offset: Offset, _count: u32) -> Result<Vec<u8>, ErrorCode> {
        Ok(self.id.to_le_bytes().to_vec())
    }

    async fn write(&self, _fid: Fid, _offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        Ok(data.len() as u32)
    }

    async fn stat(&self, _fid: Fid) -> Result<Stat, ErrorCode> {
        Ok(Stat {
            name: format!("srv-{}", self.id),
            qid: Qid {
                kind: FileKind::File,
                version: 1,
                path: self.id,
            },
            length: 0,
            executable: false,
            writable: true,
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Ok(Qid {
            kind,
            version: 1,
            path: self.id,
        })
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Ok(())
    }

    async fn clunk(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Ok(())
    }

    async fn discard(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Ok(())
    }
}

fn tagged_transport(id: u64) -> InProcessTransport {
    InProcessTransport::new(Arc::new(TaggedServer { id }))
}

fn arb_segment() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_-]{0,8}"
}

fn arb_segments(min: usize, max: usize) -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(arb_segment(), min..=max)
}

fn arb_access() -> impl Strategy<Value = Access> {
    prop_oneof![Just(Access::ReadOnly), Just(Access::ReadWrite)]
}

fn join_abs(segments: &[String]) -> String {
    if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segments.join("/"))
    }
}

async fn resolved_server_id(resolved: &alan_kernel::Resolved) -> u64 {
    match resolved
        .call(Request::Stat { fid: Fid::ROOT })
        .await
        .expect("stat succeeds")
    {
        alan_ap::Response::Stat { stat } => stat.qid.path,
        other => panic!("unexpected response: {other:?}"),
    }
}

proptest! {
    #[test]
    fn redundant_slashes_normalize_identically(
        prefix in arb_segments(0, 3),
        tail in arb_segments(0, 3),
        leading_slashes in 1usize..=4,
        trailing_slashes in 0usize..=3,
        sep_slashes in 1usize..=3,
        access in arb_access(),
    ) {
        let mut ns = Namespace::new();
        let mount_at = join_abs(&prefix);
        ns.mount(&mount_at, tagged_transport(42), access);

        let mut full = prefix;
        full.extend(tail.iter().cloned());

        let canonical = join_abs(&full);
        let messy = if full.is_empty() {
            "/".repeat(leading_slashes + trailing_slashes)
        } else {
            format!(
                "{}{}{}",
                "/".repeat(leading_slashes),
                full.join(&"/".repeat(sep_slashes)),
                "/".repeat(trailing_slashes)
            )
        };

        let r_canonical = ns.resolve(&canonical).expect("canonical path resolves");
        let r_messy = ns.resolve(&messy).expect("messy path resolves");
        prop_assert_eq!(&r_canonical.rel, &r_messy.rel);
        prop_assert_eq!(r_canonical.access, r_messy.access);
        prop_assert_eq!(r_canonical.rel, tail);
    }

    #[test]
    fn longest_prefix_always_wins_regardless_of_mount_order(
        base in arb_segments(0, 2),
        extra in arb_segments(1, 2),
        tail in arb_segments(0, 3),
        deep_first in any::<bool>(),
        base_access in arb_access(),
        deep_access in arb_access(),
    ) {
        let mut deep = base.clone();
        deep.extend(extra);

        let base_path = join_abs(&base);
        let deep_path = join_abs(&deep);
        let mut target = deep;
        target.extend(tail.iter().cloned());
        let target_path = join_abs(&target);

        let mut ns = Namespace::new();
        if deep_first {
            ns.mount(&deep_path, tagged_transport(2), deep_access);
            ns.mount(&base_path, tagged_transport(1), base_access);
        } else {
            ns.mount(&base_path, tagged_transport(1), base_access);
            ns.mount(&deep_path, tagged_transport(2), deep_access);
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let resolved = ns.resolve(&target_path).expect("target resolves");
        let id = rt.block_on(resolved_server_id(&resolved));
        prop_assert_eq!(id, 2);
        prop_assert_eq!(resolved.rel, tail);
        prop_assert_eq!(resolved.access, deep_access);

        // resolve_candidates must never leak the shallower ancestor mount.
        let candidates = ns.resolve_candidates(&target_path);
        prop_assert_eq!(candidates.len(), 1);
        let cand_id = rt.block_on(resolved_server_id(&candidates[0]));
        prop_assert_eq!(cand_id, 2);
    }

    #[test]
    fn equal_prefix_mounts_prefer_most_recent_and_preserve_reverse_union_order(
        prefix in arb_segments(0, 3),
        tail in arb_segments(0, 2),
        count in 2usize..=5,
    ) {
        let mount_path = join_abs(&prefix);
        let mut target = prefix;
        target.extend(tail);
        let target_path = join_abs(&target);

        let mut ns = Namespace::new();
        for id in 1..=(count as u64) {
            ns.mount(&mount_path, tagged_transport(id), Access::ReadOnly);
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");

        let resolved = ns.resolve(&target_path).expect("resolves");
        let winner_id = rt.block_on(resolved_server_id(&resolved));
        prop_assert_eq!(winner_id, count as u64);

        let candidates = ns.resolve_candidates(&target_path);
        prop_assert_eq!(candidates.len(), count);
        let candidate_ids: Vec<u64> = rt.block_on(async {
            let mut ids = Vec::with_capacity(candidates.len());
            for c in &candidates {
                ids.push(resolved_server_id(c).await);
            }
            ids
        });
        let expected: Vec<u64> = (1..=(count as u64)).rev().collect();
        prop_assert_eq!(candidate_ids, expected);
    }

    #[test]
    fn read_only_mounts_never_allow_mutations_or_projection_escalation(
        prefix in arb_segments(0, 3),
        target_prefix in arb_segments(0, 3),
    ) {
        let source_path = join_abs(&prefix);
        let target_path = join_abs(&target_prefix);

        let mut ns = Namespace::new();
        ns.mount(&source_path, tagged_transport(7), Access::ReadOnly);

        // Projection cannot escalate ReadOnly -> ReadWrite.
        let escalated = ns.project_mounts([(&*target_path, &*source_path, Access::ReadWrite)]);
        prop_assert!(matches!(escalated, Err(Unreachable)));

        // Projection keeping ReadOnly succeeds and rejects all mutating requests.
        let projected = ns
            .project_mounts([(&*target_path, &*source_path, Access::ReadOnly)])
            .expect("read-only projection succeeds");
        let resolved = projected.resolve(&target_path).expect("resolves");
        prop_assert_eq!(resolved.access, Access::ReadOnly);

        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let mutating_requests = [
                Request::Write {
                    fid: Fid::ROOT,
                    offset: 0,
                    data: vec![1, 2, 3],
                },
                Request::Create {
                    fid: Fid::ROOT,
                    newfid: Fid::new(1),
                    name: "x".to_string(),
                    kind: FileKind::File,
                },
                Request::Remove { fid: Fid::ROOT },
                Request::Open {
                    fid: Fid::ROOT,
                    mode: OpenMode::Write,
                },
                Request::Open {
                    fid: Fid::ROOT,
                    mode: OpenMode::WriteExclusive,
                },
                Request::Open {
                    fid: Fid::ROOT,
                    mode: OpenMode::ReadWrite,
                },
            ];
            for req in mutating_requests {
                assert_eq!(resolved.call(req).await, Err(ErrorCode::NoAccess));
            }
            // Stat masks writable to false on read-only mounts.
            match resolved
                .call(Request::Stat { fid: Fid::ROOT })
                .await
                .expect("stat allowed")
            {
                alan_ap::Response::Stat { stat } => assert!(!stat.writable),
                other => panic!("unexpected response: {other:?}"),
            }
        });
    }

    #[test]
    fn child_namespace_mutations_do_not_affect_parent(
        prefix in arb_segments(1, 3),
        extra in arb_segments(1, 2),
    ) {
        let mount_path = join_abs(&prefix);
        let extra_path = join_abs(&extra);

        let mut parent = Namespace::new();
        parent.mount(&mount_path, tagged_transport(1), Access::ReadWrite);

        let mut child = parent.child();
        child.unmount(&mount_path);
        child.mount(&extra_path, tagged_transport(2), Access::ReadOnly);

        prop_assert!(parent.resolve(&mount_path).is_ok());
        if extra_path != mount_path && !extra_path.starts_with(&format!("{mount_path}/")) {
            prop_assert!(matches!(parent.resolve(&extra_path), Err(Unreachable)));
        }
    }
}
