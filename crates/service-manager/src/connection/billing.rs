//! Optional per-account read-only Admin billing credential metadata (`billing_credential_id`).
//!
//! Stores only an opaque credential identifier inside account metadata; secret
//! bytes live exclusively in the Host `SecretStore`. Dispatch is strictly gated
//! to official OpenAI (`api.openai.com`) and Anthropic (`api.anthropic.com`)
//! endpoints via `same_quota_origin`.

use alan_agent_engine::LlmProvider;
use alan_llm::routing::ProviderPreset;
use anyhow::{Context, Result, ensure};
use chrono::Utc;

use super::quota::same_quota_origin;
use super::store::ConnectionStore;
use super::validate_id;
use crate::connection_profile::{
    ConnectionCredential, ConnectionProfile, ConnectionStoreBindings, CredentialKind,
    default_credential_backend, lock_metadata,
};

/// Setting key storing an account's optional opaque read-only Admin billing credential ID.
pub const BILLING_CREDENTIAL_ID_SETTING: &str = "billing_credential_id";

const OPENAI_BILLING_ORIGIN: &str = "https://api.openai.com";
const ANTHROPIC_BILLING_ORIGIN: &str = "https://api.anthropic.com";

/// Canonical opaque credential ID derived for an account's optional billing Admin key.
pub fn default_billing_credential_id(account_id: &str) -> Result<String> {
    validate_id(account_id)?;
    let id = format!("billing-{account_id}");
    validate_id(&id)?;
    Ok(id)
}

/// Official provider Admin billing cost API target authorized for an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BillingAdminTarget {
    OpenAi { base_url: String },
    Anthropic { base_url: String },
}

/// Resolve the strict same-origin Admin billing target for `profile`, if any.
pub(crate) fn billing_admin_target(profile: &ConnectionProfile) -> Option<BillingAdminTarget> {
    let preset = super::project::account_preset(profile.provider, &profile.settings);
    if preset == Some(ProviderPreset::Chatgpt) {
        return None;
    }
    let explicit_base = profile
        .settings
        .get("base_url")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());

    match profile.provider {
        LlmProvider::OpenAiResponses
        | LlmProvider::OpenAiChatCompletions
        | LlmProvider::OpenAiChatCompletionsCompatible => {
            if preset.is_some_and(|p| p != ProviderPreset::OpenAi) {
                return None;
            }
            let base_url = explicit_base.or_else(|| {
                (!profile.source.starts_with("pkg:")).then_some("https://api.openai.com/v1")
            })?;
            same_quota_origin(base_url, OPENAI_BILLING_ORIGIN).then(|| BillingAdminTarget::OpenAi {
                base_url: base_url.to_string(),
            })
        }
        LlmProvider::AnthropicMessages => {
            let base_url = explicit_base.or_else(|| {
                (!profile.source.starts_with("pkg:")).then_some("https://api.anthropic.com/v1")
            })?;
            same_quota_origin(base_url, ANTHROPIC_BILLING_ORIGIN).then(|| {
                BillingAdminTarget::Anthropic {
                    base_url: base_url.to_string(),
                }
            })
        }
        _ => None,
    }
}

