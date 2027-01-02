use std::path::PathBuf;
use std::sync::Arc;

use crate::boot::SessionDefaults;
use alan_agent_engine::{MemoryDomain, TrustPosture, resolve_bound_project};
use alan_kernel::Pid;
use alan_service_manager::{HostMountAccess, ServiceManager, SessionLaunchOptions};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{HostCommandPlane, HostProjectMount, LocalRequest, LocalResponse};

/// One Host directory mount to project exclusively onto a newly opened scoped Agent Process.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionMountSpec {
    pub host_path: PathBuf,
    pub access: HostMountAccess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_grant_id: Option<String>,
    /// Revision used to resolve the client's saved working directory, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_grant_revision: Option<u64>,
}

/// Request to open an isolated Workstream / Project Agent Process inside a running `alan9` Host.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_trust_posture_serde"
    )]
    pub trust_posture: Option<TrustPosture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral_rollout: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_mounts: Vec<SessionMountSpec>,
    /// Mark this session as externally or event-triggered (refuses zero-prompt JIT Read-Only Leases).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external_trigger: bool,
}

mod option_trust_posture_serde {
    use alan_agent_engine::TrustPosture;
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub(super) fn serialize<S>(
        value: &Option<TrustPosture>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(posture) => serializer.serialize_some(posture.as_str()),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> std::result::Result<Option<TrustPosture>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?;
        raw.map(|token| {
            let normalized = token.replace('-', "_");
            TrustPosture::from_internal_token(&normalized).map_err(de::Error::custom)
        })
        .transpose()
    }
}

/// An explicit selection from an independent Process. Old Hosts reject this operation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResumeSessionRequest {
    pub boot_id: Uuid,
    pub request_id: Uuid,
    pub source_rollout_id: String,
    pub project_fingerprint: String,
    #[serde(flatten)]
    pub open: OpenSessionRequest,
}

/// One confirmed or saved-grant-covered scoped launch with a fresh input.
/// No arbitrary mount list, posture or existing Process may be supplied by this operation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StartProject {
    boot_id: Uuid,
    submission_id: Uuid,
    directory: PathBuf,
    project_key: String,
    device: u64,
    inode: u64,
    goal: String,
    #[serde(default)]
    access: Option<HostMountAccess>,
    #[serde(default)]
    saved_grant_id: Option<String>,
    #[serde(default)]
    saved_grant_revision: Option<u64>,
    #[serde(default)]
    interrupted: Option<(alan_agent_protocol::continuity::DecisionRef, String)>,
}

fn saved_grant_store(defaults: &SessionDefaults) -> Result<crate::SavedProjectGrantStore> {
    if let Some(store) = &defaults.store {
        return Ok(crate::SavedProjectGrantStore::from_path(
            store.host_mount_grants()?,
        ));
    }
    crate::SavedProjectGrantStore::system()
}

fn access_covered(granted: HostMountAccess, requested: HostMountAccess) -> bool {
    matches!(
        (granted, requested),
        (HostMountAccess::ReadWrite, _) | (HostMountAccess::ReadOnly, HostMountAccess::ReadOnly)
    )
}

impl StartProject {
    fn effective_access(&self) -> HostMountAccess {
        match self.access {
            Some(access) => access,
            None if self.saved_grant_id.is_some() => HostMountAccess::ReadOnly,
            None => HostMountAccess::ReadWrite,
        }
    }

    fn saved_grant_pair(&self) -> Result<Option<(String, u64)>> {
        match (&self.saved_grant_id, self.saved_grant_revision) {
            (Some(id), Some(rev)) => Ok(Some((id.clone(), rev))),
            (None, None) => Ok(None),
            _ => anyhow::bail!("Saved grant launch requires both id and revision."),
        }
    }

