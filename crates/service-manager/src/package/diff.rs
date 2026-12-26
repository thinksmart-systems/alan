//! Deterministic Capability Bill derivation and Upgrade Permission-Diff engine (ADR-0074 Phase 2).
//!
//! Compares `old_bill` vs `new_bill` on every package upgrade so identical or narrower
//! capabilities commit smoothly while ANY capability expansion fails closed until
//! explicit human re-approval.

use std::collections::BTreeSet;

use alan_agent_engine::tools::ToolCapability;
use serde::{Deserialize, Serialize};

use super::types::{PackageFacets, PackageRiskFlag};
use super::wire_docs::{PackageCapabilityBill, RequiredSecretBill};

/// Deterministic capability comparison between an installed package revision and a candidate upgrade.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityDiff {
    /// True if ANY security-relevant capability expanded (must hold activation for human review).
    pub expands_authority: bool,
    /// Concise human-readable reasons explaining every capability expansion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expansion_reasons: Vec<String>,
    /// Newly added facet tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_facets: Vec<String>,
    /// Removed facet tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_facets: Vec<String>,
    /// Newly added `/bin/<cmd>` entrypoints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_commands: Vec<String>,
    /// Removed `/bin/<cmd>` entrypoints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_commands: Vec<String>,
    /// Newly added `/mnt/<id>` or `/mnt/mcp/<id>` service mounts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_mounts: Vec<String>,
    /// Removed service mounts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_mounts: Vec<String>,
    /// Newly added outbound network domains.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_network_domains: Vec<String>,
    /// Removed outbound network domains.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_network_domains: Vec<String>,
    /// True when `allow_network` widened from `false` to `true`.
    #[serde(default)]
    pub network_enabled: bool,
    /// True when a network-enabled target dropped its `network_domains` allowlist (restricted -> unrestricted).
    #[serde(default)]
    pub network_unrestricted: bool,
    /// Newly required Host Store credentials.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_secrets: Vec<RequiredSecretBill>,
    /// No-longer-required Host Store credentials.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_secrets: Vec<RequiredSecretBill>,
    /// True when `requested_access` escalated (e.g. `none -> read_only|read_write` or `read_only -> read_write`).
    #[serde(default)]
    pub access_escalated: bool,
    /// Previous `requested_access` tier when access changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_requested_access: Option<String>,
    /// New `requested_access` tier when access changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_requested_access: Option<String>,
    /// Newly introduced non-dismissible risk flags (for example `unpinned_runner`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_risk_flags: Vec<PackageRiskFlag>,
    /// Risk flags eliminated by the upgrade.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_risk_flags: Vec<PackageRiskFlag>,
}

/// Returns sorted mount/command paths that enable outbound networking without a `network_domains`
/// allowlist (meaning runtime confinement permits unrestricted outbound egress).
pub fn unrestricted_network_targets_for_facets(facets: &PackageFacets) -> Vec<String> {
    let mut targets = BTreeSet::new();
    for cmd in &facets.commands {
        if cmd.allow_network && cmd.network_domains.is_empty() {
            targets.insert(format!("/bin/{}", cmd.name));
        }
    }
    for svc in &facets.services {
        if svc.allow_network && svc.network_domains.is_empty() {
            targets.insert(svc.mount_path());
        }
    }
    targets.into_iter().collect()
}

/// Derives the conservative `requested_access` tier (`"none"`, `"read_only"`, or `"read_write"`)
/// for a package's [`PackageFacets`].
pub fn requested_access_for_facets(facets: &PackageFacets) -> &'static str {
    if !facets.has_commands() && !facets.has_services() {
        return "none";
    }
    let needs_write = facets.commands.iter().any(|cmd| {
        matches!(
            cmd.capability,
            ToolCapability::Write | ToolCapability::Network | ToolCapability::Unknown
        )
    }) || facets.services.iter().any(|svc| {
        matches!(
            svc.capability,
            ToolCapability::Write | ToolCapability::Network | ToolCapability::Unknown
        )
    });
    if needs_write {
        "read_write"
    } else {
        "read_only"
    }
}

fn access_rank(tier: &str) -> u8 {
    match tier {
        "none" => 0,
        "read_only" => 1,
        "read_write" => 2,
        _ => 2,
    }
}

fn is_runtime_facet_tag(tag: &str) -> bool {
    tag != "manuals"
}

