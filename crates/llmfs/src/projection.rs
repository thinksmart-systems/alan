//! Read projections for every readable node in the `/mnt/llm` tree.
//!
//! One definition serves both `read` and `stat`'s length so a file's bytes and
//! its reported length can never disagree.

use std::collections::HashSet;

use alan_ap::ErrorCode;
use alan_llm::CalibrationKind;

use crate::State;
use crate::connection::Connection;
use crate::drivers::{driver_capabilities_doc, driver_status_doc, known_driver_names};
use crate::generation::generation_status_doc;
use crate::provider_catalog::{
    connection_capabilities_doc, connection_models_doc, connection_profile_doc,
};
use crate::render_json_doc;
use crate::state::Shared;
use crate::tree::{Callable, Node};

/// Render a readable node's bytes from already-locked state.
pub(crate) fn computed_bytes(
    state: &State,
    shared: &Shared,
    node: &Node,
    allowed: Option<&HashSet<String>>,
    view_id: u64,
) -> Result<Vec<u8>, ErrorCode> {
    let bytes = match node {
        Node::Root if allowed.is_some() => b"drivers\naccounts\nconnections".to_vec(),
        Node::Root => b"drivers\naccounts\npools\nevents\nctl\nconnections".to_vec(),
        Node::DriversDir => known_driver_names().join("\n").into_bytes(),
        Node::Driver(_) => b"capabilities\nstatus".to_vec(),
        Node::DriverCapabilities(driver) => {
            let driver = crate::drivers::driver_for_name(driver).ok_or(ErrorCode::NotFound)?;
            driver_capabilities_doc(driver).into_bytes()
        }
        Node::DriverStatus(driver) => {
            let driver = crate::drivers::driver_for_name(driver).ok_or(ErrorCode::NotFound)?;
            driver_status_doc(driver).into_bytes()
        }
        Node::AccountsDir => shared
            .account_names()
            .into_iter()
            .filter(|name| allowed.is_none_or(|allowed| allowed.contains(name)))
            .collect::<Vec<_>>()
            .join("\n")
            .into_bytes(),
        Node::Account(_) if allowed.is_some() => b"info\nmodels\nquota\ncooldown\ncall".to_vec(),
        Node::Account(_) => b"info\nmodels\nquota\ncooldown\nctl\ncall".to_vec(),
        Node::AccountCallDir(account) => shared
            .account(account)
            .ok_or(ErrorCode::NotFound)?
            .models()
            .iter()
            .map(|model| crate::encode_model_id(model))
            .collect::<Vec<_>>()
            .join("\n")
            .into_bytes(),
        Node::AccountInfo(account) => shared
            .account(account)
            .ok_or(ErrorCode::NotFound)?
            .info_doc()
            .into_bytes(),
        Node::AccountModels(account) => shared
            .account(account)
            .ok_or(ErrorCode::NotFound)?
            .models_doc()
            .into_bytes(),
        Node::AccountQuota(account) => shared
            .account(account)
            .ok_or(ErrorCode::NotFound)?
            .quota_doc()
            .into_bytes(),
        Node::AccountCooldown(account) => shared
            .account(account)
            .ok_or(ErrorCode::NotFound)?
            .cooldown_doc(&shared.cooldowns)
            .into_bytes(),
        Node::PoolsDir => shared.pool_names().join("\n").into_bytes(),
        Node::Pool(pool) => {
            let pool = shared.pool(pool).ok_or(ErrorCode::NotFound)?;
            let mut names = vec![
                "rules".to_string(),
                "status".to_string(),
                "affinity".to_string(),
                "ctl".to_string(),
                "clone".to_string(),
                "evaluate".to_string(),
                "decide".to_string(),
                "capabilities".to_string(),
                "meter".to_string(),
            ];
            names.extend(generation_ids(
                state,
                &Callable::Pool(pool.name.clone()),
                view_id,
            ));
            names.join("\n").into_bytes()
        }
        Node::PoolRules(pool) => shared
            .pool(pool)
            .ok_or(ErrorCode::NotFound)?
            .rules_doc()
            .into_bytes(),
        Node::PoolStatus(pool) => {
            let pool = shared.pool(pool).ok_or(ErrorCode::NotFound)?;
            let (states, ordered) = crate::generation::pool_exec::order_pool(&pool, shared, false);
            pool.status_doc(&states, &ordered, &shared.cooldowns.snapshot())
                .into_bytes()
        }
        Node::PoolAffinity(pool) => {
            let pool = shared.pool(pool).ok_or(ErrorCode::NotFound)?;
            pool.affinity_doc(
                shared.affinity.sticky(&pool.name).as_deref(),
                shared.affinity.pin_of(&pool.name).as_deref(),
            )
            .into_bytes()
        }
        Node::ConnectionsDir => {
            let mut names: Vec<_> = shared
                .legacy_names()
                .into_iter()
                .filter(|name| allowed.is_none_or(|allowed| allowed.contains(name)))
                .collect();
            names.sort();
            names.join("\n").into_bytes()
        }
        Node::ConnectionProfile(name) => {
            let connection = legacy(shared, name)?;
            connection_profile_doc(
                name,
                &connection.provider_name,
                connection.model.as_deref(),
                connection.credential_ref.as_deref(),
            )
            .into_bytes()
        }
        Node::ConnectionProvider(name) => {
            let connection = legacy(shared, name)?;
            format!("{}\n", connection.provider_name).into_bytes()
        }
        Node::ConnectionModels(name) => {
            let connection = legacy(shared, name)?;
            let live = connection.live_models();
            connection_models_doc(
                name,
                &connection.provider_name,
                connection.model.as_deref(),
                live.as_deref(),
            )
            .into_bytes()
        }
        Node::Callable(callable) => {
            let mut names = vec![
                "clone".to_string(),
                "evaluate".to_string(),
                "decide".to_string(),
                "capabilities".to_string(),
                "meter".to_string(),
            ];
            if matches!(callable, Callable::Connection(_)) {
                names.extend([
                    "provider".to_string(),
                    "profile".to_string(),
                    "models".to_string(),
                ]);
            }
            names.extend(generation_ids(state, callable, view_id));
            names.join("\n").into_bytes()
        }
        Node::CallableCapabilities(callable) => {
            callable_capabilities_doc(shared, callable)?.into_bytes()
        }
        Node::CallableMeter(callable) => callable_meter_doc(shared, callable)?.into_bytes(),
        Node::Gen(_) => b"data\nevents\nctl\nstatus".to_vec(),
        Node::GenStatus(id) => {
            let generation = state.gens.get(id).ok_or(ErrorCode::NotFound)?;
            generation_status_doc(&generation.id(), generation).into_bytes()
        }
        // clone, evaluate, decide, data, ctl, events are open/write/stream surfaces.
        _ => return Err(ErrorCode::Unsupported),
    };
    Ok(bytes)
}

