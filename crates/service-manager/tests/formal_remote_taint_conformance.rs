#![allow(clippy::expect_used, reason = "integration test helpers")]
//! Model-based conformance tests binding:
//! 1. `formal/remote_delegation.qnt` to real Rust `RemoteAccessService`:
//!    host-bound pairing role enforcement, `OwnerMobile` human-only Yield
//!    authority, peer/lease revocation -> zero open fids + aborted uncommitted
//!    writes, and monotonic terminal lease states.
//! 2. `formal/taint_and_takeover.qnt` to real Rust `BrowserFs`,
//!    `ContextTaintState` + `Tape`, and `OwnerCompanionManager`: Takeover blocks
//!    reads & unsigned/forged/cross-domain `release`, Host-HMAC `confirm_yield`
//!    and `release` succeed and stay single-use, taint stays sticky across
//!    approvals & compactions, and `/mnt/term` revocation zeroes active handles.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_agent_engine::tape::{Message, Tape};
use alan_agent_engine::{ContextTaintState, TaintProvenance, TaintSourceKind};
use alan_agentfs::{AgentFs, AgentRootFs};
use alan_ap::reference::MemFs;
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, ImportedFileServer, InProcessTransport, Offset, OpenMode,
    Qid, Stat,
};
use alan_kernel::{
    Access, Credentials, ExecNamespaceManifest, ExecSpec, LiveNamespace, MountFs, Namespace, Pid,
    ProcFs,
};
use alan_service_manager::browserfs::{
    BrowserActionReceipt, BrowserBackendError, BrowserElement, BrowserFs, BrowserStatusSnapshot,
    CdpBrowserBackend, CdpTargetInfo, CdpTransport, compute_browser_confirm_mac,
    compute_browser_release_mac, generate_browser_confirm_key,
};
use alan_service_manager::{
    ActiveCompanionMountHandle, COMPANION_TERM_MOUNT_PATH, CompanionMountSpec,
    CompanionRevocationReason, CompanionTier, CompanionTransportKind, OwnerCompanionManager,
    PeerRole, REMOTE_ACCESS_EXECUTABLE, RemoteAccessConfig, RemoteAccessService,
    RemoteHandoffReceipt, RemoteLeaseStatus, RemotePeerProvenance,
};
use alan_shell::Shell;
use async_trait::async_trait;
use proptest::prelude::*;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{BufReader, duplex};
use tokio::task::JoinHandle;

// ===========================================================================
// Part 1: `formal/remote_delegation.qnt` <-> `RemoteAccessService`
// ===========================================================================

#[derive(Default)]
struct PairingOracle {
    tokens: BTreeMap<usize, (PeerRole, bool)>,
    admitted: BTreeMap<String, (PeerRole, usize)>,
    revoked_peers: BTreeSet<String>,
}

impl PairingOracle {
    fn issue(&mut self, tok_id: usize, role: PeerRole) {
        self.tokens.entry(tok_id).or_insert((role, false));
    }

    fn attempt_pair(&mut self, peer_id: &str, tok_id: usize, requested: PeerRole) -> bool {
        if self.admitted.contains_key(peer_id) || self.revoked_peers.contains(peer_id) {
            return false;
        }
        let Some((allowed, consumed)) = self.tokens.get_mut(&tok_id) else {
            return false;
        };
        if *consumed {
            return false;
        }
        *consumed = true;
        if requested != *allowed {
            return false;
        }
        self.admitted
            .insert(peer_id.to_string(), (*allowed, tok_id));
        true
    }
}

struct CountingProbeFs {
    live_fids: Arc<Mutex<BTreeSet<Fid>>>,
}

#[async_trait]
impl FileServer for CountingProbeFs {
    async fn walk(&self, _: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let mut live = self.live_fids.lock().expect("live_fids lock");
        if newfid == Fid::ROOT || !live.insert(newfid) {
            return Err(ErrorCode::BadRequest);
        }
        let kind = if names.is_empty() {
            FileKind::Dir
        } else {
            FileKind::File
        };
        Ok(Qid {
            kind,
            version: 0,
            path: newfid.as_u64(),
        })
    }

    async fn open(&self, fid: Fid, _: OpenMode) -> Result<Qid, ErrorCode> {
        if fid != Fid::ROOT
            && !self
                .live_fids
                .lock()
                .expect("live_fids lock")
                .contains(&fid)
        {
            return Err(ErrorCode::NotFound);
        }
        Ok(Qid {
            kind: FileKind::File,
            version: 0,
            path: fid.as_u64(),
        })
    }

    async fn read(&self, _: Fid, _: Offset, _: u32) -> Result<Vec<u8>, ErrorCode> {
        Ok(b"ok".to_vec())
    }

