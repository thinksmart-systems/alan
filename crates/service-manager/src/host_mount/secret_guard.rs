//! Two-Layer Secret Guard enforcement for `HostMountService`.
//!
//! - Layer 1 structural exclusions (full `~/Library/` on macOS, CLI credential
//!   trees, `.cargo/credentials*`, `.alan`, `.alan-dev`, and Alan stores) are
//!   rejected fail-closed before any pending request is created.
//! - Layer 2 secret-named files (`.env`, `.env.*` excluding example/sample/template
//!   variants, `*.pem`, `*.key`, `*.p12`, `*credentials*.json`) under an active
//!   projection may create a `read_only` single-use human Yield request that
//!   authorizes one bounded read on the live export without creating any
//!   standing grant or widening access to sibling files.

use std::path::Path;

use alan_ap::ErrorCode;
use alan_kernel::Pid;
use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};

use super::{
    HostMountAccess, HostMountGrantRecord, HostMountRequest, HostMountService, HostMountStatus,
    RESERVED_MOUNT_NAMESPACE_ROOTS, State, WORKSTATION_GRANT_ID, WORKSTATION_MOUNT_PATH, audit,
};

/// Logical metadata for a pending single-use Layer 2 secret read confirmation.
///
/// Contains only alan9 namespace paths and logical grant identifiers (never raw
/// Host OS paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretReadOverrideRequest {
    pub request_id: String,
    pub grant_id: String,
    pub namespace_path: String,
    pub relative_path: Vec<String>,
    pub reason: String,
    pub requesting_pid: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SecretReadOverrideTarget {
    pub(super) grant_id: String,
    pub(super) relative_path: Vec<String>,
}

/// Validate a logical Host Mount request against Two-Layer Secret Guard rules.
///
/// Returns:
/// - `Err((ErrorCode::NoAccess, _))` if the request targets a Layer 1 structural
///   exclusion, requests `read_write` on a Layer 2 secret file, or requests a
///   Layer 2 secret file without holding an active parent projection.
/// - `Ok(Some(target))` if the request is a valid `read_only` single-use Layer 2
///   override targeting one file inside an active projection held by the caller.
/// - `Ok(None)` for ordinary Host directory mount requests.
pub(super) fn classify_request_secret_guard(
    state: &State,
    request: &HostMountRequest,
) -> std::result::Result<Option<SecretReadOverrideTarget>, (ErrorCode, anyhow::Error)> {
    let suffix = request
        .namespace_path
        .strip_prefix("/mnt/")
        .ok_or_else(|| {
            (
                ErrorCode::BadRequest,
                anyhow!("Host Mount namespace path must be below /mnt"),
            )
        })?;
    let components: Vec<&str> = suffix.split('/').collect();

    let narrowed_workstation_export = (components.first() == Some(&"workstation"))
        .then(|| {
            state
                .grants
                .get(WORKSTATION_GRANT_ID)
                .filter(|grant| {
                    grant.public.active
                        && grant.public.namespace_path == WORKSTATION_MOUNT_PATH
                        && !grant.export.is_default_home_workstation_root()
                })
                .map(|grant| &grant.export)
        })
        .flatten();
    let is_layer1_for_request = |comps: &[&str]| -> bool {
        if let Some(ws_export) = narrowed_workstation_export {
            let rel_refs = &comps[1..];
            let rel_owned: Vec<String> = rel_refs.iter().map(|s| (*s).to_string()).collect();
            ws_export.is_layer1_excluded(&rel_owned)
                || is_unambiguous_layer1_relative_components(rel_refs)
        } else {
            is_structural_layer1_namespace_components(comps)
        }
    };

    if let Some((grant_id, export, rel)) = find_enclosing_projection(
        state,
        Pid::new(request.requesting_pid),
        &request.namespace_path,
    ) {
        if export.is_layer1_excluded(&rel) {
            return Err((
                ErrorCode::NoAccess,
                anyhow!(
                    "Host Mount request `{}` targets a Layer 1 excluded secret path and cannot be escalated",
                    request.namespace_path
                ),
            ));
        }
        if is_layer1_for_request(&components) {
            return Err((
                ErrorCode::NoAccess,
                anyhow!(
                    "Host Mount request `{}` targets a Layer 1 excluded secret path and cannot be escalated",
                    request.namespace_path
                ),
            ));
        }
        let is_layer2 = export.is_layer2_redacted(&rel)
            || rel
                .last()
                .is_some_and(|name| alan_hostfs::is_layer2_secret_filename(name));
        if is_layer2 {
            if request.access != HostMountAccess::ReadOnly {
                return Err((
                    ErrorCode::NoAccess,
                    anyhow!(
                        "Layer 2 secret file override `{}` must be read_only",
                        request.namespace_path
                    ),
                ));
            }
            return Ok(Some(SecretReadOverrideTarget {
                grant_id,
                relative_path: rel,
            }));
        }
        return Ok(None);
    }

    if is_layer1_for_request(&components) {
        return Err((
            ErrorCode::NoAccess,
            anyhow!(
                "Host Mount request `{}` targets a Layer 1 excluded secret path and cannot be escalated",
                request.namespace_path
            ),
        ));
    }

    if components
        .last()
        .is_some_and(|name| alan_hostfs::is_layer2_secret_filename(name))
    {
        return Err((
            ErrorCode::NoAccess,
            anyhow!(
                "Layer 2 secret file override `{}` requires an active parent Host Mount",
                request.namespace_path
            ),
        ));
    }

    Ok(None)
}

