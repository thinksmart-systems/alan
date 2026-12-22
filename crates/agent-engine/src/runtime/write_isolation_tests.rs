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
        let mut guard = queue.queues.lock().unwrap();
        guard.insert(
            "repo-rw".to_string(),
            GrantQueueState {
                active_owner: Some("active-writer".to_string()),
                waiters: VecDeque::new(),
            },
        );
    }
    assert_eq!(
        resolve_effective_write_mode(false, None, true, &[rw_mount], &queue).unwrap(),
        WorkstreamWriteMode::Worktree
    );
}
