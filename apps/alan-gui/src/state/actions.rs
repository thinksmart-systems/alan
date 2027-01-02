use super::*;
use crate::desktop::agents_monitor::MonitorFilter;

impl Store {
    pub(crate) fn open_agents_monitor(&self) {
        self.show_monitor(MonitorFilter::All);
    }

    pub fn start_selected_project(&self) {
        let Some(p) = self.focused_project() else {
            return;
        };
        if self.has_project_boot(&p.canonical_root_path) {
            self.choose_project_boot(&p.canonical_root_path);
            return;
        }
        let mode = self.default_mode.get_untracked();
        let posture = self.default_posture.get_untracked();
        self.open_project(p.canonical_root_path, mode, posture);
    }

    pub fn submit(&self, steer: bool) {
        if self.quitting.get_untracked() || !self.draft_ready() {
            return;
        }
        let scope = crate::canvas::live_scope_key(*self);
        let raw_body = self.draft.get_untracked();
        let body = match self
            .composer_chips
            .with_untracked(|c| c.reviewed_payload(*self, &scope, &raw_body))
        {
            Ok(body) => body,
            Err(message) => {
                self.toast.set(Some((message, false)));
                return;
            }
        };
        match evaluate_draft_submit(&body) {
            DraftSubmitGate::IgnoreEmpty => return,
            DraftSubmitGate::Reject(msg) => {
                self.toast.set(Some((msg, false)));
                return;
            }
            DraftSubmitGate::Proceed => {}
        }
        let mounts = self.mount_chips.get_untracked();
        if let Some(instance) = self.focused() {
            if instance.snap_current() && instance.snap.child_issue.is_some() {
                self.toast
                    .set(Some(("Agent unavailable. Draft preserved.".into(), false)));
                return;
            }
            if instance.link != Link::Live {
                self.toast.set(Some((
                    "Cannot send while disconnected; draft preserved".into(),
                    false,
                )));
                return;
            }
            if !mounts.is_empty()
                && instance.snap_current()
                && let Some(msg) = crate::worker::validate_mount_target(
                    &instance.agent_path(),
                    Some(&instance.snap.root_agent),
                    &mounts,
                )
            {
                self.toast.set(Some((msg, false)));
                return;
            }
            let key = instance.key().to_string();
            let sent = body.clone();
            self.send(Intent::Submit {
                model: self.desktop.chat_model(&key, &instance.agent_path()),
                agent: instance.agent_path(),
                key,
                body,
                steer,
                mounts,
            });
            self.record_submission(&scope, raw_body, sent);
            self.draft.set(String::new());
            self.mount_chips.set(Vec::new());
            return;
        }
        if let Some(project) = self.focused_project() {
            let sent = body.clone();
            if let Err(message) = self.start_with_input(&project, body, steer, mounts) {
                self.toast.set(Some((message, false)));
                return;
            }
            self.record_submission(&scope, raw_body, sent);
            self.draft.set(String::new());
            self.mount_chips.set(Vec::new());
            return;
        }
        self.toast.set(Some((
            "Select or open a project before sending".into(),
            false,
        )));
    }

    pub(super) fn live_instance_for_agent(
        &self,
        key: &str,
        agent: &str,
    ) -> Result<Instance, String> {
        let inst = self
            .instances
            .with_untracked(|list| list.iter().find(|i| i.key() == key).cloned())
            .ok_or_else(|| format!("instance `{key}` is no longer active"))?;
        if inst.link != Link::Live {
            return Err(format!("instance `{key}` is disconnected"));
        }
        if inst.snap_current() && inst.snap.child_issue.is_some() {
            return Err("Agent unavailable".into());
        }
        if inst.agent_path() != agent {
            return Err(format!(
                "active agent changed for `{key}` (expected `{agent}`, active `{}`)",
                inst.agent_path()
            ));
        }
        if !inst.snap_current() {
            return Err(format!(
                "snapshot for `{agent}` on `{key}` is stale during agent switch; retry once settled"
            ));
        }
        Ok(inst)
    }

