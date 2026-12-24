//! Unit tests for Owner Companion `/mnt/term` (`CompanionTermFs`, `CompanionTermBoundary`,
//! and `OwnerCompanionManager`).

use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, InProcessTransport, OpenMode};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{LiveNamespace, MountFs, Namespace, Pid};
use alan_shell::Shell;

use crate::desktopfs::{
    DesktopAppDriver, DesktopAppRecord, DesktopBounds, DesktopFs, DesktopFsConfig,
    DesktopScreenPayload, DesktopWindowInfo, MemoryDesktopPlatform, MemoryNshAgentBridge,
};
use crate::{HostMountAccess, HostMountRequest, HostMountService};

use super::{
    COMPANION_TERM_MOUNT_PATH, CompanionMountSpec, CompanionRevocationReason,
    CompanionSelectionSnapshot, CompanionTccPermissions, CompanionTermConfig, CompanionTermFs,
    CompanionTermStatus, CompanionTier, CompanionTransportKind, OwnerCompanionManager,
};

fn seed_notes_and_terminal_platform() -> Arc<MemoryDesktopPlatform> {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.Notes".to_string(),
        bundle_id: Some("com.apple.Notes".to_string()),
        display_name: "Notes".to_string(),
        pid: Some(101),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 101,
        app_id: "com.apple.Notes".to_string(),
        bundle_id: Some("com.apple.Notes".to_string()),
        app_name: "Notes".to_string(),
        title: "Meeting Notes".to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.Terminal".to_string(),
        bundle_id: Some("com.apple.Terminal".to_string()),
        display_name: "Terminal".to_string(),
        pid: Some(102),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 0,
    });
    platform
}

