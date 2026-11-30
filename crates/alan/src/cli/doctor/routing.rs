//! Read-only AuthStore v2 and routing (pool/role/cooldown) diagnostics for `alan doctor`.
//!
//! Strictly offline: reads the Host `auth.json` and the directory-backed Connection
//! Store. Never emits tokens, API keys, or credential bytes.

use alan_auth::AuthStorage;
use alan_os_host::{HostStorePaths, SystemStorePaths};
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
}

/// Runtime role bindings (`default`/`system1`/`system2`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RolesDiagnostics {
    pub default: Option<String>,
    pub system1: Option<String>,
    pub system2: Option<String>,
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
struct PoolFile {
    id: String,
    #[serde(default)]
    strategy: String,
    #[serde(default)]
    candidates: Vec<CandidateFile>,
    #[serde(default)]
    cross_model_fallback: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct CandidateFile {
    account: String,
}

#[derive(Debug, Clone, Deserialize)]
struct RoleTargetFile {
    target: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RolesFile {
    #[serde(default)]
    default: Option<RoleTargetFile>,
    #[serde(default)]
    system1: Option<RoleTargetFile>,
    #[serde(default)]
    system2: Option<RoleTargetFile>,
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
    let loaded = AuthStorage::new(host_store.managed_auth.clone())
        .ok()
        .and_then(|storage| storage.load().ok());
    let (chatgpt_accounts, google_accounts) = loaded
        .as_ref()
        .map(|store| (store.chatgpt_accounts.len(), store.google_accounts.len()))
        .unwrap_or((0, 0));
    AuthStoreDiagnostics {
        schema: match raw_version {
            0 => "not configured",
            1 => "v1 (migrates to v2 on next write)",
            _ => "v2",
        }
        .to_string(),
        version: raw_version,
        chatgpt_accounts,
        google_accounts,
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
                    system1: None,
                    system2: None,
                },
                cooldowns: Vec::new(),
            };
        }
    };
    let dir = inspection.directory();
    let exists = ["roles.toml", "accounts", "pools", "runtime"]
        .iter()
        .any(|path| dir.join(path).exists());
    let cooldown_records = read_cooldowns(dir);
    let now = chrono::Utc::now().timestamp();
    let mut error = None;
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
    RoutingDiagnostics {
        connections_dir: dir.display().to_string(),
        exists,
        error,
        pools,
        roles: RolesDiagnostics {
            default: roles.default.map(|target| target.target),
            system1: roles.system1.map(|target| target.target),
            system2: roles.system2.map(|target| target.target),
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
    let Ok(entries) = std::fs::read_dir(&pools_dir) else {
        return Ok(Vec::new());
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
        let Ok(pool) = toml::from_str::<PoolFile>(&text) else {
            continue;
        };
        let cooling = pool
            .candidates
            .iter()
            .filter(|candidate| {
                cooldowns
                    .get(&candidate.account)
                    .is_some_and(|record| record.until_unix > now)
            })
            .count();
        pools.push(PoolHealthDiagnostics {
            healthy_candidates: pool.candidates.len().saturating_sub(cooling),
            cooling_candidates: cooling,
            candidates: pool.candidates.len(),
            id: pool.id,
            strategy: pool.strategy,
            cross_model_fallback: pool.cross_model_fallback,
        });
    }
    Ok(pools)
}

fn read_roles(dir: &Path) -> anyhow::Result<RolesFile> {
    let path = dir.join("roles.toml");
    if !path.is_file() {
        return Ok(RolesFile::default());
    }
    let text = std::fs::read_to_string(&path)?;
    Ok(toml::from_str(&text)?)
}

fn read_cooldowns(dir: &Path) -> BTreeMap<String, CooldownFile> {
    let path = dir.join("runtime").join("cooldowns.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}