    fn verify(&self, defaults: &SessionDefaults) -> Result<()> {
        let saved = self.saved_grant_pair()?;
        Self::verify_binding(
            defaults,
            &self.directory,
            &self.project_key,
            (self.device, self.inode),
            self.effective_access(),
            saved.as_ref().map(|(id, rev)| (id.as_str(), *rev)),
        )
    }

    fn verify_binding(
        defaults: &SessionDefaults,
        dir: &std::path::Path,
        project_key: &str,
        identity: (u64, u64),
        requested_access: HostMountAccess,
        saved_grant: Option<(&str, u64)>,
    ) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let projects = defaults
            .store
            .as_ref()
            .context("No project store")?
            .projects()?;
        let meta = dir.symlink_metadata()?;
        ensure!(
            meta.is_dir() && dir.canonicalize()? == *dir && (meta.dev(), meta.ino()) == identity,
            "Directory changed. Review the project again."
        );
        let binding = resolve_bound_project(&projects, dir)?.context("Project no longer bound")?;
        ensure!(
            binding.project_key == project_key && binding.canonical_root_path == *dir,
            "Binding or access changed. Review the project again."
        );
        if let Some((grant_id, expected_rev)) = saved_grant {
            ensure!(
                binding.grant_ref.as_deref() == Some(grant_id),
                "Binding grant changed. Review the project again."
            );
            let record = saved_grant_store(defaults)?.revalidate_grant(grant_id)?;
            ensure!(
                record.canonical_path == *dir
                    && (record.dev, record.ino) == identity
                    && record.revision == expected_rev,
                "Saved grant changed or revoked. Review the project again."
            );
            ensure!(
                access_covered(record.access, requested_access),
                "Saved grant is read-only and does not cover write access."
            );
        } else {
            ensure!(
                binding.grant_ref.is_none(),
                "Binding or access changed. Review the project again."
            );
        }
        Ok(())
    }

    // Resume the reviewed recording with a fresh user message. A stopped
    // Process no longer has a request or an answer capability.
    fn continuation(&self, defaults: &SessionDefaults) -> Result<Option<(String, String)>> {
        let Some((reference, prompt)) = &self.interrupted else {
            return Ok(None);
        };
        ensure!(
            reference.project_key == self.project_key
                && read_history(defaults, reference, true).as_ref() == Some(prompt),
            "Interrupted question changed"
        );
        Ok(Some((
            reference.scope.clone(),
            reference.rollout_id.clone(),
        )))
    }

    fn input(
        self,
        defaults: &SessionDefaults,
        mounts: &alan_service_manager::HostMountService,
        pid: Pid,
        grants: &[HostProjectMount],
    ) -> Result<Vec<u8>> {
        use alan_agent_protocol::{InputIntent, InputMode, InputSource, UserInputRecord};
        let expected_access = self.effective_access();
        self.verify(defaults)?;
        ensure!(
            matches!(grants, [g] if g.host_path == self.directory
            && mounts.process_holds_grant(pid, &g.grant.id)
            && match expected_access {
                HostMountAccess::ReadWrite => mounts.process_can_write_grant(pid, &g.grant.id),
                HostMountAccess::ReadOnly => !mounts.process_can_write_grant(pid, &g.grant.id),
            }),
            "Reviewed mount unavailable"
        );
        self.continuation(defaults)?;
        let intent = InputIntent::ForceAgent;
        let mut input = UserInputRecord::new(intent, InputMode::for_send(intent, false), self.goal);
        input.input_source = Some(InputSource::Desktop);
        input.submission_id = self.submission_id.to_string();
        Ok(input.encode_payload()?)
    }
}

type Outcome = std::result::Result<OpenedSession, String>;
type StartedRecord = (
    OpenedSession,
    u64,
    u64,
    HostMountAccess,
    Option<(String, u64)>,
);
#[derive(Default)]
pub(super) struct SessionOperations {
    resumes: std::collections::HashMap<Uuid, (ResumeSessionRequest, Outcome)>,
    // None reserves an admitted attempt, including an ambiguous failure.
    // Keep only the confirmed mount receipt and directory identity, never the goal.
    started: std::collections::HashMap<Uuid, Option<StartedRecord>>,
}

