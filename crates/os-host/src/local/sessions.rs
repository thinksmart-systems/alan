use std::path::PathBuf;
use std::sync::Arc;

use alan_agent_engine::{AgentProcessConfig, TrustPosture};
use alan_kernel::Pid;
use alan_service_manager::{HostMountAccess, ServiceManager, SessionLaunchOptions};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{HostCommandPlane, HostProjectMount, LocalRequest, LocalResponse};

/// One Host directory mount to project exclusively onto a newly opened scoped Agent Process.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionMountSpec {
    pub host_path: PathBuf,
    pub access: HostMountAccess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_grant_id: Option<String>,
}

/// Request to open an isolated Workstream / Project Agent Process inside a running `alan9` Host.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_trust_posture_serde"
    )]
    pub trust_posture: Option<TrustPosture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral_rollout: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_mounts: Vec<SessionMountSpec>,
}

mod option_trust_posture_serde {
    use alan_agent_engine::TrustPosture;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub(super) fn serialize<S>(
        value: &Option<TrustPosture>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(posture) => serializer.serialize_some(posture.as_str()),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> std::result::Result<Option<TrustPosture>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?;
        raw.map(|token| {
            let normalized = token.replace('-', "_");
            TrustPosture::from_internal_token(&normalized).map_err(de::Error::custom)
        })
        .transpose()
    }
}

/// Result returned when an isolated Workstream / Project Agent Process is opened on the Host.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenedSession {
    pub boot_id: Uuid,
    pub pid: u64,
    pub agent_path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<HostProjectMount>,
}

impl HostCommandPlane {
    /// Open an isolated Agent Process inside the running `alan9` Host with optional per-Process
    /// Host Mount Grants and trust/sandbox posture. Never leaks mounts to `/agent/root` or siblings.
    pub async fn open_session(&self, request: OpenSessionRequest) -> Result<OpenedSession> {
        self.call(LocalRequest::OpenSession(request))
            .await?
            .session
            .context("Host open_session returned no session metadata")
    }

    /// Close and release a scoped Agent Process opened via [`Self::open_session`].
    pub async fn close_session(&self, pid: u64) -> Result<()> {
        self.call(LocalRequest::CloseSession { pid }).await?;
        Ok(())
    }
}

pub(super) async fn handle_open_session(
    service_manager: &Arc<ServiceManager>,
    base_process_config: &AgentProcessConfig,
    boot_id: Uuid,
    request: OpenSessionRequest,
) -> LocalResponse {
    let result = open_session_inner(service_manager, base_process_config, boot_id, request).await;
    match result {
        Ok(session) => LocalResponse {
            operation_id: None,
            boot_id,
            grant: None,
            host_path: None,
            session: Some(session),
            root_trust_posture: None,
            pair_token: None,
            revocation: None,
            error: None,
        },
        Err(error) => LocalResponse {
            operation_id: None,
            boot_id,
            grant: None,
            host_path: None,
            session: None,
            root_trust_posture: None,
            pair_token: None,
            revocation: None,
            error: Some(error.to_string()),
        },
    }
}

async fn open_session_inner(
    service_manager: &Arc<ServiceManager>,
    base_process_config: &AgentProcessConfig,
    boot_id: Uuid,
    request: OpenSessionRequest,
) -> Result<OpenedSession> {
    let mut options = SessionLaunchOptions::default();
    let mut process = base_process_config.clone();
    // Independent scoped sessions must not inherit the Root Agent's project ledger/inbox context.
    process.set_project_startup_context(None);
    if let Some(trust_posture) = request.trust_posture {
        process.trust_posture = trust_posture;
    }
    if let Some(cwd) = request.cwd {
        options = options.with_cwd(cwd);
    }
    if let Some(llm_connection) = request.llm_connection {
        options = options.with_llm_connection(llm_connection);
    }
    if let Some(ephemeral_rollout) = request.ephemeral_rollout {
        options = options.with_ephemeral_rollout(ephemeral_rollout);
        if ephemeral_rollout {
            process.set_ephemeral_context(true);
        }
    }
    options = options.with_process(process);

    // Validate all requested host mount directories (and saved grant records) before spawning.
    let mut canonical_mounts = Vec::with_capacity(request.host_mounts.len());
    for spec in request.host_mounts {
        if let Some(grant_id) = spec.saved_grant_id {
            let record = crate::SavedProjectGrantStore::system()?.revalidate_grant(&grant_id)?;
            canonical_mounts.push((record.canonical_path, record.access, Some(grant_id)));
        } else {
            let canonical = crate::host_mounts::canonical_host_path(&spec.host_path)?;
            ensure!(
                canonical.is_dir(),
                "selected session mount path is not a directory: {}",
                canonical.display()
            );
            canonical_mounts.push((canonical, spec.access, None));
        }
    }

    let session = service_manager.open_session(options).await?;
    let host_mount = service_manager.host_mount();
    let mut grants = Vec::with_capacity(canonical_mounts.len());

    for (canonical, access, saved_grant_id) in canonical_mounts {
        let grant_result = (|| -> Result<HostProjectMount> {
            let grant = if let Some(grant_id) = saved_grant_id {
                crate::SavedProjectGrantStore::system()?.activate_grant_for_process(
                    &grant_id,
                    &host_mount,
                    session.pid,
                )?
            } else {
                let request_id = host_mount.request_project_mount(session.pid, access)?;
                crate::host_mounts::approve_host_mount(
                    &host_mount,
                    &request_id,
                    &canonical,
                    "scoped-session",
                    "local-user",
                )?
            };
            Ok(HostProjectMount {
                grant,
                host_path: canonical,
            })
        })();
        match grant_result {
            Ok(mounted) => grants.push(mounted),
            Err(error) => {
                // Clean up the newly spawned session so failed mount setup leaves no orphan Process.
                let _ = service_manager.close_session(session.pid).await;
                return Err(error);
            }
        }
    }

    Ok(OpenedSession {
        boot_id,
        pid: session.pid.as_u64(),
        agent_path: session.agent_path,
        grants,
    })
}

pub(super) async fn handle_close_session(
    service_manager: &Arc<ServiceManager>,
    pid: u64,
) -> Result<()> {
    service_manager.close_session(Pid::new(pid)).await
}
