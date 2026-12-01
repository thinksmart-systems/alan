//! Pool mutations serialized by the Connection Store metadata lock.

use anyhow::{Context, Result};

use super::{
    ConnectionStore, PoolFile, ROLE_NAMES, RoleTarget, validate_and_normalize_pool, write_toml,
};
use crate::connection::validate_id;
use crate::connection_profile::{ConnectionStoreBindings, lock_metadata};

impl ConnectionStoreBindings {
    /// Create a pool, failing if its ID already exists.
    pub fn create_pool(&self, pool: PoolFile) -> Result<()> {
        self.write_pool(pool, true)
    }

    /// Create or replace a single pool in the durable Connection Store.
    pub fn upsert_pool(&self, pool: PoolFile) -> Result<()> {
        self.write_pool(pool, false)
    }

    fn write_pool(&self, mut pool: PoolFile, fail_if_exists: bool) -> Result<()> {
        let id = pool.id.clone();
        validate_and_normalize_pool(&id, &mut pool)?;
        anyhow::ensure!(
            !pool.candidates.is_empty(),
            "pool requires at least one candidate"
        );
        for candidate in &pool.candidates {
            let model = candidate.model.as_str();
            anyhow::ensure!(
                !matches!(model, "" | "." | "..")
                    && model.trim() == model
                    && !model.chars().any(char::is_control),
                "invalid pool candidate model"
            );
        }
        let store = ConnectionStore::root_for(&self.metadata_path)?;
        let _lock = lock_metadata(&self.metadata_path)?;
        let path = store.pools_dir().join(format!("{id}.toml"));
        if fail_if_exists {
            anyhow::ensure!(!path.try_exists()?, "Routing pool `{id}` already exists");
        }
        write_toml(&path, &pool)
    }

    /// Remove a pool if it exists and no runtime role binds it.
    pub fn remove_pool(&self, pool_id: &str) -> Result<bool> {
        validate_id(pool_id)?;
        let store = ConnectionStore::root_for(&self.metadata_path)?;
        let _lock = lock_metadata(&self.metadata_path)?;
        if store.roles_path().try_exists()? {
            let roles = store.read_roles()?;
            for role in ROLE_NAMES {
                anyhow::ensure!(
                    roles.get(role).and_then(RoleTarget::pool) != Some(pool_id),
                    "pool `{pool_id}` is bound to role `{role}`"
                );
            }
        }
        let dir = store.pools_dir();
        let path = dir.join(format!("{pool_id}.toml"));
        match std::fs::remove_file(&path) {
            Ok(()) => {
                std::fs::File::open(dir)?.sync_all()?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error).with_context(|| format!("remove {}", path.display())),
        }
    }
}
