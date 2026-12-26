#![allow(clippy::unwrap_used, reason = "unit test fixtures fail fast")]

use super::*;
use crate::cli::update::archive::sha256_bytes;
use crate::cli::update::passive_check::{
    LastCheckCache, evaluate_cache_for_notice_with_provenance, passive_check_cache_path,
};
use chrono::{Duration, Utc};

fn sample_receipt(
    version: &str,
    channel: &str,
    commit: Option<&str>,
    binary_sha256: Option<&str>,
) -> InstallReceipt {
    InstallReceipt {
        schema_version: 1,
        version: version.to_string(),
        channel: channel.to_string(),
        tag: Some(if channel == "beta" {
            "beta".to_string()
        } else {
            format!("v{version}")
        }),
        commit: commit.map(ToString::to_string),
        archive_sha256: Some("a".repeat(64)),
        binary_sha256: binary_sha256.map(ToString::to_string),
        app_bundle_path: None,
        cli_path: Some("/tmp/bin/alan".to_string()),
        installed_at_rfc3339: Some("2026-12-26T12:00:00Z".to_string()),
    }
}

#[test]
fn commits_match_supports_short_and_full_hex_prefixes_only() {
    assert!(commits_match(
        "c33f4bb",
        "c33f4bb86d0a1b2c3d4e5f60718293a4b5c6d7e8"
    ));
    assert!(commits_match(
        "C33F4BB86D0A1B2C3D4E5F60718293A4B5C6D7E8",
        "c33f4bb"
    ));
    assert!(commits_match("c33f4bb", "c33f4bb"));
    assert!(!commits_match("c33f4bb", "deadbee"));
    assert!(!commits_match("c33f4b", "c33f4bb"));
    assert!(!commits_match("nothex!", "nothex!"));
}

