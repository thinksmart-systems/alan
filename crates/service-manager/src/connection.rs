use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::connection_profile::{
    ConnectionProfile, ConnectionStoreBindings, ConnectionsFile, sanitize_identifier,
    validate_profile_settings,
};
use crate::flat_fs::{FlatFileService, FlatServiceFs};
use crate::runtime::LlmClientFactory;
use alan_agent_engine::{Config, LlmClient};
use alan_ap::{ErrorCode, FileServer};
use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub(crate) mod billing;
pub(crate) mod catalog;
pub(crate) mod catalog_cache;
pub(crate) mod flat;
pub(crate) mod model_driver;
pub(crate) mod process_binding;
pub(crate) mod project;
pub mod provider_packages;
pub(crate) mod quota;
pub(crate) mod quota_probe;
pub(crate) mod quota_worker;
pub(crate) mod roles;
pub(crate) mod store;
pub(crate) mod usage_ledger;

use catalog::{CatalogSlot, ModelCatalogPublication, build_published_catalog};

const FILES: &[(&str, bool)] = &[
    ("metadata", false),
    ("profiles", false),
    ("default", false),
    ("selection", false),
    ("status", false),
    ("validation", false),
    ("ctl", true),
    ("native-requests", false),
    ("native-responses", true),
];
const MAX_PENDING_NATIVE_REQUESTS: usize = 32;
const MAX_NATIVE_RESPONSES: usize = 64;
const MAX_IDENTIFIER_BYTES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeConnectionAction {
    BrowserLogin,
    DeviceLogin,
    SecretEntry,
    Logout,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeConnectionRequest {
    pub id: String,
    pub profile_id: String,
    pub action: NativeConnectionAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeConnectionResponse {
    pub request_id: String,
    pub opaque_credential_ref: Option<String>,
    pub status: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum ConnectionCommand {
    ReplaceMetadata {
        expected: String,
        connections: ConnectionsFile,
    },
    AddProfile {
        profile_id: String,
        profile: ConnectionProfile,
    },
    SetDefault {
        profile_id: String,
    },
    ClearDefault,
    RemoveProfile {
        profile_id: String,
    },
    Select {
        pid: u64,
        profile_id: String,
    },
    RequestNative {
        request: NativeConnectionRequest,
    },
}

#[derive(Clone)]
struct State {
    connections: ConnectionsFile,
    selections: BTreeMap<u64, String>,
    requests: BTreeMap<String, NativeConnectionRequest>,
    responses: BTreeMap<String, NativeConnectionResponse>,
    response_order: VecDeque<String>,
    native_status: BTreeMap<String, String>,
    validation: BTreeMap<String, String>,
}

impl State {
    fn select_generation(&mut self, pid: u64, profile_id: &str) -> Result<()> {
        ensure!(pid > 0, "Process PID must be positive");
        validate_id(profile_id)?;
        let profile = self
            .connections
            .profiles
            .get(profile_id)
            .context("unknown profile")?;
        ensure!(
            profile.provider.supports_generation(),
            "evaluation-only profile cannot be selected for generation"
        );
        self.selections.insert(pid, profile_id.into());
        Ok(())
    }

    fn replace_connections(&mut self, connections: ConnectionsFile) {
        let unchanged = connections
            .profiles
            .iter()
            .filter_map(|(id, profile)| {
                let same_credential = profile.credential_id.as_ref().is_none_or(|credential| {
                    self.connections.credentials.get(credential)
                        == connections.credentials.get(credential)
                });
                (self.connections.profiles.get(id) == Some(profile) && same_credential)
                    .then_some(id.clone())
            })
            .collect::<BTreeSet<_>>();
        self.connections = connections;
        let installed = self
            .connections
            .profiles
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        self.selections.retain(|_, profile| {
            self.connections
                .profiles
                .get(profile)
                .is_some_and(|profile| profile.provider.supports_generation())
        });
        self.requests
            .retain(|_, request| unchanged.contains(&request.profile_id));
        self.native_status
            .retain(|profile, _| unchanged.contains(profile));
        self.validation
            .retain(|profile, _| unchanged.contains(profile));
        for profile in installed {
            self.validation
                .entry(profile)
                .or_insert_with(|| "unavailable".into());
        }
    }
}

struct CallableRegistry {
    llmfs: Arc<alan_llmfs::LlmFs>,
    factory: Arc<dyn LlmClientFactory>,
    base_config: Config,
    bootstrap: Option<(String, LlmClient)>,
    published_profiles: BTreeMap<String, ConnectionProfile>,
    published_catalogs: BTreeMap<String, ModelCatalogPublication>,
    published_accounts: BTreeMap<String, String>,
    published_fallbacks: BTreeSet<String>,
    published_pools: BTreeSet<String>,
    published_default: Option<String>,
    live_default_redirect: bool,
    reload_epoch: u64,
}

/// Channel-scoped Connection metadata authority. Secret bytes never enter it.
pub struct ConnectionService {
    metadata_path: Option<PathBuf>,
    /// Directory-backed durable Connection store (`<connections-dir>/`).
    store: Option<store::ConnectionStore>,
    state: Arc<Mutex<State>>,
    callables: Arc<tokio::sync::Mutex<Option<CallableRegistry>>>,
    package_service: Arc<Mutex<Option<Arc<crate::PackageService>>>>,
    catalog_cache_lock: Arc<Mutex<()>>,
    closed: Arc<AtomicBool>,
    quota_worker: Mutex<Option<quota_worker::QuotaWorker>>,
    temporary_store: Option<crate::temporary_store::TemporaryStore>,
}

impl Drop for ConnectionService {
    fn drop(&mut self) {
        self.mark_closed();
    }
}

struct ConnectionLlmProvider {
    client: LlmClient,
}

#[async_trait::async_trait]
impl LlmProvider for ConnectionLlmProvider {
    fn supports_generation(&self) -> bool {
        self.client.supports_generation()
    }
    fn supports_choice_evaluation(&self) -> bool {
        self.client.supports_choice_evaluation()
    }
    fn supports_decisions(&self) -> bool {
        self.client.supports_decisions()
    }
    fn decision_calibration(&self) -> Option<alan_llm::CalibrationKind> {
        self.client.decision_calibration()
    }
    async fn decide(
        &mut self,
        request: alan_llm::DecisionRequest,
    ) -> Result<alan_llm::DecisionResponse> {
        self.client.decide(request).await
    }
    async fn evaluate_choice(
        &mut self,
        request: alan_llm::ChoiceEvaluationRequest,
    ) -> Result<alan_llm::ChoiceEvaluationResponse> {
        self.client.evaluate_choice(request).await
    }

    async fn generate(&mut self, request: GenerationRequest) -> Result<GenerationResponse> {
        self.client.generate(request).await
    }

    async fn chat(&mut self, system: Option<&str>, user: &str) -> Result<String> {
        self.client.chat(system, user).await
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        self.client.generate_stream(request).await
    }

    fn provider_name(&self) -> &'static str {
        self.client.provider_name()
    }

    async fn model_catalog(&self) -> Result<Option<Vec<alan_llm::ProviderModel>>> {
        self.client.model_catalog().await
    }

    async fn passive_model_catalog(&self) -> Result<Option<Vec<alan_llm::ProviderModel>>> {
        self.client.passive_model_catalog().await
    }
}

impl ConnectionService {
    pub fn open(bindings: &ConnectionStoreBindings) -> Result<Arc<Self>> {
        let store = store::ConnectionStore::root_for(&bindings.metadata_path)?;
        store
            .initialize(&bindings.metadata_path)
            .context("initialize directory-backed Connection Store")?;
        let connections = store.load_aggregate()?;
        let validation = connections
            .profiles
            .keys()
            .map(|profile_id| (profile_id.clone(), "unavailable".to_string()))
            .collect();
        Ok(Arc::new(Self {
            metadata_path: Some(bindings.metadata_path.clone()),
            store: Some(store),
            state: Arc::new(Mutex::new(State {
                connections,
                selections: BTreeMap::new(),
                requests: BTreeMap::new(),
                responses: BTreeMap::new(),
                response_order: VecDeque::new(),
                native_status: BTreeMap::new(),
                validation,
            })),
            callables: Arc::new(tokio::sync::Mutex::new(None)),
            package_service: Arc::new(Mutex::new(None)),
            catalog_cache_lock: Arc::new(Mutex::new(())),
            closed: Arc::new(AtomicBool::new(false)),
            quota_worker: Mutex::new(None),
            temporary_store: None,
        }))
    }

    /// Create a purely in-memory Connection Service with no disk backing.
    pub fn in_memory() -> Arc<Self> {
        Arc::new(Self {
            metadata_path: None,
            store: None,
            state: Arc::new(Mutex::new(State {
                connections: ConnectionsFile::default(),
                selections: BTreeMap::new(),
                requests: BTreeMap::new(),
                responses: BTreeMap::new(),
                response_order: VecDeque::new(),
                native_status: BTreeMap::new(),
                validation: BTreeMap::new(),
            })),
            callables: Arc::new(tokio::sync::Mutex::new(None)),
            package_service: Arc::new(Mutex::new(None)),
            catalog_cache_lock: Arc::new(Mutex::new(())),
            closed: Arc::new(AtomicBool::new(false)),
            quota_worker: Mutex::new(None),
            temporary_store: None,
        })
    }

    pub fn ephemeral() -> Result<Arc<Self>> {
        let temporary = crate::temporary_store::TemporaryStore::new("connection")?;
        let metadata_path = temporary.path().join("connections.toml");
        let store = store::ConnectionStore::root_for(&metadata_path)?;
        store.initialize(&metadata_path)?;
        Ok(Arc::new(Self {
            metadata_path: Some(metadata_path),
            store: Some(store),
            state: Arc::new(Mutex::new(State {
                connections: ConnectionsFile::default(),
                selections: BTreeMap::new(),
                requests: BTreeMap::new(),
                responses: BTreeMap::new(),
                response_order: VecDeque::new(),
                native_status: BTreeMap::new(),
                validation: BTreeMap::new(),
            })),
            callables: Arc::new(tokio::sync::Mutex::new(None)),
            package_service: Arc::new(Mutex::new(None)),
            catalog_cache_lock: Arc::new(Mutex::new(())),
            closed: Arc::new(AtomicBool::new(false)),
            quota_worker: Mutex::new(None),
            temporary_store: Some(temporary),
        }))
    }

    fn mark_closed(&self) {
        let _guard = self
            .catalog_cache_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.closed.store(true, Ordering::SeqCst);
    }

    /// Close a temporary store after all consumers stop, reporting cleanup errors.
    pub fn close_ephemeral(self: Arc<Self>) -> Result<()> {
        let mut service = Arc::try_unwrap(self)
            .map_err(|_| anyhow::anyhow!("Connection Service still has active consumers"))?;
        service.mark_closed();
        let temporary = service
            .temporary_store
            .take()
            .context("Connection Service does not own a temporary store")?;
        temporary
            .close()
            .context("remove temporary Connection Store")
    }

    pub fn file_server(self: &Arc<Self>) -> Arc<dyn FileServer> {
        Arc::new(FlatServiceFs::new(self.clone()))
    }

    pub(crate) async fn role_generation_enabled(&self, profile: &str) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        if self.temporary_store.is_some() {
            return false;
        }
        let injected = self
            .callables
            .lock()
            .await
            .as_ref()
            .is_some_and(|registry| registry.published_fallbacks.contains(profile));
        // Isolated embeds can persist work while supplying their only callable in memory.
        !(injected && store.is_unconfigured_for_generation())
    }

    /// Role bindings projected from `roles.toml` (empty when unbound).
    pub fn role_bindings(&self) -> store::RolesFile {
        self.store
            .as_ref()
            .map(store::ConnectionStore::load_roles)
            .unwrap_or_default()
    }

    /// Attach the callable LLM registry owned by this Connection Service.
    ///
    /// The Host factory resolves credentials behind its adapter boundary. Only
    /// ready profile identifiers and provider clients enter the Alan OS tree.
    pub async fn attach_callable_registry(
        self: &Arc<Self>,
        llmfs: Arc<alan_llmfs::LlmFs>,
        factory: Arc<dyn LlmClientFactory>,
        base_config: Config,
        bootstrap: Option<(String, LlmClient)>,
    ) -> Result<()> {
        let mut callables = self.callables.lock().await;
        ensure!(callables.is_none(), "callable registry is already attached");
        *callables = Some(CallableRegistry {
            llmfs: llmfs.clone(),
            factory,
            base_config,
            bootstrap,
            published_profiles: BTreeMap::new(),
            published_catalogs: BTreeMap::new(),
            published_accounts: BTreeMap::new(),
            published_fallbacks: BTreeSet::new(),
            published_pools: BTreeSet::new(),
            published_default: None,
            live_default_redirect: false,
            reload_epoch: 0,
        });
        drop(callables);
        self.refresh_callables().await;
        self.restore_runtime_state().await?;
        self.start_quota_worker(llmfs);
        Ok(())
    }

    async fn restore_runtime_state(&self) -> Result<()> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        {
            let callables = self.callables.lock().await;
            if let Some(registry) = callables.as_ref() {
                let pools = store.read_pools()?;
                let affinity = store.read_affinity()?;
                for pool in pools.keys() {
                    let saved = affinity.pools.get(pool);
                    registry.llmfs.restore_pool_affinity(
                        pool,
                        saved.and_then(|entry| entry.pin.as_deref()),
                        saved.and_then(|entry| entry.sticky.as_deref()),
                    );
                }
            }
        }
        self.restore_runtime_quotas().await;
        self.restore_runtime_cooldowns().await;
        Ok(())
    }

    /// Binds Package Service so `pkg:<id>` extension `provider` profiles validate and revoke live.
    pub fn attach_package_service(&self, packages: Arc<crate::PackageService>) {
        *self
            .package_service
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(packages);
    }

    fn package_service(&self) -> Option<Arc<crate::PackageService>> {
        self.package_service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Refresh shared metadata and its callable projection at an operation boundary.
    pub async fn refresh(&self) -> Result<()> {
        self.refresh_with_active_catalog_retry(None).await
    }

    pub(super) async fn refresh_with_active_catalog_retry(
        &self,
        active_retry_profile: Option<&str>,
    ) -> Result<()> {
        if let Some(store) = &self.store {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let connections = store.load_aggregate()?;
            if connections != state.connections {
                state.replace_connections(connections);
            }
        }
        self.refresh_callables_with_active_retry(active_retry_profile)
            .await;
        Ok(())
    }

    /// Force-reload Connection metadata and rebuild all published callables and catalogs so
    /// in-TUI `/login` takes effect immediately without restarting Alan.
    pub async fn reload_connections(&self) -> Result<()> {
        {
            let mut callables = self.callables.lock().await;
            if let Some(registry) = callables.as_mut() {
                let published: Vec<String> = registry.published_profiles.keys().cloned().collect();
                for profile_id in published {
                    registry.llmfs.unregister_connection(&profile_id).await;
                    registry.llmfs.unregister_account(&profile_id);
                }
                if registry.published_default.take().is_some()
                    || registry.published_fallbacks.remove("default")
                {
                    registry.llmfs.unregister_connection("default").await;
                }
                registry.published_profiles.clear();
                registry.published_catalogs.clear();
                registry.published_accounts.clear();
                registry.live_default_redirect = true;
                registry.reload_epoch = registry.reload_epoch.saturating_add(1);
            }
        }
        self.refresh().await?;
        self.restore_runtime_state().await?;
        self.schedule_quota_refresh();
        Ok(())
    }

    /// Capture a refreshed Process binding while registry replacement is excluded.
    pub async fn capture_connection(&self, profile_id: &str) -> Result<alan_llmfs::LlmFs> {
        self.refresh().await?;
        let callables = self.callables.lock().await;
        let registry = callables
            .as_ref()
            .context("callable registry is not attached")?;
        Ok(registry.llmfs.connection_snapshot(profile_id))
    }

    /// The live `/mnt/llm` tree shared by every Process binding, when attached.
    ///
    /// Role binds re-root at this tree while each Process keeps its own captured
    /// callable snapshot at `/mnt/llm`.
    pub async fn shared_llmfs(&self) -> Option<Arc<alan_llmfs::LlmFs>> {
        self.callables
            .lock()
            .await
            .as_ref()
            .map(|registry| registry.llmfs.clone())
    }

    pub fn selected_profile(&self, pid: u64) -> Option<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .selections
            .get(&pid)
            .cloned()
            .or_else(|| state.connections.default_profile.clone())
    }

    pub fn default_profile(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connections
            .default_profile
            .clone()
    }

    pub fn metadata(&self) -> ConnectionsFile {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connections
            .clone()
    }

    pub fn has_profile(&self, profile_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connections
            .profiles
            .contains_key(profile_id)
    }

    pub fn select(&self, pid: u64, profile_id: &str) -> Result<()> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .select_generation(pid, profile_id)
    }

    pub fn release_process(&self, pid: u64) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .selections
            .remove(&pid);
    }

    pub fn native_request(&self, request_id: &str) -> Option<NativeConnectionRequest> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .get(request_id)
            .cloned()
    }

    pub async fn respond_native(&self, response: NativeConnectionResponse) -> Result<()> {
        ensure!(
            matches!(
                response.status.as_str(),
                "ready" | "logged_out" | "failed" | "unavailable"
            ),
            "unsupported native response status"
        );
        if let Some(reference) = response.opaque_credential_ref.as_deref() {
            ensure!(
                valid_opaque_reference(reference),
                "credential response is not an opaque reference"
            );
        }
        let cleared_profile = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let request = state
                .requests
                .remove(&response.request_id)
                .context("unknown native request")?;
            let cleared_profile = (response.status == "ready"
                && matches!(
                    request.action,
                    NativeConnectionAction::BrowserLogin
                        | NativeConnectionAction::DeviceLogin
                        | NativeConnectionAction::SecretEntry
                ))
            .then(|| request.profile_id.clone());
            state
                .native_status
                .insert(request.profile_id, response.status.clone());
            let response_id = response.request_id.clone();
            state.responses.insert(response_id.clone(), response);
            state.response_order.push_back(response_id);
            while state.response_order.len() > MAX_NATIVE_RESPONSES {
                if let Some(expired) = state.response_order.pop_front() {
                    state.responses.remove(&expired);
                }
            }
            cleared_profile
        };
        if let Some(profile_id) = cleared_profile {
            self.clear_profile_cooldown(&profile_id).await;
        }
        self.refresh_callables().await;
        Ok(())
    }

    async fn clear_profile_cooldown(&self, profile_id: &str) {
        if let Some(store) = &self.store
            && let Err(error) = store.clear_runtime_cooldowns(&[profile_id.to_string()])
        {
            tracing::warn!(
                profile = %profile_id,
                %error,
                "failed to clear persisted cooldown after credential update"
            );
        }
        let callables = self.callables.lock().await;
        if let Some(registry) = callables.as_ref() {
            registry.llmfs.clear_cooldown(profile_id);
        }
    }

    async fn apply(&self, command: ConnectionCommand) -> Result<()> {
        let (refresh, save_result) = {
            let mut committed = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut state = committed.clone();
            let mut persist = false;
            let mut explicit_default = false;
            let mut refresh = false;
            match command {
                ConnectionCommand::ReplaceMetadata {
                    expected,
                    mut connections,
                } => {
                    ensure!(
                        state.connections.fingerprint()? == expected,
                        "connection metadata changed; reload before retrying"
                    );
                    normalize_chatgpt_default_credential(&mut connections);
                    validate_connections(&connections)?;
                    state.replace_connections(connections);
                    persist = true;
                    refresh = true;
                }
                ConnectionCommand::AddProfile {
                    profile_id,
                    profile,
                } => {
                    validate_id(&profile_id)?;
                    validate_profile_settings(profile.provider, &profile.settings)?;
                    ensure!(
                        !state.connections.profiles.contains_key(&profile_id),
                        "profile already exists"
                    );
                    state
                        .connections
                        .profiles
                        .insert(profile_id.clone(), profile);
                    normalize_chatgpt_default_credential(&mut state.connections);
                    state
                        .validation
                        .insert(profile_id, "unavailable".to_string());
                    persist = true;
                    refresh = true;
                }
                ConnectionCommand::SetDefault { profile_id } => {
                    validate_id(&profile_id)?;
                    ensure!(
                        state.connections.profiles.contains_key(&profile_id),
                        "unknown profile"
                    );
                    ensure!(
                        state.connections.profiles[&profile_id]
                            .provider
                            .supports_generation(),
                        "evaluation-only profile cannot be the generation default"
                    );
                    explicit_default = true;
                    state.connections.default_profile = Some(profile_id);
                    persist = true;
                    refresh = true;
                }
                ConnectionCommand::ClearDefault => {
                    explicit_default = true;
                    state.connections.default_profile = None;
                    persist = true;
                    refresh = true;
                }
                ConnectionCommand::RemoveProfile { profile_id } => {
                    ensure!(
                        state.connections.profiles.remove(&profile_id).is_some(),
                        "unknown profile"
                    );
                    if state.connections.default_profile.as_deref() == Some(&profile_id) {
                        state.connections.default_profile = None;
                    }
                    state
                        .selections
                        .retain(|_, selected| selected != &profile_id);
                    state
                        .requests
                        .retain(|_, request| request.profile_id != profile_id);
                    state.native_status.remove(&profile_id);
                    state.validation.remove(&profile_id);
                    persist = true;
                    refresh = true;
                }
                ConnectionCommand::Select { pid, profile_id } => {
                    state.select_generation(pid, &profile_id)?;
                }
                ConnectionCommand::RequestNative { request } => {
                    validate_id(&request.id)?;
                    ensure!(
                        state.connections.profiles.contains_key(&request.profile_id),
                        "unknown profile"
                    );
                    ensure!(
                        !state.requests.contains_key(&request.id)
                            && !state.responses.contains_key(&request.id),
                        "native request already exists"
                    );
                    ensure!(
                        state.requests.len() < MAX_PENDING_NATIVE_REQUESTS,
                        "too many pending native requests"
                    );
                    state.requests.insert(request.id.clone(), request);
                    refresh = true;
                }
            }
            let save_result = match (persist, &self.metadata_path) {
                (true, Some(metadata_path)) => state
                    .connections
                    .save_directory_if_unchanged(
                        metadata_path,
                        &committed.connections,
                        explicit_default
                            || (state.connections.default_profile.is_some()
                                && state.connections.default_profile
                                    != committed.connections.default_profile),
                    )
                    .context("persist Connection Service metadata"),
                _ => Ok(()),
            };
            let published = self.publish_saved_state(&mut committed, state, &save_result);
            (refresh && published, save_result)
        };
        if refresh {
            self.refresh_callables().await;
        }
        save_result
    }

    fn publish_saved_state(
        &self,
        committed: &mut State,
        candidate: State,
        save_result: &Result<()>,
    ) -> bool {
        if save_result.is_ok() {
            *committed = candidate;
            return true;
        }
        // A failed save may follow publication or a commit by another instance.
        let Some(store) = &self.store else {
            return false;
        };
        let Ok(on_disk) = store.load_aggregate() else {
            return false;
        };
        if validate_connections(&on_disk).is_err() {
            return false;
        }
        if on_disk == candidate.connections {
            *committed = candidate;
        } else {
            committed.replace_connections(on_disk);
        }
        true
    }
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.len() <= MAX_IDENTIFIER_BYTES && sanitize_identifier(id).as_deref() == Some(id),
        "invalid Connection Service identifier"
    );
    Ok(())
}

