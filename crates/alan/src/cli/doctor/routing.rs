//! Read-only AuthStore v2 and routing (pool/role/cooldown) diagnostics for `alan doctor`.
//!
//! Strictly offline: reads the Host `auth.json` and the directory-backed Connection
//! Store. Never emits tokens, API keys, or credential bytes.

use alan_agent_protocol::ReasoningEffort;
use alan_auth::AuthStorage;
use alan_os_host::{HostStorePaths, SystemStorePaths};
use alan_service_manager::{PoolFile, PoolStrategy, RolesFile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Multi-account AuthStore v2 schema summary.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AuthStoreDiagnostics {
    pub schema: String,
    pub version: u32,
    pub chatgpt_accounts: usize,
    pub google_accounts: usize,
    pub opencode_accounts: usize,
    pub error: Option<String>,
}

/// One routing pool candidate's offline summary.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PoolCandidateDiagnostics {
    pub account: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    pub cooling: bool,
}

/// One routing pool's offline health summary.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PoolHealthDiagnostics {
    pub id: String,
    pub strategy: String,
    pub candidates: usize,
    pub healthy_candidates: usize,
    pub cooling_candidates: usize,
    pub cross_model_fallback: bool,
    pub candidate_details: Vec<PoolCandidateDiagnostics>,
}

/// Runtime role bindings (`default`/`system1`/`system2`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RolesDiagnostics {
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<ReasoningEffort>,
    pub system1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system1_reasoning_effort: Option<ReasoningEffort>,
    pub system2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system2_reasoning_effort: Option<ReasoningEffort>,
}

/// One recorded cooldown.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CooldownDiagnostics {
    pub account: String,
    pub kind: String,
    pub remaining_secs: u64,
    pub reason: String,
}

/// Directory-backed routing state summary.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RoutingDiagnostics {
    pub connections_dir: String,
    pub exists: bool,
    pub error: Option<String>,
    pub pools: Vec<PoolHealthDiagnostics>,
    pub roles: RolesDiagnostics,
    pub cooldowns: Vec<CooldownDiagnostics>,
}

#[derive(Debug, Clone, Deserialize)]
struct CooldownFile {
    kind: String,
    until_unix: i64,
    reason: String,
}

/// Inspect the Host AuthStore schema without writing or migrating it.
pub(super) fn inspect_auth_store(host_store: &HostStorePaths) -> AuthStoreDiagnostics {
    let raw_version = std::fs::read_to_string(&host_store.managed_auth)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.get("version").and_then(serde_json::Value::as_u64))
        .unwrap_or(0) as u32;
    let loaded =
        AuthStorage::new(host_store.managed_auth.clone()).and_then(|storage| storage.load());
    let error = loaded
        .as_ref()
        .err()
        .map(|_| "failed to read Host AuthStore".to_string());
    let (chatgpt_accounts, google_accounts, opencode_accounts) = loaded
        .as_ref()
        .map(|store| {
            (
                store.chatgpt_accounts.len(),
                store.google_accounts.len(),
                store.opencode_accounts.len(),
            )
        })
        .unwrap_or_default();
    AuthStoreDiagnostics {
        schema: match raw_version {
            _ if error.is_some() => "unreadable",
            0 => "not configured",
            1 => "v1 (migrates to v2 on next write)",
            _ => "v2",
        }
        .to_string(),
        version: raw_version,
        chatgpt_accounts,
        google_accounts,
        opencode_accounts,
        error,
    }
}

