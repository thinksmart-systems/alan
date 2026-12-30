//! Host-side [`LlmClientFactory`] that resolves secrets from Host `SecretStore`
//! and wires passive [`alan_llm::quota::QuotaSignalSink`] callbacks into clients.

use std::sync::Arc;

use alan_agent_engine::{Config, LlmClient};
use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk};
use alan_service_manager::{ConnectionsFile, LlmClientFactory};
use anyhow::{Context, Result, bail};

use crate::{SecretStore, apply_profile_to_config};

#[derive(Clone, Debug)]
pub(crate) struct ProductLlmClientFactory {
    pub(super) credentials_dir: std::path::PathBuf,
    pub(super) managed_auth: Option<std::path::PathBuf>,
    pub(super) _installation_access: Option<Arc<crate::installation::InstallationAccess>>,
}

impl ProductLlmClientFactory {
    pub(crate) fn new(
        credentials_dir: std::path::PathBuf,
        managed_auth: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            credentials_dir,
            managed_auth,
            _installation_access: None,
        }
    }

    pub(crate) fn resolve(
        &self,
        base_config: &Config,
        selected_profile: Option<&str>,
        connections: &ConnectionsFile,
    ) -> Result<LlmClient> {
        self.resolve_with_quota_sink(base_config, selected_profile, connections, None)
    }

    pub(crate) fn resolve_with_quota_sink(
        &self,
        base_config: &Config,
        selected_profile: Option<&str>,
        connections: &ConnectionsFile,
        quota_sink: Option<alan_llm::quota::QuotaSignalSink>,
    ) -> Result<LlmClient> {
        let Some(selected_profile) = selected_profile else {
            return Ok(LlmClient::new(UnconfiguredLlmProvider));
        };
        let mut core_config = base_config.clone();
        let secret_store = SecretStore::from_directory(&self.credentials_dir)?;
        let resolved = apply_profile_to_config(
            connections,
            Some(selected_profile),
            &secret_store,
            &mut core_config,
        )?;
        let mut config = core_config.to_provider_config()?;
        config.chatgpt_auth_storage_path = self.managed_auth.clone();
        if resolved.credential_kind != alan_service_manager::CredentialKind::SecretString {
            config.credential_id = resolved.credential_id;
        }
        if let Some(sink) = quota_sink {
            config = config.with_quota_sink(sink);
        }
        LlmClient::from_config(config).context("failed to create Root Agent LLM connection")
    }
}

struct UnconfiguredLlmProvider;

#[async_trait::async_trait]
impl LlmProvider for UnconfiguredLlmProvider {
    async fn generate(&mut self, _request: GenerationRequest) -> Result<GenerationResponse> {
        bail!("no Connection Service profile selected")
    }

    async fn chat(&mut self, _system: Option<&str>, _user: &str) -> Result<String> {
        bail!("no Connection Service profile selected")
    }

    async fn generate_stream(
        &mut self,
        _request: GenerationRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        bail!("no Connection Service profile selected")
    }

    fn provider_name(&self) -> &'static str {
        "unconfigured"
    }
}

impl LlmClientFactory for ProductLlmClientFactory {
    fn managed_auth_path(&self) -> Option<std::path::PathBuf> {
        self.managed_auth.clone()
    }

    fn quota_credential(
        &self,
        profile: &str,
        connections: &ConnectionsFile,
    ) -> Result<Option<String>> {
        let resolved = connections.resolve_profile(Some(profile))?;
        if resolved.credential_kind == alan_service_manager::CredentialKind::SecretString
            && let Some(id) = resolved.credential_id
        {
            return SecretStore::from_directory(&self.credentials_dir)?.load(&id);
        }
        Ok(None)
    }

    fn billing_credential(&self, credential_id: &str) -> Result<Option<String>> {
        SecretStore::from_directory(&self.credentials_dir)?.load(credential_id)
    }