    pub fn submit_confirmed(
        &self,
        target: ConfirmedSubmitTarget,
        body: String,
        steer: bool,
        mounts: Vec<MountChip>,
    ) -> Result<(), String> {
        if self.quitting.get_untracked() {
            return Err("Alan is stopping".into());
        }
        match evaluate_draft_submit(&body) {
            DraftSubmitGate::IgnoreEmpty => return Err("composer prompt cannot be empty".into()),
            DraftSubmitGate::Reject(msg) => return Err(msg),
            DraftSubmitGate::Proceed => {}
        }
        match target {
            ConfirmedSubmitTarget::Instance {
                instance_key,
                agent,
            } => {
                let inst = self.live_instance_for_agent(&instance_key, &agent)?;
                if !mounts.is_empty()
                    && inst.snap_current()
                    && let Some(msg) = crate::worker::validate_mount_target(
                        &inst.agent_path(),
                        Some(&inst.snap.root_agent),
                        &mounts,
                    )
                {
                    return Err(msg);
                }
                self.send(Intent::Submit {
                    model: self.desktop.chat_model(&instance_key, &agent),
                    agent,
                    key: instance_key,
                    body,
                    steer,
                    mounts,
                });
                Ok(())
            }
            ConfirmedSubmitTarget::Project { project_key } => {
                let project = self
                    .projects
                    .with_untracked(|list| {
                        list.iter().find(|p| p.project_key == project_key).cloned()
                    })
                    .ok_or_else(|| format!("project `{project_key}` not found"))?;
                if self.has_project_boot(&project.canonical_root_path) {
                    return Err(format!(
                        "project `{project_key}` already has an active instance; specify `instance_key` and `agent`"
                    ));
                }
                self.start_with_input(&project, body, steer, mounts)
            }
        }
    }

    fn request_is_pending(&self, attention: &Attention) -> bool {
        self.attention().iter().any(|a| {
            a.key == attention.key && a.agent == attention.agent && a.request == attention.request
        })
    }

    /// Returns false when the reviewed request is no longer pending.
    pub fn respond(&self, attention: &Attention, answer: &str) -> bool {
        // Only explicit navigation may change focus or widen the Namespace filter.
        // A popover can outlive the request it was showing.
        let selected = self
            .yield_selection
            .with_untracked(|s| s.as_ref() == Some(attention));
        if !self.request_is_pending(attention)
            || (selected
                && !self.yield_inspect_open.get_untracked()
                && !self.inline_attention().contains(attention))
        {
            return false;
        }
        let follow = self
            .with_focused(|i| {
                if !selected || self.yield_inspect_open.get_untracked() || i.key() != attention.key
                {
                    return None;
                }
                self.root_peer_label(i, &attention.agent)?;
                let peer = i.snap.siblings().find(|p| p.path == attention.agent)?;
                let id = crate::client::active_input(&peer.queue)?;
                Some(crate::submissions::recovery::Follow {
                    submission: id.to_owned(),
                    project: peer
                        .pending_origin
                        .as_ref()
                        .map(|(key, _)| key.clone())
                        .or_else(|| self.project_key_for_scoped_agent(i.key(), &attention.agent)),
                    origin: peer.pending_origin.clone(),
                })
            })
            .flatten();
        self.send(Intent::Respond {
            follow,
            key: attention.key.clone(),
            agent: attention.agent.clone(),
            request_id: attention.request.id.clone(),
            bytes: alan_agent_protocol::continuity::reviewed_response(
                attention.request.review.as_deref(),
                attention.request.response_bytes(answer),
            ),
        });
        if selected {
            self.answer_draft.set(String::new());
            self.yield_inspect_open.set(false);
            self.yield_selection.set(None);
        }
        true
    }

    pub(crate) fn focused_control(&self, operation: impl FnOnce(&Snapshot) -> Control) {
        let Some(instance) = self.focused() else {
            return;
        };
        if !instance.snap_current() || instance.link != Link::Live {
            self.toast
                .set(Some(("Waiting for the selected Agent".into(), false)));
            return;
        }
        self.send(Intent::Control {
            key: instance.key().to_owned(),
            agent: instance.agent_path(),
            operation: operation(&instance.snap),
        });
    }

    pub fn interrupt(&self) {
        self.focused_control(|_| Control::Interrupt);
    }

    pub fn revoke_host_grant(&self, grant_id: String) {
        let Some(instance) = self.focused() else {
            return;
        };
        if instance.link != Link::Live {
            self.toast.set(Some((
                "Cannot revoke lease while disconnected".into(),
                false,
            )));
            return;
        }
        self.send(Intent::RevokeHostGrant {
            key: instance.key().to_owned(),
            grant_id,
        });
    }