/// Computes the deterministic [`CapabilityDiff`] between `old` and `new` capability bills.
pub fn compute_capability_diff(
    old: &PackageCapabilityBill,
    new: &PackageCapabilityBill,
) -> CapabilityDiff {
    let old_facets: BTreeSet<&str> = old.facet_tags.iter().map(String::as_str).collect();
    let new_facets: BTreeSet<&str> = new.facet_tags.iter().map(String::as_str).collect();
    let added_facets: Vec<String> = new_facets
        .difference(&old_facets)
        .map(|s| (*s).to_string())
        .collect();
    let removed_facets: Vec<String> = old_facets
        .difference(&new_facets)
        .map(|s| (*s).to_string())
        .collect();

    let old_cmds: BTreeSet<&str> = old.command_paths.iter().map(String::as_str).collect();
    let new_cmds: BTreeSet<&str> = new.command_paths.iter().map(String::as_str).collect();
    let added_commands: Vec<String> = new_cmds
        .difference(&old_cmds)
        .map(|s| (*s).to_string())
        .collect();
    let removed_commands: Vec<String> = old_cmds
        .difference(&new_cmds)
        .map(|s| (*s).to_string())
        .collect();

    let old_mounts: BTreeSet<&str> = old.mount_paths.iter().map(String::as_str).collect();
    let new_mounts: BTreeSet<&str> = new.mount_paths.iter().map(String::as_str).collect();
    let added_mounts: Vec<String> = new_mounts
        .difference(&old_mounts)
        .map(|s| (*s).to_string())
        .collect();
    let removed_mounts: Vec<String> = old_mounts
        .difference(&new_mounts)
        .map(|s| (*s).to_string())
        .collect();

    let old_domains: BTreeSet<&str> = old.network_domains.iter().map(String::as_str).collect();
    let new_domains: BTreeSet<&str> = new.network_domains.iter().map(String::as_str).collect();
    let added_network_domains: Vec<String> = new_domains
        .difference(&old_domains)
        .map(|s| (*s).to_string())
        .collect();
    let removed_network_domains: Vec<String> = old_domains
        .difference(&new_domains)
        .map(|s| (*s).to_string())
        .collect();

    let old_secrets: BTreeSet<&RequiredSecretBill> = old.required_secrets.iter().collect();
    let new_secrets: BTreeSet<&RequiredSecretBill> = new.required_secrets.iter().collect();
    let added_secrets: Vec<RequiredSecretBill> = new_secrets
        .difference(&old_secrets)
        .map(|s| (*s).clone())
        .collect();
    let removed_secrets: Vec<RequiredSecretBill> = old_secrets
        .difference(&new_secrets)
        .map(|s| (*s).clone())
        .collect();

    let old_risks: BTreeSet<PackageRiskFlag> = old.risk_flags.iter().copied().collect();
    let new_risks: BTreeSet<PackageRiskFlag> = new.risk_flags.iter().copied().collect();
    let added_risk_flags: Vec<PackageRiskFlag> =
        new_risks.difference(&old_risks).copied().collect();
    let removed_risk_flags: Vec<PackageRiskFlag> =
        old_risks.difference(&new_risks).copied().collect();

    let old_unrestricted: BTreeSet<&str> = old
        .unrestricted_network_targets
        .iter()
        .map(String::as_str)
        .collect();
    let new_unrestricted: BTreeSet<&str> = new
        .unrestricted_network_targets
        .iter()
        .map(String::as_str)
        .collect();
    let added_unrestricted: Vec<String> = new_unrestricted
        .difference(&old_unrestricted)
        .map(|s| (*s).to_string())
        .collect();
    let legacy_dropped_allowlist = old.unrestricted_network_targets.is_empty()
        && new.unrestricted_network_targets.is_empty()
        && old.allow_network
        && new.allow_network
        && !old.network_domains.is_empty()
        && new.network_domains.is_empty();
    let network_unrestricted = !added_unrestricted.is_empty() || legacy_dropped_allowlist;

    let network_enabled = !old.allow_network && new.allow_network;
    let old_access = old.requested_access.as_str();
    let new_access = new.requested_access.as_str();
    let access_escalated = access_rank(new_access) > access_rank(old_access);
    let (old_requested_access, new_requested_access) = if old_access != new_access {
        (Some(old_access.to_string()), Some(new_access.to_string()))
    } else {
        (None, None)
    };

    let mut reasons = Vec::new();
    let added_runtime_facets: Vec<&str> = added_facets
        .iter()
        .map(String::as_str)
        .filter(|tag| is_runtime_facet_tag(tag))
        .collect();
    if !added_runtime_facets.is_empty() {
        reasons.push(format!(
            "adds runtime facet(s): {}",
            added_runtime_facets.join(", ")
        ));
    }
    if !added_commands.is_empty() {
        reasons.push(format!("adds command(s): {}", added_commands.join(", ")));
    }
    if !added_mounts.is_empty() {
        reasons.push(format!(
            "adds service mount(s): {}",
            added_mounts.join(", ")
        ));
    }
    if network_enabled {
        reasons.push("enables outbound network access".to_string());
    }
    if !added_network_domains.is_empty() {
        reasons.push(format!(
            "adds outbound domain(s): {}",
            added_network_domains.join(", ")
        ));
    }
    if !added_unrestricted.is_empty() {
        reasons.push(format!(
            "removes outbound domain allowlist (unrestricted network): {}",
            added_unrestricted.join(", ")
        ));
    } else if legacy_dropped_allowlist {
        reasons.push("removes outbound domain allowlist (unrestricted network)".to_string());
    }
    if !added_secrets.is_empty() {
        let ids: Vec<&str> = added_secrets
            .iter()
            .map(|s| s.credential_id.as_str())
            .collect();
        reasons.push(format!("adds required credential(s): {}", ids.join(", ")));
    }
    if access_escalated {
        reasons.push(format!(
            "escalates requested access: {old_access} -> {new_access}"
        ));
    }
    if !added_risk_flags.is_empty() {
        let flags: Vec<&str> = added_risk_flags.iter().map(|f| f.as_str()).collect();
        reasons.push(format!("introduces risk flag(s): {}", flags.join(", ")));
    }

    CapabilityDiff {
        expands_authority: !reasons.is_empty(),
        expansion_reasons: reasons,
        added_facets,
        removed_facets,
        added_commands,
        removed_commands,
        added_mounts,
        removed_mounts,
        added_network_domains,
        removed_network_domains,
        network_enabled,
        network_unrestricted,
        added_secrets,
        removed_secrets,
        access_escalated,
        old_requested_access,
        new_requested_access,
        added_risk_flags,
        removed_risk_flags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_domain_allowlist_from_network_enabled_bill_expands_authority() {
        // 1. Legacy bill without `unrestricted_network_targets`: restricted -> unrestricted is expansion.
        let old = PackageCapabilityBill {
            allow_network: true,
            network_domains: vec!["api.example.com".to_string()],
            ..Default::default()
        };
        let new = PackageCapabilityBill {
            allow_network: true,
            network_domains: Vec::new(),
            ..Default::default()
        };
        let diff = compute_capability_diff(&old, &new);
        assert!(diff.expands_authority);
        assert!(diff.network_unrestricted);
        assert!(
            diff.expansion_reasons
                .iter()
                .any(|r| r.contains("unrestricted network")),
            "{:?}",
            diff.expansion_reasons
        );

        // 2. Narrowing (disabling network altogether) is NOT an expansion.
        let offline = PackageCapabilityBill {
            allow_network: false,
            network_domains: Vec::new(),
            ..Default::default()
        };
        let narrowed = compute_capability_diff(&old, &offline);
        assert!(!narrowed.expands_authority);
        assert!(!narrowed.network_unrestricted);

        // 3. Multi-service package: dropping allowlist on ONE service while another stays restricted
        //    still detects expansion via `unrestricted_network_targets`.
        let old_multi = PackageCapabilityBill {
            allow_network: true,
            network_domains: vec!["a.example".to_string(), "b.example".to_string()],
            unrestricted_network_targets: Vec::new(),
            ..Default::default()
        };
        let new_multi = PackageCapabilityBill {
            allow_network: true,
            network_domains: vec!["a.example".to_string()],
            unrestricted_network_targets: vec!["/mnt/mcp/svc-b".to_string()],
            ..Default::default()
        };
        let multi_diff = compute_capability_diff(&old_multi, &new_multi);
        assert!(multi_diff.expands_authority);
        assert!(multi_diff.network_unrestricted);
        assert!(
            multi_diff
                .expansion_reasons
                .iter()
                .any(|r| r.contains("/mnt/mcp/svc-b")),
            "{:?}",
            multi_diff.expansion_reasons
        );

        // 4. Keeping the same unrestricted target is NOT an expansion.
        let same_unrestricted = compute_capability_diff(&new_multi, &new_multi);
        assert!(!same_unrestricted.expands_authority);
        assert!(!same_unrestricted.network_unrestricted);
    }
}