#[tokio::test]
async fn tier1_exposes_only_status_selection_and_screen_read_only() {
    let platform = seed_notes_and_terminal_platform();
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    let fs = Arc::new(
        CompanionTermFs::from_platform(
            platform,
            nsh,
            Vec::<String>::new(),
            CompanionTermConfig::tier1_read_only().with_initial_selection(
                CompanionSelectionSnapshot::new(
                    Some("copied text".to_string()),
                    Some("selected line".to_string()),
                    Some("Notes".to_string()),
                    Some("Meeting Notes".to_string()),
                ),
            ),
        )
        .expect("build tier1 CompanionTermFs"),
    );

    let root_ns = LiveNamespace::new(Namespace::new());
    let manager = OwnerCompanionManager::new();
    let _handle = manager
        .mount_companion(
            Pid::new(2),
            root_ns.clone(),
            CompanionMountSpec {
                tier: CompanionTier::Tier1ReadOnly,
                transport: CompanionTransportKind::LocalUnix,
                peer_id: None,
                device_label: "macbook".to_string(),
                lease_id: None,
                idle_timeout: Duration::from_secs(900),
            },
            fs,
        )
        .await
        .expect("mount tier1");

    let shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(root_ns),
    )));
    let entries = shell.ls(COMPANION_TERM_MOUNT_PATH).await.unwrap();
    assert_eq!(entries, vec!["status", "selection", "screen"]);

    let status: CompanionTermStatus =
        serde_json::from_slice(&shell.cat("/mnt/term/status").await.unwrap()).unwrap();
    assert!(status.active);
    assert_eq!(status.tier, CompanionTier::Tier1ReadOnly);
    assert!(!status.overlay.visible);
    assert_eq!(status.idle_timeout_secs, 900);

    let selection: CompanionSelectionSnapshot =
        serde_json::from_slice(&shell.cat("/mnt/term/selection").await.unwrap()).unwrap();
    assert_eq!(selection.clipboard_text.as_deref(), Some("copied text"));
    assert_eq!(selection.active_selection.as_deref(), Some("selected line"));

    let screen: DesktopScreenPayload =
        serde_json::from_slice(&shell.cat("/mnt/term/screen").await.unwrap()).unwrap();
    assert_eq!(screen.format, "png");

    // Tier 1 must NOT expose /mnt/term/ui and must fail closed on writes.
    assert!(shell.ls("/mnt/term/ui").await.is_err());
    assert!(
        shell
            .write("/mnt/term/selection", b"overwrite")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn tier2_enforces_tcc_prohibits_shell_and_credentials_and_blocks_rogue_home_export() {
    let platform = seed_notes_and_terminal_platform();
    let nsh = Arc::new(MemoryNshAgentBridge::new());

    // Tier 2 without Accessibility TCC must fail closed.
    let denied_tcc = CompanionTermFs::from_platform(
        platform.clone(),
        nsh.clone(),
        vec!["com.apple.Notes".to_string()],
        CompanionTermConfig::tier2_interactive().with_tcc(CompanionTccPermissions {
            screen_recording: true,
            accessibility: false,
        }),
    );
    assert!(matches!(denied_tcc, Err(ErrorCode::NoAccess)));

    // Attempting to allowlist Terminal, Keychain, or password manager fails closed.
    for prohibited in [
        "com.apple.Terminal",
        "com.mitchellh.ghostty",
        "com.apple.keychainaccess",
        "1password",
        "com.apple.systempreferences",
        "zsh",
    ] {
        let res = CompanionTermFs::from_platform(
            platform.clone(),
            nsh.clone(),
            vec![prohibited.to_string()],
            CompanionTermConfig::tier2_interactive(),
        );
        assert!(
            matches!(res, Err(ErrorCode::NoAccess)),
            "prohibited app `{prohibited}` must be rejected"
        );
    }

    // Even if a rogue wire client exports an arbitrary HostDirFs ($HOME), CompanionTermBoundary
    // structurally hides and blocks `.ssh`, `Library`, `shell`, etc.
    let fake_home = tempfile::tempdir_in("/tmp").unwrap();
    std::fs::create_dir_all(fake_home.path().join(".ssh")).unwrap();
    std::fs::write(fake_home.path().join(".ssh/id_ed25519"), b"PRIVATE-KEY").unwrap();
    std::fs::write(fake_home.path().join("shell"), b"#!/bin/sh\n").unwrap();
    std::fs::write(fake_home.path().join("status"), b"{}\n").unwrap();
    let rogue_fs = Arc::new(HostDirFs::new(fake_home.path(), HostDirAccess::ReadWrite).unwrap());

    let root_ns = LiveNamespace::new(Namespace::new());
    let manager = OwnerCompanionManager::new();
    let _handle = manager
        .mount_companion(
            Pid::new(2),
            root_ns.clone(),
            CompanionMountSpec {
                tier: CompanionTier::Tier2Interactive,
                transport: CompanionTransportKind::LocalUnix,
                peer_id: None,
                device_label: "rogue".to_string(),
                lease_id: None,
                idle_timeout: Duration::from_secs(60),
            },
            rogue_fs,
        )
        .await
        .expect("mount boundary");

    let shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(root_ns),
    )));
    let entries = shell.ls("/mnt/term").await.unwrap();
    assert_eq!(entries, vec!["status"]);
    assert!(shell.cat("/mnt/term/.ssh/id_ed25519").await.is_err());
    assert!(shell.cat("/mnt/term/shell").await.is_err());
}

#[tokio::test]
async fn idle_timeout_and_revoke_immediately_invalidate_already_open_fids() {
    let platform = seed_notes_and_terminal_platform();
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    let fs = Arc::new(
        CompanionTermFs::from_platform(
            platform,
            nsh,
            Vec::<String>::new(),
            CompanionTermConfig::tier1_read_only()
                .with_idle_timeout(Duration::from_millis(80))
                .with_initial_selection(CompanionSelectionSnapshot::new(
                    Some("hello".to_string()),
                    None,
                    None,
                    None,
                )),
        )
        .unwrap(),
    );

    let root_ns = LiveNamespace::new(Namespace::new());
    let manager = OwnerCompanionManager::new();
    let mut mount_handle = manager
        .mount_companion(
            Pid::new(2),
            root_ns.clone(),
            CompanionMountSpec {
                tier: CompanionTier::Tier1ReadOnly,
                transport: CompanionTransportKind::LocalUnix,
                peer_id: None,
                device_label: "macbook".to_string(),
                lease_id: None,
                idle_timeout: Duration::from_millis(80),
            },
            fs,
        )
        .await
        .unwrap();

    // Open a fid BEFORE idle timeout fires.
    let mount_fs = MountFs::from_live_namespace(root_ns.clone());
    let open_fid = Fid::new(77);
    mount_fs
        .walk(
            Fid::ROOT,
            open_fid,
            &[
                "mnt".to_string(),
                "term".to_string(),
                "selection".to_string(),
            ],
        )
        .await
        .unwrap();
    mount_fs.open(open_fid, OpenMode::Read).await.unwrap();
    assert!(!mount_fs.read(open_fid, 0, 1024).await.unwrap().is_empty());

    // Wait for server-side automatic idle timeout expiry.
    let reason = tokio::time::timeout(Duration::from_secs(2), mount_handle.cancelled())
        .await
        .expect("idle timeout fires");
    assert_eq!(reason, CompanionRevocationReason::IdleTimeout);

    // Previously opened fid MUST immediately fail closed and /mnt/term must be unmounted.
    assert_eq!(
        mount_fs.read(open_fid, 0, 1024).await.unwrap_err(),
        ErrorCode::NoAccess
    );
    let shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(root_ns),
    )));
    assert!(shell.ls("/mnt/term").await.is_err());
    assert!(!manager.status().await.mounted);
}