#[test]
fn receipt_persistence_matches_by_commit_and_recovers_legacy_receipt_by_sha256() {
    let temp = tempfile::tempdir().unwrap();
    let store = SystemStorePaths::from_data_dir(temp.path()).unwrap();
    let exe_sha = sha256_bytes(b"running-alan-binary");

    // 1. Modern receipt with commit matches short/full SHA and rejects mismatched commit.
    let modern = sample_receipt(
        "0.1.15-beta.20261226.400",
        "beta",
        Some("c33f4bb"),
        Some(&exe_sha),
    );
    write_install_receipt(&store, &modern).unwrap();
    let (matched, ch) = read_matching_receipt_with_hash_in(&store, "0.1.15", "c33f4bb86", || {
        panic!("commit match should not hash exe")
    })
    .unwrap();
    assert_eq!(matched.version, "0.1.15-beta.20261226.400");
    assert_eq!(ch, ReleaseChannel::Beta);

    // Explicit mismatched commit fails even if binary_sha256 would match.
    assert!(
        read_matching_receipt_with_hash_in(&store, "0.1.15", "deadbee", || Some(exe_sha.clone()))
            .is_none()
    );

    // Base SemVer mismatch rejects stale receipt from another release line.
    assert!(
        read_matching_receipt_with_hash_in(&store, "0.1.16", "c33f4bb", || Some(exe_sha.clone()))
            .is_none()
    );

    // 2. Legacy receipt omitting `commit` recovers provenance via running exe SHA-256.
    let legacy = sample_receipt("0.1.15-beta.20261226.400", "beta", None, Some(&exe_sha));
    write_install_receipt(&store, &legacy).unwrap();
    let (recovered, ch) =
        read_matching_receipt_with_hash_in(&store, "0.1.15", "c33f4bb", || Some(exe_sha.clone()))
            .unwrap();
    assert_eq!(recovered.version, "0.1.15-beta.20261226.400");
    assert_eq!(ch, ReleaseChannel::Beta);

    // Legacy receipt with stale binary hash is rejected.
    let other_sha = sha256_bytes(b"different-binary");
    assert!(
        read_matching_receipt_with_hash_in(&store, "0.1.15", "c33f4bb", || Some(other_sha))
            .is_none()
    );

    // Symlink receipt is refused on both read and write.
    #[cfg(unix)]
    {
        let receipt_path = install_receipt_path(&store).unwrap();
        let victim = temp.path().join("victim.json");
        std::fs::write(&victim, b"keep").unwrap();
        std::fs::remove_file(&receipt_path).unwrap();
        std::os::unix::fs::symlink(&victim, &receipt_path).unwrap();
        assert!(
            read_matching_receipt_with_hash_in(&store, "0.1.15", "c33f4bb", || Some(exe_sha))
                .is_none()
        );
        assert!(write_install_receipt(&store, &modern).is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    }
}

#[test]
fn evaluate_update_decision_handles_channel_neutral_beta_promote_and_rollback_matrix() {
    // 1. Channel-neutral beta on same commit -> up_to_date (prevents infinite beta update loop).
    let same_beta = evaluate_update_decision(
        "0.1.15",
        "c33f4bb",
        ReleaseChannel::Stable,
        Some(ReleaseChannel::Beta),
        Some(("0.1.15-beta.20261226.400", ReleaseChannel::Beta)),
        "0.1.15-beta.20261226.400",
        ReleaseChannel::Beta,
        Some("c33f4bb"),
        false,
        None,
    )
    .unwrap();
    assert!(same_beta.is_same);
    assert!(same_beta.same_commit_build);
    assert!(!same_beta.is_newer);
    assert!(!same_beta.is_channel_switch);

    // 2. Beta -> promoted Stable on exact same commit -> up_to_date (zero redundant download).
    let promoted = evaluate_update_decision(
        "0.1.15",
        "c33f4bb",
        ReleaseChannel::Stable,
        Some(ReleaseChannel::Stable),
        Some(("0.1.15-beta.20261226.400", ReleaseChannel::Beta)),
        "0.1.15",
        ReleaseChannel::Stable,
        Some("c33f4bb86d0a1b2c3d4e5f60718293a4b5c6d7e8"),
        false,
        Some(ReleaseChannel::Stable),
    )
    .unwrap();
    assert!(promoted.is_same);
    assert!(promoted.same_commit_build);
    assert!(!promoted.is_newer);
    assert!(!promoted.is_channel_switch);

    // 3. Channel-neutral beta WITHOUT receipt (legacy updater path) sees newer rolling beta.
    let newer_beta_no_receipt = evaluate_update_decision(
        "0.1.15",
        "c33f4bb",
        ReleaseChannel::Stable,
        Some(ReleaseChannel::Beta),
        None,
        "0.1.15-beta.20261226.401",
        ReleaseChannel::Beta,
        Some("def5678"),
        false,
        None,
    )
    .unwrap();
    assert!(newer_beta_no_receipt.is_newer);
    assert!(!newer_beta_no_receipt.is_older);
    assert!(!newer_beta_no_receipt.same_commit_build);

    // 4. Beta with receipt switching back to older Stable (0.1.14 < 0.1.15) -> channel switch allowed.
    let back_to_older_stable = evaluate_update_decision(
        "0.1.15",
        "c33f4bb",
        ReleaseChannel::Stable,
        Some(ReleaseChannel::Stable),
        Some(("0.1.15-beta.20261226.400", ReleaseChannel::Beta)),
        "0.1.14",
        ReleaseChannel::Stable,
        Some("1111111"),
        false,
        None,
    )
    .unwrap();
    assert!(back_to_older_stable.is_older);
    assert!(back_to_older_stable.is_channel_switch);
    assert_eq!(
        back_to_older_stable.effective_current_channel,
        ReleaseChannel::Beta
    );

    // 5. Passive cache respects provenance for both promoted same-commit and older-stable switch.
    let temp = tempfile::tempdir().unwrap();
    let store = SystemStorePaths::from_data_dir(temp.path()).unwrap();
    let cache_path = passive_check_cache_path(&store).unwrap();
    std::fs::create_dir_all(cache_path.parent().unwrap()).unwrap();
    let now = Utc::now();

    let promoted_cache = LastCheckCache {
        checked_at_rfc3339: (now - Duration::minutes(5)).to_rfc3339(),
        channel: "stable".to_string(),
        latest_version: "0.1.15".to_string(),
        tag: "v0.1.15".to_string(),
        commit: Some("c33f4bb".to_string()),
        release_url: None,
    };
    std::fs::write(&cache_path, serde_json::to_vec(&promoted_cache).unwrap()).unwrap();
    let (notice, refresh) = evaluate_cache_for_notice_with_provenance(
        &cache_path,
        "0.1.15",
        "c33f4bb",
        ReleaseChannel::Stable,
        Some(ReleaseChannel::Stable),
        Some(("0.1.15-beta.20261226.400", ReleaseChannel::Beta)),
        ReleaseChannel::Stable,
        now,
    );
    assert_eq!(notice, None);
    assert!(!refresh);

    let older_stable_cache = LastCheckCache {
        checked_at_rfc3339: (now - Duration::minutes(5)).to_rfc3339(),
        channel: "stable".to_string(),
        latest_version: "0.1.14".to_string(),
        tag: "v0.1.14".to_string(),
        commit: Some("1111111".to_string()),
        release_url: None,
    };
    std::fs::write(
        &cache_path,
        serde_json::to_vec(&older_stable_cache).unwrap(),
    )
    .unwrap();
    let (notice, refresh) = evaluate_cache_for_notice_with_provenance(
        &cache_path,
        "0.1.15",
        "c33f4bb",
        ReleaseChannel::Stable,
        Some(ReleaseChannel::Stable),
        Some(("0.1.15-beta.20261226.400", ReleaseChannel::Beta)),
        ReleaseChannel::Stable,
        now,
    );
    assert_eq!(
        notice.as_deref(),
        Some("Channel switch pending (stable: v0.1.14) — run 'alan update'")
    );
    assert!(!refresh);
}