    fn create(
        &self,
        base_config: &Config,
        selected_profile: Option<&str>,
        connections: &ConnectionsFile,
    ) -> Result<LlmClient> {
        self.create_with_quota_sink(base_config, selected_profile, connections, None)
    }

    fn create_with_quota_sink(
        &self,
        base_config: &Config,
        selected_profile: Option<&str>,
        connections: &ConnectionsFile,
        quota_sink: Option<alan_llm::quota::QuotaSignalSink>,
    ) -> Result<LlmClient> {
        let client = self.resolve_with_quota_sink(
            base_config,
            selected_profile,
            connections,
            quota_sink.clone(),
        )?;
        let Some(profile_id) = selected_profile else {
            return Ok(client);
        };
        let resolved = connections.resolve_profile(Some(profile_id))?;
        if resolved.credential_kind != alan_service_manager::CredentialKind::SecretString {
            return Ok(client);
        }
        let credential_id = resolved.credential_id;
        let initial_secret = match credential_id.as_deref() {
            Some(id) => SecretStore::from_directory(&self.credentials_dir)?.load(id)?,
            None => None,
        };
        let provider_name = client.provider_name();
        let generation = client.supports_generation();
        let evaluation = client.supports_choice_evaluation();
        Ok(LlmClient::new(LiveSecretProvider {
            factory: self.clone(),
            base_config: base_config.clone(),
            profile_id: profile_id.to_string(),
            credential_id,
            connections: connections.clone(),
            quota_sink,
            provider_name,
            generation,
            evaluation,
            decisions: client.supports_decisions(),
            calibration: client.decision_calibration(),
            cached: Some(CachedSecretClient {
                secret: initial_secret,
                client,
            }),
        }))
    }
}

struct CachedSecretClient {
    secret: Option<String>,
    client: LlmClient,
}

// Keep Process profile settings fixed while checking the owning Host credential store at
// each request boundary. Reuse the built `LlmClient` (and its underlying HTTP client/pool)
// across requests while the resolved secret is unchanged; invalidate immediately on rotation
// or revocation. In-flight requests retain their original authorization.
struct LiveSecretProvider {
    factory: ProductLlmClientFactory,
    base_config: Config,
    profile_id: String,
    credential_id: Option<String>,
    connections: ConnectionsFile,
    quota_sink: Option<alan_llm::quota::QuotaSignalSink>,
    provider_name: &'static str,
    generation: bool,
    evaluation: bool,
    decisions: bool,
    calibration: Option<alan_llm::CalibrationKind>,
    cached: Option<CachedSecretClient>,
}

impl LiveSecretProvider {
    fn client_mut(&mut self) -> Result<&mut LlmClient> {
        let current_secret = match self.credential_id.as_deref() {
            Some(id) => SecretStore::from_directory(&self.factory.credentials_dir)?.load(id)?,
            None => None,
        };
        let cache_hit = self
            .cached
            .as_ref()
            .is_some_and(|cached| cached.secret == current_secret);
        if !cache_hit {
            self.cached = None;
            let client = self.factory.resolve_with_quota_sink(
                &self.base_config,
                Some(&self.profile_id),
                &self.connections,
                self.quota_sink.clone(),
            )?;
            self.cached = Some(CachedSecretClient {
                secret: current_secret,
                client,
            });
        }
        Ok(&mut self
            .cached
            .as_mut()
            .context("cached LLM client initialized")?
            .client)
    }
}

#[async_trait::async_trait]
impl LlmProvider for LiveSecretProvider {
    fn supports_generation(&self) -> bool {
        self.generation
    }
    fn supports_choice_evaluation(&self) -> bool {
        self.evaluation
    }
    fn supports_decisions(&self) -> bool {
        self.decisions
    }
    fn decision_calibration(&self) -> Option<alan_llm::CalibrationKind> {
        self.calibration
    }
    async fn decide(
        &mut self,
        request: alan_llm::DecisionRequest,
    ) -> Result<alan_llm::DecisionResponse> {
        self.client_mut()?.decide(request).await
    }
    async fn evaluate_choice(
        &mut self,
        request: alan_llm::ChoiceEvaluationRequest,
    ) -> Result<alan_llm::ChoiceEvaluationResponse> {
        self.client_mut()?.evaluate_choice(request).await
    }

