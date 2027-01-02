//! One mounted typed Decision operation (`decision.v1`) over `/mnt/llm/connections/<conn>/decide`.
//!
//! Mirrors the strict allocate -> commit -> terminal event lifecycle of [`super::evaluation`]
//! without carrying tools or assistant prose. All provider, transport, timeout, cancellation,
//! and malformed-response errors map to distinct [`NamespaceDecisionFailure`] variants so callers
//! can always fail closed.

use std::collections::BTreeMap;
use std::time::Duration;

use alan_ap::{Fid, InProcessTransport, OpenMode};
use alan_llm::{CalibrationKind, DecisionAnswer, DecisionRequest, DecisionResponse};
use anyhow::{Result, ensure};
use serde::Deserialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    NamespaceGeneration, NamespaceOperationCleanup, NamespaceRuntimeEnvironment,
    client::{NamespaceClient, NamespaceFidGuard},
};

/// Typed terminal failures for mounted `decision.v1` operations.
#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
pub enum NamespaceDecisionFailure {
    #[error("decision cancelled")]
    Cancelled,
    #[error("decision deadline exceeded")]
    TimedOut,
    #[error("decision request rejected (stream_error:bad_request)")]
    BadRequest,
    #[error("decision stream timed out (stream_error:timeout)")]
    StreamTimeout,
    #[error("decision result malformed")]
    Malformed,
    #[error("decision limit exceeded")]
    LimitExceeded,
    #[error("decision unavailable")]
    Unavailable,
}
use NamespaceDecisionFailure::*;

/// Unconfirmed operation cleanup or allocation identity outcomes.
#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
pub enum NamespaceDecisionUncertainty {
    #[error("decision abort unconfirmed")]
    Abort,
    #[error("decision allocation identity unconfirmed")]
    AllocationIdentity,
}

/// Exact routing provenance returned by llmfs for one `decision.v1` result
/// (ADR-0065 §7). Absent fields mean llmfs did not resolve a pool candidate, so
/// callers must not invent one.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub(crate) struct DecisionProvenance {
    pub(crate) actual_account: Option<String>,
    pub(crate) actual_provider: Option<String>,
    pub(crate) actual_model: Option<String>,
}

/// Narrow file-native handle for dispatching `decision.v1` requests against one mounted Connection.
#[derive(Clone)]
pub(crate) struct NamespaceDecisionConnection {
    root: InProcessTransport,
    /// Base namespace path holding the callable's `decide`/generation surface,
    /// e.g. `/mnt/llm/connections/<conn>` or the bound role `/mnt/llm/system1`.
    base_path: String,
    label: String,
    operation_cleanup: NamespaceOperationCleanup,
}

impl NamespaceDecisionConnection {
    /// Build a decision handle rooted at a bound runtime role (`system1`, `system2`, `default`).
    ///
    /// The role is a namespace `bind`/mount of an account-call or pool callable at
    /// `/mnt/llm/<role>`; consumers read `/mnt/llm/<role>/decide` without resolving
    /// profiles, pools, or fallback tiers in engine code (ADR-0065 §4).
    pub(crate) fn from_role(
        root: InProcessTransport,
        role: impl Into<String>,
        operation_cleanup: NamespaceOperationCleanup,
    ) -> Self {
        let role = role.into();
        Self {
            root,
            base_path: format!("/mnt/llm/{role}"),
            label: role,
            operation_cleanup,
        }
    }

    /// Returns `true` when this role handle is mounted/bound in the Process namespace.
    ///
    /// Unbound roles are omitted from `/mnt/llm/<role>` and must fail closed without
    /// falling back to the `default` conversation connection.
    pub(crate) async fn is_bound(&self) -> bool {
        let client = NamespaceClient::new(self.root.clone());
        match client.walk_to(&self.base_path).await {
            Ok(fid) => {
                let _ = client.clunk(fid).await;
                true
            }
            Err(_) => false,
        }
    }

