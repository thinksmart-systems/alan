use super::{AlanIosController, MobileApClient, MobileRoute, MobileSnapshot, RemoteAttachment};
use crate::ap_model::snapshot_read;
use alan_ap::ErrorCode;
use anyhow::{Result, bail, ensure};

impl AlanIosController {
    pub(super) fn clear_workstream_state(&mut self) {
        self.host_boot_id = None;
        self.last_sync = None;
        self.session.stream_offsets.clear();
        self.snapshot = MobileSnapshot::default();
        self.tape_by_agent.clear();
        self.tape_seq = 0;
        self.yield_drafts.clear();
        self.guidance_drafts.clear();
        self.capture_draft.clear();
        self.capture_target_override = None;
        self.focused_yield_id = None;
        self.route = MobileRoute::Home;
    }

    // A lease and a pid can both be reused after a restart. The boot id is
    // immutable for a live attachment, so ordinary polls need no extra reads.
    pub(super) async fn refresh_new_attachment(
        &mut self,
        attached: &RemoteAttachment,
    ) -> Result<()> {
        let boot_id = match snapshot_read(attached.shell.cat("/proc/host/boot_id")).await? {
            Ok(bytes) => {
                let id = std::str::from_utf8(&bytes)?.trim();
                ensure!(!id.is_empty(), "empty remote host boot id");
                Some(id.to_owned())
            }
            Err(ErrorCode::NotFound) => None,
            Err(code) => bail!("read remote host boot id: {code:?}"),
        };
        let client = MobileApClient::new(attached.shell.clone());
        if self.host_boot_id == boot_id {
            return self.refresh_from(client).await;
        }

        // Never look up old submissions in a new machine's event stream.
        // Publish the boot, tape and cursors together after the last await.
        let mut offsets = Default::default();
        let snapshot = client.refresh_snapshot(&mut offsets).await?;
        if self.host_boot_id.is_some() || !self.session.stream_offsets.is_empty() {
            self.clear_workstream_state();
        }
        self.host_boot_id = boot_id;
        self.session.stream_offsets = offsets;
        self.apply_snapshot(snapshot);
        Ok(())
    }
}
