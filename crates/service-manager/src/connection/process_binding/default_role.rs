//! Admission captures for the Process's mounted generation role.

use super::*;
use alan_agent_engine::runtime::model_binding::DEFAULT_GENERATION_ROLE;
use alan_kernel::{Access, MountFs};
use sha2::{Digest, Sha256};

impl store::RoleTarget {
    pub(crate) fn new(target: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            reasoning_effort: None,
        }
    }

    pub fn with_reasoning_effort(mut self, effort: Option<alan_llm::ReasoningEffort>) -> Self {
        self.reasoning_effort = effort;
        self
    }

    /// Construct an account bind from its raw provider model slug.
    pub fn account_call(account: &str, model: &str) -> Self {
        Self::new(format!(
            "accounts/{account}/call/{}",
            alan_llmfs::encode_model_id(model)
        ))
    }

    /// Construct a pool bind targeting `pools/<id>`.
    pub(super) fn pool_target(id: &str) -> Self {
        Self::new(format!("pools/{id}"))
    }

    /// Normalize a role target supplied with a raw model slug or an encoded path component.
    pub fn account_call_from_path(account: &str, model: &str) -> Self {
        if model.contains('/') {
            Self::account_call(account, model)
        } else {
            Self::account_call(account, &alan_llmfs::decode_model_id(model))
        }
    }

    /// The account/connection name a role targets, if it names an account call.
    pub(crate) fn account(&self) -> Option<&str> {
        let rest = self.target.strip_prefix("accounts/")?;
        rest.split_once('/').map(|(account, _)| account)
    }

    /// The pool name a role targets, if it names a pool.
    pub(crate) fn pool(&self) -> Option<&str> {
        self.target.strip_prefix("pools/")
    }
}

impl ProcessConnection {
    pub(super) async fn sync_root_roles_if_reloaded(&self) -> Result<()> {
        let Some(roles) = &self.role_mounts else {
            return Ok(());
        };
        if !self.allow_profile_switch && self.profile != "default" {
            return Ok(());
        }
        {
            let callables = self.service.callables.lock().await;
            if !callables.as_ref().is_some_and(|registry| {
                registry.live_default_redirect
                    && roles
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .needs_root_reload_sync(registry.reload_epoch)
            }) {
                return Ok(());
            }
        }

        self.service.refresh().await?;
        let callables = self.service.callables.lock().await;
        if let Some(registry) = callables.as_ref()
            && registry.live_default_redirect
        {
            roles
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_root_after_reload(
                    &self.namespace,
                    registry.llmfs.clone(),
                    &self.service.role_bindings(),
                    registry.reload_epoch,
                );
        }
        Ok(())
    }