    pub fn continue_queue(&self) {
        self.focused_control(|_| Control::ContinueQueue);
    }

    pub fn request_confirm(
        &self,
        title: impl Into<String>,
        message: impl Into<String>,
        confirm_label: impl Into<String>,
        on_confirm: impl Fn() + Send + Sync + 'static,
    ) -> u64 {
        let id = NEXT_CONFIRM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.confirm_action.set(Some(ConfirmAction {
            id,
            title: title.into(),
            message: message.into(),
            confirm_label: confirm_label.into(),
            on_confirm: std::sync::Arc::new(on_confirm),
        }));
        id
    }

    pub fn cancel_confirm(&self) {
        self.confirm_action.set(None);
    }

    pub fn cancel_confirm_if(&self, id: u64) {
        if self
            .confirm_action
            .try_get()
            .flatten()
            .is_some_and(|a| a.id == id)
        {
            let _ = self.confirm_action.try_set(None);
        }
    }

    pub fn accept_confirm(&self) {
        if let Some(action) = self.confirm_action.get_untracked() {
            self.confirm_action.set(None);
            (action.on_confirm)();
        }
    }

    pub fn focus_agent(&self, key: &str, agent: String) {
        let mut next_epoch = None;
        self.edit(key, |i| {
            next_epoch = i
                .select_agent(agent.clone())
                .map(|epoch| (epoch, i.link == Link::Attaching));
        });
        let expected_project = self
            .matched_project_for_instance(key)
            .map(|p| p.project_key);
        let focus = self.focus.get_untracked();
        let selected = self.selected_project.get_untracked();
        if should_sync_instance_for_focus(
            focus.as_deref(),
            selected.as_deref(),
            key,
            expected_project.as_deref(),
        ) {
            self.bind_instance(key);
        } else {
            self.settings_open.set(false);
        }
        self.ensure_target_in_scope(&crate::desktop::Target::Agent(
            key.to_string(),
            agent.clone(),
        ));
        self.reveal_bound_agent();
        if let Some((epoch, awaiting_attach)) = next_epoch {
            self.clear_live_for(key, Some(0));
            self.send(Intent::FocusAgent {
                awaiting_attach,
                key: key.to_string(),
                agent,
                epoch,
            });
        }
    }

    pub fn rollback(&self, turns: usize) {
        self.rollback_to_turns(turns);
    }

    pub fn rollback_to_turns(&self, turns: usize) {
        if turns == 0 {
            self.toast
                .set(Some(("Already at the latest checkpoint".into(), true)));
            return;
        }
        self.focused_control(|snap| Control::Rollback {
            turns,
            tape: snap.tape_hash,
        });
    }

    pub(crate) fn confirm_tape(
        &self,
        key: &str,
        agent: &str,
        revision: &str,
    ) -> Result<(), String> {
        let inst = self.live_instance_for_agent(key, agent)?;
        if self.focus.get_untracked().as_deref() != Some(key)
            || self.stage_obscured()
            || !agent
                .strip_prefix("/agent/")
                .is_some_and(|pid| pid.parse::<u64>().is_ok())
            || revision != format!("{:016x}", inst.snap.tape_hash)
        {
            return Err("stale rollback target or Tape revision".into());
        }
        Ok(())
    }

    pub fn rollback_instance_turns(
        &self,
        key: &str,
        agent: &str,
        turns: usize,
    ) -> Result<(), String> {
        if turns == 0 {
            return Err("rollback turns must be at least 1".into());
        }
        let inst = self.live_instance_for_agent(key, agent)?;
        self.send(Intent::Control {
            key: key.to_string(),
            agent: agent.to_string(),
            operation: Control::Rollback {
                turns,
                tape: inst.snap.tape_hash,
            },
        });
        Ok(())
    }

    pub fn rollback_instance_frame(
        &self,
        key: &str,
        agent: &str,
        frame_index: usize,
    ) -> Result<(), String> {
        let inst = self.live_instance_for_agent(key, agent)?;
        let turns = turns_to_rollback_to_frame(&inst.snap.tape_frames, frame_index)
            .ok_or_else(|| format!("no later turns to roll back from frame {frame_index}"))?;
        self.rollback_instance_turns(key, agent, turns)
    }

