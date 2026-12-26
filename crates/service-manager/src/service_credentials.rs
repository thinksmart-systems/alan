//! Confined Host Store credential resolution (`required_secrets` and `required_adc`)
//! shared by Quartermaster `protocol = "ap"` (`FileserverManager`) and `protocol = "mcp"`
//! (`mcpfs`) stdio service launchers (ADR-0074).

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use alan_agent_engine::runtime::tool_packages::ToolSecretRef;
use alan_agent_engine::tools::ToolSecretResolver;
use anyhow::{Context, Result, ensure};
use tokio::process::Command;

use crate::{FileserverLaunchGrant, FileserverPackageExport};

/// Reserved fileserver environment variables that callers may never override.
pub(crate) const BAD_RUNTIME_ENV: &[&str] = &[
    "ALAN_BROWSERFS_HOST_CONFIRM_KEY",
    "ALAN_FILESERVER_ID",
    "ALAN_FILESERVER_SOCKET",
    "HOME",
    "TMPDIR",
    "PATH",
];

/// Validates caller-supplied non-secret fileserver runtime environment variables.
pub(crate) fn validate_runtime_env(env: &BTreeMap<String, String>) -> Result<()> {
    for (key, value) in env {
        let ok =
            !key.trim().is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        ensure!(ok, "invalid runtime env `{key}`");
        ensure!(!value.contains('\0'), "runtime env `{key}` has null bytes");
        ensure!(
            !BAD_RUNTIME_ENV.contains(&key.as_str()),
            "runtime env must not override `{key}`"
        );
    }
    Ok(())
}

/// Resolved environment pairs and secret-scrubbing needles for one confined service launch.
#[derive(Default)]
pub(crate) struct ResolvedServiceCredentials {
    /// Environment variables (`env_name -> resolved_value_or_adc_path`) injected into the child.
    pub(crate) env_pairs: BTreeMap<String, String>,
    /// Sensitive values that must be scrubbed from error diagnostics and stderr summaries.
    pub(crate) scrub_needles: Vec<String>,
}

/// Resolves all `required_secrets` and optional `required_adc` declared by a confined service.
///
/// Fails closed if any declared credential is required while no Host [`ToolSecretResolver`] is
/// attached, if a credential is missing/blank, or if an ADC payload is not valid JSON. Ephemeral
/// ADC JSON files are written with `0600` permissions inside `ephemeral_dir` (the service's own
/// confined scratch/runtime directory, cleaned up when that directory is dropped).
pub(crate) fn resolve_service_credentials(
    service_id: &str,
    required_secrets: &[ToolSecretRef],
    required_adc: Option<&ToolSecretRef>,
    resolver: Option<&dyn ToolSecretResolver>,
    ephemeral_dir: &Path,
) -> Result<ResolvedServiceCredentials> {
    let Some(first_ref) = required_secrets.first().or(required_adc) else {
        return Ok(ResolvedServiceCredentials::default());
    };
    let resolver = resolver.with_context(|| {
        format!(
            "service `{service_id}` requires Host Store credential `{}` ({}), but no Host secret store is attached. Configure it with `alan q set-secret {}`.",
            first_ref.credential_id, first_ref.env, first_ref.credential_id
        )
    })?;

    let mut env_pairs = BTreeMap::new();
    let mut scrub_needles = Vec::new();

    for secret_ref in required_secrets {
        let value = resolver
            .resolve_named_secret(&secret_ref.credential_id)
            .with_context(|| {
                format!(
                    "failed resolving Host Store credential `{}` for service `{service_id}`",
                    secret_ref.credential_id
                )
            })?
            .filter(|val| !val.trim().is_empty())
            .with_context(|| {
                format!(
                    "missing required Host Store credential `{}` for env `{}` in service `{service_id}`. Configure it with `alan q set-secret {}`.",
                    secret_ref.credential_id, secret_ref.env, secret_ref.credential_id
                )
            })?;
        ensure!(
            !value.contains('\0'),
            "Host Store credential `{}` for service `{service_id}` contains invalid null bytes",
            secret_ref.credential_id
        );
        scrub_needles.push(value.clone());
        env_pairs.insert(secret_ref.env.clone(), value);
    }

    if let Some(adc_ref) = required_adc {
        let payload = resolver
            .resolve_named_secret(&adc_ref.credential_id)
            .with_context(|| {
                format!(
                    "failed resolving Host Store ADC credential `{}` for service `{service_id}`",
                    adc_ref.credential_id
                )
            })?
            .filter(|val| !val.trim().is_empty())
            .with_context(|| {
                format!(
                    "missing required Host Store ADC credential `{}` for env `{}` in service `{service_id}`. Configure it with `alan q set-secret {}`.",
                    adc_ref.credential_id, adc_ref.env, adc_ref.credential_id
                )
            })?;
        validate_adc_json_payload(&payload, &adc_ref.credential_id)?;
        collect_json_secret_needles(&payload, &mut scrub_needles);
        let adc_path =
            write_ephemeral_0600_file(ephemeral_dir, "alan-svc-adc", payload.as_bytes())?;
        env_pairs.insert(adc_ref.env.clone(), adc_path.display().to_string());
    }

    Ok(ResolvedServiceCredentials {
        env_pairs,
        scrub_needles,
    })
}

