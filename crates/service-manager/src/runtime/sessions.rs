use alan_ap::InProcessTransport;
use alan_kernel::Pid;
use anyhow::{Context, Result};

use super::ServiceManager;
use super::supervisor::SupervisorCommand;
pub use crate::agent_runtime::sessions::SessionLaunchOptions;

/// Handle returned for an opened or child interactive session running inside one [`ServiceManager`].
#[derive(Clone)]
pub struct SessionHandle {
    pub pid: Pid,
    pub agent_path: String,
    pub namespace: InProcessTransport,
    closer: tokio::sync::mpsc::UnboundedSender<SupervisorCommand>,
}

impl SessionHandle {
    /// Close and release this interactive session from its owning [`ServiceManager`].
    pub async fn close(&self) -> Result<()> {
        close_via_channel(&self.closer, self.pid).await
    }
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHandle")
            .field("pid", &self.pid)
            .field("agent_path", &self.agent_path)
            .finish_non_exhaustive()
    }
}

async fn close_via_channel(
    sender: &tokio::sync::mpsc::UnboundedSender<SupervisorCommand>,
    pid: Pid,
) -> Result<()> {
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    sender
        .send(SupervisorCommand::Close {
            pid,
            reply: reply_tx,
        })
        .map_err(|_| anyhow::anyhow!("Service Manager supervisor has stopped"))?;
    reply_rx
        .await
        .context("Service Manager dropped close_session reply")?
}

impl ServiceManager {
    /// Open an independent interactive Agent session on this running [`ServiceManager`].
    pub async fn open_session(&self, options: SessionLaunchOptions) -> Result<SessionHandle> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.supervisor_cmd
            .send(SupervisorCommand::Open {
                options,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("Service Manager supervisor has stopped"))?;
        let (pid, namespace) = reply_rx
            .await
            .context("Service Manager dropped open_session reply")??;
        Ok(SessionHandle {
            pid,
            agent_path: format!("/agent/{}", pid.as_u64()),
            namespace,
            closer: self.supervisor_cmd.clone(),
        })
    }

    /// Spawn an interactive child session whose Host Mount lineage belongs to `parent_pid`.
    pub async fn spawn_child_session(
        &self,
        parent_pid: Pid,
        options: SessionLaunchOptions,
    ) -> Result<SessionHandle> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.supervisor_cmd
            .send(SupervisorCommand::SpawnChild {
                parent_pid,
                options,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("Service Manager supervisor has stopped"))?;
        let (pid, namespace) = reply_rx
            .await
            .context("Service Manager dropped spawn_child_session reply")??;
        Ok(SessionHandle {
            pid,
            agent_path: format!("/agent/{}", pid.as_u64()),
            namespace,
            closer: self.supervisor_cmd.clone(),
        })
    }

    /// Stop and release an interactive session opened with [`Self::open_session`] or [`Self::spawn_child_session`].
    pub async fn close_session(&self, pid: Pid) -> Result<()> {
        close_via_channel(&self.supervisor_cmd, pid).await
    }

    /// Replace the primary Root Agent Process cleanly without rebooting Service Manager.
    pub async fn reset_session(&self, options: SessionLaunchOptions) -> Result<Pid> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.supervisor_cmd
            .send(SupervisorCommand::ResetRoot {
                options,
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("Service Manager supervisor has stopped"))?;
        reply_rx
            .await
            .context("Service Manager dropped reset_session reply")?
    }

    pub(super) async fn enable_remote_access_inner(
        &self,
    ) -> Result<std::sync::Arc<crate::RemoteAccessService>> {
        if let Some(existing) = self.remote_access() {
            return Ok(existing);
        }
        let pid = crate::process_spawn::spawn_process(
            &self.procfs,
            Some(self.manager_pid),
            self.system_namespace.clone(),
            alan_kernel::Credentials::system(),
            crate::REMOTE_ACCESS_EXECUTABLE,
        )
        .await
        .context("spawn Remote Access Service Process")?;
        let service = crate::RemoteAccessService::new_with_runner(
            self.procfs.clone(),
            self.local_entry.login_namespace(),
            self.local_entry.agent_root(),
            crate::RemoteAccessConfig::default(),
            self.agent_runtime.process_runner(),
        );
        service.set_service_pid(pid).await;
        service.bind_owner_companion(self.root_pid.clone(), self.companion_term.clone());
        service.init_local_view().await;

        let winning = {
            let mut slot = self
                .remote_access
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = slot.as_ref() {
                (false, std::sync::Arc::clone(existing))
            } else {
                *slot = Some(std::sync::Arc::clone(&service));
                (true, std::sync::Arc::clone(&service))
            }
        };
        if !winning.0 {
            self.procfs.record_exit(pid, 0).await;
            return Ok(winning.1);
        }

        let transport = InProcessTransport::new(service.clone());
        self.srvfs
            .post(
                crate::RemoteAccessService::SRV_HANDLE,
                transport.clone(),
                alan_kernel::Access::ReadWrite,
            )
            .await;
        self.system_namespace.replace_mount(
            "/mnt/remote-access",
            transport.clone(),
            alan_kernel::Access::ReadWrite,
        );
        self.local_entry.mount_service(
            "/mnt/remote-access",
            transport,
            alan_kernel::Access::ReadWrite,
        );

        let reaper = service.spawn_lease_reaper(std::time::Duration::from_secs(5));
        let mut reaper_slot = self
            .remote_access_reaper
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(previous) = reaper_slot.replace(reaper) {
            previous.abort();
        }
        Ok(service)
    }
}