fn find_enclosing_projection(
    state: &State,
    pid: Pid,
    namespace_path: &str,
) -> Option<(
    String,
    std::sync::Arc<dyn super::HostMountExport>,
    Vec<String>,
)> {
    let target = Path::new(namespace_path);
    state
        .grants
        .values()
        .filter(|grant| grant.public.active)
        .flat_map(|grant| {
            grant.projections.iter().filter_map(move |projection| {
                if projection.pid != pid {
                    return None;
                }
                let base = Path::new(&projection.namespace_path);
                let rel_path = target.strip_prefix(base).ok()?;
                let rel: Vec<String> = rel_path
                    .components()
                    .filter_map(|c| c.as_os_str().to_str().map(str::to_string))
                    .collect();
                if rel.is_empty() {
                    return None;
                }
                Some((
                    base.components().count(),
                    grant.public.id.clone(),
                    grant.export.clone(),
                    rel,
                ))
            })
        })
        .max_by_key(|(depth, _, _, _)| *depth)
        .map(|(_, grant_id, export, rel)| (grant_id, export, rel))
}

/// Match canonical Layer 1 structural exclusion paths expressed under `/mnt/...`.
pub(super) fn is_structural_layer1_namespace_components(components: &[&str]) -> bool {
    if components.is_empty() {
        return false;
    }
    let lowered: Vec<String> = components.iter().map(|c| c.to_ascii_lowercase()).collect();
    let lower_refs: Vec<&str> = lowered.iter().map(String::as_str).collect();

    // `/mnt/workstation/<rel...>` maps directly to the Workstation home root,
    // where `Library` and `.docker` are Layer 1 exclusions.
    if lower_refs[0] == "workstation"
        && lower_refs.len() > 1
        && is_home_root_layer1_prefix(&lower_refs[1..])
    {
        return true;
    }

    // Direct Layer 1 dot-credential roots under `/mnt/<name>` (do not reject a
    // legitimate repository mount named `/mnt/library`; real `~/Library` is
    // rejected at the Host export boundary regardless of mount name).
    if is_direct_mount_layer1_prefix(&lower_refs) {
        return true;
    }

    is_unambiguous_layer1_lower_refs(&lower_refs)
}

/// Match unambiguous Layer 1 credential directories/files and Alan stores anywhere in a relative
/// path (safe on both default `$HOME` and narrowed Workstation Read Roots without falsely
/// rejecting a legitimate `~/Developer/library` repository).
pub(crate) fn is_unambiguous_layer1_relative_components(components: &[&str]) -> bool {
    let lowered: Vec<String> = components.iter().map(|c| c.to_ascii_lowercase()).collect();
    let lower_refs: Vec<&str> = lowered.iter().map(String::as_str).collect();
    is_unambiguous_layer1_lower_refs(&lower_refs)
}

