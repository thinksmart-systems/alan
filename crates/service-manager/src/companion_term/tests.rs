//! Unit tests for Owner Companion `/mnt/term` (`CompanionTermFs`, `CompanionTermBoundary`,
//! and `OwnerCompanionManager`).

use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, InProcessTransport, OpenMode};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{LiveNamespace, MountFs, Namespace, Pid};
use alan_shell::Shell;

use crate::desktopfs::{
    DesktopAppDriver, DesktopAppRecord, DesktopBounds, DesktopScreenPayload, DesktopWindowInfo,
    MemoryDesktopPlatform, MemoryNshAgentBridge,
};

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
