//! Offline authentication evidence for Connection profiles.

use super::*;

#[allow(
    clippy::too_many_arguments,
    reason = "profile diagnostic consumes independent offline authentication evidence"
)]
pub(super) fn inspect_profile_auth(
    safe_id: &str,
    profile: &ConnectionProfile,
    is_default: bool,
    secret_store: Option<&SecretStore>,
    chatgpt_auth_present: bool,
    google_auth_present: bool,
    adc_present: bool,
    explicitly_managed_google: bool,
) -> ProfileAuthDiagnostics {
    let descriptor = ConnectionsFile::profile_descriptor(profile.provider);
    let model = profile
        .settings
        .get("model")
        .or_else(|| profile.settings.get("deployment"))
        .map(|m| m.trim())
        .filter(|m| !m.is_empty())
        .map(ToString::to_string);

    let has_secret = |cred_id: Option<&str>| -> bool {
        let Some(cred_id) = cred_id else {
            return false;
        };
        let Some(store) = secret_store else {
            return false;
        };
        // Immediately reduce secret lookup to a boolean so secret bytes are never retained or emitted.
        store
            .load(cred_id)
            .ok()
            .flatten()
            .is_some_and(|secret| !secret.trim().is_empty())
    };

    let (auth_kind, auth_present, auth_status) = match profile.provider {
        LlmProvider::Chatgpt => (
            CredentialKind::ManagedOauth.as_str().to_string(),
            chatgpt_auth_present,
            if chatgpt_auth_present {
                "present (managed OAuth)".to_string()
            } else {
                format!("missing (run `alan connection login {safe_id}`)")
            },
        ),
        LlmProvider::GoogleGeminiGenerateContent => {
            if explicitly_managed_google {
                (
                    CredentialKind::ManagedOauth.as_str().to_string(),
                    google_auth_present,
                    if google_auth_present {
                        "present (managed Google OAuth)".to_string()
                    } else {
                        format!("missing (run `alan connection login {safe_id}`)")
                    },
                )
            } else if let Some(cred_id) = profile.credential_id.as_deref() {
                let present = has_secret(Some(cred_id));
                let status = if present {
                    "present (secret stored)".to_string()
                } else {
                    format!("missing (run `alan connection set-secret {safe_id}`)")
                };
                (
                    CredentialKind::SecretString.as_str().to_string(),
                    present,
                    status,
                )
            } else if google_auth_present {
                (
                    CredentialKind::ManagedOauth.as_str().to_string(),
                    true,
                    "present (managed Google OAuth)".to_string(),
                )
            } else if adc_present {
                (
                    CredentialKind::AmbientCloudAuth.as_str().to_string(),
                    true,
                    "present (ADC)".to_string(),
                )
            } else {
                (
                    CredentialKind::AmbientCloudAuth.as_str().to_string(),
                    false,
                    format!("missing (run `alan connection login {safe_id}` or configure ADC)"),
                )
            }
        }
        _ => {
            let present = has_secret(profile.credential_id.as_deref());
            let kind = descriptor.credential_kind.as_str().to_string();
            let status = if present {
                "present (secret stored)".to_string()
            } else {
                format!("missing (run `alan connection set-secret {safe_id}`)")
            };
            (kind, present, status)
        }
    };

    ProfileAuthDiagnostics {
        profile_id: safe_id.to_string(),
        provider: profile.provider.as_str().to_string(),
        model,
        is_default,
        auth_kind,
        auth_present,
        auth_status,
    }
}
