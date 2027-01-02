//! Role namespace-bind isolation tests (Slice 4.3).

use std::sync::Arc;

use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace};
use alan_llm::MockLlmProvider;
use alan_llm::routing::ProviderPreset;
use alan_shell::Shell;

use super::*;
use crate::connection::store::{RoleTarget, RolesFile};

fn llmfs_with_account() -> Arc<alan_llmfs::LlmFs> {
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_account(
        "acc1",
        Some(ProviderPreset::OpenAi),
        None,
        Some("https://api.openai.com/v1".to_string()),
        Some("openai-main".to_string()),
        vec![(
            "gpt-5.4".to_string(),
            Box::new(MockLlmProvider::new()) as Box<dyn alan_llm::LlmProvider>,
        )],
    );
    llmfs
}

fn shell_for(namespace: LiveNamespace) -> Shell {
    Shell::new(InProcessTransport::new(Arc::new(MountFs::new(
        namespace.snapshot(),
    ))))
}

#[tokio::test]
async fn bound_role_resolves_callable_and_unbound_role_is_withheld() {
    let llmfs = llmfs_with_account();
    let mut base = Namespace::new();
    base.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadOnly,
    );
    let namespace = LiveNamespace::new(base);

    let mut roles = RolesFile::default();
    roles
        .set(
            "default",
            Some(RoleTarget::new("accounts/acc1/call/gpt-5.4")),
        )
        .unwrap();
    apply_role_binds(&namespace, llmfs.clone(), &roles);

    let shell = shell_for(namespace);

    // Bound default role exposes the target callable directly at `/mnt/llm/default`.
    let entries = shell.ls("/mnt/llm/default").await.unwrap();
    for expected in ["clone", "decide", "evaluate", "capabilities", "meter"] {
        assert!(
            entries.contains(&expected.to_string()),
            "default role exposes `{expected}`: {entries:?}"
        );
    }

    // Withheld system1/system2 are absent: walking them fails cleanly.
    assert!(shell.ls("/mnt/llm/system1").await.is_err());
    assert!(shell.ls("/mnt/llm/system2").await.is_err());
}

#[tokio::test]
async fn rebinding_a_role_switches_target_and_withholding_omits_bind() {
    let llmfs = llmfs_with_account();
    let mut base = Namespace::new();
    base.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadOnly,
    );
    let namespace = LiveNamespace::new(base);

    let mut roles = RolesFile::default();
    roles
        .set(
            "system1",
            Some(RoleTarget::new("accounts/acc1/call/gpt-5.4")),
        )
        .unwrap();
    apply_role_binds(&namespace, llmfs.clone(), &roles);
    {
        let shell = shell_for(namespace.clone());
        assert!(shell.ls("/mnt/llm/system1").await.is_ok());
    }

    // Withhold system1 by clearing its binding; the mount is removed.
    roles.set("system1", None).unwrap();
    apply_role_binds(&namespace, llmfs, &roles);
    let shell = shell_for(namespace);
    assert!(
        shell.ls("/mnt/llm/system1").await.is_err(),
        "withheld system1 must be absent"
    );
}