    pub(crate) async fn advertises_generation_only(&self) -> bool {
        let path = format!("{}/capabilities", self.base_path);
        let client = NamespaceClient::new(self.root.clone());
        let Ok(bytes) = client.read_file(&path).await else {
            return false;
        };
        let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return false;
        };
        doc["decisions"]["v1"].as_bool() == Some(false) && doc["generation"].as_bool() == Some(true)
    }

    pub(crate) async fn generation_limit_exhausted(&self) -> bool {
        let client = NamespaceClient::new(self.root.clone());
        meter_limit_exhausted(
            &client,
            &self.base_path,
            "max_generations",
            "generation_starts",
        )
        .await
    }

    /// Verify before taking the generation-only Tier-2 fallback that the connection does not
    /// carry an unenforceable or already-exhausted `ConnectionLimits::max_decisions` ceiling.
    ///
    /// Because `/clone` only meters `generation_starts` against `max_generations` and cannot
    /// atomically consume `decision_starts`, any configured `limits.max_decisions` fails closed
    /// before dispatching a paid generation (`LimitExceeded` when already exhausted, `Unavailable`
    /// when a positive decision cap cannot be enforced atomically).
    pub(crate) async fn ensure_generation_fallback_decision_limit_enforceable(
        &self,
    ) -> std::result::Result<(), NamespaceDecisionFailure> {
        let path = format!("{}/meter", self.base_path);
        let client = NamespaceClient::new(self.root.clone());
        let Ok(bytes) = client.read_file(&path).await else {
            return Err(NamespaceDecisionFailure::Unavailable);
        };
        let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return Err(NamespaceDecisionFailure::Unavailable);
        };
        let Some(limits) = doc.get("limits") else {
            return Ok(());
        };
        match limits.get("max_decisions") {
            None | Some(serde_json::Value::Null) => Ok(()),
            Some(raw_limit) => {
                let Some(max_decisions) = raw_limit.as_u64() else {
                    return Err(NamespaceDecisionFailure::Unavailable);
                };
                let starts = doc
                    .get("meter")
                    .and_then(|meter| meter.get("decision_starts"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                if starts >= max_decisions {
                    Err(NamespaceDecisionFailure::LimitExceeded)
                } else {
                    Err(NamespaceDecisionFailure::Unavailable)
                }
            }
        }
    }

    /// Convert this decision handle into an unmetered generation handle for the same Connection
    /// (used for bounded Tier 2 `Uncalibrated` structured-generation rubric fallback).
    pub(crate) fn as_unmetered_generation(&self) -> NamespaceGeneration {
        NamespaceGeneration {
            root: self.root.clone(),
            llm_connection: self.label.clone(),
            base_path: Some(self.base_path.clone()),
            provenance_sink: None,
            budget: None,
            operation_cleanup: self.operation_cleanup.clone(),
        }
    }

    /// Execute one bounded `decision.v1` request, returning both the validated
    /// response and llmfs-stamped actual routing provenance.
    pub(crate) async fn decide_with_provenance(
        &self,
        request: DecisionRequest,
        deadline_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<(DecisionResponse, DecisionProvenance)> {
        let operation = allocate_decision_inner(
            &self.root,
            &self.base_path,
            &self.operation_cleanup,
            request,
            deadline_ms,
            cancel,
        )
        .await?;
        operation.commit_with_provenance(cancel).await
    }
}

/// A single allocated `decision.v1` operation. Consuming [`Self::commit`] prevents redispatch.
pub struct NamespaceDecision {
    client: NamespaceClient,
    base_path: String,
    operation_id: String,
    request: DecisionRequest,
    expires: Instant,
    armed: bool,
    operation_cleanup: NamespaceOperationCleanup,
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

impl NamespaceRuntimeEnvironment {
    /// Allocate a `decision.v1` operation on the active Connection under `/mnt/llm`.
    pub async fn allocate_decision(
        &self,
        request: DecisionRequest,
        deadline_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<NamespaceDecision> {
        let (root, connection) = self.active_decision_target();
        allocate_decision_inner(
            &root,
            &connection,
            &self.operation_cleanup,
            request,
            deadline_ms,
            cancel,
        )
        .await
    }

    /// Execute one bounded `decision.v1` operation on the active Connection.
    pub async fn decide(
        &self,
        request: DecisionRequest,
        deadline_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<DecisionResponse> {
        let operation = self.allocate_decision(request, deadline_ms, cancel).await?;
        operation.commit(cancel).await
    }

    fn active_decision_target(&self) -> (InProcessTransport, String) {
        if let Some((_, callable)) = &*self
            .active_binding
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            return (
                callable.root.clone(),
                if callable.connection == crate::runtime::model_binding::DEFAULT_GENERATION_ROLE {
                    callable.connection.clone()
                } else {
                    format!("/mnt/llm/connections/{}", callable.connection)
                },
            );
        }
        (
            self.root.clone(),
            format!("/mnt/llm/connections/{}", self.llm_connection),
        )
    }
}

async fn allocate_decision_inner(
    root: &InProcessTransport,
    base_path: &str,
    operation_cleanup: &NamespaceOperationCleanup,
    request: DecisionRequest,
    deadline_ms: u64,
    cancel: &CancellationToken,
) -> Result<NamespaceDecision> {
    operation_cleanup.check_admission()?;
    request.validate().map_err(|_| Malformed)?;
    ensure!(valid_component(base_component(base_path)), Malformed);
    ensure!((1..=30_000).contains(&deadline_ms), Malformed);
    let expires = Instant::now() + Duration::from_millis(deadline_ms);
    let client = NamespaceClient::new(root.clone());
    let path = format!("{base_path}/decide");
    let mut retained_id = None;
    let mut allocation_fid = None;
    let mut allocation_may_exist = false;
    let mut open_no_access = false;
    let allocation = async {
        let fid = client.walk_to(&path).await?;
        allocation_fid = Some(NamespaceFidGuard::new(client.clone(), fid));
        allocation_may_exist = true;
        if let Err(err) = client.open(fid, OpenMode::ReadWrite).await {
            if err.downcast_ref::<alan_ap::ErrorCode>() == Some(&alan_ap::ErrorCode::NoAccess) {
                allocation_may_exist = false;
                open_no_access = true;
            }
            return Err(err);
        }
        let id = read_operation_id(&client, fid).await?;
        retained_id = Some(id.clone());
        if let Some(guard) = allocation_fid.take() {
            guard.close().await?;
        }
        Ok::<_, anyhow::Error>(id)
    };
    let allocated = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Cancelled.into()),
        _ = tokio::time::sleep_until(expires) => Err(TimedOut.into()),
        result = allocation => result,
    };
    let operation_id = match allocated {
        Ok(id) => id,
        Err(error) => {
            let mut error = if open_no_access
                && meter_limit_exhausted(&client, base_path, "max_decisions", "decision_starts")
                    .await
            {
                error.context(LimitExceeded)
            } else {
                classify(error)
            };
            if allocation_may_exist
                && retained_id.is_none()
                && let Some(fid) = &allocation_fid
            {
                retained_id = tokio::time::timeout(
                    Duration::from_secs(1),
                    read_operation_id(&client, fid.fid()),
                )
                .await
                .ok()
                .and_then(Result::ok);
            }
            if let Some(id) = retained_id {
                let ctl = format!("{base_path}/{id}/ctl");
                if abort(&client, &ctl).await.is_err() {
                    error = error.context(NamespaceDecisionUncertainty::Abort);
                }
            } else if allocation_may_exist {
                error = error.context(NamespaceDecisionUncertainty::AllocationIdentity);
            }
            if let Some(fid) = allocation_fid {
                let _ = tokio::time::timeout(Duration::from_secs(1), fid.close()).await;
            }
            return Err(error);
        }
    };
    Ok(NamespaceDecision {
        client,
        base_path: base_path.to_owned(),
        operation_id,
        request,
        expires,
        armed: true,
        operation_cleanup: operation_cleanup.clone(),
    })
}

/// Trailing path component (callable name) used for the component validation.
fn base_component(base_path: &str) -> &str {
    base_path.rsplit('/').next().unwrap_or(base_path)
}

impl NamespaceDecision {
    /// Allocated operation directory identifier under `/mnt/llm/connections/<conn>/`.
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    fn path(&self, file: &str) -> String {
        format!("{}/{}/{file}", self.base_path, self.operation_id)
    }

    /// Abort without committing request data.
    pub async fn abort(mut self) -> Result<()> {
        let result = abort(&self.client, &self.path("ctl")).await;
        self.armed = false;
        result.map_err(|error| error.context(NamespaceDecisionUncertainty::Abort))
    }

    /// Commit at most once and validate the returned `decision.v1` response.
    pub async fn commit(self, cancel: &CancellationToken) -> Result<DecisionResponse> {
        self.commit_with_provenance(cancel)
            .await
            .map(|(response, _)| response)
    }

    /// Commit at most once and validate the returned `decision.v1` response and
    /// its llmfs-stamped actual provenance.
    pub(crate) async fn commit_with_provenance(
        mut self,
        cancel: &CancellationToken,
    ) -> Result<(DecisionResponse, DecisionProvenance)> {
        self.operation_cleanup.check_admission()?;
        let mut data_fid: Option<Fid> = None;
        let mut terminal_observed = false;
        let work = async {
            let remaining = self
                .expires
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(30_000) as u64;
            ensure!(remaining > 0, TimedOut);
            let payload = serde_json::json!({
                "version": 1,
                "schema": "decision.v1",
                "state": self.request.state,
                "questions": self.request.questions,
                "instructions": self.request.instructions,
                "model_override": self.request.model_override,
                "deadline_ms": remaining,
            });
            let bytes = serde_json::to_vec(&payload).map_err(|_| Malformed)?;
            ensure!(bytes.len() <= 1 << 20, Malformed);
            let fid = self.client.walk_to(&self.path("data")).await?;
            data_fid = Some(fid);
            self.client.open(fid, OpenMode::Write).await?;
            let mut offset = 0;
            while offset < bytes.len() {
                let written = self
                    .client
                    .write_at(fid, offset as u64, &bytes[offset..])
                    .await?;
                ensure!(written > 0 && written <= bytes.len() - offset, Unavailable);
                offset += written;
            }
            ensure!(!cancel.is_cancelled(), Cancelled);
            ensure!(Instant::now() < self.expires, TimedOut);
            data_fid = None;
            self.client.clunk(fid).await?;
            self.read_result(&mut terminal_observed).await
        };
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Cancelled.into()),
            _ = tokio::time::sleep_until(self.expires) => Err(TimedOut.into()),
            result = work => result.map_err(classify),
        };
        if let Err(error) = result {
            if terminal_observed {
                self.armed = false;
                return Err(error);
            }
            let aborted = abort(&self.client, &self.path("ctl")).await;
            if aborted.is_ok()
                && let Some(fid) = data_fid
            {
                let _ = tokio::time::timeout(Duration::from_secs(1), self.client.clunk(fid)).await;
            }
            self.armed = false;
            if aborted.is_err() {
                return Err(error.context(NamespaceDecisionUncertainty::Abort));
            }
            return Err(error);
        }
        self.armed = false;
        result
    }

    async fn read_result(
        &self,
        terminal_observed: &mut bool,
    ) -> Result<(DecisionResponse, DecisionProvenance)> {
        let events = self
            .client
            .open_path_guarded(&self.path("events"), OpenMode::Read)
            .await?;
        let mut bytes = Vec::new();
        loop {
            let part = self
                .client
                .read_at(events.fid(), bytes.len() as u64, 4096)
                .await?;
            ensure!(
                !part.is_empty() && bytes.len() + part.len() <= 1 << 20,
                Malformed
            );
            bytes.extend(part);
            if bytes.contains(&b'\n') {
                break;
            }
        }
        events.close().await?;
        let event: DecisionEvent = serde_json::from_slice(&bytes).map_err(|_| Malformed)?;
        ensure!(event.version == 1, Malformed);
        let terminals = [
            event.done == Some(true),
            event.aborted == Some(true),
            event.rejected == Some(true),
            event.error.is_some(),
        ];
        ensure!(
            terminals.into_iter().filter(|terminal| *terminal).count() == 1,
            Malformed
        );
        *terminal_observed = true;
        if event.aborted == Some(true) {
            return Err(Cancelled.into());
        }
        if event.error.as_deref() == Some("decision_timeout") {
            return Err(TimedOut.into());
        }
        if event.rejected == Some(true)
            || matches!(
                event.error.as_deref(),
                Some("invalid_decision_answer" | "malformed_decision_response")
            )
        {
            return Err(Malformed.into());
        }
        match event.error.as_deref() {
            Some("stream_error:bad_request") => return Err(BadRequest.into()),
            Some("stream_error:timeout") => return Err(StreamTimeout.into()),
            Some(_) => return Err(Unavailable.into()),
            None => {}
        }
        ensure!(event.done == Some(true), Malformed);
        let result = event.decision.ok_or(Malformed)?;
        ensure!(
            result.schema == "decision.v1" && result.cost_microusd.is_null(),
            Malformed
        );
        // Exact routing provenance is part of the `decision.v1` wire contract
        // (ADR-0065 §7): System 1 records the account/provider/model llmfs actually
        // resolved (including pool failover) rather than the requested role name.
        let provenance = DecisionProvenance {
            actual_account: result.actual_account,
            actual_provider: result.actual_provider,
            actual_model: result.actual_model,
        };
        let usage: Option<alan_llm::TokenUsage> = result.usage.map(Into::into);
        if let Some(usage) = usage {
            ensure!(
                usage.prompt_tokens >= 0
                    && usage.completion_tokens >= 0
                    && usage.prompt_tokens.checked_add(usage.completion_tokens)
                        == Some(usage.total_tokens)
                    && usage
                        .cached_prompt_tokens
                        .is_none_or(|n| n >= 0 && n <= usage.prompt_tokens)
                    && usage
                        .reasoning_tokens
                        .is_none_or(|n| n >= 0 && n <= usage.completion_tokens),
                Malformed
            );
        }
        let response = DecisionResponse {
            model: result.model,
            provider: result.provider,
            calibration: result.calibration,
            answers: result.answers,
            usage,
        };
        self.request
            .validate_response(&response)
            .map_err(|_| Malformed)?;
        Ok((response, provenance))
    }
}

