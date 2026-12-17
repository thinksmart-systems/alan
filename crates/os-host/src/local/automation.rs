//! Local adapters own a fresh boot or explicitly request access to a live Process.
use super::*;

impl AlanOsHost {
    pub async fn initial_automation(&self) -> Result<(InProcessTransport, Arc<()>)> {
        let (namespace, connection) = self
            .service_manager
            .local_entry()
            .namespace_for_automation("root", true)
            .await?;
        Ok((InProcessTransport::new(namespace), connection))
    }
}

impl LocalAttachment {
    /// Never fall back to the interactive client on an older Host.
    pub async fn connect_automation(&self, target: &str) -> Result<AttachedNamespace> {
        let process = target
            .strip_prefix("/agent/")
            .context("expected an Agent Process")?;
        self.connect_with_request(
            LocalRequest::AttachAutomation {
                process: process.to_owned(),
            },
            true,
        )
        .await
    }
}
