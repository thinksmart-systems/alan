//! Process-scoped callable authority; profile resolution stays in Connection Service.
use super::*;

mod default_role;
use alan_agent_engine::runtime::model_binding::{
    CallableIdentity, CapturedCallable, ConnectionAuthority,
};

pub(crate) struct ProcessConnection {
    pub service: Arc<ConnectionService>,
    pub profile: String,
    pub namespace: alan_kernel::LiveNamespace,
    pub role_mounts: Option<Arc<std::sync::Mutex<super::roles::RoleMounts>>>,
    pub evaluator: Option<CapturedCallable>,
    pub guardian_profile: Option<String>,
    pub smart_evaluator_profile: Option<String>,
    pub allow_profile_switch: bool,
    pub persist_profile_switch: bool,
    pub selected_profile: std::sync::Mutex<Option<(u64, String)>>,
}

impl ProcessConnection {
    fn selected_profile_override(&self) -> Option<(u64, String)> {
        self.selected_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn resolve_effective_profile(&self) -> (String, u64) {
        let callables = self.service.callables.lock().await;
        let connections = self.service.metadata();
        let Some(registry) = callables.as_ref() else {
            return (self.profile.clone(), 0);
        };
        let target = resolve_target_profile(
            &self.profile,
            self.allow_profile_switch,
            self.selected_profile_override(),
            &connections,
            registry,
        )
        .unwrap_or_else(|| self.profile.clone());
        (target, registry.reload_epoch)
    }
}

fn parse_profile_model_selection(raw: &str) -> (Option<&str>, &str) {
    if let Some((profile, model)) = raw.split_once("::")
        && !profile.trim().is_empty()
        && !model.trim().is_empty()
    {
        return (Some(profile.trim()), model.trim());
    }
    (None, raw)
}

#[async_trait::async_trait]
impl ConnectionAuthority for ProcessConnection {
    async fn capture_initial(&self) -> Result<Option<CapturedCallable>> {
        if let Some(roles) = &self.role_mounts {
            self.sync_root_roles_if_reloaded().await?;
            let default_role = roles
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .default_role()
                .map(|(target, effort)| (target.to_owned(), effort));
            return match default_role {
                Some((target, role_effort)) => {
                    self.capture_default_role(&target, role_effort).await
                }
                None => Ok(None),
            };
        }
        self.service.refresh().await?;
        let callables = self.service.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry unavailable")?;
        let connections = self.service.metadata();
        let target_id = resolve_target_profile(
            &self.profile,
            self.allow_profile_switch,
            self.selected_profile_override(),
            &connections,
            registry,
        );
        let available = target_id.as_ref().is_some_and(|id| {
            registry.published_profiles.contains_key(id)
                || registry.published_fallbacks.contains(id)
        });
        drop(callables);
        if !available {
            *self
                .selected_profile
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            // Existing unavailable-provider boot mode grants no capture/restore authority.
            return Ok(None);
        }
        self.capture(None).await.map(Some)
    }

    async fn capture_admitted(
        &self,
        confirmed: Option<&CapturedCallable>,
    ) -> Result<Option<CapturedCallable>> {
        if self.role_mounts.is_some() {
            self.capture_initial().await
        } else {
            Ok(confirmed.cloned())
        }
    }

    async fn capture(&self, model: Option<&str>) -> Result<CapturedCallable> {
        if self.role_mounts.is_some() {
            if let Some(model) = model {
                return self.capture_role_selection(model).await;
            }
            return self
                .capture_initial()
                .await?
                .context("default generation role is unavailable");
        }
        let (target_id, _) = self.resolve_effective_profile().await;
        match model.map(parse_profile_model_selection) {
            Some((Some(explicit_profile), actual_model)) => {
                ensure!(
                    self.allow_profile_switch || explicit_profile == target_id,
                    "profile switch is outside Process authority"
                );
                let captured = self
                    .service
                    .capture_model(explicit_profile, Some(actual_model), &self.namespace)
                    .await?;
                let epoch = self
                    .service
                    .callables
                    .lock()
                    .await
                    .as_ref()
                    .map_or(0, |registry| registry.reload_epoch);
                *self
                    .selected_profile
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) =
                    Some((epoch, explicit_profile.to_string()));
                Ok(captured)
            }
            Some((None, actual_model)) => {
                self.service
                    .capture_model(&target_id, Some(actual_model), &self.namespace)
                    .await
            }
            None => {
                let role_model = self
                    .service
                    .role_bindings()
                    .default
                    .and_then(|role| {
                        let rest = role.target.strip_prefix("accounts/")?;
                        let (account, encoded) = rest.split_once("/call/")?;
                        (account == target_id).then(|| alan_llmfs::decode_model_id(encoded))
                    })
                    .filter(|model| !model.is_empty());
                self.service
                    .capture_model(&target_id, role_model.as_deref(), &self.namespace)
                    .await
            }
        }
    }

