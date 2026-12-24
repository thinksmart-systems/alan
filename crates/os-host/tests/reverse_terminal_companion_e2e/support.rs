//! Shared fixtures and helpers for `reverse_terminal_companion_e2e`.

use std::sync::Arc;
use std::time::Duration;

use alan_ap::{Fid, FileServer, OpenMode};
use alan_kernel::MountFs;
use alan_llm::{GenerationResponse, ToolCall};
use alan_os_host::{COMPANION_TERM_MOUNT_PATH, CompanionTermConfig, CompanionTermFs};
use alan_service_manager::desktopfs::{
    DesktopAppDriver, DesktopAppRecord, DesktopBounds, DesktopPlatform, DesktopUiElement,
    DesktopWindowInfo, MemoryDesktopPlatform, MemoryNshAgentBridge, NshAgentBridge,
};
use alan_shell::Shell;
use serde_json::{Value, json};

pub(super) fn make_term_fs(
    platform: &Arc<MemoryDesktopPlatform>,
    nsh: &Arc<MemoryNshAgentBridge>,
    apps: &[&str],
    config: CompanionTermConfig,
) -> Arc<CompanionTermFs> {
    let desktop_platform: Arc<dyn DesktopPlatform> = platform.clone();
    let desktop_nsh: Arc<dyn NshAgentBridge> = nsh.clone();
    Arc::new(
        CompanionTermFs::from_platform(
            desktop_platform,
            desktop_nsh,
            apps.iter().map(|s| (*s).to_string()),
            config,
        )
        .unwrap(),
    )
}

pub(super) fn seed_companion_platform() -> (Arc<MemoryDesktopPlatform>, Arc<MemoryNshAgentBridge>) {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.Notes".to_string(),
        bundle_id: Some("com.apple.Notes".to_string()),
        display_name: "Notes".to_string(),
        pid: Some(501),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 501,
        app_id: "com.apple.Notes".to_string(),
        bundle_id: Some("com.apple.Notes".to_string()),
        app_name: "Notes".to_string(),
        title: "Daily Scratchpad".to_string(),
        bounds: DesktopBounds {
            x: 10,
            y: 20,
            width: 800,
            height: 600,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    platform.seed_accessibility_elements(
        "com.apple.Notes",
        vec![DesktopUiElement {
            ref_id: "btn-send".to_string(),
            role: "button".to_string(),
            label: Some("Send".to_string()),
            value: None,
            enabled: true,
            focused: false,
            bounds: Some(DesktopBounds {
                x: 20,
                y: 30,
                width: 80,
                height: 30,
            }),
            actions: vec!["click".to_string()],
        }],
    );
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.Safari".to_string(),
        bundle_id: Some("com.apple.Safari".to_string()),
        display_name: "Safari".to_string(),
        pid: Some(502),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 0,
    });
    platform.seed_app(DesktopAppRecord {
        id: "alan-gui".to_string(),
        bundle_id: Some("systems.thinksmart.alan".to_string()),
        display_name: "Alan".to_string(),
        pid: Some(503),
        driver: DesktopAppDriver::NshAgent,
        nsh_protocol: Some("nsh-agent/0.3".to_string()),
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 0,
    });

    let nsh = Arc::new(MemoryNshAgentBridge::new());
    nsh.register_app(
        "alan-gui",
        json!({
            "protocol": "nsh-agent/0.3",
            "elements": [{ "ref": "composer", "role": "textbox", "label": "Prompt" }]
        }),
    );
    (platform, nsh)
}

pub(super) async fn open_term_fid(mount_fs: &MountFs, fid: Fid, rel: &[&str], mode: OpenMode) {
    let mut segments = vec!["mnt".to_string(), "term".to_string()];
    segments.extend(rel.iter().map(|s| (*s).to_string()));
    mount_fs.walk(Fid::ROOT, fid, &segments).await.unwrap();
    mount_fs.open(fid, mode).await.unwrap();
}

pub(super) async fn cat_utf8(shell: &Shell, path: &str) -> String {
    String::from_utf8(shell.cat(path).await.unwrap()).unwrap()
}

pub(super) async fn wait_until_unmounted(root_shell: &Shell, label: &str) {
    for _ in 0..80 {
        if root_shell.ls(COMPANION_TERM_MOUNT_PATH).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for /mnt/term to unmount after {label}");
}

pub(super) async fn wait_for_pending_root_request(shell: &Shell) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(entries) = shell.ls("/agent/root/requests").await {
            for id in entries {
                let id = id.trim_end_matches('/').to_string();
                if id.is_empty() || id == "clone" {
                    continue;
                }
                if let Ok(status) = shell
                    .cat(&format!("/agent/root/requests/{id}/status"))
                    .await
                    && String::from_utf8_lossy(&status).trim() == "pending"
                {
                    return id;
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            let requests = shell.ls("/agent/root/requests").await.unwrap_or_default();
            let tape = shell
                .cat("/agent/root/machine/tape")
                .await
                .unwrap_or_default();
            let activity = shell
                .cat("/agent/root/machine/ui/activity")
                .await
                .unwrap_or_default();
            let output = shell.cat("/agent/root/io/output").await.unwrap_or_default();
            panic!(
                "timed out waiting for pending confirmation request under /agent/root/requests; \
                 requests={requests:?}; activity={:?}; output={:?}; tape={:?}",
                String::from_utf8_lossy(&activity),
                String::from_utf8_lossy(&output),
                String::from_utf8_lossy(&tape),
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(super) fn tool_call_resp(id: &str, name: &str, arguments: Value) -> GenerationResponse {
    GenerationResponse {
        content: String::new(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: vec![ToolCall {
            id: Some(id.to_string()),
            name: name.to_string(),
            arguments,
        }],
        usage: None,
        finish_reason: Some("tool_calls".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

pub(super) fn text_resp(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: Some("stop".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}