impl ConnectionProfile {
    /// Optional opaque credential ID for a read-only OpenAI/Anthropic Admin billing key.
    pub fn billing_credential_id(&self) -> Option<&str> {
        self.settings
            .get(BILLING_CREDENTIAL_ID_SETTING)
            .map(String::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }

    /// Set or clear the optional opaque billing credential ID on this profile.
    pub fn set_billing_credential_id(&mut self, id: Option<String>) {
        match id
            .map(|value| value.trim().to_string())
            .filter(|v| !v.is_empty())
        {
            Some(id) => {
                self.settings
                    .insert(BILLING_CREDENTIAL_ID_SETTING.to_string(), id);
            }
            None => {
                self.settings.remove(BILLING_CREDENTIAL_ID_SETTING);
            }
        }
    }

    /// Whether this account targets an official endpoint that supports a read-only
    /// Admin billing key (`api.openai.com` or `api.anthropic.com`).
    pub fn supports_billing_credential(&self) -> bool {
        billing_admin_target(self).is_some()
    }
}

fn is_credential_referenced(
    profiles: &std::collections::BTreeMap<String, ConnectionProfile>,
    credential_id: &str,
) -> bool {
    profiles.values().any(|profile| {
        profile.credential_id.as_deref() == Some(credential_id)
            || profile.billing_credential_id() == Some(credential_id)
    })
}

impl ConnectionStoreBindings {
    /// Bind an opaque read-only Admin billing credential ID to an OpenAI or Anthropic account.
    ///
    /// Returns any previous replaced billing credential ID that is no longer
    /// referenced by any account (so the caller can clean up the old Host secret).
    pub fn set_billing_credential_id(
        &self,
        account_id: &str,
        billing_credential_id: &str,
    ) -> Result<Option<String>> {
        validate_id(account_id)?;
        validate_id(billing_credential_id)?;
        let store = ConnectionStore::root_for(&self.metadata_path)?;
        let _lock = lock_metadata(&self.metadata_path)?;
        let previous = store.load_aggregate_locked()?;
        let mut next = previous.clone();
        let profile = next
            .profiles
            .get_mut(account_id)
            .with_context(|| format!("Unknown account `{account_id}`"))?;
        ensure!(
            profile.supports_billing_credential(),
            "Account `{account_id}` does not target an official OpenAI or Anthropic endpoint that supports read-only Admin billing keys"
        );
        let old_id = profile
            .billing_credential_id()
            .filter(|existing| *existing != billing_credential_id)
            .map(str::to_owned);
        profile.set_billing_credential_id(Some(billing_credential_id.to_string()));
        profile.updated_at = Utc::now();
        let orphaned = old_id.filter(|id| !is_credential_referenced(&next.profiles, id));
        store.save_aggregate(&next, &previous, false)?;
        Ok(orphaned)
    }