    pub(super) async fn capture_default_role(
        &self,
        target: &str,
        role_effort: Option<alan_llm::ReasoningEffort>,
    ) -> Result<Option<CapturedCallable>> {
        self.service.refresh().await?;
        let pools = self
            .service
            .store
            .as_ref()
            .map(|store| store.read_pools())
            .transpose()?;
        let callables = self.service.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry unavailable")?;
        let (pool, candidates) = if let Some(name) = target.strip_prefix("pools/") {
            let Some(pool) = pools.as_ref().and_then(|pools| pools.get(name)) else {
                return Ok(None);
            };
            (Some(pool), pool.candidates.clone())
        } else {
            let Some((account, model)) = target
                .strip_prefix("accounts/")
                .and_then(|path| path.split_once("/call/"))
            else {
                return Ok(None);
            };
            (
                None,
                vec![store::PoolCandidate {
                    account: account.into(),
                    model: alan_llmfs::decode_model_id(model),
                    reasoning_effort: None,
                }],
            )
        };
        if pool.is_none()
            && let Some(candidate) = candidates.first()
            && !registry
                .llmfs
                .supports_account_generation(&candidate.account, &candidate.model)
        {
            self.reproject_authorized_account_model(registry, &candidate.account, &candidate.model);
        }
        let primary = candidates.first().map(|candidate| candidate.model.as_str());
        let Some(candidate) = candidates.iter().find(|candidate| {
            registry
                .llmfs
                .supports_account_generation(&candidate.account, &candidate.model)
                && (pool.is_some_and(|pool| pool.cross_model_fallback)
                    || Some(candidate.model.as_str()) == primary)
        }) else {
            return Ok(None);
        };

        let mut config = registry.base_config.clone();
        let published_catalog = registry
            .published_catalogs
            .get(&candidate.account)
            .and_then(|slot| slot.published());
        let selected = super::model_driver::connections_for_model_driver(
            &self.service.metadata(),
            &candidate.account,
            &candidate.model,
            published_catalog.as_ref(),
        );
        selected.apply_profile_metadata_to_config(Some(&candidate.account), &mut config)?;
        catalog::apply_published_catalog_to_config(&mut config, published_catalog.as_ref())?;
        if let Some(account) = registry.published_accounts.get(&candidate.account) {
            config.chatgpt_account_id = Some(account.clone());
        }
        // Only apply role_effort directly to the captured single-account config; pool targets
        // resolve candidate.reasoning_effort -> role_effort per attempt in llmfs.
        if pool.is_none()
            && let Some(effort) = role_effort
        {
            config.model_reasoning_effort = Some(effort);
        }
        let root = self.snapshot_role(target, &registry.llmfs, role_effort)?;
        let revisions = candidates
            .iter()
            .map(|candidate| {
                registry
                    .published_profiles
                    .get(&candidate.account)
                    .map(|profile| {
                        profile_revision(
                            profile,
                            registry.published_accounts.get(&candidate.account),
                        )
                    })
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let base_revision = if pool.is_some() {
            let revision = serde_json::to_vec(&(target, pool, &revisions))?;
            format!("default-pool:{}", hex::encode(Sha256::digest(revision)))
        } else {
            format!(
                "default-account:{}",
                revisions[0]
                    .as_deref()
                    .context("role account revision unavailable")?
            )
        };
        let revision = match role_effort {
            Some(effort) => format!("{base_revision}:effort={effort}"),
            None => base_revision,
        };
        let identity = CallableIdentity {
            profile: pool.map_or_else(|| candidate.account.clone(), |pool| pool.id.clone()),
            provider: if pool.is_some() {
                "pool".into()
            } else {
                config.llm_provider.as_str().into()
            },
            model: config.effective_model().into(),
            credential_ref: if pool.is_some() {
                None
            } else {
                selected.profiles[&candidate.account].credential_id.clone()
            },
            revision,
        };
        Ok(Some(CapturedCallable {
            identity,
            root,
            connection: DEFAULT_GENERATION_ROLE.into(),
            config,
        }))
    }

    pub(super) async fn restore_default_role(
        &self,
        identity: &CallableIdentity,
    ) -> Result<CapturedCallable> {
        let current = match self.capture_initial().await? {
            Some(current) if &current.identity == identity => return Ok(current),
            _ if identity.provider == "pool" => {
                ensure!(
                    self.allow_profile_switch,
                    "profile switch is outside Process authority"
                );
                ensure!(
                    !identity.profile.is_empty() && !identity.profile.contains('/'),
                    "invalid pool target"
                );
                let role_effort = parse_role_revision_effort(&identity.revision)?;
                let pool = self
                    .capture_default_role(&format!("pools/{}", identity.profile), role_effort)
                    .await?
                    .context("admitted generation pool is unavailable")?;
                ensure!(
                    &pool.identity == identity,
                    "admitted generation pool is unavailable"
                );
                return Ok(pool);
            }
            current => current,
        };
        let expected = identity
            .revision
            .strip_prefix("default-account:")
            .map(|rev| rev.split(":effort=").next().unwrap_or(rev))
            .or_else(|| {
                let current = current.as_ref()?;
                (identity.profile == current.identity.profile
                    && identity.model == current.identity.model)
                    .then_some(identity.revision.as_str())
            })
            .context("admitted account role is unavailable")?;
        let selection = format!("{}::{}", identity.profile, identity.model);
        let mut restored = self.capture_role_selection(&selection).await?;
        let actual = restored
            .identity
            .revision
            .strip_prefix("default-account:")
            .context("restored account role revision missing default-account prefix")?;
        ensure!(
            restored.identity.profile == identity.profile
                && restored.identity.provider == identity.provider
                && restored.identity.model == identity.model
                && restored.identity.credential_ref == identity.credential_ref
                && (expected == actual || revisions_match_ignoring_default_model(actual, expected)),
            "admitted account role revision is unavailable"
        );
        restored.identity = identity.clone();
        Ok(restored)
    }

    fn snapshot_role(
        &self,
        target: &str,
        llmfs: &alan_llmfs::LlmFs,
        reasoning_effort: Option<alan_llm::ReasoningEffort>,
    ) -> Result<alan_ap::InProcessTransport> {
        let mut namespace = self.namespace.snapshot();
        let mount = namespace
            .resolve(DEFAULT_GENERATION_ROLE)
            .map_err(|_| anyhow::anyhow!("default generation mount absent"))?;
        ensure!(
            mount.rel.is_empty() && mount.access == Access::ReadWrite,
            "default generation role withheld"
        );
        namespace.unmount(DEFAULT_GENERATION_ROLE);
        namespace.mount(
            DEFAULT_GENERATION_ROLE,
            role_transport(
                llmfs
                    .generation_role_snapshot(target)
                    .with_default_reasoning_effort(reasoning_effort),
                target,
            ),
            mount.access,
        );
        Ok(alan_ap::InProcessTransport::new(Arc::new(MountFs::new(
            namespace,
        ))))
    }

    pub(super) fn catalog_pools_json(&self) -> Vec<serde_json::Value> {
        if !self.allow_profile_switch {
            return Vec::new();
        }
        let pools = self
            .service
            .store
            .as_ref()
            .and_then(|store| store.read_pools().ok())
            .unwrap_or_default();
        if pools.is_empty() {
            return Vec::new();
        }
        let connections = self.service.metadata();
        pools
            .into_iter()
            .filter(|(_, pool)| {
                pool.candidates.iter().any(|candidate| {
                    connections
                        .profiles
                        .get(&candidate.account)
                        .is_some_and(|profile| profile.provider.supports_generation())
                })
            })
            .map(|(id, pool)| {
                serde_json::json!({
                    "pool": id,
                    "strategy": pool.strategy,
                    "candidates": pool.candidates.len(),
                    "cross_model_fallback": pool.cross_model_fallback,
                })
            })
            .collect()
    }

    pub(super) async fn capture_role_selection(&self, raw: &str) -> Result<CapturedCallable> {
        if let Some(pool_id) = raw.strip_prefix("pools/") {
            ensure!(
                self.allow_profile_switch,
                "profile switch is outside Process authority"
            );
            ensure!(
                !pool_id.is_empty() && !pool_id.contains('/'),
                "invalid pool target"
            );
            return self
                .capture_default_role(raw, None)
                .await?
                .context("generation pool is unavailable");
        }
        let (profile, model) = parse_profile_model_selection(raw);
        let current = self.capture_initial().await?;
        let profile = match profile {
            Some(profile) if self.allow_profile_switch => profile,
            _ => {
                let current = current
                    .as_ref()
                    .context("default generation role is unavailable")?;
                if self.allow_profile_switch && current.identity.provider == "pool" {
                    anyhow::bail!("select an account::model to switch out of a pool");
                }
                ensure!(
                    current.identity.provider != "pool",
                    "model selection is controlled by the bound generation pool"
                );
                ensure!(
                    profile.is_none_or(|p| p == current.identity.profile),
                    "profile switch is outside Process authority"
                );
                &current.identity.profile
            }
        };
        let selected = self
            .service
            .capture_model(profile, Some(model), &self.namespace)
            .await?;
        let target = store::RoleTarget::account_call(profile, selected.config.effective_model());
        let callables = self.service.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry unavailable")?;
        let connections = self.service.metadata();
        let packages = self.service.package_service();
        let hydrated = provider_packages::hydrate_connections_with_package_defaults(
            packages.as_deref(),
            &connections,
            profile,
        );
        if !registry
            .llmfs
            .supports_account_generation(profile, selected.config.effective_model())
        {
            let published = registry
                .published_catalogs
                .get(profile)
                .and_then(|slot| slot.published());
            project::project_models(
                registry,
                &hydrated,
                profile,
                [selected.config.effective_model()],
                published.as_ref(),
            );
        }
        ensure!(
            registry
                .llmfs
                .supports_account_generation(profile, selected.config.effective_model()),
            "selected account model is unavailable"
        );
        let mut selected = selected;
        selected.root = self.snapshot_role(&target.target, &registry.llmfs, None)?;
        selected.connection = DEFAULT_GENERATION_ROLE.into();
        selected.identity.revision = format!("default-account:{}", selected.identity.revision);
        Ok(selected)
    }

    pub(super) async fn persist_role_selection(&self, captured: &mut CapturedCallable) {
        let existing_effort = if self.persist_profile_switch {
            self.service
                .role_bindings()
                .default
                .and_then(|role| role.reasoning_effort)
        } else {
            None
        }
        .or_else(|| {
            self.role_mounts.as_ref().and_then(|roles| {
                roles
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .default_role()
                    .and_then(|(_, effort)| effort)
            })
        });
        let target = if captured.identity.provider == "pool" {
            let target = store::RoleTarget::pool_target(&captured.identity.profile)
                .with_reasoning_effort(existing_effort);
            if self.persist_profile_switch {
                self.service.persist_root_default_role(&target);
            }
            target
        } else {
            let profile = captured.identity.profile.clone();
            let model = captured.identity.model.clone();
            let target = store::RoleTarget::account_call(&profile, &model)
                .with_reasoning_effort(existing_effort);
            if self.persist_profile_switch {
                let mut persisted = captured.clone();
                self.service
                    .persist_root_model_selection(&profile, &model, &mut persisted)
                    .await;
            }
            target
        };
        let Some(llmfs) = self.service.shared_llmfs().await else {
            return;
        };
        let Some(role_mounts) = self.role_mounts.as_ref() else {
            return;
        };
        let mut admitted_roles = role_mounts.lock().unwrap_or_else(|e| e.into_inner());
        admitted_roles.rebind_default(&self.namespace, llmfs, &target);
        if !self.persist_profile_switch {
            admitted_roles.detach_from_root_reload();
        }
    }

    fn reproject_authorized_account_model(
        &self,
        registry: &CallableRegistry,
        profile_id: &str,
        model: &str,
    ) {
        let raw_connections = self.service.metadata();
        let Some(original) = raw_connections.profiles.get(profile_id) else {
            return;
        };
        if !original.provider.supports_generation()
            || registry.published_profiles.get(profile_id) != Some(original)
        {
            return;
        }
        let packages = self.service.package_service();
        if provider_packages::validate_provider_package_for_profile(packages.as_deref(), original)
            .is_err()
        {
            return;
        }
        let hydrated = provider_packages::hydrate_connections_with_package_defaults(
            packages.as_deref(),
            &raw_connections,
            profile_id,
        );
        let published_catalog = registry
            .published_catalogs
            .get(profile_id)
            .and_then(|slot| slot.published());
        let routed = super::model_driver::connections_for_model_driver(
            &hydrated,
            profile_id,
            model,
            published_catalog.as_ref(),
        );
        let mut config = registry.base_config.clone();
        if routed
            .apply_profile_metadata_to_config(Some(profile_id), &mut config)
            .is_err()
        {
            return;
        }
        let published =
            catalog::with_catalog_fallback(config.llm_provider, published_catalog.as_ref());
        if catalog::apply_published_catalog_to_config(&mut config, published).is_err() {
            return;
        }
        let current_default_model = original.settings.get("model").map(String::as_str);
        if current_default_model != Some(model)
            && !catalog::is_model_authorized(&config, model, published)
        {
            return;
        }
        project::project_models(
            registry,
            &hydrated,
            profile_id,
            [model],
            published_catalog.as_ref(),
        );
    }
}

impl ConnectionService {
    pub(super) fn persist_root_default_role(&self, target: &store::RoleTarget) {
        let Some(metadata_path) = &self.metadata_path else {
            return;
        };
        if self.role_bindings().default.as_ref() == Some(target) {
            return;
        }
        match ConnectionStoreBindings::new(metadata_path.to_path_buf())
            .and_then(|bindings| bindings.set_role("default", Some(target.clone())))
        {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!(%error, target = %target.target, "failed to persist Root default role");
            }
        }
    }

    /// Persist a validated Root interactive `/model` selection into `roles.toml`
    /// and update `llmfs` in-place without mutating account files, dropping live
    /// catalogs, or bumping `reload_epoch`.
    pub(crate) async fn persist_root_model_selection(
        &self,
        profile_id: &str,
        model: &str,
        captured: &mut CapturedCallable,
    ) {
        let mut callables = self.callables.lock().await;
        let Some(registry) = callables.as_mut() else {
            return;
        };
        let existing_default = self.role_bindings().default;
        let existing_effort = existing_default
            .as_ref()
            .and_then(|role| role.reasoning_effort);
        let target = store::RoleTarget::account_call(profile_id, model)
            .with_reasoning_effort(existing_effort);
        let role_changed = existing_default.as_ref() != Some(&target);
        let (candidate_profile, default_changed) = {
            let mut committed = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(existing) = committed.connections.profiles.get(profile_id).cloned() else {
                return;
            };
            if !existing.provider.supports_generation() {
                return;
            }
            let default_changed =
                committed.connections.default_profile.as_deref() != Some(profile_id);
            if !role_changed && !default_changed {
                return;
            }
            committed.connections.default_profile = Some(profile_id.to_string());
            (existing, default_changed)
        };

        self.persist_root_default_role(&target);

        if role_changed {
            let connections = self.metadata();
            let packages = self.package_service();
            let hydrated = provider_packages::hydrate_connections_with_package_defaults(
                packages.as_deref(),
                &connections,
                profile_id,
            );
            let published = registry
                .published_catalogs
                .get(profile_id)
                .and_then(|slot| slot.published());
            let routed = model_driver::connections_for_model_driver(
                &hydrated,
                profile_id,
                model,
                published.as_ref(),
            );
            let sink = project::make_quota_sink(&registry.llmfs, profile_id);
            if let Ok(client) = registry.factory.create_with_quota_sink(
                &registry.base_config,
                Some(profile_id),
                &routed,
                Some(sink),
            ) && client.account_identity()
                == registry
                    .published_accounts
                    .get(profile_id)
                    .map(String::as_str)
            {
                let live_models = registry.llmfs.connection_models(profile_id);
                project::project_models(
                    registry,
                    &hydrated,
                    profile_id,
                    [model],
                    published.as_ref(),
                );
                registry.llmfs.register_connection_profile(
                    profile_id,
                    alan_llmfs::ConnectionProfile::new(
                        routed.profiles[profile_id].provider.as_str(),
                        model.to_string(),
                        candidate_profile.credential_id.clone().unwrap_or_default(),
                    ),
                    Box::new(ConnectionLlmProvider { client }),
                );
                if let Some(models) = live_models {
                    registry.llmfs.set_connection_models(profile_id, models);
                }
            }
        }

        if default_changed
            || (role_changed && registry.published_default.as_deref() == Some(profile_id))
        {
            if registry.published_fallbacks.remove("default")
                || registry.published_default.take().is_some()
            {
                registry.llmfs.unregister_connection("default").await;
            }
            let _ = registry
                .llmfs
                .register_connection_alias("default", profile_id);
            registry.published_default = Some(profile_id.to_string());
        }

        if let Ok(revision) = profile_revision(
            &candidate_profile,
            registry.published_accounts.get(profile_id),
        ) {
            captured.identity.revision = revision;
        }
    }
}

fn parse_role_revision_effort(revision: &str) -> Result<Option<alan_llm::ReasoningEffort>> {
    let Some((_, raw_effort)) = revision.split_once(":effort=") else {
        return Ok(None);
    };
    let effort = raw_effort
        .parse::<alan_llm::ReasoningEffort>()
        .map_err(|_| anyhow::anyhow!("admitted generation role reasoning effort is invalid"))?;
    Ok(Some(effort))
}

fn role_transport(llmfs: alan_llmfs::LlmFs, target: &str) -> alan_ap::InProcessTransport {
    alan_ap::InProcessTransport::new(Arc::new(alan_llmfs::SubtreeFs::new(
        Arc::new(llmfs),
        target,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::roles::RoleMounts;
    use crate::connection_profile::{ConnectionCredential, ConnectionProfile, CredentialKind};
    use crate::{PoolCandidate, PoolFile, RoleTarget};
    use alan_agent_engine::runtime::model_binding::ConnectionAuthority;
    use alan_agent_engine::{Config, LlmProvider};
    use alan_ap::InProcessTransport;
    use alan_kernel::{Access, LiveNamespace, Namespace};
    use std::collections::BTreeMap;

    #[derive(Debug, Default)]
    struct DummyFactory;

    impl LlmClientFactory for DummyFactory {
        fn create(
            &self,
            _base: &Config,
            _profile: Option<&str>,
            _connections: &crate::connection_profile::ConnectionsFile,
        ) -> Result<alan_agent_engine::LlmClient> {
            Ok(alan_agent_engine::LlmClient::new(
                alan_llm::MockLlmProvider::new(),
            ))
        }
    }

    fn openai_profile() -> ConnectionProfile {
        let now = chrono::Utc::now();
        ConnectionProfile {
            provider: LlmProvider::OpenAiResponses,
            label: Some("OpenAI".into()),
            credential_id: Some("openai-main".into()),
            created_at: now,
            updated_at: now,
            source: "test".into(),
            settings: BTreeMap::from([
                ("base_url".into(), "https://api.openai.com/v1".into()),
                ("model".into(), "gpt-5.4".into()),
            ]),
        }
    }

    #[tokio::test]
    async fn restore_default_role_restores_pool_with_effort_and_persist_preserves_effort() {
        let temp = tempfile::tempdir().expect("tempdir");
        let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
        let service = ConnectionService::open(&bindings).unwrap();
        let mut connections = service.metadata();
        connections.profiles.insert("acct".into(), openai_profile());
        connections.credentials.insert(
            "openai-main".into(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: LlmProvider::OpenAiResponses,
                label: "test".into(),
                backend: "host_credential_store".into(),
            },
        );
        connections.default_profile = Some("acct".into());
        service
            .apply(ConnectionCommand::ReplaceMetadata {
                expected: service.metadata().fingerprint().unwrap(),
                connections,
            })
            .await
            .unwrap();
        bindings
            .upsert_pool(PoolFile {
                version: 1,
                id: "coding".into(),
                strategy: "ordered".into(),
                candidates: vec![PoolCandidate {
                    account: "acct".into(),
                    model: "gpt-5.4".into(),
                    reasoning_effort: None,
                }],
                cross_model_fallback: false,
            })
            .unwrap();
        bindings
            .set_role(
                "default",
                Some(
                    RoleTarget::new("pools/coding")
                        .with_reasoning_effort(Some(alan_llm::ReasoningEffort::High)),
                ),
            )
            .unwrap();

        let llmfs = Arc::new(alan_llmfs::LlmFs::new());
        service
            .attach_callable_registry(
                llmfs.clone(),
                Arc::new(DummyFactory),
                Config::default(),
                None,
            )
            .await
            .unwrap();
        let namespace = LiveNamespace::new(Namespace::new());
        namespace.mount(
            "/mnt/llm",
            InProcessTransport::new(llmfs.clone()),
            Access::ReadWrite,
        );
        let mounts = RoleMounts::root(llmfs, &service.role_bindings());
        mounts.mount(&namespace);

        let root = ProcessConnection {
            service: service.clone(),
            profile: "acct".into(),
            namespace,
            role_mounts: Some(Arc::new(std::sync::Mutex::new(mounts))),
            evaluator: None,
            guardian_profile: None,
            smart_evaluator_profile: None,
            allow_profile_switch: true,
            persist_profile_switch: true,
            selected_profile: std::sync::Mutex::new(None),
        };

        // Capture initial pool with :effort=high in revision.
        let admitted_pool = root.capture_initial().await.unwrap().unwrap();
        assert_eq!(admitted_pool.identity.provider, "pool");
        assert!(admitted_pool.identity.revision.ends_with(":effort=high"));

        // Switch /model to an account model and persist: existing default.reasoning_effort must survive!
        let mut acct_selection = root.capture(Some("acct::gpt-5.4")).await.unwrap();
        root.persist_selection(&mut acct_selection).await;
        let saved_after_acct = bindings.read_roles().unwrap().default.unwrap();
        assert_eq!(saved_after_acct.target, "accounts/acct/call/gpt-5.4");
        assert_eq!(
            saved_after_acct.reasoning_effort,
            Some(alan_llm::ReasoningEffort::High)
        );

        // /resume restoring the previously admitted pool (:effort=high) must succeed even though
        // [default] now points to an account target.
        let restored = root.restore(&admitted_pool.identity).await.unwrap();
        assert_eq!(restored.identity, admitted_pool.identity);

        // Switch /model back to the pool and persist: existing default.reasoning_effort must survive!
        let mut pool_selection = root.capture(Some("pools/coding")).await.unwrap();
        root.persist_selection(&mut pool_selection).await;
        let saved_after_pool = bindings.read_roles().unwrap().default.unwrap();
        assert_eq!(saved_after_pool.target, "pools/coding");
        assert_eq!(
            saved_after_pool.reasoning_effort,
            Some(alan_llm::ReasoningEffort::High)
        );

        // Invalid effort suffix in a tampered pool identity must fail closed.
        let mut invalid = admitted_pool.identity.clone();
        invalid.revision = "default-pool:deadbeef:effort=bogus".into();
        assert!(root.restore(&invalid).await.is_err());
    }
}