impl SessionOperations {
    pub async fn start(
        &mut self,
        manager: &Arc<ServiceManager>,
        defaults: &SessionDefaults,
        boot: Uuid,
        r: StartProject,
    ) -> LocalResponse {
        let id = r.submission_id;
        let identity = (r.device, r.inode);
        let access = r.effective_access();
        let saved_pair = r.saved_grant_pair();
        let result = async {
            ensure!(
                r.boot_id == boot && !id.is_nil(),
                "Host changed or missing submission"
            );
            ensure!(
                !r.goal.trim().is_empty() && r.goal.len() <= 4096,
                "Enter a goal up to 4096 bytes"
            );
            let saved = saved_pair
                .as_ref()
                .map_err(|e| anyhow::anyhow!("{e:#}"))?
                .clone();
            r.verify(defaults)?;
            ensure!(self.started.len() < 1024, "Project start limit reached");
            ensure!(
                !self.started.contains_key(&id),
                "Already requested. Check running Agents."
            );
            self.started.insert(id, None);
            let request = OpenSessionRequest {
                trust_posture: Some(TrustPosture::Governed),
                ephemeral_rollout: Some(false),
                host_mounts: vec![SessionMountSpec {
                    host_path: r.directory.clone(),
                    access,
                    saved_grant_id: saved.as_ref().map(|(gid, _)| gid.clone()),
                    saved_grant_revision: saved.as_ref().map(|(_, rev)| *rev),
                }],
                ..Default::default()
            };
            let source = r.continuation(defaults)?;
            open_session_inner(manager, defaults, boot, request, None, source, Some(r)).await
        }
        .await;
        let mut response = opened_response(boot, result);
        if let Some(opened) = &response.session
            && let Ok(saved) = saved_pair
        {
            self.started.insert(
                id,
                Some((opened.clone(), identity.0, identity.1, access, saved)),
            );
        }
        response.operation_id = Some(id);
        response
    }

    pub(super) fn lookup_start(
        &self,
        id: Uuid,
        expected: Uuid,
        boot: Uuid,
        defaults: &SessionDefaults,
        mounts: &alan_service_manager::HostMountService,
    ) -> LocalResponse {
        let mut response = LocalResponse::empty(boot);
        if expected == boot {
            response.operation_id = Some(id);
            response.session = self.confirmed_start(id, boot, defaults, mounts);
        }
        response
    }

    pub(super) fn confirmed_start(
        &self,
        id: Uuid,
        boot: Uuid,
        defaults: &SessionDefaults,
        mounts: &alan_service_manager::HostMountService,
    ) -> Option<OpenedSession> {
        let (session, device, inode, access, saved) = self.started.get(&id)?.as_ref()?;
        let [mount] = session.grants.as_slice() else {
            return None;
        };
        let pid = Pid::new(session.pid);
        let mount_ok = mounts.process_holds_grant(pid, &mount.grant.id)
            && match access {
                HostMountAccess::ReadWrite => mounts.process_can_write_grant(pid, &mount.grant.id),
                HostMountAccess::ReadOnly => !mounts.process_can_write_grant(pid, &mount.grant.id),
            };
        if session.boot_id != boot || !mount_ok {
            return None;
        }
        StartProject::verify_binding(
            defaults,
            &mount.host_path,
            session.project_key.as_deref()?,
            (*device, *inode),
            *access,
            saved.as_ref().map(|(gid, rev)| (gid.as_str(), *rev)),
        )
        .ok()?;
        Some(session.clone())
    }