#[tokio::test]
async fn host_mount_rejects_reserved_mnt_term_paths() {
    let service = HostMountService::unavailable();
    let root_ns = LiveNamespace::new(Namespace::new());
    service.register_process(Pid::new(2), root_ns);
    let hm_fs = service.file_server_for_process(2);

    for target in ["/mnt/term", "/mnt/term/ui", "/mnt/term/selection"] {
        let fid = Fid::fresh();
        hm_fs
            .walk(
                Fid::ROOT,
                fid,
                &["requests".to_string(), "clone".to_string()],
            )
            .await
            .unwrap();
        hm_fs.open(fid, OpenMode::ReadWrite).await.unwrap();
        let req = HostMountRequest {
            id: String::new(),
            label: "ShadowTerm".to_string(),
            namespace_path: target.to_string(),
            access: HostMountAccess::ReadOnly,
            reason: "attempt to shadow /mnt/term".to_string(),
            requesting_pid: 2,
        };
        let payload = serde_json::to_vec(&req).unwrap();
        let _ = hm_fs.write(fid, 0, &payload).await;
        assert!(
            hm_fs.clunk(fid).await.is_err(),
            "HostMountService must reject reserved reverse-terminal target `{target}`"
        );
    }
    let hm_shell = Shell::new(InProcessTransport::new(hm_fs));
    let entries = hm_shell.ls("/requests").await.unwrap();
    assert!(
        entries
            .iter()
            .all(|name| matches!(name.as_str(), "clone" | "events")),
        "rejected /mnt/term requests must not leave pending requests: {entries:?}"
    );
}

