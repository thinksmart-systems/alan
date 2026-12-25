#![no_main]

use std::sync::{Arc, OnceLock};

use alan_ap::{ErrorCode, Fid, OpenMode};
use alan_kernel::{LiveNamespace, Namespace, ProcFs};
use alan_service_manager::companion_term::{
    CompanionTier, is_prohibited_companion_app, validate_companion_path,
};
use alan_service_manager::desktopfs::policy::{
    classify_sensitive_app, classify_sensitive_window, parse_app_ctl, parse_top_ctl, valid_app_id,
};
use alan_service_manager::remote_access::{
    PeerRole, RemoteAccessConfig, RemoteAccessService, RemoteBootstrapRequest,
    RemoteHandoffReceipt, RemotePeerProvenance, validate_export_name,
};
use libfuzzer_sys::fuzz_target;

fn shared_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("build fuzz tokio runtime")
    })
}

fuzz_target!(|data: &[u8]| {
    if data.len() > 16 * 1024 {
        return;
    }

    // 1. Remote access wire JSON structures.
    let _ = serde_json::from_slice::<RemoteBootstrapRequest>(data);
    let _ = serde_json::from_slice::<RemoteHandoffReceipt>(data);
    let _ = serde_json::from_slice::<RemotePeerProvenance>(data);

    // 2. DesktopFS / Companion narrowing-only control-file parsers.
    let top_res = parse_top_ctl(data);
    let _ = parse_app_ctl(data);

    if let Ok(text) = std::str::from_utf8(data) {
        if let Some(first) = text.split_whitespace().next()
            && matches!(
                first,
                "allow" | "resume" | "approve-yield" | "approve_yield" | "overlay"
            )
            && !text.contains('\0')
            && !text.trim().contains('\n')
            && !text.trim().contains('\r')
        {
            assert_eq!(
                top_res,
                Err(ErrorCode::NoAccess),
                "authority-widening desktopfs ctl `{first}` must fail closed with NoAccess"
            );
        }

        if let Ok(name) = validate_export_name(text) {
            assert!(!name.is_empty());
            assert!(!name.contains('/'));
            assert!(!name.contains(".."));
            assert!(!name.contains('\0'));
        }

        let _ = valid_app_id(text);
        let _ = is_prohibited_companion_app(text, Some(text), text);
        let _ = classify_sensitive_app(text, Some(text), text);
        let _ = classify_sensitive_window(text);

        let raw_segments: Vec<String> = text.split('/').map(ToOwned::to_owned).collect();
        let filtered_segments: Vec<String> = text
            .split('/')
            .filter(|seg| !seg.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        for segments in [&raw_segments, &filtered_segments] {
            for tier in [
                CompanionTier::Tier1ReadOnly,
                CompanionTier::Tier2Interactive,
            ] {
                if let Ok((_, is_writable)) = validate_companion_path(segments, tier) {
                    assert!(
                        !segments.iter().any(|seg| seg == ".." || seg.contains('\0')),
                        "companion path accepted traversal/NUL: {segments:?}"
                    );
                    if tier == CompanionTier::Tier1ReadOnly {
                        assert!(
                            !is_writable,
                            "Tier1ReadOnly companion path must never be writable: {segments:?}"
                        );
                    }
                }
            }
        }
    }

    // 3. Exercise live RemoteAccessService bootstrap FileServer request/ctl parsing.
    shared_runtime().block_on(async {
        let procfs = ProcFs::new();
        let login_ns = LiveNamespace::new(Namespace::new());
        let service =
            RemoteAccessService::new(procfs, login_ns, None, RemoteAccessConfig::default());
        let server = service.bootstrap_server_for_peer(RemotePeerProvenance {
            peer_id: "fuzz-peer".to_string(),
            device_label: "fuzz-device".to_string(),
            transport_path: "direct".to_string(),
            role: PeerRole::Standard,
        });

        // Root ctl fuzzing.
        if server
            .walk(Fid::ROOT, Fid::new(1), &["ctl".to_string()])
            .await
            .is_ok()
        {
            if server.open(Fid::new(1), OpenMode::Write).await.is_ok() {
                let _ = server.write(Fid::new(1), 0, data).await;
            }
            let _ = server.clunk(Fid::new(1)).await;
        }

        // Bootstrap `new/clone` -> `new/<id>/request` and `new/<id>/ctl` fuzzing.
        if server
            .walk(
                Fid::ROOT,
                Fid::new(2),
                &["new".to_string(), "clone".to_string()],
            )
            .await
            .is_ok()
        {
            if server.open(Fid::new(2), OpenMode::Read).await.is_ok()
                && let Ok(id_bytes) = server.read(Fid::new(2), 0, 128).await
                && let Ok(id_str) = std::str::from_utf8(&id_bytes)
            {
                let id = id_str.trim().to_string();
                if !id.is_empty() {
                    if server
                        .walk(
                            Fid::ROOT,
                            Fid::new(3),
                            &["new".to_string(), id.clone(), "request".to_string()],
                        )
                        .await
                        .is_ok()
                    {
                        if server.open(Fid::new(3), OpenMode::Write).await.is_ok() {
                            let _ = server.write(Fid::new(3), 0, data).await;
                        }
                        let _ = server.clunk(Fid::new(3)).await;
                    }
                    if server
                        .walk(
                            Fid::ROOT,
                            Fid::new(4),
                            &["new".to_string(), id, "ctl".to_string()],
                        )
                        .await
                        .is_ok()
                    {
                        if server.open(Fid::new(4), OpenMode::Write).await.is_ok() {
                            let _ = server.write(Fid::new(4), 0, data).await;
                        }
                        let _ = server.clunk(Fid::new(4)).await;
                    }
                }
            }
            let _ = server.clunk(Fid::new(2)).await;
        }
        let _ = Arc::strong_count(&service);
    });
});