#[tokio::test]
async fn blocked_role_events_do_not_hold_the_fid_lock() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;
    use std::time::Duration;

    let llmfs = llmfs_with_account();
    let fs = SubtreeFs::new(
        Arc::new(llmfs.operation_view()),
        "accounts/acc1/call/gpt-5.4",
    );
    fs.walk(Fid::ROOT, Fid::new(1), &["clone".into()])
        .await
        .unwrap();
    fs.open(Fid::new(1), OpenMode::ReadWrite).await.unwrap();
    let id = String::from_utf8(fs.read(Fid::new(1), 0, 64).await.unwrap()).unwrap();
    fs.walk(Fid::ROOT, Fid::new(2), &[id.clone(), "events".into()])
        .await
        .unwrap();
    fs.open(Fid::new(2), OpenMode::Read).await.unwrap();

    let read = fs.read(Fid::new(2), 0, 4096);
    tokio::pin!(read);
    poll_fn(|cx| {
        assert!(read.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    tokio::time::timeout(Duration::from_secs(1), async {
        fs.walk(Fid::ROOT, Fid::new(3), &[id, "ctl".into()])
            .await
            .unwrap();
        fs.open(Fid::new(3), OpenMode::Write).await.unwrap();
        fs.write(Fid::new(3), 0, b"abort").await.unwrap();
        assert!(
            String::from_utf8(read.await.unwrap())
                .unwrap()
                .contains("aborted")
        );
    })
    .await
    .expect("role ctl must progress during an events read");
}

#[tokio::test]
async fn role_mounts_narrow_child_access_and_isolate_operations() {
    let llmfs = llmfs_with_account();
    llmfs.register_account(
        "router",
        None,
        None,
        None,
        None,
        vec![("openai/gpt-5".into(), Box::new(MockLlmProvider::new()))],
    );
    let mut configured = RolesFile::default();
    configured
        .set(
            "default",
            Some(RoleTarget::new("accounts/router/call/openai/gpt-5")),
        )
        .unwrap();
    configured
        .set(
            "system1",
            Some(RoleTarget::new("accounts/acc1/call/gpt-5.4")),
        )
        .unwrap();
    let parent = LiveNamespace::new(Namespace::new());
    let roles = RoleMounts::root(llmfs, &configured);
    roles.mount(&parent);
    let parent_shell = shell_for(parent.clone());
    let resolved = parent.snapshot().resolve("/mnt/llm/default").unwrap();
    resolved
        .call(alan_ap::Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(41),
            names: vec!["clone".into()],
        })
        .await
        .unwrap();
    resolved
        .call(alan_ap::Request::Open {
            fid: Fid::new(41),
            mode: OpenMode::ReadWrite,
        })
        .await
        .unwrap();
    let alan_ap::Response::Read { data } = resolved
        .call(alan_ap::Request::Read {
            fid: Fid::new(41),
            offset: 0,
            count: 64,
        })
        .await
        .unwrap()
    else {
        panic!("expected clone id");
    };
    let id = String::from_utf8(data).unwrap();
    assert!(
        parent_shell
            .ls("/mnt/llm/default")
            .await
            .unwrap()
            .contains(&id)
    );

    let requested = parent
        .snapshot()
        .project_mounts([("/mnt/llm/default", "/mnt/llm/default", Access::ReadOnly)])
        .unwrap();
    let child = LiveNamespace::new(requested.clone());
    roles.narrow(&requested).mount(&child);
    assert_eq!(
        child.snapshot().resolve("/mnt/llm/default").unwrap().access,
        Access::ReadOnly
    );
    let child_shell = shell_for(child);
    assert!(
        !child_shell
            .ls("/mnt/llm/default")
            .await
            .unwrap()
            .contains(&id)
    );
    assert!(
        child_shell
            .write(&format!("/mnt/llm/default/{id}/ctl"), b"abort")
            .await
            .is_err()
    );
    assert!(child_shell.ls("/mnt/llm/system1").await.is_err());

    let sibling = LiveNamespace::new(Namespace::new());
    roles.mount(&sibling);
    let sibling_shell = shell_for(sibling);
    assert!(
        sibling_shell
            .cat(&format!("/mnt/llm/default/{id}/status"))
            .await
            .is_err()
    );
    assert!(
        sibling_shell
            .write(&format!("/mnt/llm/default/{id}/ctl"), b"abort")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn role_mount_injects_role_default_reasoning_effort_into_generation() {
    let mock = MockLlmProvider::new();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_account(
        "acc1",
        Some(ProviderPreset::OpenAi),
        None,
        Some("https://api.openai.com/v1".to_string()),
        Some("openai-main".to_string()),
        vec![(
            "gpt-5.4".to_string(),
            Box::new(mock.clone()) as Box<dyn alan_llm::LlmProvider>,
        )],
    );
    let mut base = Namespace::new();
    base.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadOnly,
    );
    let namespace = LiveNamespace::new(base);
    let mut roles = RolesFile::default();
    roles
        .set(
            "system2",
            Some(
                RoleTarget::new("accounts/acc1/call/gpt-5.4")
                    .with_reasoning_effort(Some(alan_llm::ReasoningEffort::High)),
            ),
        )
        .unwrap();
    apply_role_binds(&namespace, llmfs, &roles);

    let resolved = namespace.snapshot().resolve("/mnt/llm/system2").unwrap();
    resolved
        .call(alan_ap::Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(51),
            names: vec!["clone".into()],
        })
        .await
        .unwrap();
    resolved
        .call(alan_ap::Request::Open {
            fid: Fid::new(51),
            mode: OpenMode::ReadWrite,
        })
        .await
        .unwrap();
    let alan_ap::Response::Read { data } = resolved
        .call(alan_ap::Request::Read {
            fid: Fid::new(51),
            offset: 0,
            count: 64,
        })
        .await
        .unwrap()
    else {
        panic!("expected clone id");
    };
    let gen_id = String::from_utf8(data).unwrap();
    resolved
        .call(alan_ap::Request::Clunk { fid: Fid::new(51) })
        .await
        .unwrap();
    resolved
        .call(alan_ap::Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(52),
            names: vec![gen_id, "data".into()],
        })
        .await
        .unwrap();
    resolved
        .call(alan_ap::Request::Open {
            fid: Fid::new(52),
            mode: OpenMode::Write,
        })
        .await
        .unwrap();
    let req = serde_json::json!({
        "version": 2,
        "messages": [{"role": "user", "content": "review this"}],
    });
    resolved
        .call(alan_ap::Request::Write {
            fid: Fid::new(52),
            offset: 0,
            data: serde_json::to_vec(&req).unwrap(),
        })
        .await
        .unwrap();
    resolved
        .call(alan_ap::Request::Clunk { fid: Fid::new(52) })
        .await
        .unwrap();
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let reqs = mock.recorded_requests();
            if !reqs.is_empty() {
                return reqs;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        recorded[0].reasoning.effort,
        Some(alan_llm::ReasoningEffort::High)
    );
}