fn is_unambiguous_layer1_lower_refs(lower_refs: &[&str]) -> bool {
    // Unambiguous credential directories/files and Alan stores anywhere in the
    // requested path (do not reject project-local `.docker` directories under a
    // repository mount; home-root `~/.docker` is blocked above and by Host export).
    lower_refs.iter().any(|segment| {
        matches!(
            *segment,
            ".ssh"
                | ".aws"
                | ".azure"
                | ".gnupg"
                | ".kube"
                | ".npmrc"
                | ".netrc"
                | ".pypirc"
                | ".alan"
                | ".alan-dev"
        )
    }) || lower_refs.windows(2).any(|pair| {
        matches!(
            pair,
            [".config", "gh" | "gcloud"] | ["alan", "host store" | "system store"]
        ) || (pair[0] == ".cargo" && pair[1].starts_with("credentials"))
    })
}

fn is_home_root_layer1_prefix(rel: &[&str]) -> bool {
    rel.first().is_some_and(|first| *first == "library") || is_direct_mount_layer1_prefix(rel)
}

fn is_direct_mount_layer1_prefix(rel: &[&str]) -> bool {
    let Some(&first) = rel.first() else {
        return false;
    };
    if matches!(
        first,
        ".ssh"
            | ".aws"
            | ".azure"
            | ".gnupg"
            | ".kube"
            | ".docker"
            | ".npmrc"
            | ".netrc"
            | ".pypirc"
            | ".alan"
            | ".alan-dev"
    ) {
        return true;
    }
    if rel.len() >= 2 && first == ".config" && matches!(rel[1], "gh" | "gcloud") {
        return true;
    }
    if rel.len() >= 2 && first == ".cargo" && rel[1].starts_with("credentials") {
        return true;
    }
    rel.len() >= 4
        && first == ".local"
        && rel[1] == "share"
        && rel[2] == "alan"
        && matches!(rel[3], "host store" | "system store")
}

