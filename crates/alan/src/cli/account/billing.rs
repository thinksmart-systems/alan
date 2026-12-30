//! Optional read-only Admin billing key management and best-effort post-login quota probing.
//!
//! Billing Admin keys are strictly gated to official OpenAI (`https://api.openai.com`)
//! and Anthropic (`https://api.anthropic.com`) endpoints, stored exclusively in the
//! Host `SecretStore`, referenced only by opaque `billing_credential_id`, and never
//! logged or printed.

use std::time::Duration;

use alan_os_host::{HostStorePaths, SecretStore};
use alan_service_manager::default_billing_credential_id;
use anyhow::{Context, Result};

use super::store::RoutingStore;
use crate::cli::connection::{
    connection_profile, display_identifier, load_connections, prompt_secret_input,
    validated_profile_id,
};
use crate::cli::custom_endpoint::read_stdin_secret;
use crate::cli::host::{INSTANCE_RUNTIME_DIR_ENV, explicit_instance_paths};
use crate::cli::login_providers::reload_selected_instance;

/// Timeout bounding best-effort post-login / post-billing-key single-account quota probes.
const BEST_EFFORT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Execute `alan account set-billing-key <account> [--api-key-stdin]`.
pub async fn run_account_set_billing_key(account_id: &str, api_key_stdin: bool) -> Result<()> {
    let account_id = validated_profile_id(account_id)?;
    let (_, connections) = load_connections().await?;
    let profile = connection_profile(&connections, &account_id)?;
    anyhow::ensure!(
        profile.supports_billing_credential(),
        "Account `{}` does not target an official OpenAI (`https://api.openai.com`) or Anthropic (`https://api.anthropic.com`) endpoint that supports read-only Admin billing keys.",
        display_identifier(&account_id)
    );

    let key = if api_key_stdin {
        read_stdin_secret()?
    } else {
        prompt_secret_input(&format!(
            "Read-only Admin billing key for {}: ",
            display_identifier(&account_id)
        ))?
    };
    anyhow::ensure!(!key.trim().is_empty(), "Billing API key must not be empty.");

    let host = HostStorePaths::detect()?;
    let secrets = SecretStore::from_directory(&host.credentials)?;
    let billing_id = allocate_unused_billing_credential_id(&account_id, &connections, &secrets)?;
    secrets
        .save(&billing_id, key.trim())
        .map_err(|_| anyhow::anyhow!("failed to store billing key in Host SecretStore"))?;

    let store = RoutingStore::open()?;
    let orphaned = match store
        .bindings
        .set_billing_credential_id(&account_id, &billing_id)
    {
        Ok(orphaned) => orphaned,
        Err(error) => {
            let _ = secrets.delete(&billing_id);
            return Err(error).with_context(|| {
                format!(
                    "persist billing_credential_id for {}",
                    display_identifier(&account_id)
                )
            });
        }
    };
    if let Some(old_id) = orphaned
        && !connections.credentials.contains_key(&old_id)
    {
        let _ = secrets.delete(&old_id);
    }

    if let Err(error) = reload_selected_instance().await {
        tracing::debug!(%error, account = %account_id, "best-effort reload after billing key update failed");
    }
    best_effort_post_login_quota_probe(&account_id).await;

    println!(
        "Stored read-only Admin billing key for {}.",
        display_identifier(&account_id)
    );
    Ok(())
}

fn allocate_unused_billing_credential_id(
    account_id: &str,
    connections: &alan_service_manager::ConnectionsFile,
    secrets: &SecretStore,
) -> Result<String> {
    let base = default_billing_credential_id(account_id)?;
    let is_taken = |candidate: &str| -> Result<bool> {
        if connections.credentials.contains_key(candidate)
            || connections.profiles.values().any(|profile| {
                profile.credential_id.as_deref() == Some(candidate)
                    || profile.billing_credential_id() == Some(candidate)
            })
        {
            return Ok(true);
        }
        secrets
            .load(candidate)
            .map(|entry| entry.is_some())
            .map_err(|_| anyhow::anyhow!("inspect Host SecretStore for billing key collision"))
    };

    if !is_taken(&base)? {
        return Ok(base);
    }
    for suffix in 2u32..=10_000 {
        let candidate = format!("{base}-{suffix}");
        if validated_profile_id(&candidate).is_ok() && !is_taken(&candidate)? {
            return Ok(candidate);
        }
    }
    anyhow::bail!(
        "could not allocate an unused billing credential id for {}",
        display_identifier(account_id)
    )
}

/// Execute `alan account clear-billing-key <account>`.
pub async fn run_account_clear_billing_key(account_id: &str) -> Result<()> {
    let account_id = validated_profile_id(account_id)?;
    let store = RoutingStore::open()?;
    let host = HostStorePaths::detect()?;
    let secrets = SecretStore::from_directory(&host.credentials)?;

    let cleared = store
        .bindings
        .clear_billing_credential_id(&account_id, |id| {
            secrets
                .delete(id)
                .map(|_| ())
                .map_err(|_| anyhow::anyhow!("remove Host billing credential failed"))
        })?;

    if cleared.is_some() {
        if let Err(error) = reload_selected_instance().await {
            tracing::debug!(%error, account = %account_id, "best-effort reload after clearing billing key failed");
        }
        best_effort_post_login_quota_probe(&account_id).await;
        println!(
            "Cleared read-only Admin billing key for {}.",
            display_identifier(&account_id)
        );
    } else {
        println!(
            "No billing key configured for {}.",
            display_identifier(&account_id)
        );
    }
    Ok(())
}

/// Run a bounded, best-effort single-account quota probe right after login or credential update.
///
/// Never fails the caller if the upstream probe errors, lacks credentials, or times out.
pub(crate) async fn best_effort_post_login_quota_probe(account_id: &str) {
    let Ok(account_id) = validated_profile_id(account_id) else {
        return;
    };
    let probe = async {
        if std::env::var_os(INSTANCE_RUNTIME_DIR_ENV).is_some() {
            if let Ok(paths) = explicit_instance_paths()
                && let Ok(attached) = alan_os_host::LocalAttachment::new(paths).connect().await
            {
                let shell = alan_shell::Shell::new(attached.root);
                let _ = shell
                    .write(
                        &format!("/mnt/llm/accounts/{account_id}/ctl"),
                        b"refresh-quota\n",
                    )
                    .await;
            }
            return;
        }
        let Ok(store) = RoutingStore::open() else {
            return;
        };
        let Ok(host) = HostStorePaths::detect() else {
            return;
        };
        if let Err(error) = store
            .refresh_quotas_with_stale(Some(&account_id), 0, &host)
            .await
        {
            tracing::debug!(%error, account = %account_id, "post-login quota probe failed");
        }
    };
    if tokio::time::timeout(BEST_EFFORT_PROBE_TIMEOUT, probe)
        .await
        .is_err()
    {
        tracing::debug!(account = %account_id, "post-login quota probe timed out");
    }
}