#[test]
fn pinned_role_mounts_ignore_root_reloads_and_narrow_child_access_fail_closed() {
    let llmfs = llmfs_with_account();
    let mut configured = RolesFile::default();
    configured
        .set("default", Some(RoleTarget::account_call("acc1", "gpt-5.4")))
        .unwrap();
    configured
        .set("system1", Some(RoleTarget::account_call("acc1", "gpt-5.4")))
        .unwrap();

    let mut pinned = RoleMounts::pinned(llmfs.clone(), &configured);
    assert_eq!(pinned.default_target(), Some("accounts/acc1/call/gpt-5.4"));
    assert!(
        !pinned.needs_root_reload_sync(1),
        "pinned roles must never subscribe to Root reload sync"
    );

    let parent = LiveNamespace::new(Namespace::new());
    pinned.mount(&parent);

    // Reloading with a different configured default must not overwrite the pinned mount.
    let mut reloaded = RolesFile::default();
    reloaded
        .set(
            "default",
            Some(RoleTarget::account_call("other", "gpt-5.2")),
        )
        .unwrap();
    pinned.sync_root_after_reload(&parent, llmfs.clone(), &reloaded, 1);
    assert_eq!(pinned.default_target(), Some("accounts/acc1/call/gpt-5.4"));

    // Child with RW /mnt/llm/default inherits the pinned target.
    let rw_child_ns = parent
        .snapshot()
        .project_mounts([("/mnt/llm/default", "/mnt/llm/default", Access::ReadWrite)])
        .unwrap();
    let rw_child = pinned.narrow(&rw_child_ns);
    assert_eq!(
        rw_child.default_target(),
        Some("accounts/acc1/call/gpt-5.4")
    );

    // Child with ReadOnly /mnt/llm/default loses default generation authority fail-closed.
    let ro_child_ns = parent
        .snapshot()
        .project_mounts([("/mnt/llm/default", "/mnt/llm/default", Access::ReadOnly)])
        .unwrap();
    let ro_child = pinned.narrow(&ro_child_ns);
    assert_eq!(ro_child.default_target(), None);

    // Child with omitted /mnt/llm/default also loses default generation authority fail-closed.
    let omitted_child = pinned.narrow(&Namespace::new());
    assert_eq!(omitted_child.default_target(), None);

    // Unknown pinned profile withholds default rather than falling back to roles.toml [default].
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    crate::ConnectionsFile::default()
        .save_to_path(&metadata)
        .unwrap();
    let bindings = crate::ConnectionStoreBindings::new(metadata).unwrap();
    let service = crate::ConnectionService::open(&bindings).unwrap();
    bindings
        .set_role("default", Some(RoleTarget::account_call("acc1", "gpt-5.4")))
        .unwrap();
    let missing_pinned = service.root_role_mounts(llmfs, Some("missing-profile"));
    assert_eq!(missing_pinned.default_target(), None);
}