impl HostMountService {
    /// Inspect a pending single-use Layer 2 secret read confirmation request.
    pub fn pending_secret_read_override(
        &self,
        request_id: &str,
    ) -> Option<SecretReadOverrideRequest> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = state.requests.get(request_id)?;
        if entry.status != HostMountStatus::Pending || entry.decision_in_progress {
            return None;
        }
        let target = entry.secret_override.as_ref()?;
        Some(SecretReadOverrideRequest {
            request_id: entry.request.id.clone(),
            grant_id: target.grant_id.clone(),
            namespace_path: entry.request.namespace_path.clone(),
            relative_path: target.relative_path.clone(),
            reason: entry.request.reason.clone(),
            requesting_pid: entry.request.requesting_pid,
        })
    }

    /// Approve one explicit single-use, non-persistent Layer 2 secret file read.
    ///
    /// Permits one bounded read of that specific file on the live export without
    /// creating any new Host Mount grant or widening access to sibling secret files.
    pub fn approve_single_use_secret_read(
        &self,
        request_id: &str,
        actor: impl Into<String>,
    ) -> Result<HostMountGrantRecord> {
        let actor = actor.into();
        let (request, target, export, grant_record) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let (request, target) = {
                let entry = state
                    .requests
                    .get_mut(request_id)
                    .with_context(|| format!("unknown Host Mount request `{request_id}`"))?;
                ensure!(
                    entry.status == HostMountStatus::Pending && !entry.decision_in_progress,
                    "Host Mount request `{request_id}` is already settled or being settled"
                );
                let target = entry.secret_override.clone().with_context(|| {
                    format!(
                        "Host Mount request `{request_id}` is not a Layer 2 secret read override"
                    )
                })?;
                entry.decision_in_progress = true;
                (entry.request.clone(), target)
            };
            let caller_pid = Pid::new(request.requesting_pid);
            let grant = match state.grants.get(&target.grant_id) {
                Some(grant)
                    if grant.public.active
                        && grant.projections.iter().any(|p| p.pid == caller_pid) =>
                {
                    grant
                }
                _ => {
                    let error_msg = "Owning Host Mount grant is no longer active for this Process";
                    if let Some(entry) = state.requests.get_mut(request_id) {
                        entry.status = HostMountStatus::Failed;
                        entry.error = Some(error_msg.to_string());
                    }
                    audit(
                        &mut state,
                        "secret_read_override_failed",
                        &target.grant_id,
                        actor,
                        vec![request.requesting_pid],
                    );
                    drop(state);
                    self.bump_generation();
                    self.append_request_event(
                        request_id,
                        HostMountStatus::Failed,
                        None,
                        Some(error_msg),
                    );
                    anyhow::bail!("{error_msg}");
                }
            };
            (request, target, grant.export.clone(), grant.public.clone())
        };

        if let Err(code) =
            export.grant_single_use_secret_read(request.requesting_pid, &target.relative_path)
        {
            let error_msg = format!("Host export refused single-use secret read override: {code}");
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = state.requests.get_mut(request_id) {
                entry.status = HostMountStatus::Failed;
                entry.error = Some(error_msg.clone());
            }
            audit(
                &mut state,
                "secret_read_override_failed",
                &target.grant_id,
                actor,
                vec![request.requesting_pid],
            );
            drop(state);
            self.bump_generation();
            self.append_request_event(request_id, HostMountStatus::Failed, None, Some(&error_msg));
            anyhow::bail!("{error_msg}");
        }

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let still_active = state.grants.get(&target.grant_id).is_some_and(|grant| {
            grant.public.active
                && grant
                    .projections
                    .iter()
                    .any(|p| p.pid == Pid::new(request.requesting_pid))
        });
        if !still_active {
            export.revoke_single_use_secret_read(request.requesting_pid, &target.relative_path);
            let error_msg = "Owning Host Mount grant was revoked during secret read approval";
            if let Some(entry) = state.requests.get_mut(request_id) {
                entry.status = HostMountStatus::Failed;
                entry.error = Some(error_msg.to_string());
            }
            audit(
                &mut state,
                "secret_read_override_failed",
                &target.grant_id,
                actor,
                vec![request.requesting_pid],
            );
            drop(state);
            self.bump_generation();
            self.append_request_event(request_id, HostMountStatus::Failed, None, Some(error_msg));
            anyhow::bail!("{error_msg}");
        }

        let entry = state
            .requests
            .get_mut(request_id)
            .context("approved secret read override request missing")?;
        entry.status = HostMountStatus::Approved;
        entry.grant = Some(grant_record.id.clone());
        audit(
            &mut state,
            "approve_single_use_secret_read",
            &grant_record.id,
            actor,
            vec![request.requesting_pid],
        );
        drop(state);
        self.bump_generation();
        self.append_request_event(
            request_id,
            HostMountStatus::Approved,
            Some(&grant_record.id),
            None,
        );
        Ok(grant_record)
    }
}

pub(super) fn validate_request(request: &HostMountRequest) -> Result<()> {
    ensure!(
        !request.label.trim().is_empty(),
        "Host Mount label is empty"
    );
    validate_mount_namespace_path(&request.namespace_path)?;
    ensure!(
        request.requesting_pid > 0,
        "requesting PID must be positive"
    );
    ensure!(
        !request.reason.trim().is_empty(),
        "Host Mount reason is empty"
    );
    Ok(())
}

pub(super) fn validate_mount_namespace_path(path: &str) -> Result<()> {
    validate_mount_namespace_path_inner(path, false)
}

/// Validate a Host-controlled direct grant or isolated child delegation target.
/// Allows exact `"/mnt/work"` (Arena contender workspace; `/mnt/work` catalog
/// lives in the login namespace only) while enforcing all other reserved roots.
pub(super) fn validate_child_or_direct_mount_namespace_path(path: &str) -> Result<()> {
    validate_mount_namespace_path_inner(path, true)
}