    pub fn lookup(&self, boot: Uuid, request: ResumeSessionRequest) -> LocalResponse {
        let mut response = LocalResponse::empty(boot);
        match self.resumes.get(&request.request_id) {
            Some((prior, Ok(session))) if prior == &request && request.boot_id == boot => {
                response.session = Some(session.clone())
            }
            _ => response.error = Some("Continuation unconfirmed. Refresh running Agents.".into()),
        }
        response
    }
    pub async fn handle(
        &mut self,
        manager: &Arc<ServiceManager>,
        config: &SessionDefaults,
        boot: Uuid,
        request: ResumeSessionRequest,
    ) -> LocalResponse {
        let outcome = if request.boot_id != boot
            || request.open.external_trigger
            || request.open.ephemeral_rollout != Some(false)
            || request.open.host_mounts.is_empty()
        {
            Err("resume requires this boot and a durable mounted project".into())
        } else if let Some((prior, result)) = self.resumes.get(&request.request_id) {
            if prior == &request {
                result.clone()
            } else {
                Err("resume request changed".into())
            }
        } else if self.resumes.len() >= 1024 {
            Err("Host resume request capacity reached".into())
        } else {
            let selection = (
                request.project_fingerprint.clone(),
                request.source_rollout_id.clone(),
            );
            let result = open_session_inner(
                manager,
                config,
                boot,
                request.open.clone(),
                None,
                Some(selection),
                None,
            )
            .await
            .map_err(|error| format!("{error:#}"));
            self.resumes
                .insert(request.request_id, (request, result.clone()));
            result
        };
        let mut response = LocalResponse::empty(boot);
        match outcome {
            Ok(session) => response.session = Some(session),
            Err(error) => response.error = Some(error),
        }
        response
    }
}

/// Result returned when an isolated Workstream / Project Agent Process is opened on the Host.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenedSession {
    pub boot_id: Uuid,
    pub pid: u64,
    pub agent_path: String,
    /// Durable binding selected at open. A later binding at the same path is a different project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    /// Saved binding reference at launch, for comparison only. No mount authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_grant_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<HostProjectMount>,
}

impl HostCommandPlane {
    /// Open an isolated Agent Process inside the running `alan9` Host with optional per-Process
    /// Host Mount Grants and trust/sandbox posture. Never leaks mounts to `/agent/root` or siblings.
    pub async fn open_session(&self, request: OpenSessionRequest) -> Result<OpenedSession> {
        self.open_session_at(request, None).await
    }

    /// Select an existing project by exact local directory without granting
    /// filesystem access. Older Hosts must reject this request, not ignore the selector.
    pub async fn open_session_at(
        &self,
        request: OpenSessionRequest,
        directory: Option<PathBuf>,
    ) -> Result<OpenedSession> {
        self.call(match directory {
            Some(directory) => LocalRequest::OpenProjectSession { directory, request },
            None => LocalRequest::OpenSession(request),
        })
        .await?
        .session
        .context("Host open_session returned no session metadata")
    }

    /// Continue an exact authorized recording in a distinct Agent Process.
    pub async fn resume_session(&self, request: ResumeSessionRequest) -> Result<OpenedSession> {
        self.call(LocalRequest::ResumeSession(request))
            .await?
            .session
            .context("Host resume unconfirmed")
    }

    /// Inspect an operation after a lost reply without starting another Process.
    pub async fn lookup_resume(&self, request: ResumeSessionRequest) -> Result<OpenedSession> {
        self.call(LocalRequest::LookupResume(request))
            .await?
            .session
            .context("Host resume unconfirmed")
    }

    /// Close and release a scoped Agent Process opened via [`Self::open_session`].
    pub async fn close_session(&self, pid: u64) -> Result<()> {
        self.call(LocalRequest::CloseSession { pid }).await?;
        Ok(())
    }
}

pub(super) async fn handle_open_session(
    service_manager: &Arc<ServiceManager>,
    defaults: &SessionDefaults,
    boot_id: Uuid,
    request: OpenSessionRequest,
    directory: Option<PathBuf>,
) -> LocalResponse {
    let result = open_session_inner(
        service_manager,
        defaults,
        boot_id,
        request,
        directory,
        None,
        None,
    )
    .await;
    opened_response(boot_id, result)
}