/// Redacts any resolved secret needles from error/stderr diagnostic text.
pub(crate) fn scrub_secret_values(input: &str, needles: &[String]) -> String {
    let mut output = input.to_string();
    for needle in needles {
        if needle.len() >= 4 {
            output = output.replace(needle, "[REDACTED]");
        }
    }
    output
}

fn validate_adc_json_payload(payload: &str, credential_id: &str) -> Result<()> {
    let parsed: serde_json::Value = serde_json::from_str(payload)
        .with_context(|| format!("ADC credential `{credential_id}` is not valid JSON"))?;
    let object = parsed
        .as_object()
        .with_context(|| format!("ADC credential `{credential_id}` must be a JSON object"))?;
    ensure!(
        object
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|kind| !kind.trim().is_empty()),
        "ADC credential `{credential_id}` must include a non-empty `type` field"
    );
    Ok(())
}

fn collect_json_secret_needles(payload: &str, needles: &mut Vec<String>) {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(payload)
    else {
        return;
    };
    for (key, value) in map {
        if let Some(text) = value.as_str()
            && text.len() >= 8
            && matches!(
                key.as_str(),
                "refresh_token" | "client_secret" | "private_key" | "access_token"
            )
        {
            needles.push(text.to_string());
        }
    }
}

fn write_ephemeral_0600_file(dir: &Path, prefix: &str, bytes: &[u8]) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("ensure ephemeral credential dir `{}`", dir.display()))?;
    let canonical_dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let path = canonical_dir.join(format!("{prefix}-{}.json", uuid::Uuid::new_v4().simple()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(&path)
        .with_context(|| format!("create ephemeral 0600 credential file `{}`", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(path)
}

/// Resolves an optional host `gh auth token` for the first-party `github-fileserver` with a strict
/// wall-clock timeout so slow or absent `gh` never stalls startup.
pub(crate) async fn resolve_github_fileserver_token_with_timeout(
    export: &FileserverPackageExport,
    grant: &FileserverLaunchGrant,
    timeout: Duration,
) -> Option<String> {
    if !grant.allow_host_gh_token
        || export.service_id != "github"
        || !export.allow_network
        || !grant.allow_network
        || ["GH_TOKEN", "GITHUB_TOKEN"]
            .into_iter()
            .any(|k| grant.runtime_env.get(k).is_some_and(|v| !v.is_empty()))
    {
        return None;
    }

    let gh_bin = grant
        .runtime_env
        .get("ALAN_GITHUBFS_GH_BIN")
        .map(String::as_str)
        .filter(|val| !val.is_empty())
        .unwrap_or("gh");
    let mut cmd = Command::new(gh_bin);
    cmd.args(["auth", "token"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for key in ["GH_HOST", "GH_CONFIG_DIR"] {
        if let Some(val) = grant.runtime_env.get(key).filter(|val| !val.is_empty()) {
            cmd.env(key, val);
        }
    }

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let token = stdout.trim();
    (!token.is_empty() && !token.contains(['\0', '\n', '\r'])).then(|| token.to_string())
}