    async fn generate(&mut self, request: GenerationRequest) -> Result<GenerationResponse> {
        self.client_mut()?.generate(request).await
    }

    async fn chat(&mut self, system: Option<&str>, user: &str) -> Result<String> {
        self.client_mut()?.chat(system, user).await
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        self.client_mut()?.generate_stream(request).await
    }

    fn provider_name(&self) -> &'static str {
        self.provider_name
    }

    fn account_identity(&self) -> Option<&str> {
        self.cached
            .as_ref()
            .and_then(|cached| cached.client.account_identity())
    }

    async fn model_catalog(&self) -> Result<Option<Vec<alan_llm::ProviderModel>>> {
        let current_secret = match self.credential_id.as_deref() {
            Some(id) => SecretStore::from_directory(&self.factory.credentials_dir)?.load(id)?,
            None => None,
        };
        if let Some(cached) = self.cached.as_ref()
            && cached.secret == current_secret
        {
            return cached.client.model_catalog().await;
        }
        let client = self.factory.resolve_with_quota_sink(
            &self.base_config,
            Some(&self.profile_id),
            &self.connections,
            self.quota_sink.clone(),
        )?;
        client.model_catalog().await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use alan_llm::GenerationRequest;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn factory_preserves_quota_sink_across_secret_rotation_and_resolves_billing_key() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for remaining in ["99", "98"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = r#"{"id":"c1","object":"chat.completion","created":0,"model":"test-model","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\n\
                     content-type: application/json\r\n\
                     x-ratelimit-limit-requests: 100\r\n\
                     x-ratelimit-remaining-requests: {remaining}\r\n\
                     content-length: {}\r\n\
                     connection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let secrets = SecretStore::from_directory(temp.path()).unwrap();
        secrets.save("primary-key", "sk-initial").unwrap();
        secrets.save("billing-openai", "sk-admin-readonly").unwrap();

        let factory = ProductLlmClientFactory::new(temp.path().to_path_buf(), None);
        assert_eq!(
            factory
                .billing_credential("billing-openai")
                .unwrap()
                .as_deref(),
            Some("sk-admin-readonly")
        );
        assert_eq!(factory.billing_credential("missing").unwrap(), None);

        let connections: ConnectionsFile = serde_json::from_value(serde_json::json!({
            "version": 1,
            "credentials": {
                "primary-key": {
                    "kind": "secret_string",
                    "provider_family": "openai_chat_completions_compatible",
                    "label": "Test",
                    "backend": "host_credential_store"
                }
            },
            "profiles": {
                "acct": {
                    "provider": "openai_chat_completions_compatible",
                    "credential_id": "primary-key",
                    "settings": {
                        "base_url": format!("http://{addr}/v1"),
                        "model": "test-model"
                    }
                }
            }
        }))
        .unwrap();

        let observed = Arc::new(Mutex::new(Vec::<Option<u64>>::new()));
        let observed_sink = observed.clone();
        let sink: alan_llm::quota::QuotaSignalSink = Arc::new(move |signal| {
            observed_sink
                .lock()
                .unwrap()
                .push(signal.headers.remaining_requests);
        });

        let mut client = factory
            .create_with_quota_sink(&Config::default(), Some("acct"), &connections, Some(sink))
            .unwrap();
        let _ = client
            .generate(GenerationRequest::new().with_user_message("first"))
            .await
            .unwrap();

        // Rotate primary secret; LiveSecretProvider rebuilds the inner client and must keep quota_sink.
        secrets.save("primary-key", "sk-rotated").unwrap();
        let _ = client
            .generate(GenerationRequest::new().with_user_message("second"))
            .await
            .unwrap();

        server.await.unwrap();
        assert_eq!(*observed.lock().unwrap(), vec![Some(99), Some(98)]);
    }
}
