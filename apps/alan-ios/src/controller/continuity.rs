use super::{AlanIosController, MobileApClient, MobileRoute, MobileSnapshot, RemoteAttachment};
use crate::ap_model::snapshot_read;
use alan_ap::ErrorCode;
use anyhow::{Result, bail, ensure};

#[derive(Default)]
pub(super) struct RootContinuity {
    // Missing identity on a single refresh must not hide a later A -> B change.
    last: Option<String>,
    pub(super) needs_choice: bool,
    pub(super) retired: std::collections::HashSet<String>,
}

impl RootContinuity {
    pub(super) fn holds_draft(&self, path: &str) -> bool {
        // Between unbind and restart the old Root may disappear from both
        // the process list and the unit. Keep its draft until identity settles.
        self.last.as_deref() == Some(path) || self.retired.contains(path)
    }
}

impl AlanIosController {
    pub fn selected_capture_agent(&self) -> Option<&str> {
        if self.root.needs_choice {
            return None;
        }
        let root = self.snapshot.root_agent.as_deref();
        let path = match self.capture_target_override.as_deref() {
            Some(path) if self.root.last.as_deref() == Some(path) => return None,
            Some(path) => path,
            None => root?,
        };
        Some(&self.snapshot.capture_destination(path)?.agent_path)
    }

    pub fn set_selected_capture_agent(&mut self, agent_path: Option<String>) {
        // A picker tap from the previous frame can arrive after preflight
        // detects a different Root but before the new snapshot is admitted.
        if self.root.last.is_some()
            && self.root.last == agent_path
            && self.snapshot.root_agent != agent_path
        {
            return;
        }
        if let Some(path) = &agent_path
            && self.snapshot.capture_destination(path).is_some()
        {
            self.root.needs_choice = false;
            self.root.retired.remove(path);
        }
        self.capture_target_override =
            agent_path.filter(|path| self.snapshot.root_agent.as_ref() != Some(path));
    }

    pub(super) fn observe_root(&mut self, current: Option<&str>) {
        self.root.retired.retain(|path| {
            self.guidance_drafts.contains_key(path)
                || self
                    .snapshot
                    .workstreams
                    .iter()
                    .any(|ws| &ws.agent_path == path)
        });
        let Some(current) = current else { return };
        if self.root.last.as_deref() == Some(current) {
            return;
        }
        let Some(old) = self.root.last.replace(current.to_owned()) else {
            return;
        };
        self.root.retired.insert(old.clone());
        if !self.guidance_drafts.contains_key(current) {
            self.root.retired.remove(current);
        }
        if self
            .capture_target_override
            .as_deref()
            .is_none_or(|path| path == current)
            && !self.capture_draft.trim().is_empty()
        {
            self.root.needs_choice = true;
        }
        if matches!(&self.route, MobileRoute::WorkstreamDetail { agent_path } if agent_path == &old || agent_path == current)
        {
            if self.guidance_drafts.contains_key(current) {
                self.root.retired.insert(current.into());
            }
            self.route = MobileRoute::Home;
        }
        if self.route == MobileRoute::Home {
            self.recover_retired_guidance();
        }
    }

    // Home and the old detail can each hold a draft. Keep them separate,
    // recovering the next one only when the Home composer is empty.
    pub(super) fn recover_retired_guidance(&mut self) {
        if self.capture_draft.is_empty()
            && let Some(path) = self.guidance_drafts.iter().find_map(|(path, draft)| {
                (self.root.retired.contains(path) && !draft.trim().is_empty()).then(|| path.clone())
            })
            && let Some(draft) = self.guidance_drafts.remove(&path)
        {
            self.capture_draft = draft;
            // Detail replies are literal. Escape prefixes that Quick Capture
            // would otherwise interpret as a command or an Agent override.
            if self.capture_draft.trim_start().starts_with(['!', ':']) {
                self.capture_draft.insert(0, ':');
            }
            self.root.needs_choice = true;
        }
    }

    // A tap can cancel an in-progress foreground poll. Check the Root on the
    // same attachment as the write, concurrently with the receipt cursor.
    pub(super) async fn verify_root(&mut self, client: &MobileApClient, path: &str) -> Result<()> {
        ensure!(
            !self.root.retired.contains(path),
            "previous Root is no longer selected"
        );
        ensure!(
            self.snapshot
                .workstreams
                .iter()
                .any(|ws| ws.agent_path == path),
            "destination unavailable"
        );
        let was_root = self.root.last.as_deref() == Some(path);
        ensure!(
            !was_root || self.snapshot.root_agent.as_deref() == Some(path),
            "Root changed; refresh before sending"
        );
        let Ok(current) = snapshot_read(client.resolve_root_agent()).await? else {
            ensure!(!was_root, "Root identity unavailable");
            return Ok(());
        };
        if was_root != (current == path) {
            self.observe_root(Some(&current));
            self.snapshot.root_agent = None;
            bail!("Root changed before submission");
        }
        Ok(())
    }

    pub(super) fn clear_workstream_state(&mut self) {
        self.root = RootContinuity::default();
        self.history = Default::default();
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