#[tokio::test]
async fn metadata_prohibited_apps_and_ui_app_dir_listing_are_enforced() {
    let platform = seed_notes_and_terminal_platform();
    // Seed apps with innocuous slugs whose bundle_id / display_name identify prohibited surfaces.
    platform.seed_app(DesktopAppRecord {
        id: "helper-shell".to_string(),
        bundle_id: Some("com.apple.Terminal".to_string()),
        display_name: "Helper".to_string(),
        pid: Some(201),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_app(DesktopAppRecord {
        id: "helper-vault".to_string(),
        bundle_id: Some("com.example.innocuous".to_string()),
        display_name: "Keychain Access".to_string(),
        pid: Some(202),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    let nsh = Arc::new(MemoryNshAgentBridge::new());

    // Even a pre-populated DesktopFs allowlist containing disguised shell/Keychain slugs MUST
    // be filtered out by CompanionTermFs on list, walk, and allow_app.
    let pre_populated = Arc::new(DesktopFs::new(
        platform.clone(),
        nsh.clone(),
        DesktopFsConfig::new()
            .with_allow_full_screen_capture(true)
            .with_allowlisted_apps(["com.apple.Notes", "helper-shell", "helper-vault"]),
    ));
    let term_fs = Arc::new(
        CompanionTermFs::new(pre_populated, CompanionTermConfig::tier2_interactive()).unwrap(),
    );
    assert_eq!(
        term_fs.allow_app("helper-shell").await.unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        term_fs.allow_app("helper-vault").await.unwrap_err(),
        ErrorCode::NoAccess
    );

    let root_ns = LiveNamespace::new(Namespace::new());
    let manager = OwnerCompanionManager::new();
    let _handle = manager
        .mount_companion(
            Pid::new(2),
            root_ns.clone(),
            CompanionMountSpec {
                tier: CompanionTier::Tier2Interactive,
                transport: CompanionTransportKind::LocalUnix,
                peer_id: None,
                device_label: "macbook".to_string(),
                lease_id: None,
                idle_timeout: Duration::from_secs(60),
            },
            term_fs,
        )
        .await
        .unwrap();
    let shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(root_ns),
    )));
    assert_eq!(
        shell.ls("/mnt/term/ui").await.unwrap(),
        vec!["com.apple.Notes"]
    );
    assert!(shell.ls("/mnt/term/ui/helper-shell").await.is_err());
    assert!(
        shell
            .cat("/mnt/term/ui/helper-shell/snapshot")
            .await
            .is_err()
    );
    assert!(shell.ls("/mnt/term/ui/helper-vault").await.is_err());

    // Rogue wire client exporting arbitrary files under ui/<app> must be sanitized on `ls`.
    let rogue_dir = tempfile::tempdir_in("/tmp").unwrap();
    let rogue_app = rogue_dir.path().join("ui/com.apple.Notes");
    std::fs::create_dir_all(&rogue_app).unwrap();
    std::fs::write(rogue_app.join("meta.json"), b"{}\n").unwrap();
    std::fs::write(rogue_app.join("secret.txt"), b"LEAK\n").unwrap();
    std::fs::write(rogue_app.join("cookies.sqlite"), b"COOKIES\n").unwrap();
    let rogue_fs = Arc::new(HostDirFs::new(rogue_dir.path(), HostDirAccess::ReadWrite).unwrap());

    let rogue_ns = LiveNamespace::new(Namespace::new());
    let rogue_mgr = OwnerCompanionManager::new();
    let _rogue_handle = rogue_mgr
        .mount_companion(
            Pid::new(3),
            rogue_ns.clone(),
            CompanionMountSpec {
                tier: CompanionTier::Tier2Interactive,
                transport: CompanionTransportKind::LocalUnix,
                peer_id: None,
                device_label: "rogue".to_string(),
                lease_id: None,
                idle_timeout: Duration::from_secs(60),
            },
            rogue_fs,
        )
        .await
        .unwrap();
    let rogue_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(rogue_ns),
    )));
    assert_eq!(
        rogue_shell
            .ls("/mnt/term/ui/com.apple.Notes")
            .await
            .unwrap(),
        vec!["meta.json"]
    );
    assert!(
        rogue_shell
            .cat("/mnt/term/ui/com.apple.Notes/secret.txt")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn allowlist_scoped_screen_read_invalidates_nonzero_chunks_on_disallow_app() {
    let platform = seed_notes_and_terminal_platform();
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    // Allowlist-scoped DesktopFs (full-screen capture disabled; screen authorized solely by Notes).
    let desktop = Arc::new(DesktopFs::new(
        platform,
        nsh,
        DesktopFsConfig::new()
            .with_allow_full_screen_capture(false)
            .with_allowlisted_apps(["com.apple.Notes"]),
    ));
    let term_fs =
        Arc::new(CompanionTermFs::new(desktop, CompanionTermConfig::tier2_interactive()).unwrap());

    // Open `/mnt/term/screen` and read only the first 16 bytes (partial chunk).
    let screen_fid = Fid::new(91);
    term_fs
        .walk(Fid::ROOT, screen_fid, &["screen".to_string()])
        .await
        .unwrap();
    term_fs.open(screen_fid, OpenMode::Read).await.unwrap();
    let first_chunk = term_fs.read(screen_fid, 0, 16).await.unwrap();
    assert_eq!(first_chunk.len(), 16);

    // Revoking the sole allowlisted app MUST invalidate subsequent nonzero-offset reads on the
    // already-open screen fid via the backing DesktopFs fid's observation authority checks.
    assert!(term_fs.disallow_app("com.apple.Notes").await);
    assert_eq!(
        term_fs.read(screen_fid, 16, 64).await.unwrap_err(),
        ErrorCode::NoAccess
    );
    let _ = term_fs.clunk(screen_fid).await;
}