    pub fn open_settings(&self) {
        self.open_settings_tab(self.settings_tab.get_untracked());
    }

    pub fn open_settings_tab(&self, tab: SettingsTab) {
        self.settings_tab.set(tab);
        self.open_tile(crate::desktop::Target::Settings, false);
        match tab {
            SettingsTab::Accounts => {
                self.refresh_routing();
                self.refresh_quotas_if_stale(crate::model::QUOTA_SWR_STALE_SECS);
            }
            SettingsTab::Routing | SettingsTab::Pools => self.refresh_routing(),
            SettingsTab::Remote => self.refresh_remote(),
            SettingsTab::Companion => self.refresh_companion_environment(),
            SettingsTab::Workstation => self.refresh_workstation_status(),
            SettingsTab::General | SettingsTab::ExternalClients => {}
        }
    }

    pub fn toggle_finder_mount(&self, key: &str) {
        let chrome = crate::platform_chrome::PlatformChrome::current();
        if !chrome.supports_namespace_reify {
            self.toast.set(Some((
                "Namespace mount is currently supported on macOS only.".into(),
                false,
            )));
            return;
        }
        if self.quitting.get_untracked() || self.mounting.with_untracked(|m| m.contains(key)) {
            return;
        }
        if let Some(mount) = self.reified_mounts.with(|map| map.remove(key)) {
            self.mounted_paths.update(|m| {
                m.remove(key);
            });
            self.toast.set(Some((
                format!("Unmounting {} view…", chrome.file_manager),
                true,
            )));
            self.drain_resources(vec![mount], None);
            return;
        }
        let Some(instance) = self
            .instances
            .with_untracked(|l| l.iter().find(|i| i.key() == key).cloned())
        else {
            return;
        };
        self.mounting.update(|m| {
            m.insert(key.to_owned());
        });
        let mount_dir =
            std::env::temp_dir().join(format!("alan-finder-{}", instance.candidate.short_id()));
        let runtime_dir = instance.candidate.runtime_dir;
        let store = *self;
        let k = key.to_string();
        self.toast.set(Some((
            format!("Mounting namespace in {}…", chrome.file_manager),
            true,
        )));
        let suppress_reveal = nsh_ui_sdk::is_agent_action_in_progress();
        spawn_detached(async move {
            let target = mount_dir.clone();
            let mounted = blocking(move || ReifiedMount::spawn(&runtime_dir, &target)).await;
            store.mounting.update(|m| {
                m.remove(&k);
            });
            match mounted
                .map_err(|e| format!("{e}"))
                .and_then(|r| r.map_err(|e| format!("{e:#}")))
            {
                Ok(mount)
                    if store.quitting.get_untracked()
                        || !store
                            .instances
                            .with_untracked(|list| list.iter().any(|i| i.key() == k)) =>
                {
                    store.drain_resources(vec![mount], None);
                }
                Ok(mount) => {
                    let shown = mount.mount_dir.clone();
                    store
                        .reified_mounts
                        .with(|m| drop(m.insert(k.clone(), mount)));
                    store
                        .mounted_paths
                        .update(|m| drop(m.insert(k, shown.clone())));
                    if !suppress_reveal && !nsh_ui_sdk::is_agent_action_in_progress() {
                        drop(reveal_path(shown.clone()));
                    }
                    store
                        .toast
                        .set(Some((format!("Mounted at {}", shown.display()), true)));
                }
                Err(msg) => store
                    .toast
                    .set(Some((format!("Mount failed: {msg}"), false))),
            }
            store.finish_shutdown();
        });
    }

    pub fn copy_attach(&self) {
        if let Some(command) = self
            .with_focused_untracked(Instance::attach_command)
            .flatten()
        {
            drop(set_clipboard_text(command));
            self.toast
                .set(Some(("Copied alan attach command".into(), true)));
        } else {
            self.toast.set(Some((
                "Select a live Agent to copy its attach command.".into(),
                false,
            )));
        }
    }

    pub fn open_in_editor(&self) {
        let dir = self
            .with_focused_untracked(|i| i.project_dir.clone())
            .flatten()
            .or_else(|| self.focused_project().map(|p| p.canonical_root_path));
        let Some(dir) = dir else {
            self.toast
                .set(Some(("No project folder selected to open".into(), false)));
            return;
        };
        if nsh_ui_sdk::is_agent_action_in_progress() {
            tracing::debug!("suppressed native reveal_path during agent action");
            return;
        }
        drop(reveal_path(dir.clone()));
        self.toast
            .set(Some((format!("Opened {}", dir.display()), true)));
    }

