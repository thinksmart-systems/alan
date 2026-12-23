//! Generation commit and streaming for single-connection targets.
//!
//! Pool targets delegate to [`super::pool_exec`], which reuses
//! [`start_stream`] and [`spawn_drain`] to run pre-stream failover.

use std::sync::Arc;

use alan_ap::ErrorCode;
use alan_llm::{GenerationRequest, StreamChunk};
use tokio::sync::mpsc::Receiver;

use super::wire::{WireStreamEventV1, chunk_record, event_line};
use super::{GenStatus, Generation, Provenance, Target, fail_generation};
use crate::connection::Connection;
use crate::request_wire::WireRequestDocV2;

/// Outcome of attempting to start a provider stream.
pub(super) enum StartOutcome {
    Started {
        rx: Receiver<StreamChunk>,
        first: Option<Box<StreamChunk>>,
    },
    Aborted,
    Skipped,
    Failed(&'static str),
}

/// Parse a Generation request document against a candidate's capabilities.
pub(super) fn parse_request(
    buf: &[u8],
    capabilities: alan_llm::ProviderCapabilities,
) -> Result<GenerationRequest, ()> {
    if buf.is_empty() {
        return Err(());
    }
    let doc: WireRequestDocV2 = serde_json::from_slice(buf).map_err(|_| ())?;
    doc.into_generation_request(capabilities)
}

/// Commit a Generation request document.
pub(super) async fn commit_generation(
    buf: Vec<u8>,
    generation: Arc<Generation>,
) -> Result<(), ErrorCode> {
    if buf.len() > crate::MAX_GENERATION_DOC_BYTES {
        return super::fail_oversized_request(generation).await;
    }
    // Reject a document that is not even well-formed JSON before any dispatch.
    if buf.is_empty() || serde_json::from_slice::<WireRequestDocV2>(&buf).is_err() {
        generation.reject().await;
        return Err(ErrorCode::BadRequest);
    }

    match generation.target().clone() {
        Target::Connection(connection) => {
            let mut request = match parse_request(&buf, connection.capabilities) {
                Ok(request) => request,
                Err(()) => {
                    generation.reject().await;
                    return Err(ErrorCode::BadRequest);
                }
            };
            if request.reasoning.effort.is_none() {
                request.reasoning.effort = generation.role_default_reasoning_effort;
            }
            let provenance = Provenance {
                actual_account: generation
                    .account
                    .clone()
                    .unwrap_or_else(|| generation.display_name()),
                actual_provider: connection.provider_name.clone(),
                actual_model: connection.model.clone().unwrap_or_default(),
                calibration: connection.decision_calibration,
                requested_pool: None,
                fallback_from_account: None,
                fallback_from_model: None,
                fallback_reason: None,
            };
            if !generation.claim(GenStatus::Running) {
                return Err(ErrorCode::BadRequest);
            }
            stream_single(connection, request, provenance, generation).await
        }
        Target::Pool(pool) => super::pool_exec::stream_pool(pool, buf, generation).await,
    }
}

/// Start a provider stream, racing an abort. Does not spawn the drain task.
pub(super) async fn start_stream(
    connection: &Connection,
    request: GenerationRequest,
    generation: &Generation,
    inspect_first: bool,
    before_dispatch: impl FnOnce() -> bool,
) -> StartOutcome {
    tokio::select! {
        biased;
        _ = generation.abort.notified() => StartOutcome::Aborted,
        result = async {
            let mut provider = connection.provider.lock().await;
            if !before_dispatch() {
                return StartOutcome::Skipped;
            }
            let result = provider.generate_stream(request).await;
            drop(provider);
            let mut rx = match result {
                Ok(rx) => rx,
                Err(error) => return StartOutcome::Failed(alan_llm::safe_failure_reason(&error)),
            };
            if !inspect_first {
                return StartOutcome::Started { rx, first: None };
            }
            while let Some(chunk) = rx.recv().await {
                if let Some(reason) = pre_output_error(&chunk) {
                    return StartOutcome::Failed(reason);
                }
                let has_output = has_payload(&chunk);
                if has_output || chunk.is_finished || chunk.finish_reason.is_some() {
                    return StartOutcome::Started { rx, first: Some(Box::new(chunk)) };
                }
            }
            StartOutcome::Failed("stream_error:closed")
        } => result,
    }
}

fn has_payload(chunk: &StreamChunk) -> bool {
    chunk.text.is_some()
        || chunk.thinking.is_some()
        || chunk.thinking_signature.is_some()
        || chunk.redacted_thinking.is_some()
        || chunk.usage.is_some()
        || chunk.provider_response_id.is_some()
        || chunk.provider_response_status.is_some()
        || chunk.sequence_number.is_some()
        || chunk.tool_call_delta.is_some()
}

fn pre_output_error(chunk: &StreamChunk) -> Option<&'static str> {
    let reason = alan_llm::safe_finish_reason(chunk.finish_reason.as_deref()?);
    (reason.starts_with("stream_error") && !has_payload(chunk)).then_some(reason)
}

