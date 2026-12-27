//! Exercise the controller's one-shot recovery policy with the connector's
//! actual lease lookup results, including terminal entries that still have a pid.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::controller::AlanIosController;
use crate::platform_ios::{AppLifecycleEvent, HostStubPlatform};
use alan_ap::reference::MemFs;

struct LeaseFixture {
    status: Result<Vec<u8>, ErrorCode>,
    pid: Result<Vec<u8>, ErrorCode>,
    deny_attach: bool,
    bootstraps: AtomicUsize,
}

#[async_trait]
impl RemoteNamespaceConnector for LeaseFixture {
    async fn pair(
        &self,
        _: [u8; 32],
        _: &PairingToken,
        _: MobilePairRequest,
    ) -> Result<PairedHost> {
        anyhow::bail!("already paired")
    }

    async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn attach(
        &self,
        _: [u8; 32],
        host: &PairedHost,
        lease: Option<&str>,
    ) -> Result<RemoteAttachment> {
        let pid = if lease.is_some() {
            let pid = checked_lease_pid(self.status.clone(), self.pid.clone())?;
            if self.deny_attach {
                anyhow::bail!("remote lease attachment rejected: err NoAccess");
            }
            pid
        } else {
            self.bootstraps.fetch_add(1, Ordering::SeqCst) as u64 + 1
        };
        let fs = MemFs::with_read_only_tree([("agent/1/machine/status".into(), b"idle".to_vec())]);
        Ok(RemoteAttachment::new(
            host.peer_id.clone(),
            format!("lease-{pid}"),
            pid,
            "direct".into(),
            Shell::new(InProcessTransport::new(Arc::new(fs))),
            None,
        ))
    }
}

#[tokio::test(start_paused = true)]
async fn retained_expired_lease_bootstraps_once_but_denial_never_bootstraps() -> Result<()> {
    let pid = Ok(b"1\n".to_vec());
    for (status, pid, deny_attach, expected) in [
        (Ok(b"expired\n".to_vec()), pid.clone(), false, Some(2)),
        (Ok(b"active\n".to_vec()), pid.clone(), false, Some(1)),
        (Ok(b"detached\n".to_vec()), pid.clone(), false, Some(1)),
        (Err(ErrorCode::NotFound), pid.clone(), false, Some(1)),
        (Ok(b"revoked\n".to_vec()), pid.clone(), false, None),
        (Ok(b"expired soon".to_vec()), pid.clone(), false, None),
        (Err(ErrorCode::NoAccess), pid, false, None),
        (
            Ok(b"revoked\n".to_vec()),
            Err(ErrorCode::NotFound),
            false,
            None,
        ),
        (
            Err(ErrorCode::NoAccess),
            Err(ErrorCode::NotFound),
            false,
            None,
        ),
        (
            Ok(b"expired\n".to_vec()),
            Err(ErrorCode::NoAccess),
            false,
            None,
        ),
        // Authority may change between reading the pid and attaching.
        (Ok(b"detached\n".to_vec()), Ok(b"1\n".to_vec()), true, None),
    ] {
        let fixture = Arc::new(LeaseFixture {
            status,
            pid,
            deny_attach,
            bootstraps: AtomicUsize::new(0),
        });
        let mut controller = AlanIosController::new(
            Arc::new(HostStubPlatform::default()),
            fixture.clone(),
            "Phone",
            None,
        );
        controller.set_paired_host(PairedHost {
            peer_id: "host".into(),
            host_label: "Test Host".into(),
            relay_url: None,
            direct_addrs: Vec::new(),
            wake_bridge_url: None,
        });
        controller.connect_or_reattach().await?;
        controller
            .handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
            .await?;
        let result = controller
            .handle_lifecycle(AppLifecycleEvent::WillEnterForeground)
            .await;
        assert_eq!(result.is_ok(), expected.is_some(), "{:?}", fixture.status);
        assert_eq!(controller.is_connected(), expected.is_some());
        assert_eq!(
            fixture.bootstraps.load(Ordering::SeqCst),
            expected.unwrap_or(1) as usize
        );
        if deny_attach {
            tokio::time::advance(Duration::from_secs(120)).await;
            assert!(!controller.foreground_poll_due());
        }
        if expected.is_some() {
            assert_eq!(controller.session().entry_pid, expected);
        }
    }
    Ok(())
}