fn legacy(shared: &Shared, name: &str) -> Result<std::sync::Arc<Connection>, ErrorCode> {
    shared.legacy(name).ok_or(ErrorCode::NotFound)
}

fn generation_ids(state: &State, callable: &Callable, view_id: u64) -> Vec<String> {
    let key = callable.key();
    let mut ids: Vec<_> = state
        .gens
        .values()
        .filter(|generation| generation.view_id == view_id && generation.connection_name() == key)
        .map(|generation| generation.id())
        .collect();
    ids.sort();
    ids
}

/// Resolve the single Connection behind a callable, if it is not a pool.
fn single_connection(shared: &Shared, callable: &Callable) -> Option<std::sync::Arc<Connection>> {
    match callable {
        Callable::Connection(name) => shared.legacy(name),
        Callable::AccountCall { account, model } => shared.account(account)?.call(model),
        Callable::Pool(_) => None,
    }
}

fn callable_capabilities_doc(shared: &Shared, callable: &Callable) -> Result<String, ErrorCode> {
    if let Some(connection) = single_connection(shared, callable) {
        return Ok(connection_capabilities_doc(
            &callable.display_name(),
            &connection.provider_name,
            connection.capabilities,
            connection.choice_evaluation,
            connection.decisions_supported,
            connection.decision_calibration,
            connection.generation_supported,
        ));
    }
    let Callable::Pool(name) = callable else {
        return Err(ErrorCode::NotFound);
    };
    let pool = shared.pool(name).ok_or(ErrorCode::NotFound)?;
    let rules = pool.rules();
    let mut capabilities = None;
    let mut decisions = false;
    let mut choice = false;
    let mut calibrated = false;
    for candidate in &rules.candidates {
        if !rules.allow_cross_model_fallback
            && Some(candidate.model.as_str()) != rules.primary_model()
        {
            continue;
        }
        if let Some(connection) = shared
            .account(&candidate.account)
            .and_then(|account| account.call(&candidate.model))
        {
            if connection.generation_supported {
                capabilities = Some(capabilities.map_or(connection.capabilities, |caps| {
                    intersect_capabilities(caps, connection.capabilities)
                }));
            }
            decisions |= connection.decisions_supported;
            choice |= connection.choice_evaluation;
            calibrated |= connection.decision_calibration == Some(CalibrationKind::Calibrated);
        }
    }
    Ok(render_json_doc(serde_json::json!({
        "version": 1,
        "connection": callable.display_name(),
        "provider": "pool",
        "capabilities": capabilities,
        "evaluation": { "choice_v1": choice },
        "decisions": {
            "v1": decisions,
            "calibration": decisions.then_some(if calibrated {
                CalibrationKind::Calibrated
            } else {
                CalibrationKind::Uncalibrated
            }),
        },
        "calibrated_decisions": calibrated,
        "generation": capabilities.is_some(),
    })))
}

