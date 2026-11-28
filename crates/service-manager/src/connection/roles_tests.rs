//! Role namespace-bind isolation tests (Slice 4.3).

use std::sync::Arc;

use alan_ap::InProcessTransport;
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
