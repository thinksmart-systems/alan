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

#[tokio::test]
async fn coordinate_click_excludes_only_trusted_companion_overlay_and_rejects_other_occluders() {
    use crate::desktopfs::{
        COMPANION_OVERLAY_WINDOW_TITLE, DesktopAppDriver, DesktopBounds, DesktopWindowInfo,
        TrustedOverlayWindow,
    };

    // Helper: full-screen Companion presence overlay at front of z-order above Notes.
    let overlay_win = DesktopWindowInfo {
        window_id: 9999,
        app_id: "systems.thinksmart.alan".to_string(),
        bundle_id: Some("systems.thinksmart.alan".to_string()),
        app_name: "Alan".to_string(),
        title: COMPANION_OVERLAY_WINDOW_TITLE.to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        },
        focused: false,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    };
    let notes_win = DesktopWindowInfo {
        window_id: 501,
        app_id: "com.apple.Notes".to_string(),
        bundle_id: Some("com.apple.Notes".to_string()),
        app_name: "Notes".to_string(),
        title: "Scratchpad".to_string(),
        bounds: DesktopBounds {
            x: 100,
            y: 100,
            width: 600,
            height: 400,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    };

    let make_shell = |windows: Vec<DesktopWindowInfo>| {
        let p = Arc::new(MemoryDesktopPlatform::new());
        p.seed_app(DesktopAppRecord {
            id: "com.apple.Notes".to_string(),
            bundle_id: Some("com.apple.Notes".to_string()),
            display_name: "Notes".to_string(),
            pid: Some(4102),
            driver: DesktopAppDriver::Accessibility,
            nsh_protocol: None,
            allowlisted: false,
            sensitive_surface: None,
            active_window_count: 1,
        });
        for win in windows {
            p.seed_window(win);
        }
        let desktop = Arc::new(DesktopFs::new(
            p,
            Arc::new(MemoryNshAgentBridge::new()),
            DesktopFsConfig::new().with_allowlisted_apps(["com.apple.Notes"]),
        ));
        let term_fs = Arc::new(
            CompanionTermFs::new(
                Arc::clone(&desktop),
                CompanionTermConfig::tier2_interactive(),
            )
            .unwrap(),
        );
        (desktop, Shell::new(InProcessTransport::new(term_fs)))
    };

    let click_req = br#"{"action":"click","point":{"x":250,"y":250},"window_id":501}"#;

    // 1. Before registering the trusted overlay window, the full-screen overlay occludes Notes.
    let (desktop, shell) = make_shell(vec![overlay_win.clone(), notes_win.clone()]);
    assert!(
        shell
            .write("/ui/com.apple.Notes/act", click_req)
            .await
            .is_err()
    );

    // 2. Registering the trusted overlay window excludes ONLY window_id 9999 -> click succeeds.
    desktop
        .set_trusted_overlay_window(Some(TrustedOverlayWindow {
            owner_pid: Some(4242),
            window_id: Some(9999),
        }))
        .await;
    shell
        .write("/ui/com.apple.Notes/act", click_req)
        .await
        .expect("coordinate click through trusted Companion overlay succeeds");

    // 3. Alan.app's normal interactive window (different window_id 8888) STILL fails closed!
    let alan_normal = DesktopWindowInfo {
        window_id: 8888,
        app_id: "systems.thinksmart.alan".to_string(),
        bundle_id: Some("systems.thinksmart.alan".to_string()),
        app_name: "Alan".to_string(),
        title: "Alan Workbench".to_string(),
        bounds: DesktopBounds {
            x: 150,
            y: 150,
            width: 400,
            height: 300,
        },
        focused: false,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    };
    let (desktop_normal, shell_normal) =
        make_shell(vec![overlay_win.clone(), alan_normal, notes_win.clone()]);
    desktop_normal
        .set_trusted_overlay_window(Some(TrustedOverlayWindow {
            owner_pid: Some(4242),
            window_id: Some(9999),
        }))
        .await;
    assert!(
        shell_normal
            .write("/ui/com.apple.Notes/act", click_req)
            .await
            .is_err(),
        "Alan.app's normal interactive window must still occlude clicks"
    );

    // 4. An unrelated foreground window (Finder) below the overlay STILL fails closed!
    let finder_win = DesktopWindowInfo {
        window_id: 7777,
        app_id: "com.apple.finder".to_string(),
        bundle_id: Some("com.apple.finder".to_string()),
        app_name: "Finder".to_string(),
        title: "Desktop".to_string(),
        bounds: DesktopBounds {
            x: 150,
            y: 150,
            width: 400,
            height: 300,
        },
        focused: false,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    };
    let (desktop_finder, shell_finder) = make_shell(vec![overlay_win, finder_win, notes_win]);
    desktop_finder
        .set_trusted_overlay_window(Some(TrustedOverlayWindow {
            owner_pid: Some(4242),
            window_id: Some(9999),
        }))
        .await;
    assert!(
        shell_finder
            .write("/ui/com.apple.Notes/act", click_req)
            .await
            .is_err(),
        "unrelated foreground windows must remain rejected"
    );
}

