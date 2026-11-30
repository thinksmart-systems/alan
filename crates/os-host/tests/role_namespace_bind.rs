//! Slice 4.3 integration coverage: per-process role binds in an embedded host.

use std::collections::BTreeMap;
use std::path::Path;

use alan_agent_engine::{LlmClient, LlmProvider as ProviderId};
use alan_llm::MockLlmProvider;
use alan_os_host::embed::{EmbeddedAlan, EmbeddedConfig, LlmSource, SessionOptions};
use alan_service_manager::{
    ConnectionCredential, ConnectionProfile, ConnectionsFile, CredentialKind,
};

const ROLE_TARGET: &str = "accounts/openai-main/call/gpt-5.4";

fn aggregate() -> ConnectionsFile {
    let at = "2026-01-01T00:00:00Z".parse().unwrap();
    let mut file = ConnectionsFile::default();
    file.credentials.insert(
        "openai-cred".to_string(),
        ConnectionCredential {
            kind: CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "OpenAI".to_string(),
            backend: "host_credential_store".to_string(),
        },
    );
    file.profiles.insert(
        "openai-main".to_string(),
        ConnectionProfile {
            provider: ProviderId::OpenAiResponses,
            label: Some("OpenAI".to_string()),
            credential_id: Some("openai-cred".to_string()),
            created_at: at,
            updated_at: at,
            source: "managed".to_string(),
            settings: BTreeMap::from([("model".to_string(), "gpt-5.4".to_string())]),
        },
    );
    file.default_profile = Some("openai-main".to_string());
    file
}

fn write_roles(dir: &Path, roles: &[&str]) {
    let mut text = String::from("version = 1\n");
    for role in roles {
        text.push_str(&format!("\n[{role}]\ntarget = \"{ROLE_TARGET}\"\n"));
    }
    std::fs::write(dir.join("roles.toml"), text).unwrap();
}

fn connection_dir(system_root: &Path) -> std::path::PathBuf {
    let dir = system_root.join("services").join("connections");
    std::fs::create_dir_all(&dir).unwrap();
    aggregate()
        .save_to_path(&dir.join("connections.toml"))
        .unwrap();
    dir
}

fn boot(system_root: &Path) -> impl std::future::Future<Output = anyhow::Result<EmbeddedAlan>> {
    EmbeddedAlan::boot(EmbeddedConfig::isolated(
        system_root.to_path_buf(),
        LlmSource::Client(LlmClient::new(MockLlmProvider::new())),
    ))
}

#[tokio::test]
async fn roles_bind_per_process_and_withhold_unbound_capabilities() {
    let temp = tempfile::tempdir().unwrap();
    let system_root = temp.path().join("system-store");
    let conn_dir = connection_dir(&system_root);
    write_roles(&conn_dir, &["default", "system1"]);

    let app = boot(&system_root).await.unwrap();

    // The host login namespace sees the bound roles and not the withheld one.
    let shell = app.shell();
    let default_entries = shell.ls("/mnt/llm/default").await.unwrap();
    assert!(
        default_entries.contains(&"clone".to_string()),
        "bound default exposes a callable: {default_entries:?}"
    );
    assert!(shell.ls("/mnt/llm/system1").await.is_ok());
    assert!(
        shell.ls("/mnt/llm/system2").await.is_err(),
        "unbound system2 is withheld"
    );

    // A child Agent session keeps the same per-process binds and withholding.
    let session = app.open_session(SessionOptions::default()).await.unwrap();
    let child = app
        .spawn_child_session(session.pid(), SessionOptions::default())
        .await
        .unwrap();
    let child_shell = child.shell().clone();
    assert!(child_shell.ls("/mnt/llm/default").await.is_ok());
    assert!(child_shell.ls("/mnt/llm/system1").await.is_ok());
    assert!(
        child_shell.ls("/mnt/llm/system2").await.is_err(),
        "child Agent Process must withhold unbound system2"
    );
    child.close().await.unwrap();
    app.close_session(session.pid()).await.unwrap();
    app.shutdown().await.unwrap();

    // Rebinding switches the exposed role on the next launch.
    write_roles(&system_root.join("connections"), &["default", "system2"]);
    let app = boot(&system_root).await.unwrap();
    let shell = app.shell();
    assert!(shell.ls("/mnt/llm/system1").await.is_err());
    assert!(shell.ls("/mnt/llm/system2").await.is_ok());
    app.shutdown().await.unwrap();
}