/// Stream one request against a single connection, then drain it.
pub(super) async fn stream_single(
    connection: Arc<Connection>,
    request: GenerationRequest,
    provenance: Provenance,
    generation: Arc<Generation>,
) -> Result<(), ErrorCode> {
    let resolved = super::candidates::ResolvedCandidate {
        candidate: crate::routing::Candidate::new(
            &provenance.actual_account,
            &provenance.actual_model,
        ),
        connection,
    };
    let rx = match start_stream(&resolved.connection, request, &generation, false, || {
        !generation.is_terminal() && resolved.is_live(&generation)
    })
    .await
    {
        StartOutcome::Started { rx, .. } => rx,
        StartOutcome::Aborted => return Ok(()),
        StartOutcome::Skipped => {
            fail_generation(&generation, GenStatus::Rejected, "rejected").await;
            return Err(ErrorCode::NoAccess);
        }
        StartOutcome::Failed(reason) => {
            if let Some(kind) = alan_llm::ProviderFailureKind::from_safe_failure_reason(reason)
                && kind.is_retryable_pre_stream()
            {
                super::candidates::record_candidate_cooldown(&generation, &resolved, kind, reason);
            }
            fail_generation(&generation, GenStatus::Error, reason).await;
            return Err(ErrorCode::Io);
        }
    };
    let _guard = generation.finalize.lock().await;
    if generation.is_terminal() {
        return Ok(());
    }
    generation.set_provenance(provenance);
    spawn_drain(rx, None, generation.clone());
    Ok(())
}

/// Drain a provider stream into the Generation's `events` file.
pub(super) fn spawn_drain(
    mut rx: Receiver<StreamChunk>,
    mut first: Option<StreamChunk>,
    generation: Arc<Generation>,
) {
    let events = generation.events.clone();
    let abort = generation.abort.clone();
    tokio::spawn(async move {
        let mut output_committed = false;
        loop {
            tokio::select! {
                biased;
                _ = abort.notified() => break,
                chunk = async { match first.take() {
                    Some(chunk) => Some(chunk),
                    None => rx.recv().await,
                } } => match chunk {
                    Some(chunk) => {
                        let _guard = generation.finalize.lock().await;
                        if generation.status().is_terminal() {
                            break;
                        }
                        if !output_committed
                            && let (Target::Connection(connection), Some(account)) = (generation.target(), generation.account.as_deref())
                            && let Some(reason) = pre_output_error(&chunk)
                            && let Some(kind) = alan_llm::ProviderFailureKind::from_safe_failure_reason(reason)
                            && kind.is_retryable_pre_stream()
                        {
                            let resolved = super::candidates::ResolvedCandidate {
                                candidate: crate::routing::Candidate::new(account, connection.model.clone().unwrap_or_default()),
                                connection: connection.clone(),
                            };
                            super::candidates::record_candidate_cooldown(&generation, &resolved, kind, reason);
                        }
                        let mut chunk = chunk;
                        if let Some(reason) = chunk.finish_reason.as_deref() {
                            chunk.finish_reason =
                                Some(alan_llm::safe_finish_reason(reason).into());
                        }
                        if let Some(usage) = chunk.usage {
                            generation.record_usage(usage);
                        }
                        if let Some(record) = chunk_record(&chunk) {
                            events.append(format!("{record}\n").as_bytes()).await;
                            output_committed = true;
                        }
                        if chunk.is_finished {
                            let errored = chunk
                                .finish_reason
                                .as_deref()
                                .is_some_and(|r| r.starts_with("stream_error"));
                            if errored {
                                let reason = chunk.finish_reason.clone().unwrap_or_default();
                                events
                                    .append(&event_line(WireStreamEventV1::error(reason)))
                                    .await;
                                generation.advance(GenStatus::Error);
                            } else {
                                events.append(&event_line(WireStreamEventV1::done())).await;
                                generation.advance(GenStatus::Done);
                            }
                            break;
                        }
                    }
                    None => {
                        let _guard = generation.finalize.lock().await;
                        if generation.advance(GenStatus::Error) {
                            events
                                .append(&event_line(WireStreamEventV1::error(
                                    "stream_error:closed",
                                )))
                                .await;
                        }
                        break;
                    }
                }
            }
        }
    });
}