    async fn persist_selection(&self, captured: &mut CapturedCallable) {
        if self.role_mounts.is_some() {
            self.persist_role_selection(captured).await;
            return;
        }
        if !self.persist_profile_switch {
            return;
        }
        let profile = captured.identity.profile.clone();
        let model = captured.identity.model.clone();
        self.service
            .persist_root_model_selection(&profile, &model, captured)
            .await;
    }

    async fn refresh_callable_catalog(&self, callable: &mut CapturedCallable) {
        let callables = self.service.callables.lock().await;
        let Some(registry) = callables.as_ref() else {
            return;
        };
        let Some(published) = registry
            .published_catalogs
            .get(&callable.identity.profile)
            .and_then(|slot| slot.published())
        else {
            return;
        };
        let connections = self.service.metadata();
        let Some(profile) = connections.profiles.get(&callable.identity.profile) else {
            return;
        };
        if registry.published_profiles.get(&callable.identity.profile) != Some(profile) {
            return;
        }
        let Ok(current_rev) = profile_revision(
            profile,
            registry.published_accounts.get(&callable.identity.profile),
        ) else {
            return;
        };
        let admitted_rev = callable
            .identity
            .revision
            .strip_prefix("default-account:")
            .map(|rev| rev.split(":effort=").next().unwrap_or(rev))
            .unwrap_or(&callable.identity.revision);
        if current_rev != admitted_rev
            && !revisions_match_ignoring_default_model(&current_rev, admitted_rev)
        {
            return;
        }
        if let Some(engine_catalog) = published.engine_catalog.as_ref() {
            let needs_update = callable
                .config
                .model_catalog
                .as_ref()
                .is_none_or(|existing| !Arc::ptr_eq(existing, engine_catalog));
            if needs_update {
                callable.config.set_model_catalog(engine_catalog.clone());
            }
        }
        callable.config.apply_discovered_window(&published.models);
    }

    async fn restore(&self, identity: &CallableIdentity) -> Result<CapturedCallable> {
        if self.role_mounts.is_some() {
            return self.restore_default_role(identity).await;
        }
        let (target_id, epoch, is_published_gen) = {
            let callables = self.service.callables.lock().await;
            let registry = callables
                .as_ref()
                .context("callable registry unavailable")?;
            let connections = self.service.metadata();
            let target_id = resolve_target_profile(
                &self.profile,
                self.allow_profile_switch,
                self.selected_profile_override(),
                &connections,
                registry,
            )
            .unwrap_or_else(|| self.profile.clone());
            let is_published_gen = registry.published_profiles.contains_key(&identity.profile)
                && connections
                    .profiles
                    .get(&identity.profile)
                    .is_some_and(|prof| prof.provider.supports_generation());
            (target_id, registry.reload_epoch, is_published_gen)
        };
        ensure!(
            identity.profile == self.profile
                || identity.profile == target_id
                || (self.allow_profile_switch && is_published_gen),
            "restore profile is outside Process authority"
        );
        // Exact recovery of the profile's original callable is not a new model
        // selection. Changed models still cross the existing catalog boundary.
        let original = self
            .service
            .capture_model(&identity.profile, None, &self.namespace)
            .await?;
        let mut captured = if original.identity.model == identity.model {
            original
        } else {
            self.service
                .capture_model(&identity.profile, Some(&identity.model), &self.namespace)
                .await?
        };
        if &captured.identity != identity {
            let (expected_rev, role_effort) =
                parse_legacy_account_role_revision(&identity.revision)?;
            let same_non_revision = captured.identity.profile == identity.profile
                && captured.identity.provider == identity.provider
                && captured.identity.model == identity.model
                && captured.identity.credential_ref == identity.credential_ref;
            ensure!(
                same_non_revision
                    && (captured.identity.revision == expected_rev
                        || revisions_match_ignoring_default_model(
                            &captured.identity.revision,
                            expected_rev,
                        )),
                "captured connection revision unavailable"
            );
            if let Some(effort) = role_effort {
                captured.config.model_reasoning_effort = Some(effort);
            }
            captured.identity.revision = identity.revision.clone();
        }
        if self.allow_profile_switch && is_published_gen {
            *self
                .selected_profile
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some((epoch, identity.profile.clone()));
        }
        Ok(captured)
    }

