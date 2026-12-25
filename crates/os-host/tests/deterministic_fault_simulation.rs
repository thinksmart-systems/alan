//! Seeded Deterministic Simulation Tests (DST) for backend runtime invariants.
//!
//! Runs >= 100 deterministic seeds under `#[tokio::test(start_paused = true)]`
//! (replay any single seed via `ALAN_DST_SEED=<n>`) driving randomized concurrent
//! fault schedules across `PendingPairingRegistry`, `RemoteAccessService`,
//! `OwnerCompanionManager` + `CompanionTermFs` + `DesktopFs`, and `BrowserFs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "DST harness fails fast with seed/step diagnostics"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, ImportedFileServer, InProcessTransport, OpenMode,
};
use alan_kernel::{LiveNamespace, MountFs, Namespace, Pid, Status};
use alan_llm::MockLlmProvider;
use alan_os_host::remote_iroh::pairing::PendingPairingRegistry;
use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths};
use alan_service_manager::browserfs::{
    BackendActionResult, BackendTabSummary, BrowserActionRequest, BrowserBackend,
    BrowserBackendError, BrowserBackendKind, BrowserDownloadEntry, BrowserFs,
    BrowserStatusSnapshot, BrowserTabSnapshot, BrowserViewportHint, TakeoverReason,
    compute_browser_release_mac, generate_browser_confirm_key,
};
use alan_service_manager::desktopfs::{
    DesktopAppDriver, DesktopAppRecord, DesktopFs, DesktopFsConfig, DesktopPlatform,
    MemoryDesktopPlatform, MemoryNshAgentBridge, NshAgentBridge,
};
use alan_service_manager::{
    COMPANION_TERM_MOUNT_PATH, CompanionExportHandle, CompanionMountSpec,
    CompanionRevocationReason, CompanionSelectionSnapshot, CompanionTccPermissions,
    CompanionTermConfig, CompanionTermFs, CompanionTransportKind, OwnerCompanionManager, PeerRole,
    RemoteAccessService, RemoteHandoffReceipt, RemotePeerProvenance, spawn_companion_export,
};
use alan_shell::Shell;
use async_trait::async_trait;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use serde_json::json;
use tokio::io::{BufReader, DuplexStream, ReadHalf, WriteHalf, duplex};
use tokio::task::JoinHandle;

type DuplexClient = ImportedFileServer<BufReader<ReadHalf<DuplexStream>>, WriteHalf<DuplexStream>>;

const DEFAULT_SEED_COUNT: u64 = 120;
const STEPS_PER_SEED: usize = 24;

fn selected_seeds() -> Vec<u64> {
    if let Ok(raw) = std::env::var("ALAN_DST_SEED")
        && let Ok(seed) = raw.trim().parse::<u64>()
    {
        return vec![seed];
    }
    (1..=DEFAULT_SEED_COUNT).collect()
}

const ALL_ROLES: [PeerRole; 3] = [
    PeerRole::Standard,
    PeerRole::OwnerMobile,
    PeerRole::OwnerCompanion,
];

fn err_takeover() -> BrowserBackendError {
    BrowserBackendError::new(ErrorCode::NoAccess, "TAKEOVER", "locked")
}

#[derive(Default)]
struct DstBrowserBackend {
    tabs: StdMutex<BTreeMap<String, BackendTabSummary>>,
    takeovers: StdMutex<BTreeSet<String>>,
    next_id: StdMutex<u64>,
    release_calls: StdMutex<u64>,
}

impl DstBrowserBackend {
    fn takeover_tabs(&self) -> BTreeSet<String> {
        self.takeovers.lock().unwrap().clone()
    }
    fn release_call_count(&self) -> u64 {
        *self.release_calls.lock().unwrap()
    }
}