// A role mount exposes only the callable. Return a duration, never the
// account's identity, diagnostics or credentials, to the waiting Process.
fn temporary_cooldown(shared: &Shared, account: &str) -> Option<u64> {
    if !shared.account(account)?.enabled() {
        return None;
    }
    let entry = shared.cooldowns.active(account)?;
    match entry.kind {
        alan_llm::ProviderFailureKind::RateLimited
        | alan_llm::ProviderFailureKind::UpstreamUnavailable => Some(
            entry
                .remaining_secs(std::time::Instant::now())
                .saturating_add(1),
        ),
        _ => None,
    }
}

fn callable_meter_doc(shared: &Shared, callable: &Callable) -> Result<String, ErrorCode> {
    if let Some(connection) = single_connection(shared, callable) {
        let delay = callable
            .account()
            .and_then(|account| temporary_cooldown(shared, account));
        return Ok(connection.meter_doc(&callable.display_name(), delay));
    }
    let Callable::Pool(name) = callable else {
        return Err(ErrorCode::NotFound);
    };
    let pool = shared.pool(name).ok_or(ErrorCode::NotFound)?;
    let (_, ordered) = crate::generation::pool_exec::order_pool(&pool, shared, false);
    let rules = pool.rules();
    let delay = if ordered.is_empty() {
        rules
            .candidates
            .iter()
            .filter(|candidate| {
                rules.allow_cross_model_fallback
                    || Some(candidate.model.as_str()) == rules.primary_model()
            })
            .filter(|candidate| {
                shared
                    .account(&candidate.account)
                    .and_then(|account| account.call(&candidate.model))
                    .is_some_and(|connection| connection.generation_supported)
            })
            .filter_map(|candidate| temporary_cooldown(shared, &candidate.account))
            .min()
    } else {
        None
    };
    let candidates: Vec<serde_json::Value> = ordered
        .eligible
        .iter()
        .map(|candidate| {
            serde_json::json!({
                "account": candidate.account,
                "model": candidate.model,
            })
        })
        .collect();
    Ok(render_json_doc(serde_json::json!({
        "version": 1,
        "connection": callable.display_name(),
        "pool": pool.name,
        "candidates": candidates,
        "retry_after_secs": delay,
        "meter": pool.meter.snapshot(),
    })))
}

fn intersect_capabilities(
    mut a: alan_llm::ProviderCapabilities,
    b: alan_llm::ProviderCapabilities,
) -> alan_llm::ProviderCapabilities {
    macro_rules! intersect {
        ($($field:ident),+ $(,)?) => { $(a.$field &= b.$field;)+ };
    }
    intersect!(
        supports_streaming_text,
        supports_streaming_tool_calls,
        supports_provider_response_id,
        supports_provider_response_status,
        supports_reasoning_text,
        supports_reasoning_signature,
        supports_reasoning_effort_control,
        supports_redacted_thinking,
        supports_multimodal_input,
        supports_document_input,
        supports_cached_token_usage,
        supports_server_managed_continuation,
        supports_background_execution,
        supports_retrieve_cancel,
        supports_provider_compaction,
    );
    if a.instruction_role != b.instruction_role {
        a.instruction_role = alan_llm::InstructionRole::System;
    }
    use alan_llm::CompatibilityTier::*;
    a.compatibility_tier = match (a.compatibility_tier, b.compatibility_tier) {
        (TierCBestEffortCompatible, _) | (_, TierCBestEffortCompatible) => {
            TierCBestEffortCompatible
        }
        (TierBFullFidelityStateless, _) | (_, TierBFullFidelityStateless) => {
            TierBFullFidelityStateless
        }
        _ => TierAFullFidelityStateful,
    };
    a
}
