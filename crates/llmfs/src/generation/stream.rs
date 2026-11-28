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
    Started(Receiver<StreamChunk>),
    Aborted,
    Failed(anyhow::Error),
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
            let request = match parse_request(&buf, connection.capabilities) {
                Ok(request) => request,
                Err(()) => {
                    generation.reject().await;
                    return Err(ErrorCode::BadRequest);
                }
            };
            let provenance = Provenance {
                actual_account: generation.connection_name(),
                actual_provider: connection.provider_name.clone(),
                actual_model: connection.model.clone().unwrap_or_default(),
                calibration: connection.decision_calibration,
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
) -> StartOutcome {
    tokio::select! {
        biased;
        _ = generation.abort.notified() => StartOutcome::Aborted,
        result = async {
            let mut provider = connection.provider.lock().await;
            provider.generate_stream(request).await
        } => match result {
            Ok(rx) => StartOutcome::Started(rx),
            Err(error) => StartOutcome::Failed(error),
        },
    }
}

/// Stream one request against a single connection, then drain it.
pub(super) async fn stream_single(
    connection: Arc<Connection>,
    request: GenerationRequest,
    provenance: Provenance,
    generation: Arc<Generation>,
) -> Result<(), ErrorCode> {
    let rx = match start_stream(&connection, request, &generation).await {
        StartOutcome::Started(rx) => rx,
        StartOutcome::Aborted => return Ok(()),
        StartOutcome::Failed(error) => {
            fail_generation(
                &generation,
                GenStatus::Error,
                alan_llm::safe_failure_reason(&error),
            )
            .await;
            return Err(ErrorCode::Io);
        }
    };
    if generation.status() == GenStatus::Aborted {
        return Ok(());
    }
    generation.set_provenance(provenance);
    spawn_drain(rx, generation);
    Ok(())
}

/// Drain a provider stream into the Generation's `events` file.
pub(super) fn spawn_drain(mut rx: Receiver<StreamChunk>, generation: Arc<Generation>) {
    let events = generation.events.clone();
    let abort = generation.abort.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = abort.notified() => break,
                chunk = rx.recv() => match chunk {
                    Some(chunk) => {
                        let _guard = generation.finalize.lock().await;
                        if generation.status().is_terminal() {
                            break;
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