    async fn capture_evaluation(&self, profile: &str) -> Result<CapturedCallable> {
        let captured = self
            .evaluator
            .as_ref()
            .context("Process has no explicitly granted evaluator")?;
        ensure!(
            captured.identity.profile == profile,
            "evaluator profile is outside Process authority"
        );
        Ok(captured.clone())
    }

    async fn capture_guardian(&self, profile: &str) -> Result<CapturedCallable> {
        ensure!(
            self.guardian_profile.as_deref() == Some(profile),
            "guardian profile is outside Process authority"
        );
        self.service
            .capture_model(profile, None, &self.namespace)
            .await
    }

    async fn capture_smart_evaluator(&self, profile: &str) -> Result<CapturedCallable> {
        ensure!(
            self.smart_evaluator_profile.as_deref() == Some(profile)
                || self.guardian_profile.as_deref() == Some(profile),
            "smart evaluator profile is outside Process authority"
        );
        self.service
            .capture_decision(profile, &self.namespace)
            .await
    }

    async fn catalog(&self) -> Result<serde_json::Value> {
        // Observation reads the Connection owner's published authority. Disk refresh
        // and callable construction belong to capture/restore and Connection operations,
        // not the Process's frequent model-status observation loop.
        let callables = self.service.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry unavailable")?;
        let connections = self.service.metadata();
        let target_id = resolve_target_profile(
            &self.profile,
            self.allow_profile_switch,
            self.selected_profile_override(),
            &connections,
            registry,
        )
        .unwrap_or_else(|| self.profile.clone());
        let injected = registry.published_fallbacks.contains(&target_id)
            && !connections.profiles.contains_key(&target_id);
        let mut config = registry.base_config.clone();
        let published_catalog = registry
            .published_catalogs
            .get(&target_id)
            .and_then(|publication| publication.published());
        if let Some(catalog) = published_catalog
            .as_ref()
            .and_then(|cat| cat.engine_catalog.as_ref())
        {
            config.set_model_catalog(catalog.clone());
        }
        let packages = self.service.package_service();
        let (target_profile_ok, primary_entries) = if injected {
            let info = config.effective_model_info();
            return Ok(serde_json::json!({"profile":target_id,"models":[{
                "model":config.effective_model(),
                "supported_reasoning_efforts":info.as_ref().map(|info| &info.supported_reasoning_efforts).cloned().unwrap_or_default(),
                "default_reasoning_effort":info.as_ref().and_then(|info| info.default_reasoning_effort)
            }]}));
        } else {
            let resolve_primary = (|| -> Result<Vec<serde_json::Value>> {
                let profile = connections
                    .profiles
                    .get(&target_id)
                    .context("Process profile unavailable")?;
                ensure!(
                    registry.published_profiles.get(&target_id) == Some(profile),
                    "Process profile is not callable"
                );
                let hydrated = provider_packages::hydrate_connections_with_package_defaults(
                    packages.as_deref(),
                    &connections,
                    &target_id,
                );
                hydrated.apply_profile_metadata_to_config(Some(&target_id), &mut config)?;
                crate::connection::catalog::catalog_entries_for_config(
                    &config,
                    published_catalog.as_ref(),
                )
            })();
            (resolve_primary.is_ok(), resolve_primary)
        };
        if !self.allow_profile_switch {
            let entries = primary_entries?;
            return Ok(serde_json::json!({"profile":target_id,"models":entries}));
        }

        let mut profile_ids = Vec::new();
        if target_profile_ok {
            profile_ids.push(target_id.clone());
        }
        for (id, prof) in &connections.profiles {
            if id != &target_id
                && registry.published_profiles.get(id) == Some(prof)
                && prof.provider.supports_generation()
            {
                profile_ids.push(id.clone());
            }
        }
        let mut profiles_json = Vec::new();
        for id in profile_ids {
            let Some(prof) = connections.profiles.get(&id) else {
                continue;
            };
            let mut p_config = registry.base_config.clone();
            let p_published = registry
                .published_catalogs
                .get(&id)
                .and_then(|publication| publication.published());
            if let Some(catalog) = p_published
                .as_ref()
                .and_then(|cat| cat.engine_catalog.as_ref())
            {
                p_config.set_model_catalog(catalog.clone());
            }
            let hydrated = provider_packages::hydrate_connections_with_package_defaults(
                packages.as_deref(),
                &connections,
                &id,
            );
            if hydrated
                .apply_profile_metadata_to_config(Some(&id), &mut p_config)
                .is_err()
            {
                continue;
            }
            if let Ok(p_entries) = crate::connection::catalog::catalog_entries_for_config(
                &p_config,
                p_published.as_ref(),
            ) && !p_entries.is_empty()
            {
                profiles_json.push(serde_json::json!({
                    "profile": id,
                    "provider": prof.provider.as_str(),
                    "models": p_entries,
                }));
            }
        }
        let entries = match primary_entries {
            Ok(entries) => entries,
            Err(err) if !profiles_json.is_empty() => {
                let _ = err;
                Vec::new()
            }
            Err(err) => return Err(err),
        };
        Ok(serde_json::json!({
            "profile": target_id,
            "models": entries,
            "profiles": profiles_json,
            "pools": self.catalog_pools_json(),
        }))
    }
}