fn normalize_chatgpt_default_credential(connections: &mut ConnectionsFile) {
    use alan_agent_engine::LlmProvider::Chatgpt;

    let Some(profile) = connections
        .profiles
        .get_mut("chatgpt-main")
        .filter(|profile| {
            profile.provider == Chatgpt
                && profile.credential_id.is_none()
                && !profile.settings.contains_key("preset")
        })
    else {
        return;
    };
    // Legacy logins for chatgpt-main write to the Host's default ChatGPT auth slot.
    let id = Chatgpt.as_str();
    let kind = crate::CredentialKind::ManagedOauth;
    connections
        .credentials
        .entry(id.into())
        .or_insert_with(|| crate::ConnectionCredential {
            kind,
            provider_family: Chatgpt,
            label: "ChatGPT credential".into(),
            backend: crate::default_credential_backend(kind).into(),
        });
    profile.credential_id = Some(id.into());
}

fn validate_connections(connections: &ConnectionsFile) -> Result<()> {
    if let Some(default) = connections.default_profile.as_deref() {
        validate_id(default)?;
        ensure!(
            connections.profiles.contains_key(default),
            "unknown default profile"
        );
        ensure!(
            connections.profiles[default].provider.supports_generation(),
            "evaluation-only profile cannot be the generation default"
        );
    }
    for (id, profile) in &connections.profiles {
        validate_id(id)?;
        validate_profile_settings(profile.provider, &profile.settings)?;
    }
    for (id, credential) in &connections.credentials {
        validate_id(id)?;
        ensure!(
            matches!(
                credential.backend.as_str(),
                "host_managed_auth" | "host_credential_store" | "ambient"
            ),
            "credential backend must be an opaque Host adapter reference"
        );
    }
    Ok(())
}

fn valid_opaque_reference(reference: &str) -> bool {
    reference.starts_with("host-")
        && reference.len() <= 128
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.'))
}

#[cfg(test)]
mod provider_package_tests;
#[cfg(test)]
mod tests;
