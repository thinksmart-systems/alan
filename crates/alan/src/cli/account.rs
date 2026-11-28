//! `alan account`, `alan pool`, and `alan role` surfaces (ADR-0064 §5).
//!
//! These read the directory-backed Connection store
//! (`<connections-dir>/accounts/*.toml`, `pools/*.toml`, `roles.toml`) and the
//! aggregate metadata projection. They never expose secret bytes: only opaque
//! credential references and derived presence booleans.

use super::connection::{display_identifier, load_connections};
use alan_os_host::SystemStorePaths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RoleTargetDoc {
    target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RolesDoc {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<RoleTargetDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system1: Option<RoleTargetDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system2: Option<RoleTargetDoc>,
}

impl RolesDoc {
    fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or(RolesDoc {
                version: 1,
                default: None,
                system1: None,
                system2: None,
            })
    }

    fn get(&self, role: &str) -> Option<&RoleTargetDoc> {
        match role {
            "default" => self.default.as_ref(),
            "system1" => self.system1.as_ref(),
            "system2" => self.system2.as_ref(),
            _ => None,
        }
    }

    fn set(&mut self, role: &str, target: Option<RoleTargetDoc>) -> Result<()> {
        match role {
            "default" => self.default = target,
            "system1" => self.system1 = target,
            "system2" => self.system2 = target,
            other => anyhow::bail!("unknown runtime role `{other}` (default | system1 | system2)"),
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct PoolCandidateDoc {
    account: String,
    model: String,
}

#[derive(Debug, Clone, Deserialize)]
struct PoolDoc {
    id: String,
    strategy: String,
    #[serde(default)]
    candidates: Vec<PoolCandidateDoc>,
    #[serde(default)]
    cross_model_fallback: bool,
}

/// Resolve the directory that owns `accounts/`, `pools/`, and `roles.toml`.
fn connections_dir() -> Result<PathBuf> {
    let bindings = SystemStorePaths::detect()?.connection_bindings()?;
    let dir = bindings
        .metadata_path
        .parent()
        .context("connection metadata path has no parent directory")?
        .to_path_buf();
    Ok(dir)
}

/// Execute `alan role list`.
pub fn run_role_list() -> Result<()> {
    let roles = RolesDoc::load(&connections_dir()?.join("roles.toml"));
    for role in ["default", "system1", "system2"] {
        match roles.get(role) {
            Some(target) => println!("{role}: {}", target.target),
            None => println!("{role}: (unbound)"),
        }
    }
    Ok(())
}

/// Execute `alan role set <role> <target>`.
pub fn run_role_set(role: &str, target: &str) -> Result<()> {
    let target = target.trim();
    anyhow::ensure!(!target.is_empty(), "role target must not be empty");
    anyhow::ensure!(
        target.starts_with("accounts/") || target.starts_with("pools/"),
        "role target must be `accounts/<account>/call/<model>` or `pools/<pool>`"
    );
    let path = connections_dir()?.join("roles.toml");
    let mut roles = RolesDoc::load(&path);
    roles.set(
        role,
        Some(RoleTargetDoc {
            target: target.to_string(),
        }),
    )?;
    let rendered = toml::to_string_pretty(&roles).context("encode roles.toml")?;
    std::fs::write(&path, rendered).with_context(|| format!("write {}", path.display()))?;
    println!("Bound role `{role}` -> {target}");
    Ok(())
}

/// Execute `alan role clear <role>`.
pub fn run_role_clear(role: &str) -> Result<()> {
    let path = connections_dir()?.join("roles.toml");
    let mut roles = RolesDoc::load(&path);
    roles.set(role, None)?;
    let rendered = toml::to_string_pretty(&roles).context("encode roles.toml")?;
    std::fs::write(&path, rendered).with_context(|| format!("write {}", path.display()))?;
    println!("Cleared role `{role}` (capability withheld)");
    Ok(())
}

fn read_pools(dir: &Path) -> Result<Vec<PoolDoc>> {
    let pools_dir = dir.join("pools");
    let mut pools = Vec::new();
    let Ok(entries) = std::fs::read_dir(&pools_dir) else {
        return Ok(pools);
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
            continue;
        }
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        if let Ok(pool) = toml::from_str::<PoolDoc>(&text) {
            pools.push(pool);
        }
    }
    pools.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(pools)
}

/// Execute `alan pool list`.
pub fn run_pool_list() -> Result<()> {
    let pools = read_pools(&connections_dir()?)?;
    if pools.is_empty() {
        println!("No routing pools configured.");
        return Ok(());
    }
    for pool in pools {
        println!(
            "{} | strategy={} | candidates={} | cross_model_fallback={}",
            display_identifier(&pool.id),
            pool.strategy,
            pool.candidates.len(),
            pool.cross_model_fallback
        );
    }
    Ok(())
}

/// Execute `alan pool show <pool>`.
pub fn run_pool_show(pool_id: &str) -> Result<()> {
    let pools = read_pools(&connections_dir()?)?;
    let pool = pools
        .into_iter()
        .find(|pool| pool.id == pool_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown routing pool `{pool_id}`"))?;
    println!("pool: {}", display_identifier(&pool.id));
    println!("strategy: {}", pool.strategy);
    println!("cross_model_fallback: {}", pool.cross_model_fallback);
    for candidate in &pool.candidates {
        println!(
            "candidate: {}/{}",
            display_identifier(&candidate.account),
            candidate.model
        );
    }
    Ok(())
}

/// Execute `alan account list`.
pub async fn run_account_list() -> Result<()> {
    let (_, connections) = load_connections().await?;
    if connections.profiles.is_empty() {
        println!("No accounts configured.");
        return Ok(());
    }
    for (id, profile) in &connections.profiles {
        let model = profile.settings.get("model").cloned().unwrap_or_default();
        println!(
            "{} | provider={} | model={} | credential={}{}",
            display_identifier(id),
            profile.provider.as_str(),
            model,
            if profile.credential_id.is_some() {
                "configured"
            } else {
                "unset"
            },
            if connections.default_profile.as_deref() == Some(id) {
                " | default"
            } else {
                ""
            }
        );
    }
    Ok(())
}

/// Execute `alan account show <account>`.
pub async fn run_account_show(account_id: &str) -> Result<()> {
    let (_, connections) = load_connections().await?;
    let profile = connections
        .profiles
        .get(account_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown account `{account_id}`"))?;
    println!("account: {}", display_identifier(account_id));
    println!("provider: {}", profile.provider.as_str());
    println!(
        "credential: {}",
        if profile.credential_id.is_some() {
            "configured"
        } else {
            "unset"
        }
    );
    if profile.settings.is_empty() {
        println!("settings: none");
    } else {
        let mut keys: Vec<&String> = profile.settings.keys().collect();
        keys.sort();
        println!(
            "settings_keys: {}",
            keys.into_iter().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    Ok(())
}