fn validate_mount_namespace_path_inner(path: &str, allow_exact_work: bool) -> Result<()> {
    ensure!(
        path == path.trim(),
        "Host Mount namespace path is not normalized"
    );
    let suffix = path
        .strip_prefix("/mnt/")
        .context("Host Mount namespace path must be below /mnt")?;
    let components = suffix.split('/').collect::<Vec<_>>();
    ensure!(
        !components.is_empty()
            && components
                .iter()
                .all(|component| !component.is_empty() && !matches!(*component, "." | "..")),
        "Host Mount namespace path is not normalized"
    );
    let reserved = RESERVED_MOUNT_NAMESPACE_ROOTS.contains(&components[0])
        && !(allow_exact_work && components.as_slice() == ["work"]);
    ensure!(
        !reserved,
        "Host Mount namespace path targets a reserved mount root"
    );
    Ok(())
}

pub(super) fn namespace_paths_strictly_overlap(left: &str, right: &str) -> bool {
    left != right && (Path::new(left).starts_with(right) || Path::new(right).starts_with(left))
}

pub(super) fn default_label(namespace_path: &str) -> String {
    namespace_path
        .rsplit('/')
        .find(|component| !component.is_empty())
        .unwrap_or("Host Mount")
        .to_string()
}

pub(super) fn concise_terminal_reason(reason: &str) -> String {
    let trimmed = reason.trim();
    let concise = if trimmed.is_empty() {
        "Host Mount request was not approved"
    } else {
        trimmed
    };
    concise.chars().take(512).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{Fid, InProcessTransport, OpenMode, Request, Response};
    use alan_hostfs::{HostDirAccess, HostDirFs, HostDirPolicy};
    use alan_kernel::{LiveNamespace, MountFs, Namespace};
    use std::any::Any;
    use std::sync::Arc;

    struct PolicyTestExport {
        tree: Arc<HostDirFs>,
        _dir: tempfile::TempDir,
    }

    impl std::fmt::Debug for PolicyTestExport {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("PolicyTestExport")
        }
    }

    impl super::super::HostMountExport for PolicyTestExport {
        fn file_tree(&self) -> InProcessTransport {
            InProcessTransport::new(self.tree.clone())
        }

        fn file_tree_for_process(&self, pid: u64) -> InProcessTransport {
            InProcessTransport::new(self.tree.scoped_for_caller(pid))
        }

        fn revoke(&self) {
            self.tree.revoke();
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn is_layer1_excluded(&self, relative_path: &[String]) -> bool {
            self.tree.is_layer1_excluded(relative_path)
        }

        fn is_layer2_redacted(&self, relative_path: &[String]) -> bool {
            self.tree.is_layer2_redacted(relative_path)
        }

        fn grant_single_use_secret_read(
            &self,
            pid: u64,
            relative_path: &[String],
        ) -> Result<(), ErrorCode> {
            self.tree
                .grant_single_use_secret_read_for_caller(pid, relative_path)
        }

        fn revoke_single_use_secret_read(&self, pid: u64, relative_path: &[String]) {
            self.tree
                .revoke_single_use_secret_read_for_caller(pid, relative_path);
        }
    }

    async fn clone_commit_request(
        service: &Arc<HostMountService>,
        pid: u64,
        namespace_path: &str,
        access: &str,
    ) -> std::result::Result<String, ErrorCode> {
        let transport = InProcessTransport::new(service.file_server_for_process(pid));
        transport
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: Fid::new(1),
                names: vec!["requests".into(), "clone".into()],
            })
            .await?;
        transport
            .call(Request::Open {
                fid: Fid::new(1),
                mode: OpenMode::ReadWrite,
            })
            .await?;
        let Response::Read { data } = transport
            .call(Request::Read {
                fid: Fid::new(1),
                offset: 0,
                count: 128,
            })
            .await?
        else {
            return Err(ErrorCode::Io);
        };
        let request_id = String::from_utf8(data).map_err(|_| ErrorCode::Io)?;
        let doc = serde_json::to_vec(&serde_json::json!({
            "namespace_path": namespace_path,
            "access": access,
            "reason": "secret guard contract test",
        }))
        .map_err(|_| ErrorCode::Io)?;
        transport
            .call(Request::Write {
                fid: Fid::new(1),
                offset: 0,
                data: doc,
            })
            .await?;
        transport.call(Request::Clunk { fid: Fid::new(1) }).await?;
        Ok(request_id)
    }

    #[tokio::test]
    async fn layer1_requests_fail_closed_without_creating_pending_request() {
        let service = HostMountService::unavailable();
        service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));

        for forbidden in [
            "/mnt/workstation/Library",
            "/mnt/workstation/Library/Keychains",
            "/mnt/workstation/Library/Application Support/Alan/Host Store",
            "/mnt/workstation/.ssh",
            "/mnt/workstation/.ssh/id_ed25519",
            "/mnt/workstation/.aws",
            "/mnt/workstation/.azure",
            "/mnt/workstation/.gnupg",
            "/mnt/workstation/.kube",
            "/mnt/workstation/.config/gh",
            "/mnt/workstation/.config/gcloud",
            "/mnt/workstation/.docker",
            "/mnt/workstation/.cargo/credentials",
            "/mnt/workstation/.cargo/credentials.toml",
            "/mnt/workstation/.cargo/credentials.bak",
            "/mnt/workstation/.npmrc",
            "/mnt/workstation/.netrc",
            "/mnt/workstation/.pypirc",
            "/mnt/workstation/.alan",
            "/mnt/workstation/.alan-dev",
            "/mnt/workstation/.local/share/Alan/Host Store",
            "/mnt/workstation/.local/share/Alan/System Store",
            "/mnt/.ssh",
            "/mnt/.docker",
        ] {
            let err = clone_commit_request(&service, 7, forbidden, "read_only")
                .await
                .unwrap_err();
            assert_eq!(
                err,
                ErrorCode::NoAccess,
                "{forbidden} must fail closed with NoAccess"
            );
        }
        assert!(
            service.request_ids_visible_to(Some(7)).is_empty(),
            "Layer 1 rejections must never create pending requests"
        );

        // Legitimate repo mounts (`/mnt/library`, `/mnt/project/.docker`, repo `library/`, `.config/app`) remain requestable;
        // real `~/Library` and `~/.docker` are still rejected at the Host export boundary.
        for allowed in [
            "/mnt/library",
            "/mnt/project/.docker",
            "/mnt/workstation/Developer/myrepo/library",
            "/mnt/workstation/.config/app",
        ] {
            let ok_id = clone_commit_request(&service, 7, allowed, "read_only")
                .await
                .unwrap();
            assert!(
                service.pending_request(&ok_id).is_some(),
                "{allowed} must remain requestable"
            );
        }
    }

    #[tokio::test]
    async fn layer2_single_file_override_yield_is_read_only_single_use_and_non_persistent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env"), "API_KEY=top-secret\n").unwrap();
        std::fs::write(dir.path().join("private.key"), "KEY_DATA\n").unwrap();
        let policy = HostDirPolicy::for_host_mount(dir.path(), &[], &[".git", ".alan", ".agents"]);
        let tree = Arc::new(
            HostDirFs::new(dir.path(), HostDirAccess::ReadOnly)
                .unwrap()
                .with_policy(policy),
        );
        let export: Arc<dyn super::super::HostMountExport> =
            Arc::new(PolicyTestExport { tree, _dir: dir });

        let service = HostMountService::unavailable();
        let ns = LiveNamespace::new(Namespace::new());
        service.register_process(Pid::new(9), ns.clone());
        service
            .grant_direct_with_scopes(
                Pid::new(9),
                "grant-project".to_string(),
                "Project".to_string(),
                "/mnt/project".to_string(),
                HostMountAccess::ReadOnly,
                export,
                "test",
                Vec::new(),
            )
            .unwrap();

        // Delegate the same grant to child PID 10; permits approved for parent PID 9 must stay bound to PID 9.
        let child_ns = LiveNamespace::new(Namespace::new());
        service
            .register_child_process(
                Pid::new(9),
                Pid::new(10),
                child_ns.clone(),
                &[alan_agent_protocol::SpawnHostMount {
                    grant: "grant-project".to_string(),
                    target: "/mnt/project".into(),
                    access: alan_agent_protocol::SpawnMountAccess::ReadOnly,
                }],
            )
            .unwrap();
        let child_root = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(child_ns)));

        // Requesting read_write override for a Layer 2 file fails closed without creating a pending request.
        assert_eq!(
            clone_commit_request(&service, 9, "/mnt/project/.env", "read_write").await,
            Err(ErrorCode::NoAccess)
        );
        assert!(service.request_ids_visible_to(Some(9)).is_empty());

        // Requesting read_only override creates one pending Layer 2 override Yield.
        let req_id = clone_commit_request(&service, 9, "/mnt/project/.env", "read_only")
            .await
            .unwrap();
        let pending = service.pending_secret_read_override(&req_id).unwrap();
        assert_eq!(pending.grant_id, "grant-project");
        assert_eq!(pending.namespace_path, "/mnt/project/.env");
        assert_eq!(pending.relative_path, vec![".env".to_string()]);

        // Approving grants one bounded read on `.env` for PID 9 without creating a new standing grant.
        let approved = service
            .approve_single_use_secret_read(&req_id, "local-user")
            .unwrap();
        assert_eq!(approved.id, "grant-project");
        assert_eq!(service.grant_ids_visible_to(Some(9)), vec!["grant-project"]);

        // Child PID 10 sharing the delegated export CANNOT steal or consume PID 9's permit.
        child_root
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: Fid::new(10),
                names: vec!["mnt".into(), "project".into(), ".env".into()],
            })
            .await
            .unwrap();
        assert_eq!(
            child_root
                .call(Request::Open {
                    fid: Fid::new(10),
                    mode: OpenMode::Read,
                })
                .await,
            Err(ErrorCode::SecretRedacted)
        );
        child_root
            .call(Request::Clunk { fid: Fid::new(10) })
            .await
            .unwrap();

        let root = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(ns)));
        // First read of `.env` by authorized parent PID 9 still succeeds.
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(10),
            names: vec!["mnt".into(), "project".into(), ".env".into()],
        })
        .await
        .unwrap();
        root.call(Request::Open {
            fid: Fid::new(10),
            mode: OpenMode::Read,
        })
        .await
        .unwrap();
        let Response::Read { data } = root
            .call(Request::Read {
                fid: Fid::new(10),
                offset: 0,
                count: 128,
            })
            .await
            .unwrap()
        else {
            panic!("expected read response");
        };
        assert_eq!(data, b"API_KEY=top-secret\n");
        root.call(Request::Clunk { fid: Fid::new(10) })
            .await
            .unwrap();

        // Second read of `.env` fails closed as SecretRedacted (non-persistent).
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(11),
            names: vec!["mnt".into(), "project".into(), ".env".into()],
        })
        .await
        .unwrap();
        assert_eq!(
            root.call(Request::Open {
                fid: Fid::new(11),
                mode: OpenMode::Read,
            })
            .await,
            Err(ErrorCode::SecretRedacted)
        );
        root.call(Request::Clunk { fid: Fid::new(11) })
            .await
            .unwrap();

        // Sibling Layer 2 file remains SecretRedacted.
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(12),
            names: vec!["mnt".into(), "project".into(), "private.key".into()],
        })
        .await
        .unwrap();
        assert_eq!(
            root.call(Request::Open {
                fid: Fid::new(12),
                mode: OpenMode::Read,
            })
            .await,
            Err(ErrorCode::SecretRedacted)
        );
        // Rejecting a pending Layer 2 override settles it cleanly and keeps the file redacted.
        let rejected_id = clone_commit_request(&service, 9, "/mnt/project/.env", "read_only")
            .await
            .unwrap();
        assert!(service.pending_secret_read_override(&rejected_id).is_some());
        service
            .reject_request(&rejected_id, "user declined secret read", "local-user")
            .unwrap();
        assert!(service.pending_secret_read_override(&rejected_id).is_none());
        root.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(13),
            names: vec!["mnt".into(), "project".into(), ".env".into()],
        })
        .await
        .unwrap();
        assert_eq!(
            root.call(Request::Open {
                fid: Fid::new(13),
                mode: OpenMode::Read,
            })
            .await,
            Err(ErrorCode::SecretRedacted)
        );
        root.call(Request::Clunk { fid: Fid::new(13) })
            .await
            .unwrap();
    }
}
