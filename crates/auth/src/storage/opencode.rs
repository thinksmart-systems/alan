use std::{fmt, io};

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use super::{ACCESS_TOKEN_REFRESH_WINDOW_SECS, AuthStorage, AuthStore};

/// Host-owned OpenCode Console OAuth grant.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredOpencodeAuth {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    pub client_id: String,
    pub console_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for StoredOpencodeAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredOpencodeAuth")
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("client_id", &self.client_id)
            .field("console_url", &self.console_url)
            .field("org_id", &self.org_id)
            .field("email", &self.email)
            .field("last_refresh_at", &self.last_refresh_at)
            .finish()
    }
}

impl StoredOpencodeAuth {
    /// Refresh a grant with unknown expiry or at most five minutes remaining.
    pub fn should_refresh(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_none_or(|expiry| {
            expiry - now <= TimeDelta::seconds(ACCESS_TOKEN_REFRESH_WINDOW_SECS)
        })
    }
}

impl AuthStore {
    /// Look up the OpenCode grant indexed by `credential_id`.
    pub fn opencode_for(&self, credential_id: &str) -> Option<&StoredOpencodeAuth> {
        self.opencode_accounts.get(credential_id)
    }

    /// Insert or replace the OpenCode grant indexed by `credential_id`.
    pub fn upsert_opencode(
        &mut self,
        credential_id: impl Into<String>,
        auth: StoredOpencodeAuth,
    ) -> Option<StoredOpencodeAuth> {
        self.opencode_accounts.insert(credential_id.into(), auth)
    }

    /// Remove the OpenCode grant indexed by `credential_id`.
    pub fn remove_opencode(&mut self, credential_id: &str) -> Option<StoredOpencodeAuth> {
        self.opencode_accounts.remove(credential_id)
    }
}

impl AuthStorage {
    /// Read the OpenCode grant indexed by `credential_id`.
    pub fn opencode_auth(&self, credential_id: &str) -> io::Result<Option<StoredOpencodeAuth>> {
        Ok(self.load()?.opencode_for(credential_id).cloned())
    }

    /// Insert or replace one OpenCode grant in the locked store.
    pub fn upsert_opencode_auth(
        &self,
        credential_id: impl Into<String>,
        auth: StoredOpencodeAuth,
    ) -> io::Result<()> {
        let credential_id = credential_id.into();
        self.update(|store| {
            store.upsert_opencode(credential_id, auth);
        })?;
        Ok(())
    }

    /// Remove one OpenCode grant and report whether it existed.
    pub fn remove_opencode_auth(&self, credential_id: &str) -> io::Result<bool> {
        self.update_if(|store| store.remove_opencode(credential_id).is_some())
    }

    /// Update an existing OpenCode grant under the store lock.
    ///
    /// Returns whether the grant existed and the closure accepted the update.
    pub fn update_opencode_auth(
        &self,
        credential_id: &str,
        mutate: impl FnOnce(&mut StoredOpencodeAuth) -> bool,
    ) -> io::Result<bool> {
        self.update_if(|store| {
            store
                .opencode_accounts
                .get_mut(credential_id)
                .is_some_and(mutate)
        })
    }
}
