//! Root-only [`PackageControlAuthority`] adapter bridging Root Agent virtual tools
//! (`search_packages`, `stage_package`) to [`PackageService`] with human-gated Yield confirmation.

use std::sync::Arc;

use alan_agent_engine::runtime::package_control::{
    ApprovedStagedPackage, PackageControlAuthority, PackageSearchHitSummary, StagedPackageYieldInfo,
};
use async_trait::async_trait;

use crate::{PackageCommand, PackageService, RootBindingMode, StagedRequester, StagedReviewKind};

/// Builds a Root-only [`PackageControlAuthority`] backed by `packages`.
pub(crate) fn for_root(packages: Arc<PackageService>) -> Arc<dyn PackageControlAuthority> {
    Arc::new(ProcessPackageControl { packages })
}

struct ProcessPackageControl {
    packages: Arc<PackageService>,
}

#[async_trait]
impl PackageControlAuthority for ProcessPackageControl {
    async fn search_packages(
        &self,
        query: &str,
        tap: Option<&str>,
    ) -> Result<Vec<PackageSearchHitSummary>, String> {
        let packages = Arc::clone(&self.packages);
        let query = query.to_string();
        let tap = tap.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            let hits = packages
                .search_taps(&query, tap.as_deref())
                .map_err(|err| err.to_string())?;
            Ok(hits
                .into_iter()
                .map(|hit| PackageSearchHitSummary {
                    tap: hit.tap,
                    official: hit.official,
                    id: hit.id,
                    package_ref: hit.package_ref,
                    installed_id: hit.installed_id,
                    version: hit.version,
                    description: hit.description,
                    facets: hit.facets,
                    network_domains: hit.network_domains,
                    tree_sha256: hit.tree_sha256,
                    attestation: hit
                        .attestation
                        .and_then(|att| serde_json::to_value(att).ok()),
                    installed: hit.installed,
                })
                .collect())
        })
        .await
        .map_err(|err| format!("package search worker failed: {err}"))?
    }

    async fn stage_remote_package(
        &self,
        package_ref: &str,
        requested_by: &str,
    ) -> Result<StagedPackageYieldInfo, String> {
        let packages = Arc::clone(&self.packages);
        let package_ref = package_ref.to_string();
        let requester = if requested_by.eq_ignore_ascii_case("operator") {
            StagedRequester::Operator
        } else {
            StagedRequester::Agent
        };
        tokio::task::spawn_blocking(move || {
            let req_id = format!("agent-stage-{}", uuid::Uuid::new_v4().simple());
            let result = packages
                .execute(PackageCommand::StageRemote {
                    request_id: req_id,
                    package_ref,
                    requested_by: requester,
                })
                .map_err(|err| err.to_string())?;
            if !result.success {
                return Err(result.message);
            }
            let review = result
                .staged_review
                .ok_or_else(|| "staging did not produce a review payload".to_string())?;
            let capability_bill = serde_json::to_value(&review.capability_bill)
                .map_err(|err| format!("serialize capability_bill: {err}"))?;
            let capability_diff = review
                .capability_diff
                .as_ref()
                .map(|diff| {
                    serde_json::to_value(diff)
                        .map_err(|err| format!("serialize capability_diff: {err}"))
                })
                .transpose()?;
            let manual_diffs = review
                .manual_diffs
                .iter()
                .map(|diff| {
                    serde_json::to_value(diff)
                        .map_err(|err| format!("serialize manual_diff: {err}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let risk_flags = review
                .capability_bill
                .risk_flags
                .iter()
                .map(|flag| flag.as_str().to_string())
                .collect();
            Ok(StagedPackageYieldInfo {
                staged_id: review.staged_id,
                package_id: review.package_id,
                package_ref: review.package_ref,
                tap: review.tap,
                version: review.version,
                tree_sha256: review.tree_sha256,
                is_upgrade: review.kind == StagedReviewKind::Upgrade,
                capability_bill,
                capability_diff,
                manual_diffs,
                risk_flags,
            })
        })
        .await
        .map_err(|err| format!("package stage worker failed: {err}"))?
    }

    async fn approve_staged(
        &self,
        staged_id: &str,
        expected_tree_sha256: Option<&str>,
    ) -> Result<ApprovedStagedPackage, String> {
        let packages = Arc::clone(&self.packages);
        let staged_id = staged_id.to_string();
        let expected_tree_sha256 = expected_tree_sha256.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            let req_id = format!("agent-approve-{}", uuid::Uuid::new_v4().simple());
            let result = packages
                .execute(PackageCommand::ApproveStaged {
                    request_id: req_id,
                    staged_id: staged_id.clone(),
                    expected_tree_sha256,
                })
                .map_err(|err| err.to_string())?;
            if !result.success {
                return Err(result.message);
            }
            let record = result.package.ok_or_else(|| {
                "approved staged commit did not return a package record".to_string()
            })?;
            let binding_mode = packages
                .root_binding(&record.id)
                .ok()
                .flatten()
                .map(|b| b.mode)
                .unwrap_or(RootBindingMode::Catalog)
                .as_str()
                .to_string();
            Ok(ApprovedStagedPackage {
                staged_id,
                package_id: record.id,
                package_ref: record.package_ref,
                tap: record.tap,
                version: record.manifest_version,
                tree_sha256: record.materialized_fingerprint,
                binding_mode,
            })
        })
        .await
        .map_err(|err| format!("package approve worker failed: {err}"))?
    }

    async fn reject_staged(&self, staged_id: &str) -> Result<(), String> {
        let packages = Arc::clone(&self.packages);
        let staged_id = staged_id.to_string();
        tokio::task::spawn_blocking(move || {
            let req_id = format!("agent-reject-{}", uuid::Uuid::new_v4().simple());
            let result = packages
                .execute(PackageCommand::RejectStaged {
                    request_id: req_id,
                    staged_id,
                })
                .map_err(|err| err.to_string())?;
            if !result.success {
                return Err(result.message);
            }
            Ok(())
        })
        .await
        .map_err(|err| format!("package reject worker failed: {err}"))?
    }
}
