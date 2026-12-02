//! Offline authentication evidence for Connection profiles.

use super::*;

pub(super) fn inspect_profile_auth(
    safe_id: &str,
    profile: &ConnectionProfile,
    is_default: bool,
    secret_store: Option<&SecretStore>,
    managed_auth: Option<&AuthStore>,
    credential_kind: Option<CredentialKind>,
    adc_present: bool,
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

    let credential_id = profile.credential_id.as_deref();
    let chatgpt_auth_present = managed_auth.is_some_and(|store| {
        store
            .chatgpt_for(credential_id.unwrap_or(alan_auth::DEFAULT_CHATGPT_CREDENTIAL_ID))
            .is_some()
    });
    let google_auth_present = managed_auth.is_some_and(|store| {
        store
            .google_for(credential_id.unwrap_or(alan_auth::DEFAULT_GOOGLE_CREDENTIAL_ID))
            .is_some()
    });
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
        LlmProvider::OpenAiChatCompletionsCompatible
            if credential_kind == Some(CredentialKind::ManagedOauth) =>
        {
            let present = managed_auth
                .zip(credential_id)
                .is_some_and(|(store, id)| store.opencode_for(id).is_some());
            let status = if present {
                "present (managed OpenCode OAuth)".into()
            } else {
                let preset = match profile.settings.get("preset").map(String::as_str) {
                    Some("opencode_go") => "opencode_go",
                    _ => "opencode_zen",
                };
                format!("missing (run `alan login {preset} --profile {safe_id}`)")
            };
            (
                CredentialKind::ManagedOauth.as_str().into(),
                present,
                status,
            )
        }
        LlmProvider::GoogleGeminiGenerateContent => {
            if credential_kind == Some(CredentialKind::AmbientCloudAuth) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use alan_auth::StoredOpencodeAuth;
    use std::collections::BTreeMap;

    #[test]
    fn managed_opencode_diagnostics_use_the_referenced_grant() {
        let provider = LlmProvider::OpenAiChatCompletionsCompatible;
        let mut profile = ConnectionProfile {
            provider,
            label: None,
            credential_id: Some("go-grant".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            source: "managed".into(),
            settings: BTreeMap::from([("preset".into(), "opencode_go".into())]),
        };
        let mut auth = AuthStore::default();
        auth.upsert_opencode(
            "go-grant",
            StoredOpencodeAuth {
                access_token: "access-sentinel".into(),
                refresh_token: "refresh-sentinel".into(),
                expires_at: None,
                client_id: "opencode-cli".into(),
                console_url: "https://opencode.ai/console".into(),
                org_id: None,
                email: None,
                last_refresh_at: None,
            },
        );
        let inspect = |profile: &ConnectionProfile| {
            inspect_profile_auth(
                "go-work",
                profile,
                false,
                None,
                Some(&auth),
                Some(CredentialKind::ManagedOauth),
                false,
            )
        };

        let present = inspect(&profile);
        assert!(present.auth_present);
        assert_eq!(present.auth_kind, "managed_oauth");
        assert!(!format!("{present:?}").contains("sentinel"));

        profile.credential_id = Some("other-grant".into());
        let missing = inspect(&profile);
        assert!(!missing.auth_present);
        assert!(
            missing
                .auth_status
                .contains("alan login opencode_go --profile go-work")
        );
    }
}
