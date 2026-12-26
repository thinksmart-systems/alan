//! Phase 2 Quartermaster CLI handlers: signed Taps, search, staging, Capability Bill,
//! Upgrade Permission/Manual Diff review, approval/rejection, `q verify`, and `q sync --locked`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use alan_ap::InProcessTransport;
use alan_service_manager::{
    CapabilityDiff, ManualFileDiff, PackageCapabilityBill, PackageCommand, PackageCommandResult,
    PackageLockDoc, PackageService, RequiredSecretKind, RunnerPinningNote, StagedPackageReview,
    StagedRequester, StagedReviewKind, TapMetaDoc, TapSearchHit, parse_package_ref,
    validate_package_id, validate_tap_alias,
};
use alan_shell::Shell;
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use serde_json::json;

use crate::cli::encode_cli_json;

/// Subcommands under `alan q tap`.
#[derive(Debug, Subcommand)]
pub enum TapAction {
    /// Register a signed third-party Tap (shows TOFU fingerprint until `--confirm-fingerprint` is supplied).
    Add {
        /// Short lowercase Tap alias (`[a-z0-9]+(?:-[a-z0-9]+)*`).
        alias: String,
        /// HTTPS URL of the signed TUF Tap repository.
        url: String,
        /// Explicit TOFU Ed25519 root fingerprint (`sha256:...`) confirming trust.
        #[arg(long = "confirm-fingerprint")]
        confirm_fingerprint: Option<String>,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Explicitly trust a pending third-party Tap by confirming its TOFU root fingerprint.
    Trust {
        /// Pending Tap alias.
        alias: String,
        /// Verified Ed25519 root fingerprint (`sha256:...`).
        fingerprint: String,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// List registered Taps, trust state, root fingerprints, and sync status.
    List {
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Sync verified TUF metadata for one Tap or all trusted Taps.
    Sync {
        /// Optional Tap alias (omit to sync all trusted Taps).
        alias: Option<String>,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove a third-party Tap (`alan-official` cannot be removed).
    Remove {
        /// Tap alias to remove.
        alias: String,
    },
}

/// Returns `true` when `raw` looks like a forbidden raw remote URL (`http://`, `https://`, `ssh://`, `git://`, `file://`, `git@`).
pub(super) fn is_raw_remote_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.contains("://")
        || lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("ssh:")
        || lower.starts_with("git@")
        || lower.starts_with("file:")
}

/// Returns `true` when `source` should be handled as an explicit local filesystem path
/// rather than a signed Tap reference (`<pkg>` or `<tap>/<pkg>`).
///
/// Explicit local paths begin with `/`, `./`, `../`, `~/`, equal `.` or `..`, contain `\`,
/// contain 2+ `/` segments, or point directly to an existing `.json` file (such as `mcp.json`).
/// Bare `<pkg>` and `<tap>/<pkg>` never silently fall back to ambient directories in CWD.
pub(super) fn is_explicit_local_source(source: &str) -> bool {
    let trimmed = source.trim();
    if trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with("~/")
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('\\')
        || trimmed.matches('/').count() >= 2
    {
        return true;
    }
    let path = Path::new(trimmed);
    trimmed.ends_with(".json") && path.is_file()
}

/// Submits a global [`PackageCommand`] to `/mnt/package/ctl` over `aP` and decodes its matching result.
pub(super) async fn submit_ctl_command(
    service: &Arc<PackageService>,
    command: PackageCommand,
) -> Result<PackageCommandResult> {
    let request_id = extract_request_id(&command);
    let payload = serde_json::to_vec(&command)?;
    let shell = Shell::new(InProcessTransport::new(service.file_server()));
    shell
        .write("/ctl", &payload)
        .await
        .map_err(|code| anyhow::anyhow!("submit command to /mnt/package/ctl: {code:?}"))?;
    let result_bytes = shell
        .cat("/result")
        .await
        .map_err(|code| anyhow::anyhow!("read /mnt/package/result: {code:?}"))?;
    let results: BTreeMap<String, PackageCommandResult> =
        serde_json::from_slice(&result_bytes).context("decode Package Service result")?;
    results
        .get(&request_id)
        .cloned()
        .context("Package Service returned no matching command result")
}

fn extract_request_id(command: &PackageCommand) -> String {
    match command {
        PackageCommand::Install { request_id, .. }
        | PackageCommand::Stage { request_id, .. }
        | PackageCommand::ImportMcpJson { request_id, .. }
        | PackageCommand::StageMcpJson { request_id, .. }
        | PackageCommand::List { request_id }
        | PackageCommand::Upgrade { request_id, .. }
        | PackageCommand::Uninstall { request_id, .. }
        | PackageCommand::Sync { request_id, .. }
        | PackageCommand::Verify { request_id }
        | PackageCommand::Bind { request_id, .. }
        | PackageCommand::TapAdd { request_id, .. }
        | PackageCommand::ApproveTapTofu { request_id, .. }
        | PackageCommand::TapSync { request_id, .. }
        | PackageCommand::TapRemove { request_id, .. }
        | PackageCommand::Search { request_id, .. }
        | PackageCommand::StageRemote { request_id, .. }
        | PackageCommand::InstallRemote { request_id, .. }
        | PackageCommand::UpgradeRemote { request_id, .. }
        | PackageCommand::ApproveStaged { request_id, .. }
        | PackageCommand::RejectStaged { request_id, .. }
        | PackageCommand::SyncLocked { request_id, .. } => request_id.clone(),
    }
}

fn next_request_id(prefix: &str) -> String {
    format!("q-{prefix}-{}", uuid::Uuid::new_v4().simple())
}

pub(super) async fn run_tap(service: &Arc<PackageService>, action: TapAction) -> Result<String> {
    match action {
        TapAction::Add {
            alias,
            url,
            confirm_fingerprint,
            json,
        } => {
            validate_tap_alias(&alias)?;
            let res = submit_ctl_command(
                service,
                PackageCommand::TapAdd {
                    request_id: next_request_id("tap-add"),
                    alias: alias.clone(),
                    url: url.clone(),
                    confirm_fingerprint,
                },
            )
            .await?;
            if !res.success && res.action != "tap_tofu_required" {
                bail!("tap add failed: {}", res.message);
            }
            if json {
                return Ok(format!("{}\n", encode_cli_json(&res)?));
            }
            if let Some(meta) = res.tap_meta.as_ref() {
                return Ok(render_tap_add_outcome(meta));
            }
            Ok(format!("{}\n", res.message))
        }
        TapAction::Trust {
            alias,
            fingerprint,
            json,
        } => {
            validate_tap_alias(&alias)?;
            let res = submit_ctl_command(
                service,
                PackageCommand::ApproveTapTofu {
                    request_id: next_request_id("tap-tofu"),
                    alias: alias.clone(),
                    expected_fingerprint: fingerprint,
                },
            )
            .await?;
            if !res.success {
                bail!("tap trust failed: {}", res.message);
            }
            if json {
                return Ok(format!("{}\n", encode_cli_json(&res)?));
            }
            if let Some(meta) = res.tap_meta.as_ref() {
                return Ok(render_tap_add_outcome(meta));
            }
            Ok(format!("{}\n", res.message))
        }
        TapAction::List { json } => {
            let taps = service.list_taps()?;
            if json {
                return Ok(format!("{}\n", encode_cli_json(&taps)?));
            }
            Ok(render_tap_list(service, &taps))
        }
        TapAction::Sync { alias, json } => {
            if let Some(ref a) = alias {
                validate_tap_alias(a)?;
            }
            let res = submit_ctl_command(
                service,
                PackageCommand::TapSync {
                    request_id: next_request_id("tap-sync"),
                    alias,
                },
            )
            .await?;
            if !res.success {
                bail!("tap sync failed: {}", res.message);
            }
            if json {
                return Ok(format!("{}\n", encode_cli_json(&res)?));
            }
            Ok(format!("{}\n", res.message))
        }
        TapAction::Remove { alias } => {
            validate_tap_alias(&alias)?;
            let res = submit_ctl_command(
                service,
                PackageCommand::TapRemove {
                    request_id: next_request_id("tap-remove"),
                    alias,
                },
            )
            .await?;
            if !res.success {
                bail!("tap remove failed: {}", res.message);
            }
            Ok(format!("{}\n", res.message))
        }
    }
}

pub(super) async fn run_search(
    service: &Arc<PackageService>,
    query: String,
    tap: Option<String>,
    json: bool,
) -> Result<String> {
    if let Some(ref alias) = tap {
        validate_tap_alias(alias)?;
    }
    let res = submit_ctl_command(
        service,
        PackageCommand::Search {
            request_id: next_request_id("search"),
            query,
            tap,
        },
    )
    .await?;
    if !res.success {
        bail!("search failed: {}", res.message);
    }
    if json {
        return Ok(format!("{}\n", encode_cli_json(&res.search_results)?));
    }
    Ok(render_search_hits(&res.search_results))
}

pub(super) async fn run_stage(
    service: &Arc<PackageService>,
    package_ref: String,
    json: bool,
) -> Result<String> {
    if is_raw_remote_url(&package_ref) {
        bail!(
            "unsigned remote URL `{package_ref}` is rejected; register a signed Tap via `alan q tap add` and reference `<tap>/<pkg>` instead"
        );
    }
    let _parsed = parse_package_ref(&package_ref)?;
    let res = submit_ctl_command(
        service,
        PackageCommand::StageRemote {
            request_id: next_request_id("stage-remote"),
            package_ref,
            requested_by: StagedRequester::Operator,
        },
    )
    .await?;
    if !res.success {
        bail!("stage failed: {}", res.message);
    }
    if json {
        return Ok(format!("{}\n", encode_cli_json(&res)?));
    }
    let review = res
        .staged_review
        .as_ref()
        .context("Package Service returned no staged review payload")?;
    Ok(render_staged_review(review, false))
}

pub(super) async fn run_install_remote(
    service: &Arc<PackageService>,
    package_ref: String,
    expected_tree_sha256: Option<String>,
    json: bool,
) -> Result<String> {
    if is_raw_remote_url(&package_ref) {
        bail!(
            "unsigned remote URL `{package_ref}` is rejected; register a signed Tap via `alan q tap add` and reference `<tap>/<pkg>` instead"
        );
    }
    let _parsed = parse_package_ref(&package_ref)?;
    let res = submit_ctl_command(
        service,
        PackageCommand::InstallRemote {
            request_id: next_request_id("install-remote"),
            package_ref,
            expected_tree_sha256,
        },
    )
    .await?;
    if !res.success {
        bail!("install failed: {}", res.message);
    }
    if json {
        return Ok(format!("{}\n", encode_cli_json(&res)?));
    }
    let mut out = String::new();
    if let Some(record) = res.package.as_ref() {
        let _ = writeln!(out, "installed {} {}", record.id, record.revision);
        if let Some(tap) = record.tap.as_deref() {
            let ver = record.manifest_version.as_deref().unwrap_or("unknown");
            let _ = writeln!(out, "tap: {tap} (version: {ver})");
        }
        let _ = writeln!(out, "tree_sha256: {}", record.materialized_fingerprint);
        let bill = record.facets.capability_bill(&record.risk_flags);
        render_capability_bill(&mut out, &bill);
        render_pinning_notes(&mut out, &res.pinning_notes);
        let _ = writeln!(
            out,
            "root_binding: catalog (zero runtime authority; enable with `alan q enable {}`)",
            record.id
        );
    } else {
        let _ = writeln!(out, "{}", res.message);
    }
    Ok(out)
}

pub(super) async fn run_upgrade_remote(
    service: &Arc<PackageService>,
    package: String,
    json: bool,
) -> Result<String> {
    if is_raw_remote_url(&package) {
        bail!(
            "unsigned remote URL `{package}` is rejected; upgrade via a signed Tap reference (`<pkg>` or `<tap>/<pkg>`)"
        );
    }
    // Accept either a Tap reference (`<pkg>` / `<tap>/<pkg>`) or an installed canonical ID (`<tap>-<pkg>`).
    let package_ref = if !package.contains('/')
        && let Ok(record) = service.resolve(&package)
    {
        if let Some(ref pref) = record.package_ref {
            pref.clone()
        } else if let Some(ref tap) = record.tap
            && tap != alan_service_manager::OFFICIAL_TAP_ALIAS
        {
            let suffix = package.strip_prefix(&format!("{tap}-")).unwrap_or(&package);
            format!("{tap}/{suffix}")
        } else {
            package
        }
    } else {
        package
    };
    let _parsed = parse_package_ref(&package_ref)?;
    let res = submit_ctl_command(
        service,
        PackageCommand::UpgradeRemote {
            request_id: next_request_id("upgrade-remote"),
            package_ref,
        },
    )
    .await?;
    if !res.success && res.action != "upgrade_held" {
        bail!("upgrade failed: {}", res.message);
    }
    if json {
        return Ok(format!("{}\n", encode_cli_json(&res)?));
    }
    Ok(render_upgrade_outcome(&res))
}

pub(super) async fn run_upgrade_local(
    service: &Arc<PackageService>,
    package_id: String,
    source_dir: &Path,
    json: bool,
) -> Result<String> {
    validate_package_id(&package_id)?;
    let canonical = std::fs::canonicalize(source_dir)
        .with_context(|| format!("inspect package source `{}`", source_dir.display()))?;
    ensure!(
        canonical.is_dir(),
        "package source `{}` must be a directory",
        canonical.display()
    );
    let result = alan_service_manager::run_q_command_with_package_service(
        service,
        Some(&canonical),
        &[
            "upgrade".to_string(),
            package_id.clone(),
            alan_service_manager::CLI_IMPORT_MOUNT_PATH.to_string(),
        ],
    )
    .await?;
    let raw = String::from_utf8_lossy(&result.output).to_string();
    if result.exit_code != 0 {
        bail!("{}", raw.trim_end());
    }
    let status = service.package_status_doc(&package_id)?;
    if status.upgrade_held
        && let Some(staged_id) = status.pending_upgrade_id.as_deref()
    {
        let shell = Shell::new(InProcessTransport::new(service.file_server()));
        if let Ok(bytes) = shell
            .cat(&format!("/installed/{package_id}/pending_upgrade.json"))
            .await
            && let Ok(review) = serde_json::from_slice::<StagedPackageReview>(&bytes)
        {
            if json {
                return Ok(format!(
                    "{}\n",
                    encode_cli_json(&json!({
                        "action": "upgrade_held",
                        "staged_id": staged_id,
                        "staged_review": review,
                    }))?
                ));
            }
            return Ok(render_staged_review(&review, true));
        }
    }
    if json {
        let record = service.resolve(&package_id)?;
        return Ok(format!("{}\n", encode_cli_json(&record)?));
    }
    Ok(raw)
}

pub(super) async fn run_approve(
    service: &Arc<PackageService>,
    staged_id: String,
    expected_tree_sha256: Option<String>,
    json: bool,
) -> Result<String> {
    ensure!(!staged_id.trim().is_empty(), "staged_id must not be empty");
    let res = submit_ctl_command(
        service,
        PackageCommand::ApproveStaged {
            request_id: next_request_id("approve-staged"),
            staged_id,
            expected_tree_sha256,
        },
    )
    .await?;
    if !res.success {
        bail!("approve failed: {}", res.message);
    }
    if json {
        return Ok(format!("{}\n", encode_cli_json(&res)?));
    }
    let mut out = String::new();
    if let Some(record) = res.package.as_ref() {
        let _ = writeln!(out, "approved {} {}", record.id, record.revision);
        let _ = writeln!(out, "tree_sha256: {}", record.materialized_fingerprint);
    } else {
        let _ = writeln!(out, "{}", res.message);
    }
    Ok(out)
}

pub(super) async fn run_reject(
    service: &Arc<PackageService>,
    staged_id: String,
    json: bool,
) -> Result<String> {
    ensure!(!staged_id.trim().is_empty(), "staged_id must not be empty");
    let res = submit_ctl_command(
        service,
        PackageCommand::RejectStaged {
            request_id: next_request_id("reject-staged"),
            staged_id,
        },
    )
    .await?;
    if !res.success {
        bail!("reject failed: {}", res.message);
    }
    if json {
        return Ok(format!("{}\n", encode_cli_json(&res)?));
    }
    Ok(format!("{}\n", res.message))
}

pub(super) async fn run_verify(service: &Arc<PackageService>, json: bool) -> Result<String> {
    let res = submit_ctl_command(
        service,
        PackageCommand::Verify {
            request_id: next_request_id("verify"),
        },
    )
    .await?;
    if !res.success {
        bail!("verify failed: {}", res.message);
    }
    let lock = service.lock_doc()?;
    if json {
        return Ok(format!(
            "{}\n",
            encode_cli_json(&json!({
                "verified": true,
                "message": res.message,
                "lock": lock,
            }))?
        ));
    }
    Ok(format!(
        "verified {} locked package(s) (q.lock generation {})\n",
        lock.packages.len(),
        lock.generation
    ))
}

pub(super) async fn run_sync_locked(
    service: &Arc<PackageService>,
    lock_file: Option<&Path>,
    json: bool,
) -> Result<String> {
    let lock_doc = match lock_file {
        Some(path) => {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("read q.lock file `{}`", path.display()))?;
            let parsed: PackageLockDoc = serde_json::from_str(&raw)
                .with_context(|| format!("parse q.lock JSON `{}`", path.display()))?;
            Some(parsed)
        }
        None => None,
    };
    let res = submit_ctl_command(
        service,
        PackageCommand::SyncLocked {
            request_id: next_request_id("sync-locked"),
            lock_doc,
        },
    )
    .await?;
    if !res.success {
        bail!("sync --locked failed: {}", res.message);
    }
    if json {
        return Ok(format!("{}\n", encode_cli_json(&res)?));
    }
    Ok(format!("{}\n", res.message))
}

fn render_tap_add_outcome(meta: &TapMetaDoc) -> String {
    let mut out = String::new();
    if meta.pending_tofu || !meta.trusted {
        let _ = writeln!(out, "TOFU verification required for tap `{}`", meta.alias);
        let _ = writeln!(out, "url: {}", meta.url);
        let _ = writeln!(out, "root_fingerprint: {}", meta.root_fingerprint);
        let _ = writeln!(
            out,
            "namespace_scope: `{}/<pkg>` (unqualified names stay reserved for `alan-official`)",
            meta.alias
        );
        let _ = writeln!(
            out,
            "confirm with: alan q tap add {} {} --confirm-fingerprint {}",
            meta.alias, meta.url, meta.root_fingerprint
        );
        let _ = writeln!(
            out,
            "         or:  alan q tap trust {} {}",
            meta.alias, meta.root_fingerprint
        );
    } else {
        let _ = writeln!(out, "trusted tap `{}` ({})", meta.alias, meta.url);
        let _ = writeln!(out, "root_fingerprint: {}", meta.root_fingerprint);
        let _ = writeln!(
            out,
            "namespace_scope: `{}/<pkg>` (tuf targets v{})",
            meta.alias, meta.targets_version
        );
    }
    out
}

fn render_tap_list(service: &Arc<PackageService>, taps: &[TapMetaDoc]) -> String {
    if taps.is_empty() {
        return "no taps registered\n".to_string();
    }
    let mut out = String::new();
    for tap in taps {
        let tier = if tap.official {
            "official"
        } else {
            "community"
        };
        let trust = if tap.trusted {
            "trusted"
        } else {
            "pending_tofu"
        };
        let pkg_count = service
            .tap_status(&tap.alias)
            .map(|st| st.package_count)
            .unwrap_or(0);
        let _ = writeln!(
            out,
            "{} [{tier}] trust={trust} packages={pkg_count} url={} fingerprint={}",
            tap.alias, tap.url, tap.root_fingerprint
        );
    }
    out
}

fn render_search_hits(hits: &[TapSearchHit]) -> String {
    if hits.is_empty() {
        return "no matching packages found in trusted taps\n".to_string();
    }
    let mut out = String::new();
    for hit in hits {
        let facets = if hit.facets.is_empty() {
            "none".to_string()
        } else {
            hit.facets.join(",")
        };
        let status = if hit.installed { " [installed]" } else { "" };
        let desc = hit
            .description
            .as_deref()
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{} v{} (tap={} facets={facets}){status}{desc}",
            hit.package_ref, hit.version, hit.tap
        );
    }
    out
}

fn render_upgrade_outcome(res: &PackageCommandResult) -> String {
    if res.action == "upgrade_held"
        && let Some(review) = res.staged_review.as_ref()
    {
        return render_staged_review(review, true);
    }
    let mut out = String::new();
    if let Some(record) = res.package.as_ref() {
        let _ = writeln!(out, "upgraded {} {}", record.id, record.revision);
        let _ = writeln!(out, "tree_sha256: {}", record.materialized_fingerprint);
    } else {
        let _ = writeln!(out, "{}", res.message);
    }
    if let Some(diff) = res.capability_diff.as_ref() {
        render_capability_diff(&mut out, diff);
    }
    render_manual_diffs(&mut out, &res.manual_diffs);
    render_pinning_notes(&mut out, &res.pinning_notes);
    out
}

pub(super) fn render_staged_review(review: &StagedPackageReview, held_upgrade: bool) -> String {
    let mut out = String::new();
    let header = if held_upgrade {
        "UPGRADE HELD (capability expansion requires explicit approval)"
    } else if review.kind == StagedReviewKind::Upgrade {
        "staged upgrade review (not committed)"
    } else {
        "staged package review (not committed)"
    };
    let _ = writeln!(out, "{header}");
    let _ = writeln!(out, "staged_id: {}", review.staged_id);
    let _ = writeln!(out, "package_id: {}", review.package_id);
    if let Some(pref) = review.package_ref.as_deref() {
        let _ = writeln!(out, "package_ref: {pref}");
    }
    if let Some(tap) = review.tap.as_deref() {
        let _ = writeln!(out, "tap: {tap}");
    }
    if let Some(ver) = review.version.as_deref() {
        let _ = writeln!(out, "version: {ver}");
    }
    let _ = writeln!(out, "tree_sha256: {}", review.tree_sha256);
    render_capability_bill(&mut out, &review.capability_bill);
    if let Some(diff) = review.capability_diff.as_ref() {
        render_capability_diff(&mut out, diff);
    }
    render_manual_diffs(&mut out, &review.manual_diffs);
    render_pinning_notes(&mut out, &review.pinning_notes);
    let _ = writeln!(
        out,
        "approve: alan q approve {} --expected-tree-sha256 {}",
        review.staged_id, review.tree_sha256
    );
    let _ = writeln!(out, "reject:  alan q reject {}", review.staged_id);
    out
}

fn render_capability_bill(out: &mut String, bill: &PackageCapabilityBill) {
    let _ = writeln!(out, "capability_bill:");
    let facets = if bill.facet_tags.is_empty() {
        "none".to_string()
    } else {
        bill.facet_tags.join(", ")
    };
    let _ = writeln!(out, "  facets: {facets}");
    let _ = writeln!(out, "  requested_access: {}", bill.requested_access);
    let _ = writeln!(out, "  allow_network: {}", bill.allow_network);
    if !bill.network_domains.is_empty() {
        let _ = writeln!(
            out,
            "  network_domains: {}",
            bill.network_domains.join(", ")
        );
    }
    if !bill.command_paths.is_empty() {
        let _ = writeln!(out, "  commands: {}", bill.command_paths.join(", "));
    }
    if !bill.mount_paths.is_empty() {
        let _ = writeln!(out, "  mounts: {}", bill.mount_paths.join(", "));
    }
    if !bill.manual_paths.is_empty() {
        let _ = writeln!(out, "  manuals: {}", bill.manual_paths.join(", "));
    }
    if !bill.required_secrets.is_empty() {
        let secrets = bill
            .required_secrets
            .iter()
            .map(|s| {
                let kind = match s.kind {
                    RequiredSecretKind::Secret => "secret",
                    RequiredSecretKind::Adc => "adc",
                };
                format!("{} (env={}, kind={kind})", s.credential_id, s.env)
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  required_secrets: {secrets}");
    }
    if !bill.risk_flags.is_empty() {
        let flags = bill
            .risk_flags
            .iter()
            .map(|f| f.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  risk_flags: {flags}");
    }
}

fn render_capability_diff(out: &mut String, diff: &CapabilityDiff) {
    let _ = writeln!(
        out,
        "permission_diff: expands_authority={}",
        diff.expands_authority
    );
    for reason in &diff.expansion_reasons {
        let _ = writeln!(out, "  + {reason}");
    }
    if !diff.removed_network_domains.is_empty() {
        let _ = writeln!(
            out,
            "  - removed_domains: {}",
            diff.removed_network_domains.join(", ")
        );
    }
    if !diff.removed_commands.is_empty() {
        let _ = writeln!(
            out,
            "  - removed_commands: {}",
            diff.removed_commands.join(", ")
        );
    }
    if !diff.removed_mounts.is_empty() {
        let _ = writeln!(
            out,
            "  - removed_mounts: {}",
            diff.removed_mounts.join(", ")
        );
    }
}

fn render_manual_diffs(out: &mut String, diffs: &[ManualFileDiff]) {
    if diffs.is_empty() {
        return;
    }
    let _ = writeln!(out, "manual_diffs ({} file(s)):", diffs.len());
    for diff in diffs {
        let _ = writeln!(
            out,
            "  [{}] {} (+{}/-{})",
            diff.status, diff.path, diff.added_lines, diff.removed_lines
        );
        for line in diff.unified_diff.lines() {
            let _ = writeln!(out, "    {line}");
        }
    }
}

fn render_pinning_notes(out: &mut String, notes: &[RunnerPinningNote]) {
    for note in notes {
        let _ = writeln!(
            out,
            "warning[runner_pinning {}]: {}",
            note.target_id, note.warning
        );
    }
}