impl ConnectionService {
    /// Capture an explicitly selected evaluator without touching generation selection.
    pub(crate) async fn capture_evaluation(
        &self,
        profile_id: &str,
        process_namespace: &alan_kernel::LiveNamespace,
    ) -> Result<CapturedCallable> {
        self.refresh().await?;
        let callables = self.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry unavailable")?;
        let connections = self.metadata();
        let packages = self.package_service();
        let connections = provider_packages::hydrate_connections_with_package_defaults(
            packages.as_deref(),
            &connections,
            profile_id,
        );
        let profile = connections
            .profiles
            .get(profile_id)
            .context("evaluation profile unavailable")?;
        provider_packages::validate_provider_package_for_profile(packages.as_deref(), profile)?;
        ensure!(
            registry.published_profiles.get(profile_id) == Some(profile),
            "evaluation profile is not callable"
        );
        let llmfs = registry.llmfs.connection_snapshot(profile_id);
        ensure!(
            llmfs.supports_choice_evaluation(profile_id),
            "Connection does not support finite-choice evaluation"
        );
        let mut config = registry.base_config.clone();
        connections.apply_profile_metadata_to_config(Some(profile_id), &mut config)?;
        Ok(CapturedCallable {
            identity: CallableIdentity {
                profile: profile_id.into(),
                provider: config.llm_provider.as_str().into(),
                model: config.effective_model().into(),
                credential_ref: profile.credential_id.clone(),
                revision: serde_json::to_string(profile)?,
            },
            root: captured_namespace(process_namespace, llmfs),
            connection: profile_id.into(),
            config,
        })
    }