fn opened_response(boot_id: Uuid, result: Result<OpenedSession>) -> LocalResponse {
    match result {
        Ok(session) => LocalResponse {
            session: Some(session),
            ..LocalResponse::empty(boot_id)
        },
        Err(error) => LocalResponse {
            error: Some(error.to_string()),
            ..LocalResponse::empty(boot_id)
        },
    }
}

type MountIdentity = (Vec<u8>, u64, u64, HostMountAccess, Option<(String, u64)>);

fn mount_identity(
    path: &std::path::Path,
    meta: &std::fs::Metadata,
    access: HostMountAccess,
    saved: Option<(String, u64)>,
) -> MountIdentity {
    use std::os::unix::fs::MetadataExt;
    (
        path.as_os_str().as_encoded_bytes().to_vec(),
        meta.dev(),
        meta.ino(),
        access,
        saved,
    )
}

fn session_identity(
    key: &[MountIdentity],
    selected: Option<&std::path::Path>,
    project: &Option<String>,
    grant: &Option<String>,
) -> Result<String> {
    let cwd = selected.map(|path| path.as_os_str().as_encoded_bytes());
    Ok(match grant {
        Some(grant) => serde_json::to_string(&(key, cwd, project, grant))?,
        None => serde_json::to_string(&(key, cwd, project))?,
    })
}

pub(super) async fn history_response(
    defaults: Arc<SessionDefaults>,
    boot: Uuid,
    expected: Uuid,
    decision: alan_agent_protocol::continuity::DecisionRef,
    question: bool,
) -> Result<LocalResponse> {
    let mut response = LocalResponse::empty(boot);
    if expected == boot {
        let text =
            tokio::task::spawn_blocking(move || read_history(&defaults, &decision, question))
                .await?;
        if question {
            response.project_question = text;
        } else {
            response.project_reply = text;
        }
    }
    Ok(response)
}

/// Local desktop history only. Reconstruct a standard single-project launch
/// without mounting anything. Additional mounts require a fresh explicit review.
fn read_history(
    defaults: &SessionDefaults,
    decision: &alan_agent_protocol::continuity::DecisionRef,
    question: bool,
) -> Option<String> {
    let projects = defaults.store.as_ref()?.projects().ok()?;
    let current = || -> Option<Vec<String>> {
        let binding =
            alan_agent_engine::load_project_binding(&projects, &decision.project_key).ok()??;
        let dir = &binding.canonical_root_path;
        if !dir.is_dir() || resolve_bound_project(&projects, dir).ok()?? != binding {
            return None;
        }
        let meta = dir.metadata().ok()?;
        let mut candidates = Vec::new();
        if let Some(grant) = &binding.grant_ref {
            let record = saved_grant_store(defaults)
                .ok()?
                .revalidate_grant(grant)
                .ok()?;
            if record.canonical_path != *dir {
                return None;
            }
            let saved = Some((grant.clone(), record.revision));
            let accesses: &[HostMountAccess] = match record.access {
                HostMountAccess::ReadWrite => {
                    &[HostMountAccess::ReadWrite, HostMountAccess::ReadOnly]
                }
                HostMountAccess::ReadOnly => &[HostMountAccess::ReadOnly],
            };
            for &access in accesses {
                // Match both saved-grant activations and legacy direct mounts.
                for saved_opt in [saved.clone(), None] {
                    let key = mount_identity(dir, &meta, access, saved_opt);
                    if let Ok(id) = session_identity(
                        &[key],
                        Some(dir),
                        &Some(binding.project_key.clone()),
                        &binding.grant_ref,
                    ) {
                        candidates.push(id);
                    }
                }
            }
        } else {
            for access in [HostMountAccess::ReadWrite, HostMountAccess::ReadOnly] {
                let key = mount_identity(dir, &meta, access, None);
                if let Ok(id) = session_identity(
                    &[key],
                    Some(dir),
                    &Some(binding.project_key.clone()),
                    &binding.grant_ref,
                ) {
                    candidates.push(id);
                }
            }
        }
        Some(candidates)
    };
    let keys = current()?;
    let read = if question {
        alan_service_manager::recorded_project_question
    } else {
        alan_service_manager::recorded_project_reply
    };
    let bindings = defaults.process.store_bindings.as_ref()?;
    let mut matched = None;
    for key in &keys {
        if let Some(reply) = read(bindings, key, decision) {
            matched = Some((key.clone(), reply));
            break;
        }
    }
    let (matched_key, reply) = matched?;
    current()?.contains(&matched_key).then_some(reply)
}