    /// Clear an account's optional billing credential ID and delete its secret from
    /// the Host `SecretStore` when no remaining account references it.
    ///
    /// A failed Host secret deletion leaves metadata unchanged for retry.
    pub fn clear_billing_credential_id(
        &self,
        account_id: &str,
        delete_secret: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Option<String>> {
        validate_id(account_id)?;
        let store = ConnectionStore::root_for(&self.metadata_path)?;
        let _lock = lock_metadata(&self.metadata_path)?;
        let previous = store.load_aggregate_locked()?;
        let mut next = previous.clone();
        let profile = next
            .profiles
            .get_mut(account_id)
            .with_context(|| format!("Unknown account `{account_id}`"))?;
        let Some(old_id) = profile.billing_credential_id().map(str::to_owned) else {
            return Ok(None);
        };
        profile.set_billing_credential_id(None);
        profile.updated_at = Utc::now();
        if !is_credential_referenced(&next.profiles, &old_id) {
            delete_secret(&old_id)?;
        }
        store.save_aggregate(&next, &previous, false)?;
        Ok(Some(old_id))
    }
}

pub(crate) fn remove_account_impl(
    bindings: &ConnectionStoreBindings,
    id: &str,
    mut delete_credential: impl FnMut(&str, &ConnectionCredential) -> Result<()>,
) -> Result<bool> {
    let store = ConnectionStore::root_for(&bindings.metadata_path)?;
    let _lock = lock_metadata(&bindings.metadata_path)?;
    let previous = store.load_aggregate_locked()?;
    let mut next = previous.clone();
    let account = next
        .profiles
        .remove(id)
        .with_context(|| format!("Unknown account `{id}`"))?;
    if next.default_profile.as_deref() == Some(id) {
        next.default_profile = None;
    }
    let mut removed_credential = false;
    if let Some(credential_id) = account.credential_id.as_deref()
        && !is_credential_referenced(&next.profiles, credential_id)
    {
        let credential = next
            .credentials
            .remove(credential_id)
            .context("account credential metadata is missing")?;
        delete_credential(credential_id, &credential)?;
        removed_credential = true;
    }
    if let Some(billing_id) = account.billing_credential_id()
        && account.credential_id.as_deref() != Some(billing_id)
        && !is_credential_referenced(&next.profiles, billing_id)
    {
        let billing_credential = ConnectionCredential {
            kind: CredentialKind::SecretString,
            provider_family: account.provider,
            label: format!("{id} billing"),
            backend: default_credential_backend(CredentialKind::SecretString).to_string(),
        };
        delete_credential(billing_id, &billing_credential)?;
        removed_credential = true;
    }
    store.save_aggregate(&next, &previous, false)?;
    Ok(removed_credential)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::connection_profile::ConnectionsFile;

    fn openai_profile(base_url: &str) -> ConnectionProfile {
        let now = Utc::now();
        ConnectionProfile {
            provider: LlmProvider::OpenAiResponses,
            label: Some("OpenAI".into()),
            credential_id: Some("openai-key".into()),
            created_at: now,
            updated_at: now,
            source: "managed".into(),
            settings: BTreeMap::from([("base_url".into(), base_url.into())]),
        }
    }

    #[test]
    fn supports_billing_credential_enforces_strict_official_origin() {
        assert!(openai_profile("https://api.openai.com/v1").supports_billing_credential());
        assert!(!openai_profile("https://proxy.example.test/v1").supports_billing_credential());
        assert!(!openai_profile("http://api.openai.com/v1").supports_billing_credential());

        let now = Utc::now();
        let anthropic = ConnectionProfile {
            provider: LlmProvider::AnthropicMessages,
            label: None,
            credential_id: Some("ant-key".into()),
            created_at: now,
            updated_at: now,
            source: "managed".into(),
            settings: BTreeMap::from([("base_url".into(), "https://api.anthropic.com/v1".into())]),
        };
        assert!(anthropic.supports_billing_credential());

        let mut anthropic_custom = anthropic;
        anthropic_custom
            .settings
            .insert("base_url".into(), "https://evil.example/v1".into());
        assert!(!anthropic_custom.supports_billing_credential());

        let chatgpt = ConnectionProfile {
            provider: LlmProvider::Chatgpt,
            label: None,
            credential_id: Some("chatgpt".into()),
            created_at: now,
            updated_at: now,
            source: "managed".into(),
            settings: BTreeMap::from([("base_url".into(), "https://api.openai.com/v1".into())]),
        };
        assert!(!chatgpt.supports_billing_credential());
    }

    #[test]
    fn set_clear_and_remove_account_manage_unshared_billing_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
        let mut connections = ConnectionsFile::default();
        connections.credentials.insert(
            "openai-key".into(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: LlmProvider::OpenAiResponses,
                label: "OpenAI".into(),
                backend: "host_credential_store".into(),
            },
        );
        connections.profiles.insert(
            "openai-main".into(),
            openai_profile("https://api.openai.com/v1"),
        );
        connections.save_to_path(&bindings.metadata_path).unwrap();
        // Open once to initialize directory-backed store.
        let _ = crate::ConnectionService::open(&bindings).unwrap();

        let billing_id = default_billing_credential_id("openai-main").unwrap();
        assert_eq!(
            bindings
                .set_billing_credential_id("openai-main", &billing_id)
                .unwrap(),
            None
        );
        let reloaded = bindings
            .inspect()
            .unwrap()
            .read_metadata()
            .unwrap()
            .unwrap();
        assert_eq!(
            reloaded.profiles["openai-main"].billing_credential_id(),
            Some(billing_id.as_str())
        );

        let mut deleted = Vec::new();
        assert_eq!(
            bindings
                .clear_billing_credential_id("openai-main", |id| {
                    deleted.push(id.to_string());
                    Ok(())
                })
                .unwrap(),
            Some(billing_id.clone())
        );
        assert_eq!(deleted, vec![billing_id.clone()]);

        // Re-set and verify remove_account cleans up BOTH primary and billing secrets.
        bindings
            .set_billing_credential_id("openai-main", &billing_id)
            .unwrap();
        let mut removed_ids = Vec::new();
        let removed = bindings
            .remove_account("openai-main", |id, cred| {
                assert_eq!(cred.kind, CredentialKind::SecretString);
                removed_ids.push(id.to_string());
                Ok(())
            })
            .unwrap();
        assert!(removed);
        assert_eq!(removed_ids, vec!["openai-key".to_string(), billing_id]);
    }
}