    /// Capture an explicitly selected decision-capable profile without touching generation selection.
    pub(crate) async fn capture_decision(
        &self,
        profile_id: &str,
        process_namespace: &alan_kernel::LiveNamespace,
    ) -> Result<CapturedCallable> {
        self.refresh().await?;
        let callables = self.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry unavailable")?;
        let raw_connections = self.metadata();
        let packages = self.package_service();
        let original = raw_connections
            .profiles
            .get(profile_id)
            .context("smart evaluator profile unavailable")?
            .clone();
        provider_packages::validate_provider_package_for_profile(packages.as_deref(), &original)?;
        ensure!(
            registry.published_profiles.get(profile_id) == Some(&original),
            "smart evaluator profile is not callable"
        );
        let llmfs = registry.llmfs.connection_snapshot(profile_id);
        ensure!(
            llmfs.supports_decisions(profile_id),
            "Connection does not support typed Decisions"
        );
        let connections = provider_packages::hydrate_connections_with_package_defaults(
            packages.as_deref(),
            &raw_connections,
            profile_id,
        );
        let mut config = registry.base_config.clone();
        connections.apply_profile_metadata_to_config(Some(profile_id), &mut config)?;
        Ok(CapturedCallable {
            identity: CallableIdentity {
                profile: profile_id.into(),
                provider: config.llm_provider.as_str().into(),
                model: config.effective_model().into(),
                credential_ref: original.credential_id.clone(),
                revision: serde_json::to_string(&original)?,
            },
            root: captured_namespace(process_namespace, llmfs),
            connection: profile_id.into(),
            config,
        })
    }

