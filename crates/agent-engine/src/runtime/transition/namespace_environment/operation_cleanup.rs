//! Bounded retirement of cancelled operations and operations whose runtime was dropped.

use super::client::NamespaceClient;
use anyhow::{Result, ensure};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio_util::task::TaskTracker;

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("namespace operation cleanup is unconfirmed")]
pub(crate) struct NamespaceOperationUncertainty;

#[derive(Clone, Default)]
pub(crate) struct NamespaceOperationCleanup {
    tasks: TaskTracker,
    uncertain: Arc<AtomicBool>,
}

impl NamespaceOperationCleanup {
    pub(crate) async fn finish(&self) -> Result<()> {
        self.tasks.close();
        self.tasks.wait().await;
        ensure!(
            !self.uncertain.load(Ordering::Acquire),
            NamespaceOperationUncertainty
        );
        Ok(())
    }

    pub(super) fn abort_on_drop(
        &self,
        client: NamespaceClient,
        path: String,
        command: &'static [u8],
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.uncertain.store(true, Ordering::Release);
            return;
        };
        let retirement = CleanupAttempt::new(self.uncertain.clone()).retire(client, path, command);
        self.tasks.spawn_on(
            async move {
                if retirement.await.is_err() {
                    tracing::warn!("Dropped runtime operation cleanup is unconfirmed");
                }
            },
            &runtime,
        );
    }

    pub(crate) fn check_admission(&self) -> Result<()> {
        ensure!(
            !self.uncertain.load(Ordering::Acquire),
            NamespaceOperationUncertainty
        );
        ensure!(
            !self.tasks.is_closed(),
            "Process operation scope has closed"
        );
        Ok(())
    }

    pub(super) fn lease(
        &self,
        client: NamespaceClient,
        command: &'static [u8],
    ) -> Result<OperationLease> {
        self.check_admission()?;
        Ok(OperationLease {
            cleanup: self.clone(),
            client,
            path: None,
            command,
            armed: true,
        })
    }
}

// A panicked or dropped cleanup job must not look like an acknowledged cancellation.
struct CleanupAttempt {
    uncertain: Arc<AtomicBool>,
    confirmed: bool,
}
impl CleanupAttempt {
    fn new(uncertain: Arc<AtomicBool>) -> Self {
        Self {
            uncertain,
            confirmed: false,
        }
    }

    async fn retire(
        mut self,
        client: NamespaceClient,
        path: String,
        command: &'static [u8],
    ) -> Result<(), NamespaceOperationUncertainty> {
        let result = tokio::time::timeout(Duration::from_secs(1), async {
            match client.write_document(&path, command).await {
                Ok(()) => Ok(()),
                Err(error)
                    if command == b"abort"
                        && error.downcast_ref::<alan_ap::ErrorCode>()
                            == Some(&alan_ap::ErrorCode::BadRequest) =>
                {
                    // An already-terminal model operation refuses another abort.
                    confirm_terminal(&client, &path).await
                }
                Err(error) => Err(error),
            }
        })
        .await;
        if matches!(result, Ok(Ok(()))) {
            self.confirmed = true;
            Ok(())
        } else {
            Err(NamespaceOperationUncertainty)
        }
    }
}

async fn confirm_terminal(client: &NamespaceClient, path: &str) -> Result<()> {
    let Some(base) = path.strip_suffix("/ctl") else {
        anyhow::bail!("missing model control path");
    };
    let id = base.rsplit('/').next().unwrap_or_default();
    let bytes = client.read_file(&format!("{base}/status")).await?;
    let doc: serde_json::Value = serde_json::from_slice(&bytes)?;
    ensure!(
        terminal_generation(&doc, id),
        "unconfirmed model generation"
    );
    Ok(())
}

fn terminal_generation(doc: &serde_json::Value, id: &str) -> bool {
    !id.is_empty()
        && doc["version"] == 1
        && doc["generation"] == id
        && doc["progress"]["terminal"] == true
        && matches!(
            doc["status"].as_str(),
            Some("done" | "error" | "rejected" | "aborted")
        )
}

impl Drop for CleanupAttempt {
    fn drop(&mut self) {
        if !self.confirmed {
            self.uncertain.store(true, Ordering::Release);
        }
    }
}

pub(super) struct OperationLease {
    cleanup: NamespaceOperationCleanup,
    client: NamespaceClient,
    path: Option<String>,
    command: &'static [u8],
    armed: bool,
}

impl std::fmt::Debug for OperationLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperationLease")
            .field("armed", &self.armed)
            .finish_non_exhaustive()
    }
}

impl OperationLease {
    pub(super) fn capture(&mut self, path: String) -> Result<()> {
        // Retain the known identity even if scope admission changed during allocation.
        self.path = Some(path);
        self.cleanup.check_admission()
    }

    pub(super) fn settled(&mut self) {
        self.armed = false;
    }

    pub(super) async fn retire_on_error<T>(&mut self, result: Result<T>) -> Result<T> {
        let Err(error) = result else {
            return result;
        };
        if self.path.is_none() && error.is::<super::client::CloneNotOpened>() {
            self.settled();
            return Err(error);
        }
        // Only a classified provider failure can use terminal evidence
        // before abort. Cancellation, ambiguous allocation and dropped
        // futures still require the bounded control acknowledgement.
        if self.command == b"abort"
            && error.is::<crate::retry::GenerationCause>()
            && let Some(path) = self.path.as_deref()
            && tokio::time::timeout(Duration::from_secs(5), confirm_terminal(&self.client, path))
                .await
                .is_ok_and(|result| result.is_ok())
        {
            self.settled();
            return Err(error);
        }
        Err(match self.retire().await {
            Ok(()) => error,
            Err(cleanup) => error.context(cleanup),
        })
    }

    pub(super) async fn retire(&mut self) -> Result<(), NamespaceOperationUncertainty> {
        let attempt = CleanupAttempt::new(self.cleanup.uncertain.clone());
        let path = self.path.clone().ok_or(NamespaceOperationUncertainty)?;
        let result = attempt
            .retire(self.client.clone(), path, self.command)
            .await;
        self.armed = false;
        result
    }
}

impl Drop for OperationLease {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(path) = &self.path {
            self.cleanup
                .abort_on_drop(self.client.clone(), path.clone(), self.command);
        } else {
            // Allocation may have taken effect before its identity reached the caller.
            self.cleanup.uncertain.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests;