async fn open_session_inner(
    service_manager: &Arc<ServiceManager>,
    defaults: &SessionDefaults,
    boot_id: Uuid,
    request: OpenSessionRequest,
    directory: Option<PathBuf>,
    selection: Option<(String, String)>,
    start: Option<StartProject>,
) -> Result<OpenedSession> {
    let mut options = SessionLaunchOptions::default();
    let mut process = defaults.process.clone();
    // Independent scoped sessions must not inherit the Root Agent's project ledger/inbox context.
    process.set_project_startup_context(None);
    if let Some(trust_posture) = request.trust_posture {
        process.trust_posture = trust_posture;
    }
    // Saved mounts are projected only after the Process has a PID. The Host
    // owns initial directory selection before any automation client attaches.
    let mut deferred_cwd = None;
    if let Some(cwd) = request.cwd {
        let path = std::path::Path::new(&cwd);
        if path.starts_with("/mnt/grants") {
            ensure!(
                !path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir),
                "invalid saved mount directory"
            );
            options = options.with_cwd("/");
            deferred_cwd = Some(cwd);
        } else {
            options = options.with_cwd(cwd);
        }
    }
    if let Some(llm_connection) = request.llm_connection {
        options = options.with_llm_connection(llm_connection);
    }
    if let Some(ephemeral_rollout) = request.ephemeral_rollout {
        options = options.with_ephemeral_rollout(ephemeral_rollout);
        if ephemeral_rollout {
            process.set_ephemeral_context(true);
        }
    }
    if request.external_trigger {
        options = options.with_external_trigger(true);
    }
    ensure!(
        directory
            .as_ref()
            .is_none_or(|path| path.is_absolute() && request.host_mounts.is_empty()),
        "project selector requires an absolute directory and no mounts"
    );
    let durable = request.ephemeral_rollout == Some(false)
        && !request.external_trigger
        && !process.ephemeral_context;
    options = options.with_process(process);

    // Validate all requested host mount directories (and saved grant records) before spawning.
    let mut canonical_mounts = Vec::with_capacity(request.host_mounts.len());
    let mut cwd_mount = None;
    for spec in request.host_mounts {
        if let Some(grant_id) = spec.saved_grant_id {
            let record = saved_grant_store(defaults)?.revalidate_grant(&grant_id)?;
            ensure!(
                spec.saved_grant_revision
                    .is_none_or(|r| r == record.revision)
                    && access_covered(record.access, spec.access)
                    && crate::host_mounts::canonical_host_path(&spec.host_path)?
                        == record.canonical_path,
                "saved grant changed before session open"
            );
            if let Some(cwd) = &deferred_cwd
                && let Ok(suffix) = std::path::Path::new(cwd).strip_prefix(&record.namespace_path)
            {
                let dir = record.canonical_path.join(suffix).canonicalize()?;
                ensure!(
                    dir.is_dir() && dir.starts_with(&record.canonical_path),
                    "invalid saved mount directory"
                );
                cwd_mount = Some(dir);
            }
            canonical_mounts.push((
                record.canonical_path,
                spec.access,
                Some((grant_id, record.revision)),
            ));
        } else {
            ensure!(
                spec.saved_grant_revision.is_none(),
                "saved grant revision requires an id"
            );
            let canonical = crate::host_mounts::canonical_host_path(&spec.host_path)?;
            ensure!(
                canonical.is_dir(),
                "selected session mount path is not a directory: {}",
                canonical.display()
            );
            canonical_mounts.push((canonical, spec.access, None));
        }
    }

    ensure!(
        deferred_cwd.is_none() || cwd_mount.is_some(),
        "session cwd requires a matching saved mount"
    );
    // GUI supplies the primary project first. A saved cwd may select a
    // separately bound subdirectory. The CLI selector never installs a grant.
    let selected = directory
        .or(cwd_mount)
        .or_else(|| canonical_mounts.first().map(|m| m.0.clone()));
    let (mount, backing, project_key, project_grant_ref) = if durable
        && let (Some(store), Some(dir)) = (&defaults.store, &selected)
        && let Some(binding) = resolve_bound_project(&store.projects()?, dir)?
    {
        let domain = MemoryDomain::project(&binding.project_key)?;
        let (mount, path) = crate::boot::open_memory_store(store, &domain)?;
        (
            mount,
            Some(path),
            Some(binding.project_key),
            binding.grant_ref,
        )
    } else {
        (
            alan_ap::InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
            None,
            None,
            None,
        )
    };
    let reviewed = if let Some(r) = &start {
        ensure!(
            project_key.as_ref() == Some(&r.project_key)
                && project_grant_ref == r.saved_grant_id
                && selected.as_ref() == Some(&r.directory),
            "Project changed before launch"
        );
        Some((r.device, r.inode))
    } else {
        None
    };
    options = options.with_session_memory(mount, backing);
    let host_mount = service_manager.host_mount();
    let grants = Arc::new(std::sync::Mutex::new(Vec::new()));
    let scoped = request.ephemeral_rollout == Some(false)
        && !request.external_trigger
        && !canonical_mounts.is_empty();
    if scoped {
        let project_key = project_key.clone();
        let grant_ref = project_grant_ref.clone();
        let product_store = defaults.store.clone().filter(|_| durable);
        let prepared = grants.clone();
        let mounts = host_mount.clone();
        let specs = std::mem::take(&mut canonical_mounts);
        let grant_store_path = defaults
            .store
            .as_ref()
            .map(|s| s.host_mount_grants())
            .transpose()?;
        options = options.with_session_project(
            move |pid| {
                use std::os::unix::fs::MetadataExt;
                let mut key = Vec::new();
                let mut mounted = Vec::new();
                for (canonical, access, saved) in specs.clone() {
                    let meta = canonical.metadata()?;
                    ensure!(
                        reviewed.is_none_or(|id| id == (meta.dev(), meta.ino())),
                        "Reviewed directory changed"
                    );
                    key.push(mount_identity(&canonical, &meta, access, saved.clone()));
                    let grant = activate(
                        &mounts,
                        pid,
                        canonical.clone(),
                        access,
                        saved,
                        grant_store_path.as_deref(),
                    )?;
                    let after = canonical.metadata()?;
                    ensure!(
                        after.dev() == meta.dev() && after.ino() == meta.ino(),
                        "project changed during mount"
                    );
                    mounted.push(grant);
                }
                if let (Some(store), Some(dir)) = (&product_store, &selected) {
                    let current = resolve_bound_project(&store.projects()?, dir)?;
                    ensure!(
                        current.as_ref().map(|b| &b.project_key) == project_key.as_ref()
                            && current.as_ref().and_then(|b| b.grant_ref.as_ref())
                                == grant_ref.as_ref(),
                        "project binding changed during mount"
                    );
                }
                let ids = mounted.iter().map(|m| m.grant.id.clone()).collect();
                *prepared.lock().unwrap_or_else(|e| e.into_inner()) = mounted;
                // Identical mounts need not select the same project. Reject
                // continuation after a cwd switch or a new binding at the same path.
                let fingerprint =
                    session_identity(&key, selected.as_deref(), &project_key, &grant_ref)?;
                Ok((fingerprint, ids))
            },
            selection,
        );
    }
    let session = service_manager.open_session(options).await?;
    let mut grants = std::mem::take(&mut *grants.lock().unwrap_or_else(|e| e.into_inner()));
    let grant_store_path = defaults
        .store
        .as_ref()
        .map(|s| s.host_mount_grants())
        .transpose()?;
    for (canonical, access, saved) in canonical_mounts {
        match activate(
            &host_mount,
            session.pid,
            canonical,
            access,
            saved,
            grant_store_path.as_deref(),
        ) {
            Ok(mounted) => grants.push(mounted),
            Err(error) => {
                let _ = service_manager.close_session(session.pid).await;
                return Err(error);
            }
        }
    }

    if start.is_some() {
        deferred_cwd = grants.first().map(|g| g.grant.namespace_path.clone());
    }
    if let Some(cwd) = deferred_cwd {
        let selector = serde_json::json!({"id": Uuid::new_v4().to_string(), "path": cwd});
        let shell = alan_shell::Shell::new(session.namespace.clone());
        if let Err(error) = shell
            .write(
                &format!("{}/machine/ctl", session.agent_path),
                format!("project-cwd-v1 {selector}").as_bytes(),
            )
            .await
        {
            let _ = session.close().await;
            anyhow::bail!("select scoped project directory: {error:?}");
        }
    }
    if let Some(start) = start {
        let payload = match start.input(defaults, &host_mount, session.pid, &grants) {
            Ok(payload) => payload,
            Err(error) => {
                let _ = session.close().await;
                return Err(error);
            }
        };
        // A lost write acknowledgement cannot justify closing or repeating the work.
        alan_shell::Shell::new(session.namespace.clone())
            .write(&format!("{}/io/input", session.agent_path), &payload)
            .await
            .map_err(|e| {
                anyhow::anyhow!(
                    "Project input unconfirmed ({e:?}). Check running Agents before retrying."
                )
            })?;
    }
    Ok(OpenedSession {
        boot_id,
        pid: session.pid.as_u64(),
        agent_path: session.agent_path,
        project_key,
        project_grant_ref,
        grants,
    })
}