    async fn capture_model(
        &self,
        profile_id: &str,
        model: Option<&str>,
        process_namespace: &alan_kernel::LiveNamespace,
    ) -> Result<CapturedCallable> {
        let mut retried_failed = false;
        let is_compatible_configured_model =
            |profile: &crate::ConnectionProfile, requested: &str| {
                profile.provider == alan_agent_engine::LlmProvider::OpenAiChatCompletionsCompatible
                    && profile.settings.get("model").map(String::as_str) == Some(requested)
            };
        let skip_retry = model.is_some_and(|requested_model| {
            self.metadata()
                .profiles
                .get(profile_id)
                .is_some_and(|profile| is_compatible_configured_model(profile, requested_model))
        });
        if model.is_some() && !skip_retry {
            let mut callables = self.callables.lock().await;
            if let Some(registry) = callables.as_mut()
                && registry
                    .published_catalogs
                    .get(profile_id)
                    .is_some_and(|slot| slot.is_live_failed())
            {
                registry.published_catalogs.remove(profile_id);
                retried_failed = true;
            }
        }
        self.refresh_with_active_catalog_retry(retried_failed.then_some(profile_id))
            .await?;
        if let Some(requested_model) = model {
            let mut waited_passive = false;
            for _ in 0..4 {
                enum CatalogWaitStep {
                    Ready,
                    Wait(catalog::ModelCatalogPublication),
                    RetryActive,
                }
                let step = {
                    let mut callables = self.callables.lock().await;
                    match callables.as_mut() {
                        Some(registry) => match registry.published_catalogs.get(profile_id) {
                            Some(slot) => {
                                let published = slot.published();
                                let already_cached = !retried_failed
                                    && published.as_ref().is_some_and(|cat| {
                                        cat.models.iter().any(|m| m.slug == requested_model)
                                    });
                                let profile_ready = registry
                                    .published_profiles
                                    .get(profile_id)
                                    .is_some_and(|profile| {
                                        (profile.provider
                                            == alan_agent_engine::LlmProvider::Chatgpt
                                            && (profile.settings.get("model").map(String::as_str)
                                                == Some(requested_model)
                                                || (published.is_none()
                                                    && catalog::chatgpt_baseline_contains(
                                                        requested_model,
                                                    ))))
                                            || is_compatible_configured_model(
                                                profile,
                                                requested_model,
                                            )
                                    });
                                if already_cached || profile_ready {
                                    CatalogWaitStep::Ready
                                } else if !slot.is_live_settled() {
                                    CatalogWaitStep::Wait(slot.clone())
                                } else if !retried_failed
                                    && !skip_retry
                                    && slot.is_live_failed()
                                    && !slot.allows_auth_refresh()
                                {
                                    registry.published_catalogs.remove(profile_id);
                                    CatalogWaitStep::RetryActive
                                } else {
                                    CatalogWaitStep::Ready
                                }
                            }
                            None if waited_passive && !retried_failed && !skip_retry => {
                                CatalogWaitStep::RetryActive
                            }
                            None => CatalogWaitStep::Ready,
                        },
                        None => CatalogWaitStep::Ready,
                    }
                };
                match step {
                    CatalogWaitStep::Ready => break,
                    CatalogWaitStep::Wait(slot) => {
                        slot.wait_settled().await;
                        if slot.allows_auth_refresh() || retried_failed {
                            break;
                        }
                        waited_passive = true;
                    }
                    CatalogWaitStep::RetryActive => {
                        retried_failed = true;
                        self.refresh_with_active_catalog_retry(Some(profile_id))
                            .await?;
                    }
                }
            }
        }
        let callables = self.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry unavailable")?;
        let raw_connections = self.metadata();
        let packages = self.package_service();
        // Only an explicitly published injected callable is a fallback. Missing
        // managed metadata alone never grants callable authority.
        if registry.published_fallbacks.contains(profile_id)
            && !raw_connections.profiles.contains_key(profile_id)
        {
            let config = registry.base_config.clone();
            ensure!(
                model.is_none() || model == Some(config.effective_model()),
                "injected callable does not authorize model selection"
            );
            return Ok(CapturedCallable {
                identity: CallableIdentity {
                    profile: profile_id.into(),
                    provider: config.llm_provider.as_str().into(),
                    model: config.effective_model().into(),
                    credential_ref: None,
                    revision: "injected-namespace-callable".into(),
                },
                root: alan_ap::InProcessTransport::new(Arc::new(alan_kernel::MountFs::new(
                    process_namespace.snapshot(),
                ))),
                connection: profile_id.into(),
                config,
            });
        }
        let original = raw_connections
            .profiles
            .get(profile_id)
            .context("Process profile unavailable")?
            .clone();
        provider_packages::validate_provider_package_for_profile(packages.as_deref(), &original)?;
        ensure!(
            original.provider.supports_generation(),
            "evaluation-only profile cannot be captured for generation"
        );
        ensure!(
            registry.published_profiles.get(profile_id) == Some(&original),
            "Process profile is not callable"
        );
        let mut connections = provider_packages::hydrate_connections_with_package_defaults(
            packages.as_deref(),
            &raw_connections,
            profile_id,
        );
        let mut config = registry.base_config.clone();
        let published_catalog = registry
            .published_catalogs
            .get(profile_id)
            .and_then(|publication| publication.published());
        let active_model = model
            .or_else(|| {
                connections.profiles[profile_id]
                    .settings
                    .get("model")
                    .map(String::as_str)
            })
            .unwrap_or_default()
            .to_string();
        if let Some(model) = model {
            ensure!(!model.trim().is_empty(), "model selection is empty");
        }
        connections = super::model_driver::connections_for_model_driver(
            &connections,
            profile_id,
            &active_model,
            published_catalog.as_ref(),
        );
        connections.apply_profile_metadata_to_config(Some(profile_id), &mut config)?;
        let published = if model.is_some() {
            catalog::with_catalog_fallback(config.llm_provider, published_catalog.as_ref())
        } else {
            published_catalog.as_ref()
        };
        catalog::apply_published_catalog_to_config(&mut config, published)?;
        if let Some(model) = model {
            let current_default_model = original.settings.get("model").map(String::as_str);
            ensure!(
                current_default_model == Some(model)
                    || catalog::is_model_authorized(&config, model, published),
                "model is unavailable in Connection catalog"
            );
        }
        let llmfs = if model.is_none()
            || model == Some(config.effective_model())
                && original.settings.get("model").map(String::as_str) == model
                && !registry.published_accounts.contains_key(profile_id)
        {
            registry.llmfs.connection_snapshot(profile_id)
        } else {
            let effective_provider = connections.profiles[profile_id].provider;
            let sink = super::project::make_quota_sink(&registry.llmfs, profile_id);
            let client = registry.factory.create_with_quota_sink(
                &registry.base_config,
                Some(profile_id),
                &connections,
                Some(sink),
            )?;
            ensure!(
                client.account_identity()
                    == registry
                        .published_accounts
                        .get(profile_id)
                        .map(String::as_str),
                "provider account changed since callable publication"
            );
            let settings = crate::connection_profile::normalize_profile_settings(
                effective_provider,
                &connections.profiles[profile_id].settings,
            );
            let models = published_catalog
                .as_ref()
                .map(|published| published.models.clone())
                .or_else(|| registry.llmfs.connection_models(profile_id));
            registry.llmfs.connection_snapshot_with_provider(
                profile_id,
                alan_llmfs::ConnectionProfile::new(
                    effective_provider.as_str(),
                    settings.get("model").cloned().unwrap_or_default(),
                    original.credential_id.clone().unwrap_or_default(),
                ),
                Box::new(ConnectionLlmProvider { client }),
                models,
            )
        };
        // Only non-secret metadata names the exact restore revision.
        if let Some(account) = registry.published_accounts.get(profile_id) {
            config.chatgpt_account_id = Some(account.clone());
        }
        let revision = profile_revision(&original, registry.published_accounts.get(profile_id))?;
        Ok(CapturedCallable {
            identity: CallableIdentity {
                profile: profile_id.into(),
                provider: config.llm_provider.as_str().into(),
                model: config.effective_model().into(),
                credential_ref: original.credential_id,
                revision,
            },
            root: captured_namespace(process_namespace, llmfs),
            connection: profile_id.into(),
            config,
        })
    }
}