async fn read_operation_id(client: &NamespaceClient, fid: Fid) -> Result<String> {
    let bytes = client.read_at(fid, 0, 129).await?;
    let id = std::str::from_utf8(&bytes).map_err(|_| Malformed)?.trim();
    ensure!(valid_component(id), Malformed);
    Ok(id.to_owned())
}

fn classify(error: anyhow::Error) -> anyhow::Error {
    if error.downcast_ref::<NamespaceDecisionFailure>().is_some() {
        error
    } else if error.downcast_ref::<alan_ap::ErrorCode>() == Some(&alan_ap::ErrorCode::BadRequest) {
        error.context(BadRequest)
    } else {
        error.context(Unavailable)
    }
}

async fn meter_limit_exhausted(
    client: &NamespaceClient,
    base_path: &str,
    limit_key: &str,
    starts_key: &str,
) -> bool {
    let meter_path = format!("{base_path}/meter");
    let Ok(Ok(bytes)) =
        tokio::time::timeout(Duration::from_millis(500), client.read_file(&meter_path)).await
    else {
        return false;
    };
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let Some(limit) = doc["limits"][limit_key].as_u64() else {
        return false;
    };
    let Some(starts) = doc["meter"][starts_key].as_u64() else {
        return false;
    };
    starts >= limit
}

