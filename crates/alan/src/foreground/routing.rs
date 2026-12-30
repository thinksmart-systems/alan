//! Host-local Connection Service controls for the file-backed TUI.

use std::sync::Arc;

use alan_os_host::{HostCommandPlane, HostEndpointPaths, HostStorePaths};
use alan_service_manager::{ConnectionStoreBindings, PoolCandidate, PoolFile};
use alan_tui::{
    RoutingAccount, RoutingCandidate, RoutingControl, RoutingControlHandler, RoutingOverview,
    RoutingPool, RoutingResult, RoutingRole,
};
use anyhow::{Context, Result};

use crate::cli::account::{role_target, set_routing_role, store::RoutingStore};

pub(super) fn build_routing_control_handler(
    bindings: ConnectionStoreBindings,
    paths: HostEndpointPaths,
) -> Result<RoutingControlHandler> {
    let store = RoutingStore::from_bindings(bindings)?;
    let host = HostStorePaths::detect()?;
    Ok(Arc::new(move |control| {
        let (store, host, paths) = (store.clone(), host.clone(), paths.clone());
        Box::pin(async move {
            handle_routing_control(&store, &host, control, async || {
                HostCommandPlane::new(paths).reload_connections().await
            })
            .await
        })
    }))
}

async fn handle_routing_control(
    store: &RoutingStore,
    host: &HostStorePaths,
    control: RoutingControl,
    reload: impl AsyncFnOnce() -> Result<()>,
) -> Result<RoutingResult> {
    let mut should_reload = !matches!(
        control,
        RoutingControl::Overview | RoutingControl::RefreshStaleQuotas { .. }
    );
    let notice = match control {
        RoutingControl::Overview => None,
        RoutingControl::RefreshQuotas { account } => {
            store.refresh_quotas(account.as_deref(), host).await?;
            Some(match account {
                Some(id) => format!("Refreshed quota for {id}."),
                None => "Refreshed account quotas.".to_string(),
            })
        }
        RoutingControl::RefreshStaleQuotas {
            account,
            stale_secs,
        } => {
            let before = store.read_quotas();
            store
                .refresh_quotas_with_stale(account.as_deref(), stale_secs, host)
                .await?;
            should_reload = store.read_quotas() != before;
            None
        }
        RoutingControl::SetRole { role, target } => {
            set_routing_role(store, role.as_str(), target.as_deref())?;
            Some(match target {
                Some(_) => format!("Set the {} role.", role.as_str()),
                None => format!("Cleared the {} role.", role.as_str()),
            })
        }
        RoutingControl::SetPoolPin { pool, account } => {
            store.set_pool_pin(&pool, account.as_deref(), "/routing")?;
            Some(match account {
                Some(id) => format!("Pinned {pool} to {id}."),
                None => format!("Unpinned {pool}."),
            })
        }
        RoutingControl::ClearPoolAffinity { pool } => {
            store.clear_pool_affinity(&pool)?;
            Some(format!("Cleared affinity for {pool}."))
        }
        RoutingControl::CreatePool {
            id,
            strategy,
            candidates,
            cross_model_fallback,
            bind_role,
        } => {
            store.create_pool(PoolFile {
                version: 1,
                id: id.clone(),
                strategy,
                candidates: candidates
                    .into_iter()
                    .map(|candidate| PoolCandidate {
                        account: candidate.account,
                        model: candidate.model,
                        reasoning_effort: None,
                    })
                    .collect(),
                cross_model_fallback,
            })?;
            if let Some(role) = bind_role {
                set_routing_role(store, role.as_str(), Some(&format!("pools/{id}")))?;
            }
            Some(format!("Created routing pool {id}."))
        }
        RoutingControl::UpdatePool {
            id,
            strategy,
            candidates,
            cross_model_fallback,
        } => {
            let existing = store.read_pool(&id).ok().flatten();
            store.update_pool(PoolFile {
                version: 1,
                id: id.clone(),
                strategy,
                candidates: candidates
                    .into_iter()
                    .map(|candidate| {
                        let reasoning_effort = existing.as_ref().and_then(|pool| {
                            pool.candidates
                                .iter()
                                .find(|prev| {
                                    prev.account == candidate.account
                                        && prev.model == candidate.model
                                })
                                .and_then(|prev| prev.reasoning_effort)
                        });
                        PoolCandidate {
                            account: candidate.account,
                            model: candidate.model,
                            reasoning_effort,
                        }
                    })
                    .collect(),
                cross_model_fallback,
            })?;
            Some(format!("Updated routing pool {id}."))
        }
        RoutingControl::RemovePool { pool } => {
            store.remove_pool(&pool)?;
            Some(format!("Removed routing pool {pool}."))
        }
    };
    if should_reload {
        reload().await.context(
            "Routing change was saved, but the running Alan instance could not reload it",
        )?;
    }
    Ok(RoutingResult {
        overview: routing_overview(store)?,
        notice,
    })
}