fn resolve_target_profile(
    requested_profile: &str,
    allow_profile_switch: bool,
    selected_override: Option<(u64, String)>,
    connections: &ConnectionsFile,
    registry: &CallableRegistry,
) -> Option<String> {
    if let Some((epoch, profile)) = selected_override
        && epoch == registry.reload_epoch
        && connections.profiles.contains_key(&profile)
    {
        return Some(profile);
    }
    if registry.live_default_redirect
        && (allow_profile_switch || requested_profile == "default")
        && let Some(default_profile) = &connections.default_profile
        && connections.profiles.contains_key(default_profile)
    {
        return Some(default_profile.clone());
    }
    if connections.profiles.contains_key(requested_profile)
        || registry.published_fallbacks.contains(requested_profile)
    {
        return Some(requested_profile.to_string());
    }
    None
}

fn profile_revision(profile: &ConnectionProfile, account: Option<&String>) -> Result<String> {
    if let Some(account) = account {
        if profile.settings.get("account_id") == Some(account) {
            // Explicitly bound profiles already carry account identity in their
            // durable revision; preserve compatibility with earlier captures.
            Ok(serde_json::to_string(profile)?)
        } else {
            Ok(serde_json::to_string(&(profile, account))?)
        }
    } else {
        Ok(serde_json::to_string(profile)?)
    }
}

fn parse_revision_profile(raw: &str) -> Option<(ConnectionProfile, Option<String>)> {
    if let Ok((profile, account)) = serde_json::from_str::<(ConnectionProfile, String)>(raw) {
        return Some((profile, Some(account)));
    }
    serde_json::from_str::<ConnectionProfile>(raw)
        .ok()
        .map(|profile| (profile, None))
}

fn parse_legacy_account_role_revision(
    revision: &str,
) -> Result<(&str, Option<alan_llm::ReasoningEffort>)> {
    let Some(rest) = revision.strip_prefix("default-account:") else {
        return Ok((revision, None));
    };
    if let Some((base, raw_effort)) = rest.rsplit_once(":effort=")
        && (base.ends_with('}') || base.ends_with(']'))
    {
        let effort = raw_effort
            .parse::<alan_llm::ReasoningEffort>()
            .map_err(|_| anyhow::anyhow!("admitted generation role reasoning effort is invalid"))?;
        return Ok((base, Some(effort)));
    }
    Ok((rest, None))
}

fn revisions_match_ignoring_default_model(current: &str, expected: &str) -> bool {
    let (Some((mut curr_prof, curr_acct)), Some((mut exp_prof, exp_acct))) = (
        parse_revision_profile(current),
        parse_revision_profile(expected),
    ) else {
        return false;
    };
    if curr_acct != exp_acct {
        return false;
    }
    curr_prof.settings.remove("model");
    exp_prof.settings.remove("model");
    curr_prof == exp_prof
}

fn captured_namespace(
    process_namespace: &alan_kernel::LiveNamespace,
    llmfs: alan_llmfs::LlmFs,
) -> alan_ap::InProcessTransport {
    let mut namespace = process_namespace.snapshot();
    namespace.unmount("/mnt/llm");
    namespace.mount(
        "/mnt/llm",
        alan_ap::InProcessTransport::new(Arc::new(llmfs)),
        alan_kernel::Access::ReadWrite,
    );
    alan_ap::InProcessTransport::new(Arc::new(alan_kernel::MountFs::new(namespace)))
}
