use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::*;

#[tokio::test]
async fn shared_write_queue_serializes_waiters_in_strict_fifo_order() {
    let queue = SharedWriteQueueRegistry::new();
    let cancel = CancellationToken::new();
    let order = Arc::new(Mutex::new(Vec::new()));

    let first = queue
        .acquire_grants_fifo(&["repo-grant".to_string()], "writer-1", &cancel)
        .await
        .unwrap();
    assert!(queue.is_grant_busy("repo-grant"));
    assert_eq!(
        queue.active_writer("repo-grant").as_deref(),
        Some("writer-1")
    );

    let mut handles = Vec::new();
    for idx in 2..=4 {
        let q = queue.clone();
        let c = cancel.clone();
        let o = Arc::clone(&order);
        handles.push(tokio::spawn(async move {
            let guard = q
                .acquire_grants_fifo(&["repo-grant".to_string()], &format!("writer-{idx}"), &c)
                .await
                .unwrap();
            o.lock().unwrap().push(idx);
            tokio::time::sleep(Duration::from_millis(10)).await;
            drop(guard);
        }));
        // Ensure deterministic FIFO registration order across tasks.
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    drop(first);
    for handle in handles {
        handle.await.unwrap();
    }
    assert_eq!(*order.lock().unwrap(), vec![2, 3, 4]);
    assert!(!queue.is_grant_busy("repo-grant"));
}

#[tokio::test]
async fn cancelled_waiter_does_not_starve_subsequent_fifo_waiters() {
    let queue = SharedWriteQueueRegistry::new();
    let hold_cancel = CancellationToken::new();
    let waiter2_cancel = CancellationToken::new();
    let waiter3_cancel = CancellationToken::new();

    let first = queue
        .acquire_grants_fifo(&["repo".to_string()], "writer-1", &hold_cancel)
        .await
        .unwrap();

    let q2 = queue.clone();
    let c2 = waiter2_cancel.clone();
    let h2 = tokio::spawn(async move {
        q2.acquire_grants_fifo(&["repo".to_string()], "writer-2", &c2)
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    let q3 = queue.clone();
    let c3 = waiter3_cancel.clone();
    let h3 = tokio::spawn(async move {
        q3.acquire_grants_fifo(&["repo".to_string()], "writer-3", &c3)
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    waiter2_cancel.cancel();
    assert!(h2.await.unwrap().is_err());

    drop(first);
    let g3 = tokio::time::timeout(Duration::from_secs(2), h3)
        .await
        .expect("waiter 3 must wake after cancelled waiter 2")
        .unwrap()
        .unwrap();
    drop(g3);
    assert!(!queue.is_grant_busy("repo"));
}

#[test]
fn resolve_effective_write_mode_tiers_and_escalates_on_contention() {
    let queue = SharedWriteQueueRegistry::new();
    let rw_mount = SpawnHostMount {
        grant: "repo-rw".to_string(),
        target: PathBuf::from("/mnt/repo"),
        access: SpawnMountAccess::ReadWrite,
    };
    let ro_mount = SpawnHostMount {
        grant: "repo-ro".to_string(),
        target: PathBuf::from("/mnt/repo"),
        access: SpawnMountAccess::ReadOnly,
    };

    assert_eq!(
        resolve_effective_write_mode(true, None, false, std::slice::from_ref(&ro_mount), &queue)
            .unwrap(),
        WorkstreamWriteMode::ReadOnly
    );
    assert!(
        resolve_effective_write_mode(
            true,
            Some(WorkstreamWriteMode::SharedQueue),
            false,
            std::slice::from_ref(&ro_mount),
            &queue,
        )
        .is_err()
    );
    assert_eq!(
        resolve_effective_write_mode(false, None, false, std::slice::from_ref(&rw_mount), &queue)
            .unwrap(),
        WorkstreamWriteMode::SharedQueue
    );

    // Simulate active shared_queue holder and request long-running contention escalation.
    {
        let mut guard = queue.state.lock().unwrap();
        let lock_id = guard.alloc_id();
        guard.active.push(ActiveResourceLock {
            lock_id,
            owner: "active-writer".to_string(),
            resources: vec![OpaqueResourcePath::from_grant_id("repo-rw")],
        });
    }
    assert_eq!(
        resolve_effective_write_mode(false, None, true, &[rw_mount], &queue).unwrap(),
        WorkstreamWriteMode::Worktree
    );
}

#[tokio::test]
async fn aliased_and_nested_grants_serialize_while_disjoint_siblings_run_concurrently() {
    let queue = SharedWriteQueueRegistry::new();
    let cancel = CancellationToken::new();

    let repo_root =
        OpaqueResourcePath::from_tokens(vec!["h0".into(), "h1".into(), "h_repo".into()]).unwrap();
    let repo_alias =
        OpaqueResourcePath::from_tokens(vec!["h0".into(), "h1".into(), "h_repo".into()]).unwrap();
    let repo_subdir = OpaqueResourcePath::from_tokens(vec![
        "h0".into(),
        "h1".into(),
        "h_repo".into(),
        "h_sub".into(),
    ])
    .unwrap();
    let sibling_repo =
        OpaqueResourcePath::from_tokens(vec!["h0".into(), "h1".into(), "h_other".into()]).unwrap();

    assert!(repo_root.overlaps(&repo_alias));
    assert!(repo_root.overlaps(&repo_subdir));
    assert!(repo_subdir.overlaps(&repo_root));
    assert!(!repo_root.overlaps(&sibling_repo));

    // Hold lock via grant A on repo_root.
    let g_root = queue
        .acquire_resources_fifo(std::slice::from_ref(&repo_root), "writer-root", &cancel)
        .await
        .unwrap();

    // Disjoint sibling acquires immediately without waiting.
    let g_sibling = tokio::time::timeout(
        Duration::from_millis(200),
        queue.acquire_resources_fifo(std::slice::from_ref(&sibling_repo), "writer-other", &cancel),
    )
    .await
    .expect("disjoint sibling should not wait")
    .unwrap();
    drop(g_sibling);

    // Contention escalation detects busy writer through an aliased or nested grant.
    let alias_mount = SpawnHostMount {
        grant: "grant-alias".to_string(),
        target: PathBuf::from("/mnt/alias"),
        access: SpawnMountAccess::ReadWrite,
    };
    assert_eq!(
        resolve_effective_write_mode_with_resources(
            false,
            None,
            true,
            std::slice::from_ref(&alias_mount),
            std::slice::from_ref(&repo_subdir),
            &queue,
        )
        .unwrap(),
        WorkstreamWriteMode::Worktree
    );

    // Aliased grant B and nested grant C serialize strictly in FIFO order behind grant A.
    let order = Arc::new(Mutex::new(Vec::new()));
    let q_alias = queue.clone();
    let c_alias = cancel.clone();
    let o_alias = Arc::clone(&order);
    let r_alias = repo_alias.clone();
    let h_alias = tokio::spawn(async move {
        let guard = q_alias
            .acquire_resources_fifo(&[r_alias], "writer-alias", &c_alias)
            .await
            .unwrap();
        o_alias.lock().unwrap().push("alias");
        tokio::time::sleep(Duration::from_millis(15)).await;
        drop(guard);
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    let q_sub = queue.clone();
    let c_sub = cancel.clone();
    let o_sub = Arc::clone(&order);
    let r_sub = repo_subdir.clone();
    let h_sub = tokio::spawn(async move {
        let guard = q_sub
            .acquire_resources_fifo(&[r_sub], "writer-sub", &c_sub)
            .await
            .unwrap();
        o_sub.lock().unwrap().push("subdir");
        drop(guard);
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    // Neither waiter has entered while root lock is held.
    assert!(order.lock().unwrap().is_empty());
    drop(g_root);
    h_alias.await.unwrap();
    h_sub.await.unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["alias", "subdir"]);
    assert!(!queue.is_resource_busy(&repo_root));
}

#[tokio::test]
async fn cancelling_overlapping_parent_waiter_unblocks_disjoint_child_waiter() {
    let queue = SharedWriteQueueRegistry::new();
    let c_root = CancellationToken::new();
    let c_parent = CancellationToken::new();
    let c_child_b = CancellationToken::new();

    let repo = OpaqueResourcePath::from_tokens(vec!["r".into(), "repo".into()]).unwrap();
    let sub_a =
        OpaqueResourcePath::from_tokens(vec!["r".into(), "repo".into(), "a".into()]).unwrap();
    let sub_b =
        OpaqueResourcePath::from_tokens(vec!["r".into(), "repo".into(), "b".into()]).unwrap();

    let g_a = queue
        .acquire_resources_fifo(&[sub_a], "writer-a", &c_root)
        .await
        .unwrap();

    // Parent waits behind sub_a; sub_b waits behind parent for FIFO fairness.
    let q_p = queue.clone();
    let cp = c_parent.clone();
    let h_parent = tokio::spawn(async move {
        q_p.acquire_resources_fifo(&[repo], "writer-parent", &cp)
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    let q_b = queue.clone();
    let cb = c_child_b.clone();
    let h_b =
        tokio::spawn(async move { q_b.acquire_resources_fifo(&[sub_b], "writer-b", &cb).await });
    tokio::time::sleep(Duration::from_millis(15)).await;

    // Cancelling the parent waiter must immediately unblock sub_b even while sub_a stays held.
    c_parent.cancel();
    assert!(h_parent.await.unwrap().is_err());
    let g_b = tokio::time::timeout(Duration::from_secs(2), h_b)
        .await
        .expect("sub_b must wake when parent waiter cancels")
        .unwrap()
        .unwrap();
    drop(g_b);
    drop(g_a);
}

#[tokio::test]
async fn dropping_waiter_future_mid_wait_never_leaks_lock_or_blocks_subsequent_waiters() {
    let queue = SharedWriteQueueRegistry::new();
    let cancel = CancellationToken::new();
    let repo = OpaqueResourcePath::from_tokens(vec!["r".into(), "repo".into()]).unwrap();

    let g1 = queue
        .acquire_resources_fifo(std::slice::from_ref(&repo), "writer-1", &cancel)
        .await
        .unwrap();

    // Waiter 2 times out via tokio::time::timeout (dropping the acquire future without firing cancel).
    let q2 = queue.clone();
    let r2 = repo.clone();
    let c2 = cancel.clone();
    let dropped_res = tokio::time::timeout(
        Duration::from_millis(20),
        q2.acquire_resources_fifo(&[r2], "writer-2-dropped", &c2),
    )
    .await;
    assert!(
        dropped_res.is_err(),
        "waiter 2 must time out while g1 holds lock"
    );

    // Waiter 3 queues behind g1 and must immediately acquire when g1 drops.
    let q3 = queue.clone();
    let r3 = repo.clone();
    let c3 = cancel.clone();
    let h3 = tokio::spawn(async move { q3.acquire_resources_fifo(&[r3], "writer-3", &c3).await });
    tokio::time::sleep(Duration::from_millis(15)).await;
    drop(g1);

    let g3 = tokio::time::timeout(Duration::from_secs(2), h3)
        .await
        .expect("writer 3 must not deadlock behind dropped waiter 2")
        .unwrap()
        .unwrap();
    assert_eq!(
        queue.active_writer_for_resource(&repo).as_deref(),
        Some("writer-3")
    );
    drop(g3);
    assert!(!queue.is_resource_busy(&repo));
}

#[tokio::test]
async fn queued_waiter_counts_as_busy_and_multi_mount_or_explicit_shared_queue_never_escalates() {
    assert!(OpaqueResourcePath::from_tokens(Vec::new()).is_none());
    assert!(OpaqueResourcePath::from_tokens(vec![String::new()]).is_none());
    let empty_deser: OpaqueResourcePath = serde_json::from_str("[]").unwrap();
    let non_empty = OpaqueResourcePath::from_grant_id("g1");
    assert!(empty_deser.overlaps(&non_empty));

    let queue = SharedWriteQueueRegistry::new();
    let cancel = CancellationToken::new();
    let repo = OpaqueResourcePath::from_tokens(vec!["r".into(), "repo".into()]).unwrap();
    let sub_a =
        OpaqueResourcePath::from_tokens(vec!["r".into(), "repo".into(), "a".into()]).unwrap();
    let sub_b =
        OpaqueResourcePath::from_tokens(vec!["r".into(), "repo".into(), "b".into()]).unwrap();

    let g_a = queue
        .acquire_resources_fifo(std::slice::from_ref(&sub_a), "writer-a", &cancel)
        .await
        .unwrap();
    let q_p = queue.clone();
    let c_p = CancellationToken::new();
    let c_p_task = c_p.clone();
    let h_p = tokio::spawn(async move {
        q_p.acquire_resources_fifo(&[repo], "parent", &c_p_task)
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    assert!(queue.is_any_resource_busy(std::slice::from_ref(&sub_b)));

    let m1 = SpawnHostMount {
        grant: "g-a".to_string(),
        target: PathBuf::from("/mnt/a"),
        access: SpawnMountAccess::ReadWrite,
    };
    let m2 = SpawnHostMount {
        grant: "g-b".to_string(),
        target: PathBuf::from("/mnt/b"),
        access: SpawnMountAccess::ReadWrite,
    };
    assert_eq!(
        resolve_effective_write_mode_with_resources(
            false,
            Some(WorkstreamWriteMode::SharedQueue),
            true,
            std::slice::from_ref(&m1),
            std::slice::from_ref(&sub_b),
            &queue,
        )
        .unwrap(),
        WorkstreamWriteMode::SharedQueue
    );
    assert_eq!(
        resolve_effective_write_mode_with_resources(
            false,
            None,
            true,
            &[m1, m2],
            std::slice::from_ref(&sub_b),
            &queue,
        )
        .unwrap(),
        WorkstreamWriteMode::SharedQueue
    );

    c_p.cancel();
    let _ = h_p.await;
    drop(g_a);
}