fn routing_overview(store: &RoutingStore) -> Result<RoutingOverview> {
    let connections = store
        .bindings
        .inspect()?
        .read_metadata()?
        .unwrap_or_default();
    let quotas = store.read_quotas();
    let usage_ledger = store.read_usage_ledger();
    let managed_auth = HostStorePaths::detect().ok().map(|host| host.managed_auth);
    let mut cooldowns = store.read_cooldowns();
    let cached_models = alan_service_manager::cached_models_for_connections(
        &store.bindings.metadata_path,
        &connections,
    );
    let now = chrono::Utc::now().timestamp();
    let accounts = connections
        .profiles
        .into_iter()
        .map(|(id, profile)| {
            let calibrated = matches!(
                profile.provider,
                alan_agent_engine::LlmProvider::TypesafeEvaluation
            );
            let has_billing_key = profile.billing_credential_id().is_some();
            let enriched_quota = crate::cli::account::quota_view::enrich_account_quota_json(
                &id,
                &profile,
                quotas.get(&id),
                &usage_ledger,
                managed_auth.as_deref(),
                now,
            );
            let mut normalized = alan_service_manager::normalize_profile_settings(
                profile.provider,
                &profile.settings,
            );
            let provider = normalized
                .remove("preset")
                .unwrap_or_else(|| profile.provider.as_str().to_string());
            let model = normalized
                .remove("model")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            let mut models = Vec::new();
            if let Some(active) = &model {
                models.push(active.clone());
            }
            if let Some(cached) = cached_models.get(&id) {
                for slug in cached {
                    if !models.iter().any(|existing| existing == slug) {
                        models.push(slug.clone());
                    }
                }
            }
            if models.is_empty() {
                let fallback = alan_agent_engine::Config {
                    llm_provider: profile.provider,
                    ..Default::default()
                };
                let slug = fallback.effective_model();
                if !slug.is_empty() {
                    models.push(slug.to_string());
                }
            }
            RoutingAccount {
                provider,
                model,
                models,
                calibrated,
                has_billing_key,
                quota: Some(enriched_quota),
                cooldown: cooldowns.remove(&id).map(|cooldown| {
                    serde_json::json!({
                        "active": cooldown.until_unix > now,
                        "remaining_secs": cooldown.until_unix.saturating_sub(now).max(0),
                        "kind": cooldown.kind,
                        "reason": cooldown.reason,
                        "until_unix": cooldown.until_unix,
                    })
                }),
                id,
            }
        })
        .collect();
    let mut affinity = store.read_affinity().pools;
    let pools = store
        .read_pools()?
        .into_iter()
        .map(|pool| {
            let affinity = affinity.remove(&pool.id).unwrap_or_default();
            RoutingPool {
                id: pool.id,
                strategy: pool.strategy,
                candidates: pool
                    .candidates
                    .into_iter()
                    .map(|candidate| RoutingCandidate {
                        account: candidate.account,
                        model: candidate.model,
                    })
                    .collect(),
                pin: affinity.pin,
                sticky: affinity.sticky,
                cross_model_fallback: pool.cross_model_fallback,
            }
        })
        .collect();
    let roles = store.read_roles()?;
    let roles = [
        RoutingRole::Default,
        RoutingRole::System1,
        RoutingRole::System2,
    ]
    .into_iter()
    .filter_map(|role| {
        role_target(&roles, role.as_str()).map(|target| (role, target.target.clone()))
    })
    .collect();
    Ok(RoutingOverview {
        accounts,
        pools,
        roles,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use alan_agent_engine::LlmProvider;
    use alan_os_host::SystemStorePaths;
    use alan_service_manager::{
        ConnectionProfile, ConnectionService, ConnectionsFile, PoolAffinityDoc,
    };
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn routing_controls_refresh_quotas_and_reload_persisted_changes() {
        let temp = tempfile::tempdir().unwrap();
        let system = SystemStorePaths::from_root(&temp.path().join("system")).unwrap();
        let host = HostStorePaths::from_root(&temp.path().join("host")).unwrap();
        let bindings = system.connection_bindings().unwrap();
        ConnectionService::open(&bindings).unwrap();
        let now = chrono::Utc::now();
        let mut connections = ConnectionsFile::default();
        connections.profiles.insert(
            "work".into(),
            ConnectionProfile {
                provider: LlmProvider::OpenAiResponses,
                label: None,
                credential_id: None,
                created_at: now,
                updated_at: now,
                source: "managed".into(),
                settings: [
                    ("preset".into(), "openai".into()),
                    ("model".into(), "gpt-5.4".into()),
                ]
                .into(),
            },
        );
        connections.save_to_path(&bindings.metadata_path).unwrap();
        let directory = bindings.directory().unwrap();
        std::fs::create_dir_all(directory.join("runtime")).unwrap();
        std::fs::write(directory.join("runtime/quotas.json"), json!({
            "work": {"availability": "reported", "balance": {"kind": "reported", "amount": 12.34, "currency": "USD"}}
        }).to_string()).unwrap();
        std::fs::write(directory.join("runtime/cooldowns.json"), json!({
            "work": {"kind": "rate_limited", "until_unix": now.timestamp() + 120, "reason": "429"}
        }).to_string()).unwrap();

        let store = RoutingStore::from_bindings(bindings).unwrap();
        let reloads = Cell::new(0);
        let request = async |control| {
            handle_routing_control(&store, &host, control, async || {
                reloads.set(reloads.get() + 1);
                Ok(())
            })
            .await
        };
        let initial = request(RoutingControl::Overview).await.unwrap();
        assert!(initial.notice.is_none());
        assert_eq!(initial.overview.accounts.len(), 1);
        let account = &initial.overview.accounts[0];
        assert_eq!(account.id, "work");
        assert_eq!(account.provider, "openai");
        assert_eq!(account.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(account.models, vec!["gpt-5.4"]);
        assert!(!account.calibrated);
        assert_eq!(account.quota.as_ref().unwrap()["balance"]["amount"], 12.34);
        assert_eq!(account.cooldown.as_ref().unwrap()["active"], true);
        assert_eq!(account.cooldown.as_ref().unwrap()["kind"], "rate_limited");

        let create = RoutingControl::CreatePool {
            id: "coding".into(),
            strategy: "ordered".into(),
            candidates: vec![RoutingCandidate {
                account: "work".into(),
                model: "vendor/model".into(),
            }],
            cross_model_fallback: false,
            bind_role: None,
        };
        let created = request(create.clone()).await.unwrap();
        assert_eq!(
            created.notice.as_deref(),
            Some("Created routing pool coding.")
        );
        let pool = &created.overview.pools[0];
        assert_eq!(pool.strategy, "ordered");
        assert_eq!(pool.candidates[0].model, "vendor/model");
        assert!(!pool.cross_model_fallback);
        assert!(request(create).await.is_err());

        let updated_pool = request(RoutingControl::UpdatePool {
            id: "coding".into(),
            strategy: "calibrated_first".into(),
            candidates: vec![RoutingCandidate {
                account: "work".into(),
                model: "gpt-5.4".into(),
            }],
            cross_model_fallback: true,
        })
        .await
        .unwrap();
        assert_eq!(
            updated_pool.notice.as_deref(),
            Some("Updated routing pool coding.")
        );
        assert_eq!(updated_pool.overview.pools[0].strategy, "calibrated_first");
        assert!(updated_pool.overview.pools[0].cross_model_fallback);
        assert_eq!(
            updated_pool.overview.pools[0].candidates[0].model,
            "gpt-5.4"
        );

        let set_role = |role, target: Option<&str>| RoutingControl::SetRole {
            role,
            target: target.map(ToOwned::to_owned),
        };
        let bound = request(set_role(RoutingRole::Default, Some("pools/coding")))
            .await
            .unwrap();
        assert_eq!(bound.overview.roles[&RoutingRole::Default], "pools/coding");
        let removed = RoutingControl::RemovePool {
            pool: "coding".into(),
        };
        let error = request(removed.clone()).await.unwrap_err();
        assert!(error.to_string().contains("bound to role `default`"));
        for role in [RoutingRole::System1, RoutingRole::System2] {
            let bound = request(set_role(role, Some("accounts/work/call/vendor/model")))
                .await
                .unwrap();
            assert_eq!(
                bound.overview.roles[&role],
                "accounts/work/call/vendor%2Fmodel"
            );
        }
        let cleared_role = request(set_role(RoutingRole::Default, None)).await.unwrap();
        assert!(
            !cleared_role
                .overview
                .roles
                .contains_key(&RoutingRole::Default)
        );

        store
            .bindings
            .edit_affinity(|affinity| {
                affinity.pools.insert(
                    "coding".into(),
                    PoolAffinityDoc {
                        sticky: Some("work".into()),
                        ..Default::default()
                    },
                );
            })
            .unwrap();
        let set_pin = |account: Option<&str>| RoutingControl::SetPoolPin {
            pool: "coding".into(),
            account: account.map(ToOwned::to_owned),
        };
        assert!(request(set_pin(Some("unknown"))).await.is_err());
        let pinned = request(set_pin(Some("work"))).await.unwrap();
        assert_eq!(pinned.overview.pools[0].pin.as_deref(), Some("work"));
        let unpinned = request(set_pin(None)).await.unwrap();
        assert!(unpinned.overview.pools[0].pin.is_none());
        assert_eq!(unpinned.overview.pools[0].sticky.as_deref(), Some("work"));
        let cleared = request(RoutingControl::ClearPoolAffinity {
            pool: "coding".into(),
        })
        .await
        .unwrap();
        assert!(cleared.overview.pools[0].pin.is_none());
        assert!(cleared.overview.pools[0].sticky.is_none());
        let result = request(removed.clone()).await.unwrap();
        assert!(result.overview.pools.is_empty());
        assert!(request(removed).await.is_err());
        assert_eq!(reloads.get(), 10);

        let refreshed = request(RoutingControl::RefreshQuotas {
            account: Some("work".into()),
        })
        .await
        .unwrap();
        assert_eq!(
            refreshed.notice.as_deref(),
            Some("Refreshed quota for work.")
        );
        assert_eq!(
            refreshed.overview.accounts[0].quota.as_ref().unwrap()["availability"],
            "unknown"
        );
        assert_eq!(store.read_quotas()["work"]["availability"], "unknown");
        assert_eq!(reloads.get(), 11);

        // Fresh snapshot (<120s) on RefreshStaleQuotas is skipped without reloading the Host.
        let swr_skipped = request(RoutingControl::RefreshStaleQuotas {
            account: Some("work".into()),
            stale_secs: 120,
        })
        .await
        .unwrap();
        assert!(swr_skipped.notice.is_none());
        assert_eq!(reloads.get(), 11, "fresh SWR check must not reload Host");
        assert_eq!(
            swr_skipped.overview.accounts[0].quota.as_ref().unwrap()["meta"]["console_url"],
            "https://platform.openai.com/usage"
        );
    }

    #[test]
    fn routing_overview_leaves_account_model_unset_when_profile_omits_model() {
        let temp = tempfile::tempdir().unwrap();
        let system = SystemStorePaths::from_root(&temp.path().join("system")).unwrap();
        let bindings = system.connection_bindings().unwrap();
        ConnectionService::open(&bindings).unwrap();
        let now = chrono::Utc::now();
        let mut connections = ConnectionsFile::default();
        connections.profiles.insert(
            "openai-default".into(),
            ConnectionProfile {
                provider: LlmProvider::OpenAiResponses,
                label: None,
                credential_id: None,
                created_at: now,
                updated_at: now,
                source: "managed".into(),
                settings: Default::default(),
            },
        );
        connections.save_to_path(&bindings.metadata_path).unwrap();
        let store = RoutingStore::from_bindings(bindings).unwrap();
        let overview = routing_overview(&store).unwrap();
        assert_eq!(overview.accounts.len(), 1);
        let account = &overview.accounts[0];
        assert_eq!(account.model, None);
        assert!(
            !account.models.is_empty(),
            "terminal routing pickers should still offer a selectable model before catalog cache"
        );
    }
}