async fn abort(client: &NamespaceClient, path: &str) -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(1),
        client.write_document(path, b"abort"),
    )
    .await
    .map_err(|_| Unavailable)?
    .map_err(|_| Unavailable.into())
}

impl Drop for NamespaceDecision {
    fn drop(&mut self) {
        if self.armed {
            self.operation_cleanup
                .abort_on_drop(self.client.clone(), self.path("ctl"), b"abort");
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionEvent {
    version: u16,
    done: Option<bool>,
    error: Option<String>,
    rejected: Option<bool>,
    aborted: Option<bool>,
    decision: Option<DecisionResult>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionResult {
    schema: String,
    calibration: CalibrationKind,
    provider: String,
    model: String,
    #[serde(deserialize_with = "deserialize_unique_answers")]
    answers: BTreeMap<String, DecisionAnswer>,
    usage: Option<super::generation::LlmEventTokenUsage>,
    cost_microusd: serde_json::Value,
    /// Exact routing provenance stamped by llmfs when a pool resolved a candidate.
    #[serde(default)]
    actual_account: Option<String>,
    #[serde(default)]
    actual_provider: Option<String>,
    #[serde(default)]
    actual_model: Option<String>,
}

fn deserialize_unique_answers<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, DecisionAnswer>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct MapVisitor;

    impl<'de> serde::de::Visitor<'de> for MapVisitor {
        type Value = BTreeMap<String, DecisionAnswer>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of unique decision answer keys")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, DecisionAnswer>()? {
                if result.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate decision answer key"));
                }
            }
            Ok(result)
        }
    }

    deserializer.deserialize_map(MapVisitor)
}

#[cfg(test)]
mod tests;