/// Inspect pools, role bindings, and cooldowns from the directory-backed store.
pub(super) fn inspect_routing(system_store: &SystemStorePaths) -> RoutingDiagnostics {
    let inspection = match system_store
        .connection_bindings()
        .and_then(|bindings| bindings.inspect())
    {
        Ok(inspection) => inspection,
        Err(error) => {
            return RoutingDiagnostics {
                connections_dir: String::new(),
                exists: false,
                error: Some(format!("resolve Connection Store: {error}")),
                pools: Vec::new(),
                roles: RolesDiagnostics {
                    default: None,
                    default_reasoning_effort: None,
                    system1: None,
                    system1_reasoning_effort: None,
                    system2: None,
                    system2_reasoning_effort: None,
                },
                cooldowns: Vec::new(),
            };
        }
    };
    let dir = inspection.directory();
    let exists = ["roles.toml", "accounts", "pools", "runtime"]
        .iter()
        .any(|path| dir.join(path).exists());
    let mut error = None;
    let cooldown_records = read_cooldowns(dir).unwrap_or_else(|_| {
        error = Some("failed to read Connection cooldowns".into());
        BTreeMap::new()
    });
    for (name, result) in [
        (
            "quota",
            read_runtime::<BTreeMap<String, serde_json::Value>>(dir, "quotas.json").map(|_| ()),
        ),
        (
            "affinity",
            read_runtime::<alan_service_manager::AffinityDoc>(dir, "affinity.json").and_then(
                |doc| {
                    anyhow::ensure!(
                        doc.is_none_or(|doc| doc.version == 1),
                        "invalid affinity version"
                    );
                    Ok(())
                },
            ),
        ),
    ] {
        if result.is_err() {
            error.get_or_insert_with(|| format!("failed to read Connection {name}"));
        }
    }
    let now = chrono::Utc::now().timestamp();
    let pools = match read_pools(dir, &cooldown_records, now) {
        Ok(pools) => pools,
        Err(err) => {
            error = Some(format!("read pools: {err}"));
            Vec::new()
        }
    };
    let roles = match read_roles(dir) {
        Ok(roles) => roles,
        Err(_) => {
            error.get_or_insert_with(|| "failed to read Connection roles".into());
            RolesFile::default()
        }
    };
    let cooldowns = cooldown_records
        .into_iter()
        .map(|(account, record)| CooldownDiagnostics {
            account,
            kind: record.kind,
            remaining_secs: record.until_unix.saturating_sub(now).max(0) as u64,
            reason: record.reason,
        })
        .collect();
    let (default, default_reasoning_effort) = match roles.default {
        Some(target) => (Some(target.target), target.reasoning_effort),
        None => (None, None),
    };
    let (system1, system1_reasoning_effort) = match roles.system1 {
        Some(target) => (Some(target.target), target.reasoning_effort),
        None => (None, None),
    };
    let (system2, system2_reasoning_effort) = match roles.system2 {
        Some(target) => (Some(target.target), target.reasoning_effort),
        None => (None, None),
    };
    RoutingDiagnostics {
        connections_dir: dir.display().to_string(),
        exists,
        error,
        pools,
        roles: RolesDiagnostics {
            default,
            default_reasoning_effort,
            system1,
            system1_reasoning_effort,
            system2,
            system2_reasoning_effort,
        },
        cooldowns,
    }
}

fn read_pools(
    dir: &Path,
    cooldowns: &BTreeMap<String, CooldownFile>,
    now: i64,
) -> anyhow::Result<Vec<PoolHealthDiagnostics>> {
    let pools_dir = dir.join("pools");
    let entries = match std::fs::read_dir(&pools_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("toml") {
            paths.push(path);
        }
    }
    paths.sort();
    let mut pools = Vec::with_capacity(paths.len());
    for path in paths {
        let text = std::fs::read_to_string(&path)?;
        let pool: PoolFile = toml::from_str(&text)
            .map_err(|_| anyhow::anyhow!("invalid pool document {}", path.display()))?;
        anyhow::ensure!(
            pool.version == 1
                && path.file_stem().and_then(|stem| stem.to_str()) == Some(pool.id.as_str())
                && PoolStrategy::from_name(&pool.strategy).is_some(),
            "invalid pool document {}",
            path.display()
        );
        let total_candidates = pool.candidates.len();
        let mut cooling = 0usize;
        let mut candidate_details = Vec::with_capacity(total_candidates);
        for candidate in pool.candidates {
            let is_cooling = cooldowns
                .get(&candidate.account)
                .is_some_and(|record| record.until_unix > now);
            if is_cooling {
                cooling += 1;
            }
            candidate_details.push(PoolCandidateDiagnostics {
                account: super::display_identifier(&candidate.account),
                model: candidate.model,
                reasoning_effort: candidate.reasoning_effort,
                cooling: is_cooling,
            });
        }
        pools.push(PoolHealthDiagnostics {
            healthy_candidates: total_candidates.saturating_sub(cooling),
            cooling_candidates: cooling,
            candidates: total_candidates,
            id: pool.id,
            strategy: pool.strategy,
            cross_model_fallback: pool.cross_model_fallback,
            candidate_details,
        });
    }
    Ok(pools)
}

fn read_roles(dir: &Path) -> anyhow::Result<RolesFile> {
    let path = dir.join("roles.toml");
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RolesFile::default());
        }
        Err(error) => return Err(error.into()),
    };
    let roles: RolesFile = toml::from_str(&text)?;
    anyhow::ensure!(roles.version == 1, "invalid roles version");
    Ok(roles)
}

fn read_cooldowns(dir: &Path) -> anyhow::Result<BTreeMap<String, CooldownFile>> {
    Ok(read_runtime(dir, "cooldowns.json")?.unwrap_or_default())
}

fn read_runtime<T: serde::de::DeserializeOwned>(
    dir: &Path,
    name: &str,
) -> anyhow::Result<Option<T>> {
    match std::fs::read_to_string(dir.join("runtime").join(name)) {
        Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