pub(super) async fn handle_close_session(
    service_manager: &Arc<ServiceManager>,
    pid: u64,
) -> Result<()> {
    service_manager.close_session(Pid::new(pid)).await
}

impl super::AlanOsHost {
    /// Return the read-only `/mnt/catalog` discovery service owned by this Host instance.
    pub fn catalog_service(&self) -> Arc<alan_service_manager::CatalogService> {
        self.service_manager.catalog()
    }
}

fn activate(
    host_mount: &alan_service_manager::HostMountService,
    pid: Pid,
    canonical: PathBuf,
    access: HostMountAccess,
    saved_grant_id: Option<(String, u64)>,
    grant_store_path: Option<&std::path::Path>,
) -> Result<HostProjectMount> {
    let grant = if let Some((grant_id, revision)) = saved_grant_id {
        let store = match grant_store_path {
            Some(path) => crate::SavedProjectGrantStore::from_path(path),
            None => crate::SavedProjectGrantStore::system()?,
        };
        store.activate_at_revision_with_access(
            &grant_id,
            Some(revision),
            Some(access),
            host_mount,
            pid,
        )?
    } else {
        let request_id = host_mount.request_project_mount(pid, access)?;
        crate::host_mounts::approve_host_mount(
            host_mount,
            &request_id,
            &canonical,
            "scoped-session",
            "local-user",
        )?
    };

    Ok(HostProjectMount {
        grant,
        host_path: canonical,
    })
}

#[cfg(test)]
mod tests;