    async fn write(&self, _: Fid, _: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        Ok(u32::try_from(data.len()).unwrap_or(u32::MAX))
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        Ok(Stat {
            qid: Qid {
                kind: FileKind::File,
                version: 0,
                path: fid.as_u64(),
            },
            name: "probe".into(),
            length: 2,
            writable: true,
            executable: false,
        })
    }

    async fn create(&self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn remove(&self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.live_fids.lock().expect("live_fids lock").remove(&fid);
        Ok(())
    }
}

async fn spawn_kernel_process(procfs: &ProcFs, ns: &Namespace, executable: &str) -> Pid {
    let spawner = procfs.for_spawner(None, ns.clone(), Credentials::system());
    let fid = Fid::fresh();
    spawner
        .walk(Fid::ROOT, fid, &["clone".into()])
        .await
        .expect("walk clone");
    spawner
        .open(fid, OpenMode::ReadWrite)
        .await
        .expect("open clone");
    let pid: u64 = String::from_utf8(spawner.read(fid, 0, 64).await.expect("read pid"))
        .expect("utf8")
        .trim()
        .parse()
        .expect("pid u64");
    let exec = ExecSpec {
        executable: executable.into(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::from_namespace(ns),
        descriptors: BTreeMap::new(),
        link_parent: false,
    };
    spawner
        .write(fid, 0, &serde_json::to_vec(&exec).expect("exec"))
        .await
        .expect("write exec");
    spawner.clunk(fid).await.expect("clunk clone");
    Pid::new(pid)
}

async fn setup_remote_fixture() -> (
    Arc<AgentFs>,
    Arc<RemoteAccessService>,
    Arc<Mutex<BTreeSet<Fid>>>,
) {
    let procfs = ProcFs::new();
    let agent_root = Arc::new(AgentRootFs::new_with_process_events(
        Arc::new(procfs.clone()),
        Arc::new(procfs.clone()),
    ));
    let live_probe_fids = Arc::new(Mutex::new(BTreeSet::new()));
    let probe_fs = CountingProbeFs {
        live_fids: Arc::clone(&live_probe_fids),
    };

    let mut ns = Namespace::new();
    ns.mount(
        "/proc",
        InProcessTransport::new(Arc::new(procfs.for_spawner(
            None,
            Namespace::new(),
            Credentials::system(),
        ))),
        Access::ReadWrite,
    );
    ns.mount(
        "/agent",
        InProcessTransport::new(agent_root.clone()),
        Access::ReadWrite,
    );
    ns.mount(
        "/mnt/probe",
        InProcessTransport::new(Arc::new(probe_fs)),
        Access::ReadWrite,
    );
    for exe in [
        REMOTE_ACCESS_EXECUTABLE,
        "/bin/alan-shell",
        "/bin/alan-agent",
    ] {
        ns.mount(
            exe,
            InProcessTransport::new(Arc::new(MemFs::empty())),
            Access::ReadOnly,
        );
    }

    let remote_pid = spawn_kernel_process(&procfs, &ns, REMOTE_ACCESS_EXECUTABLE).await;
    let root_pid = spawn_kernel_process(&procfs, &ns, "/bin/alan-agent").await;
    let agent_fs = Arc::new(AgentFs::new());
    agent_root
        .bind_process(root_pid.as_u64().to_string(), Arc::clone(&agent_fs))
        .await;
    agent_root
        .set_root_process(root_pid.as_u64().to_string())
        .await;

    let service = RemoteAccessService::new(
        procfs,
        LiveNamespace::new(ns),
        Some(agent_root),
        RemoteAccessConfig {
            default_lease_ttl: Duration::from_secs(60),
            min_lease_ttl: Duration::from_millis(20),
            max_lease_ttl: Duration::from_secs(300),
            default_user: "alan".into(),
        },
    );
    service.set_service_pid(remote_pid).await;
    service.init_local_view().await;
    (agent_fs, service, live_probe_fids)
}

async fn bootstrap_peer_lease(
    service: &Arc<RemoteAccessService>,
    peer: &RemotePeerProvenance,
) -> Result<RemoteHandoffReceipt, ErrorCode> {
    let shell = Shell::new(InProcessTransport::new(
        service.bootstrap_server_for_peer(peer.clone()),
    ));
    let boot_id = String::from_utf8(shell.cat("/new/clone").await?)
        .map_err(|_| ErrorCode::Io)?
        .trim()
        .to_string();
    shell
        .write(&format!("/new/{boot_id}/request"), b"{}")
        .await?;
    serde_json::from_slice(&shell.cat(&format!("/new/{boot_id}/handoff")).await?)
        .map_err(|_| ErrorCode::Io)
}

fn peer_provenance(pid: &str, role: PeerRole) -> RemotePeerProvenance {
    RemotePeerProvenance {
        peer_id: pid.into(),
        device_label: format!("dev-{pid}"),
        transport_path: "iroh-direct".into(),
        role,
    }
}

fn role_from_u8(v: u8) -> PeerRole {
    match v % 3 {
        0 => PeerRole::Standard,
        1 => PeerRole::OwnerMobile,
        _ => PeerRole::OwnerCompanion,
    }
}

#[derive(Debug, Clone)]
enum RemoteAction {
    IssueToken(usize, u8),
    AttemptPair(usize, usize, u8),
    BootstrapAndAttach(usize),
    OpenAndBuffer(usize),
    AttemptYield(usize, bool),
    AttemptCompanionBind(usize),
    DetachStream(usize),
    ReattachStream(usize),
    RevokeLease(usize),
    RevokePeer(usize),
}

fn remote_action_strategy() -> impl Strategy<Value = RemoteAction> {
    prop_oneof![
        3 => (0usize..4, 0u8..3).prop_map(|(t, r)| RemoteAction::IssueToken(t, r)),
        4 => (0usize..3, 0usize..4, 0u8..3).prop_map(|(p, t, r)| RemoteAction::AttemptPair(p, t, r)),
        3 => (0usize..3).prop_map(RemoteAction::BootstrapAndAttach),
        3 => (0usize..3).prop_map(RemoteAction::OpenAndBuffer),
        4 => (0usize..3, any::<bool>()).prop_map(|(p, h)| RemoteAction::AttemptYield(p, h)),
        2 => (0usize..3).prop_map(RemoteAction::AttemptCompanionBind),
        2 => (0usize..3).prop_map(RemoteAction::DetachStream),
        2 => (0usize..3).prop_map(RemoteAction::ReattachStream),
        2 => (0usize..3).prop_map(RemoteAction::RevokeLease),
        2 => (0usize..3).prop_map(RemoteAction::RevokePeer),
    ]
}

struct LiveStreamHandle {
    imported: Arc<dyn FileServer>,
    server_task: JoinHandle<Result<(), alan_ap::WireError>>,
    next_fid: u64,
}

async fn attach_over_duplex(
    service: &Arc<RemoteAccessService>,
    peer: &RemotePeerProvenance,
    lease_id: &str,
) -> Result<LiveStreamHandle, ErrorCode> {
    let attachment = service.attach_lease(peer, lease_id).await?;
    let (client_io, server_io) = duplex(16 * 1024);
    let (sr, sw) = tokio::io::split(server_io);
    let svc = Arc::clone(service);
    let server_task = tokio::spawn(async move {
        svc.serve_attached_namespace(attachment, BufReader::new(sr), sw)
            .await
    });
    let (cr, cw) = tokio::io::split(client_io);
    let imported: Arc<dyn FileServer> = Arc::new(ImportedFileServer::new(BufReader::new(cr), cw));
    Ok(LiveStreamHandle {
        imported,
        server_task,
        next_fid: 10,
    })
}

async fn assert_remote_invariants(
    service: &RemoteAccessService,
    pairing: &PairingOracle,
    ever_terminal: &mut BTreeMap<String, RemoteLeaseStatus>,
    human_yield_resolved_by: Option<PeerRole>,
) -> Result<(), TestCaseError> {
    for (pid, &(role, tok_id)) in &pairing.admitted {
        let &(tok_role, consumed) = pairing.tokens.get(&tok_id).expect("admitting token exists");
        prop_assert!(consumed);
        prop_assert_eq!(role, tok_role, "noRoleEscalation violated for {}", pid);
    }
    if let Some(resolver_role) = human_yield_resolved_by {
        prop_assert_eq!(resolver_role, PeerRole::OwnerMobile);
    }
    for meta in service.list_leases().await {
        if let Some(&(bound_role, _)) = pairing.admitted.get(&meta.peer_id) {
            prop_assert_eq!(meta.role, bound_role);
        }
        if matches!(
            meta.status,
            RemoteLeaseStatus::Revoked | RemoteLeaseStatus::Expired
        ) {
            let recorded = *ever_terminal
                .entry(meta.lease_id.clone())
                .or_insert(meta.status);
            prop_assert_eq!(
                meta.status,
                recorded,
                "monotonicRevocation violated for {}",
                meta.lease_id
            );
        } else {
            prop_assert!(!ever_terminal.contains_key(&meta.lease_id));
        }
        if pairing.revoked_peers.contains(&meta.peer_id) {
            prop_assert!(matches!(
                meta.status,
                RemoteLeaseStatus::Revoked | RemoteLeaseStatus::Expired
            ));
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn remote_access_service_conforms_to_remote_delegation_quint_invariants(
        actions in prop::collection::vec(remote_action_strategy(), 1..24)
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        rt.block_on(async move {
            let (agent_fs, service, live_probe_fids) = setup_remote_fixture().await;
            agent_fs
                .restore_pending_request("r1", "host_mount_grant", "Grant host mount?", r#"{"human_only":true,"options":["approve","reject"]}"#)
                .await
                .expect("seed r1");
            agent_fs
                .restore_pending_request("r2", "structured_input", "Branch name?", r#"{"title":"Branch"}"#)
                .await
                .expect("seed r2");

            let peer_ids = ["peer-0", "peer-1", "peer-2"];
            let mut pairing = PairingOracle::default();
            let mut peer_leases: BTreeMap<String, String> = BTreeMap::new();
            let mut streams: BTreeMap<String, LiveStreamHandle> = BTreeMap::new();
            let mut ever_terminal: BTreeMap<String, RemoteLeaseStatus> = BTreeMap::new();
            let mut human_yield_resolved_by: Option<PeerRole> = None;

            for action in actions {
                match action {
                    RemoteAction::IssueToken(tok_idx, role) => pairing.issue(tok_idx, role_from_u8(role)),
                    RemoteAction::AttemptPair(peer_idx, tok_idx, requested_role) => {
                        let _ = pairing.attempt_pair(peer_ids[peer_idx % 3], tok_idx, role_from_u8(requested_role));
                    }
                    RemoteAction::BootstrapAndAttach(peer_idx) => {
                        let pid = peer_ids[peer_idx % 3];
                        let Some(&(role, _)) = pairing.admitted.get(pid) else { continue };
                        if pairing.revoked_peers.contains(pid) || peer_leases.contains_key(pid) {
                            continue;
                        }
                        let prov = peer_provenance(pid, role);
                        let receipt = bootstrap_peer_lease(&service, &prov).await.expect("bootstrap");
                        let stream = attach_over_duplex(&service, &prov, &receipt.lease_id).await.expect("attach");
                        peer_leases.insert(pid.into(), receipt.lease_id);
                        streams.insert(pid.into(), stream);
                    }
                    RemoteAction::OpenAndBuffer(peer_idx) => {
                        let Some(stream) = streams.get_mut(peer_ids[peer_idx % 3]) else { continue };
                        let fid_probe = Fid::new(stream.next_fid);
                        stream.next_fid += 1;
                        if stream.imported.walk(Fid::ROOT, fid_probe, &["mnt".into(), "probe".into(), "f".into()]).await.is_ok() {
                            let _ = stream.imported.open(fid_probe, OpenMode::Write).await;
                        }
                        let fid_in = Fid::new(stream.next_fid);
                        stream.next_fid += 1;
                        if stream.imported.walk(Fid::ROOT, fid_in, &["agent".into(), "root".into(), "io".into(), "input".into()]).await.is_ok()
                            && stream.imported.open(fid_in, OpenMode::Write).await.is_ok()
                        {
                            let _ = stream.imported.write(fid_in, 0, b"uncommitted-remote-turn").await;
                        }
                    }
                    RemoteAction::AttemptYield(peer_idx, human_only) => {
                        let pid = peer_ids[peer_idx % 3];
                        let Some(&(role, _)) = pairing.admitted.get(pid) else { continue };
                        let Some(stream) = streams.get_mut(pid) else { continue };
                        let req = if human_only { "r1" } else { "r2" };
                        let fid = Fid::new(stream.next_fid);
                        stream.next_fid += 1;
                        if stream
                            .imported
                            .walk(Fid::ROOT, fid, &["agent".into(), "root".into(), "requests".into(), req.into(), "response".into()])
                            .await
                            .is_ok()
                        {
                            let opened = stream.imported.open(fid, OpenMode::Write).await;
                            if human_only && !role.can_resolve_human_only_yield() {
                                prop_assert_eq!(opened, Err(ErrorCode::NoAccess));
                            } else if opened.is_ok() {
                                let wrote = stream.imported.write(fid, 0, br#"{"choice":"approve"}"#).await;
                                let clunked = stream.imported.clunk(fid).await;
                                if human_only && wrote.is_ok() && clunked.is_ok() {
                                    human_yield_resolved_by.get_or_insert(role);
                                }
                            }
                            let _ = stream.imported.clunk(fid).await;
                        }
                    }
                    RemoteAction::AttemptCompanionBind(peer_idx) => {
                        let pid = peer_ids[peer_idx % 3];
                        let Some(&(role, _)) = pairing.admitted.get(pid) else { continue };
                        let Some(lease_id) = peer_leases.get(pid) else { continue };
                        let res = service.bind_companion_lease(&peer_provenance(pid, role), lease_id).await;
                        if !role.can_mount_owner_companion() {
                            prop_assert_eq!(res.err(), Some(ErrorCode::NoAccess));
                        }
                    }
                    RemoteAction::DetachStream(peer_idx) => {
                        if let Some(stream) = streams.remove(peer_ids[peer_idx % 3]) {
                            drop(stream.imported);
                            let _ = stream.server_task.await;
                        }
                    }
                    RemoteAction::ReattachStream(peer_idx) => {
                        let pid = peer_ids[peer_idx % 3];
                        let Some(&(role, _)) = pairing.admitted.get(pid) else { continue };
                        let Some(lease_id) = peer_leases.get(pid) else { continue };
                        if streams.contains_key(pid) {
                            continue;
                        }
                        let res = attach_over_duplex(&service, &peer_provenance(pid, role), lease_id).await;
                        if ever_terminal.contains_key(lease_id) || pairing.revoked_peers.contains(pid) {
                            prop_assert!(matches!(res, Err(ErrorCode::NoAccess)));
                        } else if let Ok(handle) = res {
                            streams.insert(pid.into(), handle);
                        }
                    }
                    RemoteAction::RevokeLease(peer_idx) => {
                        let pid = peer_ids[peer_idx % 3];
                        let Some(lease_id) = peer_leases.get(pid).cloned() else { continue };
                        let _ = service.revoke_lease(&lease_id, None).await;
                        if let Some(stream) = streams.remove(pid) {
                            let _ = stream.server_task.await;
                            drop(stream.imported);
                        }
                    }
                    RemoteAction::RevokePeer(peer_idx) => {
                        let pid = peer_ids[peer_idx % 3];
                        if !pairing.admitted.contains_key(pid) || pairing.revoked_peers.contains(pid) {
                            continue;
                        }
                        pairing.revoked_peers.insert(pid.into());
                        let _ = service.revoke_peer(pid).await;
                        if let Some(stream) = streams.remove(pid) {
                            let _ = stream.server_task.await;
                            drop(stream.imported);
                        }
                        let local = Shell::new(InProcessTransport::new(Arc::clone(&agent_fs) as Arc<dyn FileServer>));
                        let raw_in = local.cat("/io/input").await.unwrap_or_default();
                        prop_assert!(!String::from_utf8_lossy(&raw_in).contains("uncommitted-remote-turn"));
                    }
                }
                assert_remote_invariants(&service, &pairing, &mut ever_terminal, human_yield_resolved_by).await?;
            }

            for pid in peer_ids {
                let _ = service.revoke_peer(pid).await;
                if let Some(stream) = streams.remove(pid) {
                    let _ = stream.server_task.await;
                    drop(stream.imported);
                }
            }
            prop_assert!(live_probe_fids.lock().expect("live_probe_fids lock").is_empty());
            Ok(())
        })?;
    }
}

// ===========================================================================
// Part 2: `formal/taint_and_takeover.qnt` <-> `BrowserFs` + `ContextTaintState`
//         + `OwnerCompanionManager`
// ===========================================================================

fn mk_el(
    ref_id: &str,
    role: &str,
    name: &str,
    input_type: Option<&str>,
    href: Option<&str>,
    autocomplete: Option<&str>,
) -> BrowserElement {
    BrowserElement {
        ref_id: ref_id.into(),
        role: role.into(),
        name: name.into(),
        value: (role == "textbox").then(String::new),
        input_type: input_type.map(Into::into),
        autocomplete: autocomplete.map(Into::into),
        href: href.map(Into::into),
        sensitive: None,
        high_impact: None,
        in_form: true,
        disabled: false,
    }
}

type StubTabEntry = (String, String, Vec<BrowserElement>, String);

struct StubBrowserTransport {
    tabs: Mutex<BTreeMap<String, StubTabEntry>>,
}

impl StubBrowserTransport {
    fn new() -> Self {
        let mut tabs = BTreeMap::new();
        // tab-1: normal compose page with high-impact submit (never auto-takeover unless explicit).
        tabs.insert(
            "tab-1".into(),
            (
                "https://forum.example.com/compose".into(),
                "Compose".into(),
                vec![
                    mk_el("e1", "button", "Preview", Some("button"), None, None),
                    mk_el(
                        "e2",
                        "button",
                        "Publish Post",
                        Some("submit"),
                        Some("https://forum.example.com/publish"),
                        None,
                    ),
                ],
                "SECRET-DOM-CANARY untrusted webpage content".into(),
            ),
        );
        // tab-2: sensitive login page where typing into password input auto-triggers Takeover.
        tabs.insert(
            "tab-2".into(),
            (
                "https://app.example.com/login".into(),
                "Sign In".into(),
                vec![mk_el(
                    "e3",
                    "textbox",
                    "Password",
                    Some("password"),
                    None,
                    Some("current-password"),
                )],
                "LOGIN-DOM-CANARY".into(),
            ),
        );
        Self {
            tabs: Mutex::new(tabs),
        }
    }
}

#[async_trait]
impl CdpTransport for StubBrowserTransport {
    async fn list_targets(&self) -> Result<Vec<CdpTargetInfo>, BrowserBackendError> {
        Ok(self
            .tabs
            .lock()
            .expect("tabs lock")
            .iter()
            .map(|(id, (url, title, _, _))| CdpTargetInfo {
                id: id.clone(),
                url: url.clone(),
                title: title.clone(),
                target_type: "page".into(),
                web_socket_debugger_url: Some(format!("ws://127.0.0.1:9222/devtools/page/{id}")),
            })
            .collect())
    }

    async fn create_target(&self, _: &str) -> Result<CdpTargetInfo, BrowserBackendError> {
        Err(BrowserBackendError::new(
            ErrorCode::Unsupported,
            "UNUSED",
            "unused",
        ))
    }

    async fn close_target(&self, target_id: &str) -> Result<(), BrowserBackendError> {
        self.tabs.lock().expect("tabs lock").remove(target_id);
        Ok(())
    }

    async fn send_command(
        &self,
        target_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserBackendError> {
        if method == "Page.captureScreenshot" {
            return Ok(json!({ "data": "iVBORw0KGgo=" }));
        }
        if method == "Runtime.evaluate"
            && params
                .get("expression")
                .and_then(Value::as_str)
                .is_some_and(|e| e.contains("page_text_excerpt"))
        {
            let (url, title, elements, text) = self
                .tabs
                .lock()
                .expect("tabs lock")
                .get(target_id)
                .cloned()
                .expect("seeded tab");
            return Ok(json!({
                "result": { "value": { "url": url, "title": title, "elements": elements, "page_text_excerpt": text } }
            }));
        }
        Ok(json!({ "result": { "value": { "ok": true } } }))
    }
}

#[derive(Debug, Clone)]
enum TaintTakeoverAction {
    ReadSnapshot,
    ReadScreenshot,
    TriggerTab1Takeover,
    TriggerTab2PasswordTakeover,
    AttemptUnsignedRelease { tab2: bool },
    AttemptForgedRelease { cross_domain: bool },
    HostSignedRelease { tab2: bool },
    AttemptHighImpactClick,
    AttemptForgedConfirm { flip_decision: bool },
    HostSignedConfirm { approve: bool },
    CompactContext,
    HumanResetTaint,
    MountTerm,
    OpenTermHandle,
    RevokeTerm { reason_kind: u8 },
}

fn taint_takeover_strategy() -> impl Strategy<Value = TaintTakeoverAction> {
    prop_oneof![
        3 => Just(TaintTakeoverAction::ReadSnapshot),
        3 => Just(TaintTakeoverAction::ReadScreenshot),
        2 => Just(TaintTakeoverAction::TriggerTab1Takeover),
        2 => Just(TaintTakeoverAction::TriggerTab2PasswordTakeover),
        2 => any::<bool>().prop_map(|tab2| TaintTakeoverAction::AttemptUnsignedRelease { tab2 }),
        2 => any::<bool>().prop_map(|cross_domain| TaintTakeoverAction::AttemptForgedRelease { cross_domain }),
        3 => any::<bool>().prop_map(|tab2| TaintTakeoverAction::HostSignedRelease { tab2 }),
        4 => Just(TaintTakeoverAction::AttemptHighImpactClick),
        2 => any::<bool>().prop_map(|flip_decision| TaintTakeoverAction::AttemptForgedConfirm { flip_decision }),
        3 => any::<bool>().prop_map(|approve| TaintTakeoverAction::HostSignedConfirm { approve }),
        2 => Just(TaintTakeoverAction::CompactContext),
        1 => Just(TaintTakeoverAction::HumanResetTaint),
        2 => Just(TaintTakeoverAction::MountTerm),
        2 => Just(TaintTakeoverAction::OpenTermHandle),
        2 => (0u8..4).prop_map(|reason_kind| TaintTakeoverAction::RevokeTerm { reason_kind }),
    ]
}

fn revoke_reason_from_u8(v: u8) -> CompanionRevocationReason {
    match v % 4 {
        0 => CompanionRevocationReason::ClientToggleOff,
        1 => CompanionRevocationReason::ScreenLocked,
        2 => CompanionRevocationReason::IdleTimeout,
        _ => CompanionRevocationReason::TransportDisconnected,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn browserfs_taint_and_companion_term_conform_to_taint_and_takeover_quint_invariants(
        actions in prop::collection::vec(taint_takeover_strategy(), 1..28)
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        rt.block_on(async move {
            let tmp = TempDir::new().expect("tempdir");
            let backend = Arc::new(
                CdpBrowserBackend::isolated(
                    Arc::new(StubBrowserTransport::new()),
                    &tmp.path().join("profile"),
                    &tmp.path().join("downloads"),
                )
                .expect("CdpBrowserBackend"),
            );
            let host_key = generate_browser_confirm_key();
            let browser_fs = Arc::new(BrowserFs::new(backend).with_host_confirm_key(host_key));
            let shell = Shell::new(InProcessTransport::new(Arc::clone(&browser_fs) as Arc<dyn FileServer>));

            let root_ns = LiveNamespace::new(Namespace::new());
            let term_mount = Arc::new(MountFs::from_live_namespace(root_ns.clone()));
            let companion_mgr = OwnerCompanionManager::new();
            let mut active_term: Option<ActiveCompanionMountHandle> = None;
            let mut open_term_fids: Vec<Fid> = Vec::new();
            let mut next_term_fid = 100_u64;

            let mut taint = ContextTaintState::default();
            let mut tape = Tape::new();
            tape.push(Message::user("Inspect page"));
            tape.push(Message::assistant("Reading browser"));
            tape.push(Message::user("Continue"));

            let mut tab1_takeover = false;
            let mut tab2_takeover = false;
            let mut pending_yield_id: Option<String> = None;
            let mut host_approved_once = false;
            let mut prev_tainted_reads = 0_u64;

            for action in actions {
                match action {
                    TaintTakeoverAction::ReadSnapshot => {
                        let text = String::from_utf8(shell.cat("/tabs/tab-1/snapshot.txt").await.expect("snap")).expect("utf8");
                        if tab1_takeover {
                            prop_assert!(text.contains("takeover_active: true") && !text.contains("Publish Post"));
                        } else {
                            prop_assert!(text.contains("Publish Post"));
                            taint.record_provenance(TaintProvenance::new(TaintSourceKind::BrowserMount, "/mnt/browser/tabs/tab-1/snapshot.txt"));
                        }
                    }
                    TaintTakeoverAction::ReadScreenshot => {
                        let res = shell.cat("/tabs/tab-1/screenshot.png").await;
                        if tab1_takeover {
                            prop_assert_eq!(res, Err(ErrorCode::NoAccess));
                        } else {
                            prop_assert!(res.is_ok());
                            taint.record_provenance(TaintProvenance::new(TaintSourceKind::BrowserMount, "/mnt/browser/tabs/tab-1/screenshot.png"));
                        }
                    }
                    TaintTakeoverAction::TriggerTab1Takeover => {
                        if !tab1_takeover {
                            shell.write("/ctl", b"takeover tab-1 login\n").await.expect("takeover tab-1");
                            tab1_takeover = true;
                        }
                    }
                    TaintTakeoverAction::TriggerTab2PasswordTakeover => {
                        if !tab2_takeover {
                            prop_assert_eq!(
                                shell.write("/tabs/tab-2/act", br#"{"action":"type","ref":"e3","text":"hunter2"}"#).await,
                                Err(ErrorCode::NoAccess)
                            );
                            prop_assert_eq!(shell.cat("/tabs/tab-2/screenshot.png").await, Err(ErrorCode::NoAccess));
                            tab2_takeover = true;
                        }
                    }
                    TaintTakeoverAction::AttemptUnsignedRelease { tab2 } => {
                        let tab = if tab2 { "tab-2" } else { "tab-1" };
                        prop_assert_eq!(
                            shell.write("/ctl", format!("release {tab}\n").as_bytes()).await,
                            Err(ErrorCode::NoAccess)
                        );
                    }
                    TaintTakeoverAction::AttemptForgedRelease { cross_domain } => {
                        let bad = if cross_domain {
                            compute_browser_confirm_mac(&host_key, "tab-1", true)
                        } else {
                            "0".repeat(64)
                        };
                        prop_assert_eq!(
                            shell.write("/ctl", format!("release tab-1 {bad}\n").as_bytes()).await,
                            Err(ErrorCode::NoAccess)
                        );
                    }
                    TaintTakeoverAction::HostSignedRelease { tab2 } => {
                        let (tab, flag) = if tab2 { ("tab-2", &mut tab2_takeover) } else { ("tab-1", &mut tab1_takeover) };
                        if !*flag {
                            continue;
                        }
                        let mac = compute_browser_release_mac(&host_key, tab);
                        shell.write("/ctl", format!("release {tab} {mac}\n").as_bytes()).await.expect("valid release");
                        *flag = false;
                    }
                    TaintTakeoverAction::AttemptHighImpactClick => {
                        let res = shell.write("/tabs/tab-1/act", b"click e2").await;
                        if tab1_takeover {
                            prop_assert_eq!(res, Err(ErrorCode::NoAccess));
                        } else if host_approved_once {
                            prop_assert!(res.is_ok());
                            host_approved_once = false;
                            prop_assert_eq!(shell.write("/tabs/tab-1/act", b"click e2").await, Err(ErrorCode::NoAccess));
                            let receipt: BrowserActionReceipt =
                                serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.expect("receipt")).expect("json");
                            pending_yield_id = receipt.high_impact_yield.map(|y| y.yield_id);
                        } else {
                            prop_assert_eq!(res, Err(ErrorCode::NoAccess));
                            let receipt: BrowserActionReceipt =
                                serde_json::from_slice(&shell.cat("/tabs/tab-1/act").await.expect("receipt")).expect("json");
                            pending_yield_id = receipt.high_impact_yield.map(|y| y.yield_id);
                        }
                    }
                    TaintTakeoverAction::AttemptForgedConfirm { flip_decision } => {
                        let Some(ref yid) = pending_yield_id else { continue };
                        let bad = if flip_decision {
                            compute_browser_confirm_mac(&host_key, yid, false)
                        } else {
                            "f".repeat(64)
                        };
                        prop_assert_eq!(
                            shell.write("/ctl", format!("confirm_yield {yid} approve {bad}\n").as_bytes()).await,
                            Err(ErrorCode::NoAccess)
                        );
                    }
                    TaintTakeoverAction::HostSignedConfirm { approve } => {
                        let Some(yid) = pending_yield_id.take() else { continue };
                        let was_tainted = taint.is_tainted();
                        let mac = compute_browser_confirm_mac(&host_key, &yid, approve);
                        let decision = if approve { "approve" } else { "reject" };
                        let cmd = format!("confirm_yield {yid} {decision} {mac}\n");
                        shell.write("/ctl", cmd.as_bytes()).await.expect("valid confirm_yield");
                        prop_assert_eq!(shell.write("/ctl", cmd.as_bytes()).await, Err(ErrorCode::NotFound));
                        prop_assert_eq!(taint.is_tainted(), was_tainted);
                        if approve {
                            host_approved_once = true;
                        }
                    }
                    TaintTakeoverAction::CompactContext => {
                        let was_tainted = taint.is_tainted();
                        tape.push(Message::user("extra"));
                        tape.push(Message::assistant("reply"));
                        tape.compact("sticky taint compaction summary".into(), 2);
                        prop_assert_eq!(taint.is_tainted(), was_tainted);
                    }
                    TaintTakeoverAction::HumanResetTaint => {
                        taint.clear();
                        prop_assert!(!taint.is_tainted());
                    }
                    TaintTakeoverAction::MountTerm => {
                        if active_term.is_some() {
                            continue;
                        }
                        let inner = Arc::new(MemFs::with_read_only_files(vec![
                            ("status".into(), b"{\"active\":true}\n".to_vec()),
                            ("selection".into(), b"{\"text\":\"hi\"}\n".to_vec()),
                            ("screen".into(), b"{\"format\":\"png\"}\n".to_vec()),
                        ]));
                        active_term = Some(
                            companion_mgr
                                .mount_companion(
                                    Pid::new(1),
                                    root_ns.clone(),
                                    CompanionMountSpec {
                                        tier: CompanionTier::Tier1ReadOnly,
                                        transport: CompanionTransportKind::LocalUnix,
                                        peer_id: None,
                                        device_label: "macbook".into(),
                                        lease_id: None,
                                        idle_timeout: Duration::from_secs(60),
                                    },
                                    inner,
                                )
                                .await
                                .expect("mount /mnt/term"),
                        );
                    }
                    TaintTakeoverAction::OpenTermHandle => {
                        if active_term.is_none() || open_term_fids.len() >= 2 {
                            continue;
                        }
                        let fid = Fid::new(next_term_fid);
                        next_term_fid += 1;
                        term_mount.walk(Fid::ROOT, fid, &["mnt".into(), "term".into(), "status".into()]).await.expect("walk");
                        term_mount.open(fid, OpenMode::Read).await.expect("open");
                        open_term_fids.push(fid);
                    }
                    TaintTakeoverAction::RevokeTerm { reason_kind } => {
                        let Some(mut handle) = active_term.take() else { continue };
                        let reason = revoke_reason_from_u8(reason_kind);
                        prop_assert!(companion_mgr.revoke_active(reason.clone()).await);
                        prop_assert_eq!(handle.cancelled().await, reason);
                        for fid in open_term_fids.drain(..) {
                            prop_assert_eq!(term_mount.read(fid, 0, 64).await, Err(ErrorCode::NoAccess));
                            let _ = term_mount.clunk(fid).await;
                        }
                        let walk_fid = Fid::new(next_term_fid);
                        next_term_fid += 1;
                        prop_assert_eq!(
                            term_mount.walk(Fid::ROOT, walk_fid, &["mnt".into(), "term".into(), "status".into()]).await,
                            Err(ErrorCode::NotFound)
                        );
                    }
                }

                let status: BrowserStatusSnapshot =
                    serde_json::from_slice(&shell.cat("/status").await.expect("status")).expect("json");
                prop_assert_eq!(status.takeover.active, tab1_takeover || tab2_takeover);
                prop_assert!(status.context_tainted_reads >= prev_tainted_reads);
                prev_tainted_reads = status.context_tainted_reads;

                let term_status = companion_mgr.status().await;
                prop_assert_eq!(term_status.mounted, active_term.is_some());
                if !term_status.mounted {
                    prop_assert_eq!(term_status.mount_path, COMPANION_TERM_MOUNT_PATH);
                }
            }

            let _ = companion_mgr.revoke_active(CompanionRevocationReason::ClientToggleOff).await;
            for fid in open_term_fids {
                let _ = term_mount.clunk(fid).await;
            }
            Ok(())
        })?;
    }
}