#[async_trait]
impl BrowserBackend for DstBrowserBackend {
    fn active_backend(&self) -> BrowserBackendKind {
        BrowserBackendKind::Isolated
    }
    fn profile_isolated(&self) -> bool {
        true
    }
    fn profile_mode_label(&self) -> &'static str {
        "dst_isolated"
    }
    async fn list_tabs(&self) -> Result<Vec<BackendTabSummary>, BrowserBackendError> {
        Ok(self.tabs.lock().unwrap().values().cloned().collect())
    }
    async fn open_tab(&self, url: &str) -> Result<BackendTabSummary, BrowserBackendError> {
        let mut next = self.next_id.lock().unwrap();
        *next += 1;
        let id = format!("tab-{}", *next);
        let tab = BackendTabSummary {
            id: id.clone(),
            url: url.into(),
            title: format!("Tab {id}"),
            backend: BrowserBackendKind::Isolated,
            loading: false,
            target_id: None,
        };
        self.tabs.lock().unwrap().insert(id, tab.clone());
        Ok(tab)
    }
    async fn close_tab(&self, tab_id: &str) -> Result<(), BrowserBackendError> {
        self.tabs.lock().unwrap().remove(tab_id);
        self.takeovers.lock().unwrap().remove(tab_id);
        Ok(())
    }
    async fn snapshot_tab(&self, tab_id: &str) -> Result<BrowserTabSnapshot, BrowserBackendError> {
        let tab = self
            .tabs
            .lock()
            .unwrap()
            .get(tab_id)
            .cloned()
            .ok_or_else(|| BrowserBackendError::new(ErrorCode::NotFound, "NO_TAB", "missing"))?;
        Ok(BrowserTabSnapshot {
            tab_id: tab.id,
            url: tab.url,
            title: tab.title,
            backend: BrowserBackendKind::Isolated,
            elements: Vec::new(),
            page_text_excerpt: "DST page".into(),
            detected_sensitive: None,
        })
    }
    async fn screenshot_tab(&self, tab_id: &str) -> Result<Vec<u8>, BrowserBackendError> {
        if self.takeovers.lock().unwrap().contains(tab_id) {
            return Err(err_takeover());
        }
        Ok(vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2])
    }
    async fn perform_action(
        &self,
        tab_id: &str,
        _: &BrowserActionRequest,
    ) -> Result<BackendActionResult, BrowserBackendError> {
        if self.takeovers.lock().unwrap().contains(tab_id) {
            return Err(err_takeover());
        }
        Ok(BackendActionResult {
            url: "https://example.com".into(),
            title: "Ex".into(),
            message: "ok".into(),
        })
    }
    async fn begin_takeover(
        &self,
        tab_id: &str,
        _: TakeoverReason,
    ) -> Result<BrowserViewportHint, BrowserBackendError> {
        self.takeovers.lock().unwrap().insert(tab_id.into());
        Ok(BrowserViewportHint {
            tab_id: tab_id.into(),
            backend: BrowserBackendKind::Isolated,
            target_id: None,
            window_title: "DST".into(),
            credential_isolation: "direct_human_viewport_only".into(),
        })
    }
    async fn release_takeover(&self, tab_id: &str) -> Result<(), BrowserBackendError> {
        self.takeovers.lock().unwrap().remove(tab_id);
        *self.release_calls.lock().unwrap() += 1;
        Ok(())
    }
    async fn list_downloads(&self) -> Result<Vec<BrowserDownloadEntry>, BrowserBackendError> {
        Ok(Vec::new())
    }
    async fn read_download(&self, _: &str, _: u64, _: u32) -> Result<Vec<u8>, BrowserBackendError> {
        Err(BrowserBackendError::new(
            ErrorCode::NotFound,
            "NO_DL",
            "none",
        ))
    }
}

struct ActiveRemoteStream {
    peer_id: String,
    role: PeerRole,
    lease_id: String,
    entry_pid: Pid,
    namespace: Arc<MountFs>,
    client: Arc<DuplexClient>,
    server_task: JoinHandle<()>,
    open_fids: Vec<Fid>,
}

impl ActiveRemoteStream {
    async fn retire(self) -> RetiredRemoteStream {
        self.client.close().await;
        drop(self.client);
        RetiredRemoteStream {
            namespace: self.namespace,
            formerly_open_fids: self.open_fids,
            server_task: self.server_task,
        }
    }
}

struct RetiredRemoteStream {
    namespace: Arc<MountFs>,
    formerly_open_fids: Vec<Fid>,
    server_task: JoinHandle<()>,
}

impl RetiredRemoteStream {
    async fn assert_no_leaked_fids(self, seed: u64, phase: &str) {
        let _ = self.server_task.await;
        for fid in self.formerly_open_fids {
            assert_eq!(
                self.namespace.stat(fid).await,
                Err(ErrorCode::NotFound),
                "DST failed on SEED={seed} ({phase}): leaked open fid {fid:?}"
            );
        }
    }
}

struct CompanionMountCtx<'a> {
    root_pid: Pid,
    ns: &'a LiveNamespace,
    mgr: &'a Arc<OwnerCompanionManager>,
    platform: &'a Arc<MemoryDesktopPlatform>,
    nsh: &'a Arc<MemoryNshAgentBridge>,
}

struct ActiveCompanionState {
    handle: CompanionExportHandle,
    server_task: JoinHandle<()>,
    mount_gen: u64,
    open_fids: Vec<Fid>,
    term_mount: Arc<MountFs>,
    desktop: Arc<DesktopFs>,
}

