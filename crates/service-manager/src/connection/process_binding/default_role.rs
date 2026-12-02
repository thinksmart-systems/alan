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
                        .expect("Process role mounts")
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
                .expect("Process role mounts")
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
        let role_effort = self
            .service
            .role_bindings()
            .default
            .as_ref()
            .and_then(|role| role.reasoning_effort);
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
        let mut selected = self.service.metadata();
        selected
            .profiles
            .get_mut(&candidate.account)
            .context("role account unavailable")?
            .settings
            .insert("model".into(), candidate.model.clone());
        selected.apply_profile_metadata_to_config(Some(&candidate.account), &mut config)?;
        let published_catalog = registry
            .published_catalogs
            .get(&candidate.account)
            .and_then(|slot| slot.published());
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
        let current = self
            .capture_initial()
            .await?
            .context("default generation role is unavailable")?;
        if &current.identity == identity {
            return Ok(current);
        }
        ensure!(
            current.identity.provider != "pool",
            "admitted generation pool is unavailable"
        );
        let expected = identity
            .revision
            .strip_prefix("default-account:")
            .map(|rev| rev.split(":effort=").next().unwrap_or(rev))
            .or_else(|| {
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
            .unwrap();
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

    pub(super) async fn capture_role_selection(&self, raw: &str) -> Result<CapturedCallable> {
        let (profile, model) = parse_profile_model_selection(raw);
        let current = self
            .capture_initial()
            .await?
            .context("default generation role is unavailable")?;
        ensure!(
            current.identity.provider != "pool",
            "model selection is controlled by the bound generation pool"
        );
        let profile = profile.unwrap_or(&current.identity.profile);
        ensure!(
            self.allow_profile_switch || profile == current.identity.profile,
            "profile switch is outside Process authority"
        );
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
            project::project_models(
                registry,
                &hydrated,
                profile,
                [selected.config.effective_model()],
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
        let profile = captured.identity.profile.clone();
        let model = captured.identity.model.clone();
        if self.allow_profile_switch {
            let mut persisted = captured.clone();
            self.service
                .persist_root_model_selection(&profile, &model, &mut persisted)
                .await;
        }
        let Some(llmfs) = self.service.shared_llmfs().await else {
            return;
        };
        let target = store::RoleTarget::account_call(&profile, &model);
        let mut admitted_roles = self
            .role_mounts
            .as_ref()
            .unwrap()
            .lock()
            .expect("Process role mounts");
        admitted_roles.rebind_default(&self.namespace, llmfs, &target);
    }
}

fn role_transport(llmfs: alan_llmfs::LlmFs, target: &str) -> alan_ap::InProcessTransport {
    alan_ap::InProcessTransport::new(Arc::new(alan_llmfs::SubtreeFs::new(
        Arc::new(llmfs),
        target,
    )))
}