    /// Pending decisions across attached instances, grouped by instance.
    pub fn attention(&self) -> Vec<Attention> {
        self.instances.with(|list| collect_attention(list))
    }

    pub(super) fn yield_at_offset(&self, offset: isize) -> Option<(usize, usize, Attention)> {
        let list = self.attention();
        let len = list.len();
        if len == 0 {
            return None;
        }
        // A detail or a draft in transit must never follow the queue head.
        let current = self.yield_selection.with(|selected| match selected {
            Some(shown) => list.iter().position(|a| a == shown),
            None => (!self.yield_inspect_open.get()).then_some(0),
        })?;
        let idx = (current as isize + offset).rem_euclid(len as isize) as usize;
        list.into_iter().nth(idx).map(|att| (idx, len, att))
    }

    pub fn current_yield(&self) -> Option<(usize, usize, Attention)> {
        self.yield_at_offset(0)
    }

    /// Enter review from the preview, a monitor row or the inspect command.
    /// A stale preview must never open the next request in its place.
    pub(crate) fn review_yield(&self, attention: &Attention) {
        if !self.request_is_pending(attention) {
            return;
        }
        batch(|| {
            self.select_yield(attention);
            self.show_monitor(if self.desktop.monitor_open() {
                self.desktop.monitor_filter.get_untracked()
            } else {
                MonitorFilter::NeedsYou
            });
            self.yield_inspect_open.set(true);
        });
    }

    pub(crate) fn select_yield(&self, attention: &Attention) {
        if self
            .yield_selection
            .with_untracked(|s| s.as_ref() != Some(attention))
        {
            self.yield_selection.set(Some(attention.clone()));
            self.answer_draft.set(String::new());
        }
    }

    pub fn next_yield(&self) {
        if let Some((_, _, att)) = self.yield_at_offset(1) {
            self.select_yield(&att);
        }
    }

    pub fn prev_yield(&self) {
        if let Some((_, _, att)) = self.yield_at_offset(-1) {
            self.select_yield(&att);
        }
    }

    pub fn jump_to_yield(&self, attention: &Attention) {
        batch(|| {
            self.select_yield(attention);
            self.yield_inspect_open.set(false);
            self.desktop.scope_open.set(false);
            self.settings_open.set(false);
            self.mount_picker_open.set(false);
            self.close_palette();
            self.visit_monitored_agent(&attention.key, &attention.agent);
        });
    }

    pub fn cycle_and_jump_yield(&self) {
        if let Some((_, _, att)) = self.yield_at_offset(1) {
            self.jump_to_yield(&att);
        }
    }

    pub(crate) fn apply_batch(&self, updates: Vec<Update>) {
        batch(|| {
            let mut pending: Option<(Key, String, u64, u64, String)> = None;
            let flush = |pending: &mut Option<(Key, String, u64, u64, String)>| {
                if let Some((key, agent, epoch, end_offset, text)) = pending.take() {
                    self.apply_output_chunk(key, &agent, epoch, end_offset, text);
                }
            };
            for update in updates {
                match update {
                    Update::Output {
                        key,
                        agent,
                        epoch,
                        end_offset,
                        text,
                    } => {
                        if let Some((pk, pa, pe, p_end, p_text)) = pending.as_mut()
                            && *pk == key
                            && *pa == agent
                            && *pe == epoch
                        {
                            if end_offset > *p_end {
                                p_text.push_str(&text);
                                *p_end = end_offset;
                            }
                            continue;
                        }
                        flush(&mut pending);
                        if self
                            .output_watermark_for(&key, &agent, epoch)
                            .is_some_and(|wm| end_offset > wm)
                        {
                            pending = Some((key, agent, epoch, end_offset, text));
                        }
                    }
                    other => {
                        flush(&mut pending);
                        self.apply(other);
                    }
                }
            }
            flush(&mut pending);
        });
    }

