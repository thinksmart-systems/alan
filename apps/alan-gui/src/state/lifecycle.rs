use super::*;

impl Store {
    pub(crate) fn clear_focus(&self) {
        self.leave_blank();
        self.settings_open.set(false);
        self.selected_project.set(None);
        self.focus.set(None);
        self.project_inbox.set(crate::store_cli::Inbox::Unavailable);
        self.stage_tab.set(StageTab::Conversation);
        self.persist_prefs();
    }

    pub fn is_starting_project(&self, dir: &Path) -> bool {
        self.waking_projects
            .with(|set| set.iter().any(|p| same_dir(p, dir)))
    }

    pub fn is_starting_selected_project(&self) -> bool {
        self.focused_project()
            .is_some_and(|p| self.is_starting_project(&p.canonical_root_path))
    }

    /// True when `Alan.app` currently owns the single canonical `alan host serve` child.
    pub fn owns_canonical_host(&self) -> bool {
        self.canonical_host.with(|h| h.is_some())
    }

    /// Return the currently attached live canonical `alan9` instance, whether owned or external.
    pub fn canonical_instance(&self) -> Option<Instance> {
        let owned_boot = self
            .canonical_host
            .with(|h| h.as_ref().map(|host| host.candidate.status.boot_id.clone()));
        self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| {
                    !matches!(i.link, Link::Lost(_))
                        && (owned_boot.as_deref() == Some(i.key()) || i.candidate.is_canonical())
                })
                .cloned()
        })
    }

    /// Attach to an already-live canonical `alan9` instance as a non-owning client.
    /// Never spawns a host automatically; host creation requires an explicit user action.
    pub fn attach_canonical_if_live(&self) {
        if self.quitting.get_untracked()
            || self.canonical_instance().is_some()
            || self.workstation.with_untracked(|w| {
                w.placement == crate::workstation::WorkstationPlacement::LocalVm
            })
        {
            return;
        }
        if let Ok(candidate) = crate::discovery::inspect_canonical() {
            self.attach(candidate);
        }
    }

    /// Open a project as an isolated Workstream / Agent Process inside the single canonical host.
    pub fn open_project(&self, project_dir: PathBuf, mode: LaunchMode, posture: Posture) {
        self.spawn_project_host(project_dir, mode, posture, Vec::new(), None, None);
    }

    pub(crate) fn spawn_project_host(
        &self,
        project_dir: PathBuf,
        mode: LaunchMode,
        posture: Posture,
        mounts: Vec<MountChip>,
        draft: Option<(u64, bool)>,
        after_attach: Option<fn(Store, String)>,
    ) {
        self.spawn_project_host_with_placement(
            project_dir,
            mode,
            posture,
            mounts,
            draft,
            after_attach,
            None,
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal host-launch entrypoint carrying explicit optional draft placement override"
    )]
    pub(crate) fn spawn_project_host_with_placement(
        &self,
        project_dir: PathBuf,
        mode: LaunchMode,
        posture: Posture,
        mounts: Vec<MountChip>,
        draft: Option<(u64, bool)>,
        after_attach: Option<fn(Store, String)>,
        placement_override: Option<crate::workstation::WorkstationPlacement>,
    ) {
        self.launch_project_session(
            project_dir,
            mode,
            posture,
            mounts,
            draft,
            after_attach,
            placement_override,
            None,
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal host-launch entrypoint carrying explicit optional draft placement override"
    )]
    pub(crate) fn launch_project_session(
        &self,
        project_dir: PathBuf,
        mode: LaunchMode,
        posture: Posture,
        mounts: Vec<MountChip>,
        draft: Option<(u64, bool)>,
        after_attach: Option<fn(Store, String)>,
        placement_override: Option<crate::workstation::WorkstationPlacement>,
        mut resume: Option<crate::client::ResumeSelection>,
    ) {
        if self.quitting.get_untracked() {
            return;
        }
        // Fail closed when Local VM Workstation placement is selected (either globally or
        // explicitly pinned by a VM-scoped draft): never silently fall back to Host-Native.
        let vm_endpoint: Option<PathBuf> = match self.workstation.with_untracked(|w| {
            let effective_placement = placement_override.unwrap_or(w.placement);
            if effective_placement != crate::workstation::WorkstationPlacement::LocalVm {
                return Ok(None);
            }
            if w.is_fail_closed_blocked() {
                return Err(w.unavailable_remediation());
            }
            match w.status.as_ref() {
                Some(st)
                    if st.backend_available
                        && st.state == crate::workstation::WorkstationLifecycleState::Running
                        && st.endpoint_dir.is_some() =>
                {
                    Ok(st.endpoint_dir.clone())
                }
                _ => Err(format!(
                    "Local VM Workstation `{}` is not running. Boot it in Settings → Workstation (or explicitly switch placement to Local Host-Native); Alan will not silently downgrade to Host-Native.",
                    w.workstation_name
                )),
            }
        }) {
            Ok(ep) => ep,
            Err(msg) => {
                if let Some((id, _)) = draft {
                    self.finish_blank(id, None, None);
                }
                self.workstation
                    .update(|w| w.last_error = Some(msg.clone()));
                self.toast.set(Some((msg, false)));
                return;
            }
        };
        let mut started_new = false;
        self.waking_projects.update(|set| {
            started_new = mark_waking(set, &project_dir);
        });
        if !started_new {
            return;
        }
        if let Some(r) = &mut resume {
            self.quit_snapshot_slots.with(|t| t.prepare_resume(r));
        }
        let draft_key = self.projects.with_untracked(|list| {
            list.iter()
                .find(|p| p.canonical_root_path == project_dir)
                .map(|p| p.project_key.clone())
        });
        let store = *self;
        let launched_in_vm = vm_endpoint.is_some();
        self.settings_open.set(false);
        if draft.is_none() {
            let label = crate::host_runner::project_label(&project_dir);
            self.toast.set(Some((format!("Starting {label}…"), true)));
        }
        spawn_detached(async move {
            let dir = project_dir.clone();
            let continuation = resume.clone();
            let booted = blocking(
                move || -> anyhow::Result<(
                    Option<ManagedHost>,
                    Candidate,
                    crate::client::OpenedSession,
                    Vec<MountChip>,
                )> {
                    if mode != LaunchMode::Ephemeral && continuation.is_none() {
                        let _ = crate::cli_bridge::bind_project_sync(&dir, None);
                    }
                    let mut resolved_chips = Vec::with_capacity(mounts.len());
                    if let Some(selection) = &continuation {
                        resolved_chips = selection.saved_mounts()?;
                    }
                    for mut chip in mounts {
                        if chip.grant_id.is_none() || chip.namespace_path.is_none() {
                            let id = canonical_grant_id_for_path(&chip.path);
                            let saved = save_host_grant_sync(&id, &chip.path, chip.read_write)?;
                            chip.grant_id = Some(saved.id);
                            chip.namespace_path = Some(saved.namespace_path);
                        }
                        resolved_chips.push(chip);
                    }
                    // Always reinspect the live endpoint so an exited or restarted host never
                    // reuses a stale cached Candidate/boot_id. When Local VM placement is active,
                    // target ONLY the VM endpoint and fail closed without falling back to Host-Native.
                    let (owned_host, candidate) = if let Some(ep) = vm_endpoint {
                        let cand = crate::discovery::inspect_live(&ep).map_err(|err| {
                            anyhow::anyhow!(
                                "Local VM Workstation endpoint {} is not attachable ({err:?}); refusing to fall back to Local Host-Native",
                                ep.display()
                            )
                        })?;
                        (None, cand)
                    } else if let Ok(cand) = crate::discovery::inspect_canonical() {
                        (None, cand)
                    } else {
                        match ManagedHost::spawn_canonical(posture) {
                            Ok(host) => {
                                let cand = host.candidate.clone();
                                (Some(host), cand)
                            }
                            Err(err) => {
                                let cand =
                                    crate::discovery::inspect_canonical().map_err(|_| err)?;
                                (None, cand)
                            }
                        }
                    };
                    let opened = match crate::client::launch_session_sync(
                        &candidate,
                        &dir,
                        mode,
                        posture,
                        &resolved_chips,
                        continuation.as_ref(),
                    ) {
                        Ok(opened) => opened,
                        Err(err) => {
                            if owned_host.is_some() {
                                let _ = crate::host_runner::shutdown_all(vec![], owned_host);
                            }
                            return Err(err);
                        }
                    };
                    let actual_chips: Vec<MountChip> = resolved_chips
                        .into_iter()
                        .map(|chip| {
                            if let Some(grant) = opened
                                .grants
                                .iter()
                                .find(|g| same_dir(&g.host_path, &chip.path))
                            {
                                MountChip::new(chip.path, chip.read_write).with_grant(
                                    grant.grant_id.clone(),
                                    grant.namespace_path.clone(),
                                )
                            } else {
                                chip
                            }
                        })
                        .collect();
                    Ok((owned_host, candidate, opened, actual_chips))
                },
            )
            .await;
            if store.quitting.get_untracked() {
                if let Some((id, _)) = draft {
                    store.finish_blank(id, None, None);
                }
                if let Ok(Ok((owned_host, candidate, opened, _))) = booted {
                    if owned_host.is_some() {
                        store.drain_resources(vec![], owned_host);
                    } else {
                        let pid = opened.pid;
                        let _ =
                            blocking(move || crate::client::close_session_sync(&candidate, pid))
                                .await;
                    }
                }
                store.waking_projects.update(|set| {
                    clear_waking(set, &project_dir);
                });
                store.finish_shutdown();
                return;
            }
            store.waking_projects.update(|set| {
                clear_waking(set, &project_dir);
            });
            if !matches!(&booted, Ok(Ok(_)))
                && let Some((id, _)) = draft
            {
                store.finish_blank(id, None, None);
            }
            if let Some(r) = &resume
                && (matches!(&booted, Ok(Ok(_)))
                    || matches!(&booted, Ok(Err(err)) if err.is::<crate::client::ResumeRejected>()))
            {
                store.quit_snapshot_slots.with(|t| {
                    t.pending_resume
                        .remove(&(r.scope.clone(), r.source.clone()))
                });
            }
            match booted {
                Ok(Ok((owned_host, candidate, opened, resolved_chips))) => {
                    let agent_path = opened.agent_path;
                    store.quit_snapshot_slots.with(|t| {
                        let ids = resolved_chips
                            .iter()
                            .filter(|c| !same_dir(&c.path, &project_dir))
                            .filter_map(|c| c.grant_id.clone())
                            .collect();
                        t.mounts
                            .insert((candidate.status.boot_id.clone(), agent_path.clone()), ids);
                    });
                    let opened_pid = opened.pid;
                    let project_ns_path = opened
                        .grants
                        .iter()
                        .find(|g| same_dir(&g.host_path, &project_dir))
                        .map(|g| g.namespace_path.clone());
                    if !resolved_chips.is_empty() {
                        store.pending_start_prompts.with(|map| {
                            update_queued_mount_grants(map, &project_dir, &resolved_chips);
                        });
                        store.refresh_host_grants();
                    }
                    let boot_id = candidate.status.boot_id.clone();
                    if launched_in_vm {
                        store
                            .workstation
                            .update(|w| w.remember_boot_id(boot_id.clone()));
                    }
                    let (inputs, focus) = if resume.is_some() {
                        (Vec::new(), true)
                    } else if let Some((id, _)) = draft {
                        let Some((body, focus)) =
                            store.finish_blank(id, Some(&boot_id), Some(&agent_path))
                        else {
                            // Preserve ownership of the shared canonical host in case another
                            // concurrent launch already attached to it; close only `opened_pid`.
                            if let Some(host) = owned_host {
                                store.attach_canonical_owned(host);
                            }
                            spawn_detached(async move {
                                let _ = blocking(move || {
                                    crate::client::close_session_sync(&candidate, opened_pid)
                                })
                                .await;
                            });
                            return;
                        };
                        (vec![(body, false, vec![])], focus)
                    } else {
                        (
                            store
                                .pending_start_prompts
                                .with(|map| take_start_prompts(map, &project_dir)),
                            true,
                        )
                    };
                    if let Some(host) = owned_host {
                        store.attach_canonical_owned(host);
                    } else if !store.instances.with_untracked(|list| {
                        list.iter()
                            .any(|i| i.key() == boot_id && !matches!(i.link, Link::Lost(_)))
                    }) {
                        store.attach_candidate(candidate, false);
                    }
                    let is_unbound_scratchpad = draft.is_some_and(|(_, temporary)| temporary);
                    if mode == LaunchMode::Ephemeral {
                        store.ephemeral_scoped_agents.with(|list| {
                            if !list.iter().any(|(b, a)| b == &boot_id && a == &agent_path) {
                                list.push((boot_id.clone(), agent_path.clone()));
                            }
                        });
                    }
                    if !is_unbound_scratchpad {
                        store.scoped_workstreams.with(|list| {
                            if !list
                                .iter()
                                .any(|(b, a, _, _)| b == &boot_id && a == &agent_path)
                            {
                                list.push((
                                    boot_id.clone(),
                                    agent_path.clone(),
                                    project_dir.clone(),
                                    posture.to_wire().to_string(),
                                ));
                            }
                        });
                    }
                    if let Some(ns_path) = project_ns_path {
                        store.send(Intent::Control {
                            key: boot_id.clone(),
                            agent: agent_path.clone(),
                            operation: crate::worker::Control::SelectProjectCwd(ns_path),
                        });
                    }
                    if focus {
                        store.focus_agent(&boot_id, agent_path.clone());
                    }
                    if let Some(slot) = resume.and_then(|r| r.slot) {
                        store.finish_continuation(&slot, &boot_id, &agent_path);
                    }
                    if !inputs.is_empty() {
                        for (body, steer, extra) in inputs {
                            let chips = if !extra.is_empty() {
                                extra
                                    .into_iter()
                                    .map(|chip| {
                                        if let Some(actual) = resolved_chips
                                            .iter()
                                            .find(|r| same_dir(&r.path, &chip.path))
                                        {
                                            actual.clone()
                                        } else {
                                            chip
                                        }
                                    })
                                    .collect()
                            } else {
                                resolved_chips.clone()
                            };
                            store.send(Intent::SubmitScoped {
                                model: store.desktop.chat_model(&boot_id, &agent_path),
                                key: boot_id.clone(),
                                agent: agent_path.clone(),
                                body,
                                steer,
                                mounts: chips,
                            });
                        }
                    }
                    if let Some(open) = after_attach {
                        open(store, boot_id);
                    }
                    if mode != LaunchMode::Ephemeral {
                        store.refresh_projects();
                    }
                }
                Ok(Err(err)) if resume.is_some() => store.toast.set(Some((
                    format!("Could not confirm continuation: {err:#}"),
                    false,
                ))),
                Err(err) if resume.is_some() => store
                    .toast
                    .set(Some((format!("Continuation unconfirmed: {err}"), false))),
                Ok(Err(err)) => {
                    store.handle_open_failure(&project_dir, draft_key, format!("{err:#}"))
                }
                Err(err) => store.handle_open_failure(&project_dir, draft_key, format!("{err}")),
            }
            store.finish_shutdown();
        });
    }

    pub(crate) fn attach_canonical_owned(&self, host: ManagedHost) {
        if self.quitting.get_untracked() {
            self.drain_resources(vec![], Some(host));
            return;
        }
        let candidate = host.candidate.clone();
        let key = candidate.status.boot_id.clone();
        let posture = host.posture.clone();
        let previous = self.canonical_host.with(|slot| slot.replace(host));
        if let Some(prev) = previous {
            self.drain_resources(vec![], Some(prev));
        }
        let mut attach_epoch = None;
        let mut already_live = None;
        batch(|| {
            self.candidates
                .update(|list| list.retain(|c| c.status.boot_id != key));
            self.instances.update(|list| {
                if let Some(existing) = list.iter_mut().find(|i| i.key() == key) {
                    existing.managed = true;
                    existing.posture = posture;
                    if matches!(existing.link, Link::Lost(_)) {
                        attach_epoch = Some(existing.begin_reattach());
                    } else if existing.link == Link::Live {
                        already_live = Some(existing.agent_path());
                    }
                } else {
                    list.push(Instance::attaching(
                        candidate.clone(),
                        true,
                        false,
                        Some("Alan".to_string()),
                        None,
                        posture,
                    ));
                    attach_epoch = Some(0);
                }
            });
            if attach_epoch.is_some() {
                self.clear_live_for(&key, Some(0));
            }
        });
        if let Some(epoch) = attach_epoch {
            self.send(Intent::Attach { candidate, epoch });
        }
        if let Some(agent) = already_live {
            self.release_start_prompts(&key, Some(&agent));
        }
    }

    pub fn reattach(&self, key: &str) {
        if self.reattach_remote_if_known(key) {
            return;
        }
        let mut attach = None;
        self.instances.update(|list| {
            if let Some(existing) = list.iter_mut().find(|i| i.key() == key) {
                let epoch = existing.begin_reattach();
                attach = Some((existing.candidate.clone(), epoch));
            }
        });
        if let Some((candidate, epoch)) = attach {
            self.clear_live_for(key, Some(0));
            self.send(Intent::Attach { candidate, epoch });
        }
    }

    /// Detach an external instance, or gracefully checkpoint & stop a managed one.
    pub(crate) fn detach(&self, key: &str) {
        self.on_companion_target_lost(key);
        self.release_start_prompts(key, None);
        self.send(Intent::Detach(key.to_string()));
        let mounts = self
            .reified_mounts
            .with(|map| map.remove(key))
            .into_iter()
            .collect();
        let remote_proxy = self.remote_proxies.with(|map| map.remove(key));
        if let Some(proxy) = remote_proxy {
            self.drain_remote_proxies(vec![proxy]);
        }
        self.remote.update(|r| r.remove_attachment_for_boot(key));
        let host = self.canonical_host.with(|slot| {
            if slot
                .as_ref()
                .is_some_and(|h| h.candidate.status.boot_id == key)
            {
                slot.take()
            } else {
                None
            }
        });
        self.drain_resources(mounts, host);
        batch(|| {
            self.remove_boot(key);
            self.receipts
                .update(|items| items.retain(|r| r.boot != key));
            self.mounted_paths.update(|m| {
                m.remove(key);
            });
            self.clear_live_for(key, None);
            self.instances
                .update(|list| list.retain(|i| i.key() != key));
            if self.focus.get_untracked().as_deref() == Some(key) {
                let next = self
                    .instances
                    .with_untracked(|l| l.first().map(|i| i.key().to_string()));
                if let Some(next_key) = next {
                    self.select_instance(&next_key);
                } else {
                    self.focus.set(None);
                }
            }
        });
        self.scan();
    }

    pub fn with_focused<R>(&self, f: impl FnOnce(&Instance) -> R) -> Option<R> {
        let key = self.focus.get()?;
        self.instances
            .with(|list| list.iter().find(|i| i.key() == key).map(f))
    }

    pub fn with_focused_untracked<R>(&self, f: impl FnOnce(&Instance) -> R) -> Option<R> {
        let key = self.focus.get_untracked()?;
        self.instances
            .with_untracked(|list| list.iter().find(|i| i.key() == key).map(f))
    }

    pub fn has_focused(&self) -> bool {
        self.with_focused(|_| ()).is_some()
    }

    pub fn focused(&self) -> Option<Instance> {
        self.with_focused(Clone::clone)
    }

    pub fn live_for(&self, key: &str) -> String {
        self.live_output
            .with(|map| map.get(key).cloned().unwrap_or_default())
    }

    pub fn focused_live(&self) -> String {
        let Some(key) = self.focus.get() else {
            return String::new();
        };
        self.live_for(&key)
    }

    pub fn focused_has_live(&self) -> bool {
        let Some(key) = self.focus.get() else {
            return false;
        };
        self.live_output
            .with(|map| map.get(&key).is_some_and(|s| !s.is_empty()))
    }

    pub(crate) fn clear_live_for(&self, key: &str, watermark: Option<u64>) {
        self.live_watermarks.with(|map| match watermark {
            Some(wm) => {
                map.insert(key.to_owned(), wm);
            }
            None => {
                map.remove(key);
            }
        });
        if self.live_output.with_untracked(|m| m.contains_key(key)) {
            self.live_output.update(|map| {
                map.remove(key);
            });
        }
    }

    pub(super) fn output_watermark_for(&self, key: &str, agent: &str, epoch: u64) -> Option<u64> {
        let inst_wm = self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| {
                    i.key() == key
                        && i.focus_epoch == epoch
                        && i.snap_current()
                        && i.snap.agent == agent
                })
                .map(|i| i.output_watermark)
        })?;
        let live_wm = self.live_watermarks.with(|m| m.get(key).copied());
        Some(live_wm.map_or(inst_wm, |wm| wm.max(inst_wm)))
    }

    pub(super) fn apply_output_chunk(
        &self,
        key: Key,
        agent: &str,
        epoch: u64,
        end_offset: u64,
        text: String,
    ) {
        let Some(wm) = self.output_watermark_for(&key, agent, epoch) else {
            return;
        };
        if end_offset <= wm {
            return;
        }
        self.live_watermarks.with(|m| {
            m.insert(key.clone(), end_offset);
        });
        if !text.is_empty() {
            self.live_output.update(|map| {
                map.entry(key).or_default().push_str(&text);
            });
        }
    }

    pub fn focused_project(&self) -> Option<ProjectRecordDto> {
        if let Some(key) = self.selected_project.get()
            && let Some(p) = self
                .projects
                .with(|list| list.iter().find(|p| p.project_key == key).cloned())
        {
            return Some(p);
        }
        let dir = self
            .with_focused(|i| {
                i.project_dir.clone().or_else(|| {
                    let boot = i.key().to_string();
                    let agent = i.agent_path();
                    self.scoped_workstreams.with(|list| {
                        list.iter()
                            .find(|(b, a, _, _)| b == &boot && a == &agent)
                            .map(|(_, _, dir, _)| dir.clone())
                    })
                })
            })
            .flatten()?;
        self.projects.with(|list| {
            list.iter()
                .find(|p| same_dir(&p.canonical_root_path, &dir))
                .cloned()
        })
    }

    fn scoped_workstream_for_dir(&self, dir: &Path) -> Option<(Key, String)> {
        let live_boots: Vec<Key> = self
            .instances
            .with(|list| list.iter().map(|i| i.key().to_string()).collect());
        self.scoped_workstreams.with(|list| {
            list.iter()
                .rev()
                .find(|(boot, _, ws_dir, _)| {
                    live_boots.iter().any(|b| b == boot) && same_dir(ws_dir, dir)
                })
                .map(|(boot, agent, _, _)| (boot.clone(), agent.clone()))
        })
    }

    pub(crate) fn has_project_boot(&self, dir: &Path) -> bool {
        self.instances
            .with(|list| list.iter().any(|i| i.belongs_to(dir)))
            || self.scoped_workstream_for_dir(dir).is_some()
    }

    pub(super) fn project_boot(&self, dir: &Path) -> Option<Instance> {
        let focus = self.focus.get();
        let direct = self.instances.with(|list| {
            list.iter()
                .find(|i| Some(i.key()) == focus.as_deref() && i.belongs_to(dir))
                .or_else(|| primary_instance_for_dir(list, dir))
                .cloned()
        });
        if direct.is_some() {
            return direct;
        }
        let (boot, _) = self.scoped_workstream_for_dir(dir)?;
        self.instances
            .with(|list| list.iter().find(|i| i.key() == boot).cloned())
    }

    pub fn instance_for_project(&self, project: &ProjectRecordDto) -> Option<Instance> {
        self.project_boot(&project.canonical_root_path)
    }

    pub(super) fn choose_project_boot(&self, dir: &Path) {
        if let Some((boot, agent)) = self.scoped_workstream_for_dir(dir) {
            self.focus_agent(&boot, agent);
            self.bind_instance(&boot);
        } else if let Some(inst) = self.project_boot(dir) {
            self.select_instance(inst.key());
        } else {
            self.quick("");
            self.choosing_boot.set(Some(dir.to_owned()));
        }
    }

    pub fn select_project(&self, project_key: &str) {
        let Some(project) = self
            .projects
            .with_untracked(|list| list.iter().find(|p| p.project_key == project_key).cloned())
        else {
            return;
        };
        self.settings_open.set(false);
        if self.has_project_boot(&project.canonical_root_path) {
            self.choose_project_boot(&project.canonical_root_path);
            if self.choosing_boot.get_untracked().is_none() {
                self.persist_prefs();
            }
            return;
        }
        self.ensure_target_in_scope(&crate::desktop::Target::Project(project_key.to_string()));
        self.selected_project.set(Some(project_key.to_string()));
        self.project_inbox.set(crate::store_cli::Inbox::Unavailable);
        self.focus.set(None);
        self.refresh_project_inbox(project.canonical_root_path);
        self.persist_prefs();
    }

    pub(crate) fn is_ephemeral_scoped_agent(&self, boot: &str, agent: &str) -> bool {
        self.ephemeral_scoped_agents
            .with(|list| list.iter().any(|(b, a)| b == boot && a == agent))
    }

    pub(crate) fn project_key_for_scoped_agent(&self, boot: &str, agent: &str) -> Option<String> {
        let ws_dir = self.scoped_workstreams.with(|list| {
            list.iter()
                .find(|(b, a, _, _)| b == boot && a == agent)
                .map(|(_, _, dir, _)| dir.clone())
        })?;
        self.projects.with_untracked(|projects| {
            projects
                .iter()
                .find(|p| same_dir(&p.canonical_root_path, &ws_dir))
                .map(|p| p.project_key.clone())
        })
    }

    pub(crate) fn matched_project_for_instance(
        &self,
        key: &str,
    ) -> Option<crate::cli_bridge::ProjectRecordDto> {
        let direct = self.instances.with_untracked(|list| {
            self.projects.with_untracked(|projects| {
                matched_project_for_instance_in(list, projects, key).cloned()
            })
        });
        if direct.is_some() {
            return direct;
        }
        let focused_agent = self
            .instances
            .with_untracked(|list| list.iter().find(|i| i.key() == key).map(|i| i.agent_path()))?;
        let ws_dir = self.scoped_workstreams.with(|list| {
            list.iter()
                .find(|(b, a, _, _)| b == key && a == &focused_agent)
                .map(|(_, _, dir, _)| dir.clone())
        })?;
        self.projects.with_untracked(|projects| {
            projects
                .iter()
                .find(|p| same_dir(&p.canonical_root_path, &ws_dir))
                .cloned()
        })
    }

    pub fn select_instance(&self, key: &str) {
        let path = self
            .instances
            .with_untracked(|list| list.iter().find(|i| i.key() == key).map(|i| i.agent_path()))
            .unwrap_or_else(|| "/agent/root".to_string());
        self.ensure_target_in_scope(&crate::desktop::Target::Agent(key.to_string(), path));
        self.bind_instance(key);
        self.reveal_bound_agent();
    }

    pub(crate) fn bind_instance(&self, key: &str) {
        let matched = self.matched_project_for_instance(key);
        let inbox_path = matched.as_ref().map(|p| p.canonical_root_path.clone());
        batch(|| {
            self.settings_open.set(false);
            self.focus.set(Some(key.to_string()));
            self.project_inbox.set(crate::store_cli::Inbox::Unavailable);
            self.selected_project.set(matched.map(|p| p.project_key));
        });
        if let Some(path) = inbox_path {
            self.refresh_project_inbox(path);
        }
    }

    pub fn open_stage_tab(&self, tab: StageTab) {
        self.reveal_bound_agent();
        self.stage_tab.set(tab);
        if tab == StageTab::Context
            && let Some(p) = self.focused_project()
        {
            self.refresh_project_inbox(p.canonical_root_path);
        }
    }

    pub fn toggle_inspector_tab(&self) {
        let next = match self.stage_tab.get_untracked() {
            StageTab::Context | StageTab::Usage => StageTab::Conversation,
            StageTab::Conversation | StageTab::Tape => StageTab::Context,
        };
        self.open_stage_tab(next);
    }

    pub fn set_open_prompt(&self, prompt: Option<(PathBuf, LaunchMode, Posture)>) {
        self.open_prompt.set(prompt);
    }

    pub fn close_open_prompt(&self) {
        self.set_open_prompt(None);
    }

    pub(super) fn saved_grant_for_path(
        &self,
        path: &Path,
        rw: bool,
    ) -> (Option<String>, Option<String>) {
        self.saved_grants.with_untracked(|grants| {
            grants
                .iter()
                .find(|g| {
                    !g.revoked && same_dir(&g.canonical_path, path) && g.is_read_write() == rw
                })
                .map(|g| (Some(g.id.clone()), Some(g.namespace_path.clone())))
                .unwrap_or((None, None))
        })
    }

    pub fn add_mount_chip(&self, path: PathBuf, rw: bool) {
        let label = path.display().to_string();
        let (grant_id, namespace_path) = self.saved_grant_for_path(&path, rw);
        self.mount_chips.update(|chips| {
            add_mount_chip_in(chips, path, rw, grant_id, namespace_path);
        });
        self.recent_mount_grants
            .update(|recent| record_recent_mount_in(recent, label));
    }

    pub fn toggle_mount_chip_rw(&self, path: &Path) {
        let next_rw = self.mount_chips.with_untracked(|chips| {
            chips
                .iter()
                .find(|c| same_dir(&c.path, path))
                .map(|c| !c.read_write)
                .unwrap_or(false)
        });
        let (grant_id, namespace_path) = self.saved_grant_for_path(path, next_rw);
        self.mount_chips.update(|chips| {
            toggle_mount_chip_rw_in(chips, path, grant_id, namespace_path);
        });
    }

    pub fn remove_mount_chip(&self, path: &Path) {
        self.mount_chips
            .update(|chips| remove_mount_chip_in(chips, path));
    }

    pub fn build_mount_chips(&self, specs: &[(PathBuf, bool)]) -> Vec<MountChip> {
        specs
            .iter()
            .map(|(path, rw)| {
                let (grant_id, namespace_path) = self.saved_grant_for_path(path, *rw);
                MountChip {
                    path: path.clone(),
                    read_write: *rw,
                    grant_id,
                    namespace_path,
                }
            })
            .collect()
    }

    pub fn set_mount_chip_rw(&self, path: &Path, rw: bool) -> bool {
        let found = self
            .mount_chips
            .with_untracked(|chips| chips.iter().any(|c| same_dir(&c.path, path)));
        if !found {
            return false;
        }
        let (grant_id, namespace_path) = self.saved_grant_for_path(path, rw);
        self.mount_chips.update(|chips| {
            if let Some(existing) = chips.iter_mut().find(|c| same_dir(&c.path, path)) {
                existing.read_write = rw;
                existing.grant_id = grant_id;
                existing.namespace_path = namespace_path;
            }
        });
        true
    }

    pub fn remove_mount_chip_exact(&self, path: &Path) -> bool {
        let found = self
            .mount_chips
            .with_untracked(|chips| chips.iter().any(|c| same_dir(&c.path, path)));
        if !found {
            return false;
        }
        self.remove_mount_chip(path);
        true
    }

    pub fn clear_mount_chips(&self) {
        self.mount_chips.update(Vec::clear);
    }

    pub fn open_mount_picker(&self) {
        self.desktop.menu.set(None);
        self.desktop.scope_open.set(false);
        self.close_palette();
        self.mount_picker_query.set(String::new());
        self.mount_picker_open.set(true);
        self.refresh_host_grants();
    }

    pub fn close_mount_picker(&self) {
        self.mount_picker_open.set(false);
        self.mount_picker_query.set(String::new());
    }

    pub fn toggle_mount_picker(&self) {
        if self.mount_picker_open.get_untracked() {
            self.close_mount_picker();
        } else {
            self.open_mount_picker();
        }
    }
}