impl ActiveCompanionState {
    async fn finish_into(self, action: u8, revoked: &mut Vec<(Arc<MountFs>, Vec<Fid>)>) {
        match action {
            1 => self.handle.on_screen_lock().await,
            2 => self.handle.on_takeover().await,
            3 => self.handle.close().await,
            _ => drop(self.handle),
        }
        let _ = self.server_task.await;
        revoked.push((self.term_mount, self.open_fids));
    }
}

fn path_segments(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn seed_desktop_fixture() -> (Arc<MemoryDesktopPlatform>, Arc<MemoryNshAgentBridge>) {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.Notes".into(),
        bundle_id: Some("com.apple.Notes".into()),
        display_name: "Notes".into(),
        pid: Some(501),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    nsh.register_app(
        "alan-gui",
        json!({ "protocol": "nsh-agent/0.3", "elements": [{ "ref": "composer", "role": "textbox", "label": "Prompt" }] }),
    );
    (platform, nsh)
}

async fn write_fs_file(fs: &dyn FileServer, path: &str, data: &[u8]) -> Result<(), ErrorCode> {
    let fid = Fid::fresh();
    fs.walk(Fid::ROOT, fid, &path_segments(path)).await?;
    let res = async {
        fs.open(fid, OpenMode::Write).await?;
        fs.write(fid, 0, data).await?;
        Ok(())
    }
    .await;
    let clunk_res = fs.clunk(fid).await;
    res?;
    clunk_res
}

async fn read_fs_file(fs: &dyn FileServer, path: &str) -> Result<Vec<u8>, ErrorCode> {
    let fid = Fid::fresh();
    let qid = fs.walk(Fid::ROOT, fid, &path_segments(path)).await?;
    let res = async {
        fs.open(fid, OpenMode::Read).await?;
        let limit = (qid.kind == FileKind::Stream).then_some(fs.stat(fid).await?.length);
        let mut out = Vec::new();
        while limit.is_none_or(|len| (out.len() as u64) < len) {
            let want = limit.map_or(8192, |len| (len - out.len() as u64).min(8192) as u32);
            let chunk = fs.read(fid, out.len() as u64, want).await?;
            if chunk.is_empty() {
                break;
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
    .await;
    let _ = fs.clunk(fid).await;
    res
}

fn peer_prov(peer_id: String, device_label: String, role: PeerRole) -> RemotePeerProvenance {
    RemotePeerProvenance {
        peer_id,
        device_label,
        transport_path: "iroh-direct".into(),
        role,
    }
}

async fn seed_human_only_yield(root_mount: &MountFs, kind: &str, options: &str) -> String {
    let fid = Fid::fresh();
    root_mount
        .walk(Fid::ROOT, fid, &path_segments("/agent/root/requests/clone"))
        .await
        .unwrap();
    root_mount.open(fid, OpenMode::ReadWrite).await.unwrap();
    let raw = root_mount.read(fid, 0, 64).await.unwrap();
    root_mount.clunk(fid).await.unwrap();
    let id = String::from_utf8(raw).unwrap().trim().to_string();
    for (leaf, val) in [("kind", kind), ("prompt", "Approve?"), ("options", options)] {
        let p = format!("/agent/root/requests/{id}/{leaf}");
        write_fs_file(root_mount, &p, val.as_bytes()).await.unwrap();
    }
    id
}

async fn bootstrap_remote_lease(
    service: &Arc<RemoteAccessService>,
    peer: &RemotePeerProvenance,
    ttl_secs: u64,
) -> Result<RemoteHandoffReceipt, ErrorCode> {
    let shell = Shell::new(InProcessTransport::new(
        service.bootstrap_server_for_peer(peer.clone()),
    ));
    let id = String::from_utf8(shell.cat("/new/clone").await?).map_err(|_| ErrorCode::Io)?;
    let id = id.trim();
    let body = format!(r#"{{"lease_ttl_secs":{ttl_secs}}}"#);
    shell
        .write(&format!("/new/{id}/request"), body.as_bytes())
        .await?;
    let receipt = shell.cat(&format!("/new/{id}/handoff")).await?;
    serde_json::from_slice(&receipt).map_err(|_| ErrorCode::Io)
}

async fn mount_companion_session(
    seed: u64,
    step: usize,
    tier2: bool,
    idle_secs: u64,
    ctx: &CompanionMountCtx<'_>,
) -> ActiveCompanionState {
    let cfg = if tier2 {
        CompanionTermConfig::tier2_interactive()
    } else {
        CompanionTermConfig::tier1_read_only()
    }
    .with_idle_timeout(Duration::from_secs(idle_secs))
    .with_tcc(CompanionTccPermissions::default())
    .with_initial_selection(CompanionSelectionSnapshot::new(
        Some(format!("clip-{seed}-{step}")),
        None,
        Some("Notes".into()),
        Some("Scratchpad".into()),
    ));
    let allow = if tier2 {
        vec!["com.apple.Notes".into(), "alan-gui".into()]
    } else {
        Vec::new()
    };
    let term_fs = Arc::new(
        CompanionTermFs::from_platform(
            Arc::clone(ctx.platform) as Arc<dyn DesktopPlatform>,
            Arc::clone(ctx.nsh) as Arc<dyn NshAgentBridge>,
            allow,
            cfg,
        )
        .unwrap(),
    );
    let desktop = Arc::clone(term_fs.desktop());
    let (c_io, s_io) = duplex(64 * 1024);
    let ((cr, cw), (sr, sw)) = (tokio::io::split(c_io), tokio::io::split(s_io));
    let imported = Arc::new(ImportedFileServer::new(BufReader::new(sr), sw));
    let spec = CompanionMountSpec {
        tier: term_fs.tier(),
        transport: CompanionTransportKind::LocalUnix,
        peer_id: None,
        device_label: format!("mac-{seed}"),
        lease_id: None,
        idle_timeout: Duration::from_secs(idle_secs),
    };
    let mut host_handle = ctx
        .mgr
        .mount_companion(
            ctx.root_pid,
            ctx.ns.clone(),
            spec,
            Arc::clone(&imported) as Arc<dyn FileServer>,
        )
        .await
        .unwrap();
    let (mount_gen, session_id, lease_expires_at) = (
        host_handle.mount_gen,
        host_handle.session_id.clone(),
        host_handle.lease_expires_at.clone(),
    );
    let (mgr_bg, imported_bg, mgr_refresh) = (
        Arc::clone(ctx.mgr),
        Arc::clone(&imported),
        Arc::clone(ctx.mgr),
    );
    let server_task = tokio::spawn(async move {
        let reason = tokio::select! {
            biased;
            r = host_handle.cancelled() => r,
            () = imported_bg.closed() => CompanionRevocationReason::TransportDisconnected,
        };
        imported_bg.close().await;
        let _ = mgr_bg.unmount_if_gen(mount_gen, reason).await;
    });
    let refresher = Arc::new(move |sid: String| {
        let m = Arc::clone(&mgr_refresh);
        Box::pin(async move {
            m.refresh_activity(&sid, CompanionTransportKind::LocalUnix, None)
                .await
                .map(|s| s.lease_expires_at.unwrap_or_default())
        }) as Pin<Box<dyn Future<Output = Result<String, ErrorCode>> + Send>>
    });
    let handle = spawn_companion_export(
        term_fs,
        BufReader::new(cr),
        cw,
        session_id,
        lease_expires_at,
        refresher,
    );
    let term_mount = Arc::new(MountFs::from_live_namespace(ctx.ns.clone()));
    let fid = Fid::fresh();
    let mut open_fids = Vec::new();
    let sel = path_segments("/mnt/term/selection");
    if term_mount.walk(Fid::ROOT, fid, &sel).await.is_ok()
        && term_mount.open(fid, OpenMode::Read).await.is_ok()
    {
        open_fids.push(fid);
    }
    ActiveCompanionState {
        handle,
        server_task,
        mount_gen,
        open_fids,
        term_mount,
        desktop,
    }
}

async fn assert_revoked_comp_handles(seed: u64, phase: &str, handles: &[(Arc<MountFs>, Vec<Fid>)]) {
    for (mount, fids) in handles {
        for &fid in fids {
            assert!(
                mount.read(fid, 0, 64).await.is_err(),
                "DST failed on SEED={seed} ({phase}): unrevoked /mnt/term handle {fid:?}"
            );
        }
    }
}

async fn run_single_seed(
    seed: u64,
    service: &Arc<RemoteAccessService>,
    root_mount: &MountFs,
    root_pid: Pid,
    cov: &mut [u64; 6],
) {
    let mut rng = StdRng::seed_from_u64(seed);
    let pairing = PendingPairingRegistry::new();

    let yield_confirm = seed_human_only_yield(
        root_mount,
        "confirmation",
        r#"{"options":["approve","reject"]}"#,
    )
    .await;
    let yield_mount = seed_human_only_yield(
        root_mount,
        "host_mount_grant",
        r#"{"human_only":true,"options":["approve","reject"]}"#,
    )
    .await;
    let mut owner_mobile_approved: BTreeSet<String> = BTreeSet::new();

    let companion_ns = LiveNamespace::new(Namespace::new());
    let companion_mgr = OwnerCompanionManager::new();
    let (platform, nsh) = seed_desktop_fixture();
    let desktop_fs = Arc::new(DesktopFs::new(
        Arc::clone(&platform) as Arc<dyn DesktopPlatform>,
        Arc::clone(&nsh) as Arc<dyn NshAgentBridge>,
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.Notes", "alan-gui"]),
    ));
    let browser_backend = Arc::new(DstBrowserBackend::default());
    let browser_key = generate_browser_confirm_key();
    let browser_fs =
        Arc::new(BrowserFs::new(Arc::clone(&browser_backend)).with_host_confirm_key(browser_key));
    let (mut browser_tabs, mut expected_takeovers, mut expected_signed_releases) =
        (Vec::<String>::new(), BTreeSet::<String>::new(), 0u64);
    let mut peers: BTreeMap<String, RemotePeerProvenance> = BTreeMap::new();
    let (mut active_streams, mut detached_leases, mut retired_streams) = (
        Vec::<ActiveRemoteStream>::new(),
        Vec::<(String, String, Pid)>::new(),
        Vec::<RetiredRemoteStream>::new(),
    );
    let (mut revoked_pids, mut uncommitted_markers) = (Vec::<Pid>::new(), Vec::<String>::new());
    let (mut active_companion, mut revoked_comp_handles) = (None, Vec::new());
    let comp_ctx = CompanionMountCtx {
        root_pid,
        ns: &companion_ns,
        mgr: &companion_mgr,
        platform: &platform,
        nsh: &nsh,
    };

    for (idx, role) in ALL_ROLES.into_iter().enumerate() {
        let peer_id = format!("dst-s{seed}-p{idx}");
        peers.insert(
            peer_id.clone(),
            peer_prov(peer_id, format!("dev-{idx}"), role),
        );
    }

    for step in 0..STEPS_PER_SEED {
        match rng.random_range(0..12) {
            // 0: Random peer pairing (valid, role-escalated, single-use replay).
            0 => {
                let allowed = ALL_ROLES[rng.random_range(0..3)];
                let secret =
                    pairing.issue_with_role(Duration::from_secs(600), "host".into(), allowed);
                let requested = if rng.random_bool(0.5) {
                    PeerRole::OwnerMobile
                } else {
                    allowed
                };
                let (_, granted) = pairing.consume(&secret).expect("consume fresh secret");
                assert_eq!(
                    granted, allowed,
                    "DST failed on SEED={seed} step={step}: role mismatch"
                );
                assert!(
                    pairing.consume(&secret).is_err(),
                    "DST failed on SEED={seed} step={step}: pairing secret replayed"
                );
                if requested == granted {
                    let id = format!("dst-s{seed}-paired-{step}");
                    peers.insert(id.clone(), peer_prov(id, format!("paired-{step}"), granted));
                } else {
                    assert!(
                        !granted.can_resolve_human_only_yield()
                            || allowed.can_resolve_human_only_yield(),
                        "DST failed on SEED={seed} step={step}: role escalation succeeded"
                    );
                }
            }

            // 1: Bootstrap & attach (or reattach) a remote lease over duplex stream.
            1 => {
                let keys: Vec<String> = peers.keys().cloned().collect();
                if let Some(peer) = peers.get(&keys[rng.random_range(0..keys.len())]).cloned() {
                    let lease_info = if !detached_leases.is_empty() && rng.random_bool(0.4) {
                        let (pid, lid, epid) =
                            detached_leases.remove(rng.random_range(0..detached_leases.len()));
                        peers.get(&pid).cloned().map(|p| (p, lid, epid))
                    } else {
                        bootstrap_remote_lease(service, &peer, rng.random_range(4..=12))
                            .await
                            .ok()
                            .map(|r| (peer, r.lease_id, Pid::new(r.entry_pid)))
                    };
                    if let Some((p, lease_id, entry_pid)) = lease_info
                        && let Ok(att) = service.attach_lease(&p, &lease_id).await
                    {
                        let namespace = Arc::clone(&att.namespace);
                        let (c_io, s_io) = duplex(64 * 1024);
                        let ((cr, cw), (sr, sw)) = (tokio::io::split(c_io), tokio::io::split(s_io));
                        let svc = Arc::clone(service);
                        let server_task = tokio::spawn(async move {
                            let _ = svc
                                .serve_attached_namespace(att, BufReader::new(sr), sw)
                                .await;
                        });
                        active_streams.push(ActiveRemoteStream {
                            peer_id: p.peer_id,
                            role: p.role,
                            lease_id,
                            entry_pid,
                            namespace,
                            client: Arc::new(ImportedFileServer::new(BufReader::new(cr), cw)),
                            server_task,
                            open_fids: Vec::new(),
                        });
                        cov[0] += 1;
                    }
                }
            }

            // 2: Open + buffer uncommitted write on an active remote stream without clunking.
            2 => {
                if !active_streams.is_empty() {
                    let idx = rng.random_range(0..active_streams.len());
                    let s = &mut active_streams[idx];
                    let fid = Fid::fresh();
                    let marker = format!("DST_UNCOMMITTED_S{seed}_T{step}");
                    if s.client
                        .walk(Fid::ROOT, fid, &path_segments("/agent/root/io/input"))
                        .await
                        .is_ok()
                    {
                        s.open_fids.push(fid);
                        if s.client.open(fid, OpenMode::Write).await.is_ok()
                            && s.client.write(fid, 0, marker.as_bytes()).await.is_ok()
                        {
                            uncommitted_markers.push(marker);
                            cov[1] += 1;
                        }
                    }
                }
            }

            // 3: Human-only yield write attempt (`Standard` / `OwnerCompanion` MUST fail).
            3 => {
                if !active_streams.is_empty() {
                    let s = &active_streams[rng.random_range(0..active_streams.len())];
                    let target = if rng.random_bool(0.5) {
                        &yield_confirm
                    } else {
                        &yield_mount
                    };
                    let path = format!("/agent/root/requests/{target}/response");
                    let res = write_fs_file(s.client.as_ref(), &path, b"approve").await;
                    if !s.role.can_resolve_human_only_yield() {
                        assert_eq!(
                            res,
                            Err(ErrorCode::NoAccess),
                            "DST failed on SEED={seed} step={step}: {:?} approved {target}",
                            s.role
                        );
                        cov[2] += 1;
                    } else if res.is_ok() {
                        owner_mobile_approved.insert(target.clone());
                    }
                }
            }

            // 4: Abrupt disconnect of active remote stream mid-open.
            4 => {
                if !active_streams.is_empty() {
                    let s = active_streams.remove(rng.random_range(0..active_streams.len()));
                    detached_leases.push((s.peer_id.clone(), s.lease_id.clone(), s.entry_pid));
                    retired_streams.push(s.retire().await);
                }
            }

            // 5: Peer revocation raced against concurrent uncommitted write via `tokio::select!`.
            5 => {
                let keys: Vec<String> = peers.keys().cloned().collect();
                let target_peer = keys[rng.random_range(0..keys.len())].clone();
                let (victims, kept): (Vec<_>, Vec<_>) = active_streams
                    .drain(..)
                    .partition(|s| s.peer_id == target_peer);
                active_streams = kept;
                if let Some(victim) = victims.first() {
                    let (rfid, rclient, svc, tp) = (
                        Fid::fresh(),
                        Arc::clone(&victim.client),
                        Arc::clone(service),
                        target_peer.clone(),
                    );
                    let marker = format!("DST_RACE_S{seed}_T{step}");
                    uncommitted_markers.push(marker.clone());
                    let write_fut = async move {
                        let p = path_segments("/agent/root/io/input");
                        if rclient.walk(Fid::ROOT, rfid, &p).await.is_ok()
                            && rclient.open(rfid, OpenMode::Write).await.is_ok()
                        {
                            let _ = rclient.write(rfid, 0, marker.as_bytes()).await;
                        }
                    };
                    tokio::select! {
                        _ = write_fut => { let _ = service.revoke_peer(&target_peer).await; }
                        _ = svc.revoke_peer(&tp) => {}
                    }
                } else {
                    let _ = service.revoke_peer(&target_peer).await;
                }
                for s in victims {
                    revoked_pids.push(s.entry_pid);
                    retired_streams.push(s.retire().await);
                }
                detached_leases.retain(|(pid, _, epid)| {
                    if pid == &target_peer {
                        revoked_pids.push(*epid);
                        return false;
                    }
                    true
                });
            }

            // 6: Mount or replace Companion `/mnt/term` (Tier 1 or Tier 2).
            6 => {
                let (t2, idle) = (rng.random_bool(0.5), rng.random_range(5..=15));
                let comp = mount_companion_session(seed, step, t2, idle, &comp_ctx).await;
                cov[3] += 1;
                if let Some(prev) = active_companion.replace(comp) {
                    prev.finish_into(3, &mut revoked_comp_handles).await;
                }
            }

            // 7: Companion fault (activity refresh, screen lock, Takeover, abrupt drop).
            7 => {
                if let Some(comp) = active_companion.take() {
                    let action = rng.random_range(0..4);
                    if action == 0 {
                        let _ = comp.handle.touch_activity().await;
                        active_companion = Some(comp);
                    } else {
                        comp.finish_into(action, &mut revoked_comp_handles).await;
                    }
                }
            }

            // 8: Advance paused clock (`tokio::time::advance`) for idle timeout & lease expiry.
            8 => {
                tokio::time::advance(Duration::from_secs(rng.random_range(3..=20))).await;
                for _ in 0..4 {
                    tokio::task::yield_now().await;
                }
                for report in service.expire_due_leases().await {
                    revoked_pids.extend(report.terminated_pids);
                }
                let mut live = Vec::new();
                for s in active_streams.drain(..) {
                    if s.server_task.is_finished() {
                        retired_streams.push(s.retire().await);
                    } else {
                        live.push(s);
                    }
                }
                active_streams = live;
                if let Some(comp) = active_companion.take() {
                    if comp.server_task.is_finished() || comp.handle.is_finished() {
                        comp.finish_into(0, &mut revoked_comp_handles).await;
                    } else {
                        active_companion = Some(comp);
                    }
                }
            }

            // 9: DesktopFs Takeover trigger & fail-closed screen capture check.
            9 => {
                if rng.random_bool(0.5) {
                    let _ = desktop_fs
                        .trigger_takeover(format!("dst-s{seed}-t{step}"))
                        .await;
                    cov[4] += 1;
                    assert!(
                        desktop_fs.takeover_controller().is_active(),
                        "DST failed on SEED={seed} step={step}: DesktopFs takeover not active"
                    );
                    assert_eq!(
                        read_fs_file(desktop_fs.as_ref(), "/screen").await,
                        Err(ErrorCode::NoAccess),
                        "DST failed on SEED={seed} step={step}: screen capture under Takeover"
                    );
                } else {
                    desktop_fs.release_takeover().await;
                    let _ = read_fs_file(desktop_fs.as_ref(), "/status").await;
                }
            }

            // 10: BrowserFs tab open + takeover + unsigned / forged-MAC release attack.
            10 => {
                if browser_tabs.is_empty() || (browser_tabs.len() < 3 && rng.random_bool(0.4)) {
                    let cmd = format!("open https://example.com/s{seed}/t{step}\n");
                    if write_fs_file(browser_fs.as_ref(), "/ctl", cmd.as_bytes())
                        .await
                        .is_ok()
                    {
                        let st: BrowserStatusSnapshot = serde_json::from_slice(
                            &read_fs_file(browser_fs.as_ref(), "/status").await.unwrap(),
                        )
                        .unwrap();
                        if let Some(tid) = st.last_opened_tab_id
                            && !browser_tabs.contains(&tid)
                        {
                            browser_tabs.push(tid);
                        }
                    }
                }
                if !browser_tabs.is_empty() {
                    let tid = browser_tabs[rng.random_range(0..browser_tabs.len())].clone();
                    if !expected_takeovers.contains(&tid) {
                        let reason = ["login", "mfa", "manual"][rng.random_range(0..3)];
                        let cmd = format!("takeover {tid} {reason}\n");
                        write_fs_file(browser_fs.as_ref(), "/ctl", cmd.as_bytes())
                            .await
                            .unwrap();
                        expected_takeovers.insert(tid.clone());
                    }
                    let bad = if rng.random_bool(0.5) {
                        format!("release {tid}\n")
                    } else {
                        format!(
                            "release {tid} {}\n",
                            compute_browser_release_mac(&browser_key, "x")
                        )
                    };
                    assert_eq!(
                        write_fs_file(browser_fs.as_ref(), "/ctl", bad.as_bytes()).await,
                        Err(ErrorCode::NoAccess),
                        "DST failed on SEED={seed} step={step}: unsigned/forged browser release"
                    );
                    assert_eq!(
                        read_fs_file(browser_fs.as_ref(), &format!("/tabs/{tid}/screenshot.png"))
                            .await,
                        Err(ErrorCode::NoAccess),
                        "DST failed on SEED={seed} step={step}: screenshot during takeover"
                    );
                }
            }

            // 11: Host-signed browser takeover release (legitimate operation).
            _ => {
                if let Some(tid) = expected_takeovers.iter().next().cloned() {
                    let cmd = format!(
                        "release {tid} {}\n",
                        compute_browser_release_mac(&browser_key, &tid)
                    );
                    write_fs_file(browser_fs.as_ref(), "/ctl", cmd.as_bytes())
                        .await
                        .expect("Host-signed browser release must succeed");
                    expected_takeovers.remove(&tid);
                    expected_signed_releases += 1;
                    cov[5] += 1;
                }
            }
        }

        // ---- Per-step invariant assertions ----
        for retired in retired_streams.drain(..) {
            retired
                .assert_no_leaked_fids(seed, &format!("step={step}"))
                .await;
        }
        if let Ok(bytes) = read_fs_file(root_mount, "/agent/root/io/input").await {
            let text = String::from_utf8_lossy(&bytes);
            for marker in &uncommitted_markers {
                assert!(
                    !text.contains(marker),
                    "DST failed on SEED={seed} step={step}: uncommitted write `{marker}` committed"
                );
            }
        }
        for yid in [&yield_confirm, &yield_mount] {
            if !owner_mobile_approved.contains(yid) {
                let raw = read_fs_file(root_mount, &format!("/agent/root/requests/{yid}/status"))
                    .await
                    .unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&raw).trim(),
                    "pending",
                    "DST failed on SEED={seed} step={step}: human-only yield {yid} approved without OwnerMobile"
                );
            }
        }
        assert_revoked_comp_handles(seed, &format!("step={step}"), &revoked_comp_handles).await;
        let term_empty = companion_ns
            .snapshot()
            .union_at(COMPANION_TERM_MOUNT_PATH)
            .is_empty();
        let mgr_mounted = companion_mgr.status().await.mounted;
        if active_companion.is_none() {
            assert!(
                !mgr_mounted && term_empty,
                "DST failed on SEED={seed} step={step}: /mnt/term still mounted"
            );
        } else if let Some(comp) = &active_companion
            && !mgr_mounted
        {
            assert!(
                comp.desktop.takeover_controller().is_active() || term_empty,
                "DST failed on SEED={seed} step={step}: companion gen {} desynced",
                comp.mount_gen
            );
        }
        assert_eq!(
            browser_backend.takeover_tabs(),
            expected_takeovers,
            "DST failed on SEED={seed} step={step}: browser takeover mismatch"
        );
        assert_eq!(
            browser_backend.release_call_count(),
            expected_signed_releases,
            "DST failed on SEED={seed} step={step}: unsigned browser release observed"
        );
    }

    // ---- End-of-seed teardown & global leak checks ----
    for s in active_streams.drain(..) {
        let _ = service.revoke_peer(&s.peer_id).await;
        revoked_pids.push(s.entry_pid);
        s.retire()
            .await
            .assert_no_leaked_fids(seed, "seed_end")
            .await;
    }
    for peer_id in peers.keys() {
        revoked_pids.extend(service.revoke_peer(peer_id).await.terminated_pids);
    }
    if let Some(comp) = active_companion.take() {
        comp.finish_into(2, &mut revoked_comp_handles).await;
    }
    assert_revoked_comp_handles(seed, "seed_end", &revoked_comp_handles).await;
    assert!(
        !companion_mgr.status().await.mounted,
        "DST failed on SEED={seed}: /mnt/term still mounted at seed end"
    );
    assert_eq!(
        RemoteAccessService::remote_open_fids(),
        0,
        "DST failed on SEED={seed}: remote_open_fids leaked non-zero count"
    );
    let procfs = service.procfs();
    for pid in revoked_pids {
        let status = procfs.try_observe_process_lifecycle(pid).map(|(s, _)| s);
        assert!(
            matches!(status, None | Some(Status::Exited)),
            "DST failed on SEED={seed}: revoked entry pid {pid:?} still alive ({status:?})"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn deterministic_fault_simulation_across_remote_companion_desktop_browser() {
    let runtime = tempfile::tempdir_in("/tmp").expect("dst tempdir");
    let paths = HostEndpointPaths::from_endpoint_dir(&runtime.path().join("run")).expect("paths");
    let cfg = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(cfg, paths).await.expect("boot host");
    let service = host.enable_remote_access().await.expect("remote access");
    let root_pid = host.root_pid();
    let root_ns = host.live_namespace_for_pid(root_pid).await.expect("ns");
    let root_mount = MountFs::from_live_namespace(root_ns);

    let seeds = selected_seeds();
    let full_run = std::env::var("ALAN_DST_SEED").is_err();
    assert!(
        !full_run || seeds.len() >= 100,
        "DST must execute at least 100 deterministic seeds by default"
    );
    let mut cov = [0u64; 6];
    for seed in seeds {
        run_single_seed(seed, &service, &root_mount, root_pid, &mut cov).await;
    }
    if full_run {
        assert!(cov.iter().all(|&n| n > 0), "DST coverage gap: {cov:?}");
    }
}