    pub(super) fn apply(&self, update: Update) {
        match update {
            Update::Recovered(rows) => self.recovered.set(rows),
            Update::TileSnapshot { key, ticket, snap } => {
                self.record_frame(&key, Some(ticket), &snap)
            }
            Update::TileOutput {
                key,
                agent,
                ticket,
                end_offset,
                text,
            } => self.tile_chunk(key, agent, ticket, end_offset, text),
            Update::Attaching { key, epoch } => {
                let mut matched = false;
                self.edit(&key, |i| {
                    if epoch == i.focus_epoch {
                        matched = true;
                    }
                    i.apply_attaching(epoch);
                });
                if matched {
                    self.clear_live_for(&key, Some(0));
                }
            }
            Update::Live { key, agent, epoch } => {
                let mut accepted = false;
                let mut first_root = false;
                self.edit(&key, |i| {
                    first_root = i.agent.is_none() && i.snap.root_agent.is_empty();
                    accepted = i.apply_live(agent.clone(), epoch);
                });
                if accepted {
                    // Attach follows Root before the first snapshot arrives. Bind
                    // the placeholder in this batch, before focus opens a second tile.
                    if first_root {
                        use crate::desktop::Target;
                        self.rebind(
                            Target::Agent(key.clone(), "/agent/root".into()),
                            &Target::Agent(key.clone(), agent.clone()),
                        );
                    }
                    self.release_start_prompts(&key, Some(&agent));
                    if self.quartermaster_open.get_untracked()
                        || self.quartermaster.with_untracked(|qm| qm.loading)
                    {
                        self.refresh_quartermaster_preserving_live_bound();
                    }
                    if self.memory_open.get_untracked() || self.memory.with_untracked(|m| m.loading)
                    {
                        self.refresh_memory_preserving_live_bound();
                    }
                }
            }
            Update::Peers {
                key,
                epoch,
                peers,
                observed,
            } => self.edit(&key, |i| {
                if i.focus_epoch == epoch && i.link == Link::Live {
                    i.snap.peers_observed = observed;
                    if observed.is_some() {
                        i.snap.peers = peers;
                    } else {
                        for peer in peers {
                            i.snap.peers.retain(|old| old.path != peer.path);
                            i.snap.peers.push(peer);
                        }
                    }
                }
            }),
            Update::Snapshot { key, epoch, snap } => {
                if self.instances.with_untracked(|list| {
                    list.iter().any(|i| {
                        i.key() == key
                            && i.focus_epoch == epoch
                            && i.agent_path() == snap.agent
                            && i.link == Link::Live
                    })
                }) {
                    self.record_frame(&key, None, &snap);
                }
                let prev_wm = self.live_watermarks.with(|m| m.get(&key).copied());
                let mut cleared = None;
                let browser_snap = snap.browser.clone();
                // Write and completion acknowledgements can both outrun Tape.
                // The transcript can take over only when its content arrives.
                let mut ready_agent = None;
                self.edit(&key, |i| {
                    if let Some(wm) = prev_wm {
                        i.output_watermark = i.output_watermark.max(wm);
                    }
                    if i.apply_snapshot(*snap, epoch) {
                        if i.snap.agent != i.snap.root_agent {
                            self.quit_snapshot_slots.with(|t| {
                                let target = (key.clone(), i.snap.agent.clone());
                                if let Some(receipt) = i.snap.history.as_ref().and_then(|h| {
                                    h.session_scope.clone().zip(h.current_rollout_id.clone())
                                }) {
                                    t.scoped.insert(target, receipt);
                                } else {
                                    t.scoped.remove(&target);
                                }
                            });
                        }
                        cleared = Some(i.output_watermark);
                        if !i.snap.messages.is_empty() || i.snap.child_issue.is_some() {
                            ready_agent = Some(i.snap.agent.clone());
                        }
                    }
                });
                if let Some(agent) = ready_agent {
                    self.retire_launch_preview(&key, &agent);
                }
                if let Some(wm) = cleared {
                    self.resume_tile_output(&key, epoch, wm);
                }
                self.reconnect_session_views(&key);
                if browser_snap.is_some()
                    && let Some(inst) = self
                        .instances
                        .with_untracked(|list| list.iter().find(|i| i.key() == key).cloned())
                {
                    self.sync_browser_snapshot(&key, &inst.snap);
                }
            }
            Update::Output {
                key,
                agent,
                epoch,
                end_offset,
                text,
            } => self.apply_output_chunk(key, &agent, epoch, end_offset, text),
            Update::Lost { key, reason } => {
                self.clear_browser_on_disconnect(&key);
                self.clear_quartermaster_host_cache(&key);
                self.on_companion_target_lost(&key);
                self.remote.update(|r| {
                    r.apply_boot_lost(&key, reason.clone());
                });
                self.edit(&key, |i| i.link = Link::Lost(reason));
                self.release_start_prompts(&key, None);
            }
            Update::Detached(key) => {
                self.clear_browser_on_disconnect(&key);
                self.clear_quartermaster_host_cache(&key);
            }
            Update::Browser(update) => {
                self.apply_browser_update(update);
            }
            Update::Quartermaster(update) => {
                self.apply_quartermaster_update(update);
            }
            Update::Memory(update) => {
                self.apply_memory_update(update);
            }
            Update::CreationFailed { request, message } => {
                self.desktop.failed_creations.update(|list| {
                    if !list.contains(&request) {
                        list.push(request);
                    }
                });
                self.toast.set(Some((
                    format!("New Agent · {message} · Reopen New Agent to edit"),
                    false,
                )));
            }
            Update::InputEnded {
                key,
                agent,
                id,
                status,
                missed_steer,
            } => {
                let mut attached = false;
                self.edit(&key, |i| {
                    attached = true;
                    i.writes.retain(|w| w.id != id || w.agent != agent);
                });
                if !attached {
                    return;
                }
                if status != alan_agent_protocol::UiInputStatus::Completed {
                    self.retire_launch_preview(&key, &agent);
                }
                if let Some(body) = missed_steer {
                    self.park_missed_steer(key, agent, body);
                    return;
                }
                let ok = status == alan_agent_protocol::UiInputStatus::Completed;
                let receipt = crate::submissions::ChildReceipt {
                    boot: key,
                    agent,
                    id,
                    status,
                };
                if self
                    .with_focused_untracked(|i| {
                        i.key() == receipt.boot && i.agent_path() == receipt.agent
                    })
                    .unwrap_or(false)
                    && !ok
                {
                    self.toast.set(Some((receipt.label(), ok)));
                }
                // Tape or a queue snapshot may already have retired the write hint.
                // Retain recent terminal evidence independently of focus and hints.
                self.receipts.update(|items| {
                    items.retain(|r| {
                        r.boot != receipt.boot || r.agent != receipt.agent || r.id != receipt.id
                    });
                    items.insert(0, receipt);
                    items.truncate(128);
                });
            }
            Update::InputWritten { key, write } => {
                if write.uncertain {
                    self.retire_launch_preview(&key, &write.agent);
                }
                let uncertain = write.uncertain;
                let id = write.id.clone();
                self.edit(&key, |i| {
                    i.writes
                        .retain(|w| w.agent != write.agent || w.id != write.id);
                    i.writes.push(write);
                });
                if uncertain {
                    self.toast.set(Some((
                        format!("Write unconfirmed · {id} · Check before retrying"),
                        false,
                    )));
                }
            }
            Update::ProjectStarted(request, agent, saved) => {
                self.project_started(*request, agent, saved);
            }
            Update::Answered {
                saved,
                key,
                agent,
                submission,
                origin,
            } => {
                if let Some((project, dir)) = origin {
                    let grant_ref = self.projects.with_untracked(|ps| {
                        ps.iter()
                            .find(|p| {
                                p.project_key == project
                                    && crate::state::same_dir(&p.canonical_root_path, &dir)
                            })
                            .and_then(|p| p.grant_ref.clone())
                    });
                    self.remember_start_with_grant(&key, &agent, &project, &dir, grant_ref);
                }
                self.follow_reply(key, agent, submission);
                let message = if saved {
                    "Answer delivered"
                } else {
                    "Answer delivered · history not confirmed"
                };
                self.toast.set(Some((message.into(), saved)));
            }
            Update::Receipt { message, ok, .. } => self.toast.set(Some((message, ok))),
            Update::SubmitFailed {
                key,
                agent,
                body,
                mounts,
                message,
            } => {
                self.retire_launch_preview(&key, &agent);
                self.recover_prompt(key, agent, body, mounts);
                self.toast.set(Some((message, false)));
            }
        }
    }

    pub(super) fn edit(&self, key: &str, f: impl FnOnce(&mut Instance)) {
        self.instances.update(|list| {
            if let Some(instance) = list.iter_mut().find(|i| i.key() == key) {
                f(instance);
            }
        });
    }
}