#[tokio::test]
async fn host_disconnect_immediately_revokes_companion_term_and_cancels_in_flight_actuation() {
    use tokio::io::BufReader;

    let platform = seed_notes_and_terminal_platform();
    platform.set_action_delay(Some(Duration::from_secs(5)));
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    let term_fs = Arc::new(
        CompanionTermFs::from_platform(
            platform.clone(),
            nsh,
            vec!["com.apple.Notes".to_string()],
            CompanionTermConfig::tier2_interactive(),
        )
        .unwrap(),
    );

    let (client_stream, host_stream) = tokio::io::duplex(4096);
    let (read_half, write_half) = tokio::io::split(client_stream);
    let noop_refresher: super::CompanionActivityRefresher =
        Arc::new(|_| Box::pin(async { Ok(String::new()) }));
    let _handle = super::spawn_companion_export(
        Arc::clone(&term_fs),
        BufReader::new(read_half),
        write_half,
        "companion-disconnect-1".to_string(),
        "2026-12-25T00:00:00Z".to_string(),
        noop_refresher,
    );

    // Start an in-flight actuation on `/ui/com.apple.Notes/act`.
    let act_fs = Arc::clone(&term_fs);
    let act_task = tokio::spawn(async move {
        let shell = Shell::new(InProcessTransport::new(act_fs));
        shell
            .write("/ui/com.apple.Notes/act", br#"{"action":"focus"}"#)
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), platform.wait_for_action_start())
        .await
        .expect("actuation entered backend");

    // Host drops the reverse export transport -> `spawn_companion_export` MUST immediately revoke
    // `CompanionTermFs` with `TransportDisconnected` and halt the in-flight actuation!
    drop(host_stream);

    let act_err = tokio::time::timeout(Duration::from_secs(2), act_task)
        .await
        .expect("in-flight actuation cancelled promptly on host disconnect")
        .expect("act task joined")
        .expect_err("actuation must fail closed on host disconnect");
    assert_eq!(act_err, ErrorCode::NoAccess);
    assert!(term_fs.is_revoked_or_expired());
    assert_eq!(
        term_fs.wait_until_revoked_or_idle_expired().await,
        CompanionRevocationReason::TransportDisconnected
    );
    assert!(!term_fs.desktop().subscribe_overlay().borrow().visible);
}

#[tokio::test]
async fn write_exclusive_is_rejected_on_read_only_companion_term_and_boundary_nodes() {
    let platform = seed_notes_and_terminal_platform();
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    let term_fs = Arc::new(
        CompanionTermFs::from_platform(
            platform,
            nsh,
            vec!["com.apple.Notes".to_string()],
            CompanionTermConfig::tier2_interactive(),
        )
        .unwrap(),
    );

    for (idx, path) in [
        vec!["status"],
        vec!["selection"],
        vec!["screen"],
        vec!["ui", "com.apple.Notes", "meta.json"],
        vec!["ui", "com.apple.Notes", "snapshot"],
    ]
    .into_iter()
    .enumerate()
    {
        let fid = Fid::new(300 + idx as u64);
        let segs: Vec<String> = path.into_iter().map(String::from).collect();
        term_fs.walk(Fid::ROOT, fid, &segs).await.unwrap();
        assert_eq!(
            term_fs.open(fid, OpenMode::WriteExclusive).await,
            Err(ErrorCode::NoAccess),
            "CompanionTermFs must reject WriteExclusive on read-only path {segs:?}"
        );
        term_fs.clunk(fid).await.unwrap();
    }

    // Also verify `CompanionTermBoundary` rejects `OpenMode::WriteExclusive` on read-only files.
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
    let mount_fs = MountFs::from_live_namespace(root_ns);
    for (idx, path) in [
        vec!["mnt", "term", "status"],
        vec!["mnt", "term", "selection"],
        vec!["mnt", "term", "screen"],
        vec!["mnt", "term", "ui", "com.apple.Notes", "snapshot"],
    ]
    .into_iter()
    .enumerate()
    {
        let fid = Fid::new(400 + idx as u64);
        let segs: Vec<String> = path.into_iter().map(String::from).collect();
        mount_fs.walk(Fid::ROOT, fid, &segs).await.unwrap();
        assert_eq!(
            mount_fs.open(fid, OpenMode::WriteExclusive).await,
            Err(ErrorCode::NoAccess),
            "CompanionTermBoundary must reject WriteExclusive on read-only path {segs:?}"
        );
        mount_fs.clunk(fid).await.unwrap();
    }
}
