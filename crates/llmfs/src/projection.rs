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
) -> Result<Vec<u8>, ErrorCode> {
    let bytes = match node {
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
        Node::AccountsDir => shared.account_names().join("\n").into_bytes(),
        Node::Account(_) => b"info\nmodels\nquota\ncooldown\nctl\ncall".to_vec(),
        Node::AccountCallDir(account) => shared
            .account(account)
            .ok_or(ErrorCode::NotFound)?
            .models()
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
            names.extend(generation_ids(state, &Callable::Pool(pool.name.clone())));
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
            connection_models_doc(name, &connection.provider_name, live.as_deref()).into_bytes()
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
            names.extend(generation_ids(state, callable));
            names.join("\n").into_bytes()
        }
        Node::CallableCapabilities(callable) => {
            callable_capabilities_doc(shared, callable)?.into_bytes()
        }
        Node::CallableMeter(callable) => callable_meter_doc(shared, callable)?.into_bytes(),
        Node::Gen(_) => b"data\nevents\nctl\nstatus".to_vec(),
        Node::GenStatus(id) => {
            let generation = state.gens.get(id).ok_or(ErrorCode::NotFound)?;
            generation_status_doc(id, generation).into_bytes()
        }
        // clone, evaluate, decide, data, ctl, events are open/write/stream surfaces.
        _ => return Err(ErrorCode::Unsupported),
    };
    Ok(bytes)
}

fn legacy(shared: &Shared, name: &str) -> Result<std::sync::Arc<Connection>, ErrorCode> {
    shared.legacy(name).ok_or(ErrorCode::NotFound)
}

fn generation_ids(state: &State, callable: &Callable) -> Vec<String> {
    let key = callable.key();
    let mut ids: Vec<_> = state
        .gens
        .iter()
        .filter(|(_, generation)| generation.connection_name() == key)
        .map(|(id, _)| id.clone())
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
    let (_, ordered) = crate::generation::pool_exec::order_pool(&pool, shared, false);
    let mut generation = false;
    let mut decisions = false;
    let mut choice = false;
    let mut calibrated = false;
    for candidate in &ordered.eligible {
        if let Some(connection) = shared
            .account(&candidate.account)
            .and_then(|account| account.call(&candidate.model))
        {
            generation |= connection.generation_supported;
            decisions |= connection.decisions_supported;
            choice |= connection.choice_evaluation;
            calibrated |= connection.decision_calibration == Some(CalibrationKind::Calibrated);
        }
    }
    Ok(render_json_doc(serde_json::json!({
        "version": 1,
        "connection": callable.display_name(),
        "provider": "pool",
        "capabilities": null,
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
        "generation": generation,
    })))
}

fn callable_meter_doc(shared: &Shared, callable: &Callable) -> Result<String, ErrorCode> {
    if let Some(connection) = single_connection(shared, callable) {
        return Ok(connection.meter_doc(&callable.display_name()));
    }
    let Callable::Pool(name) = callable else {
        return Err(ErrorCode::NotFound);
    };
    let pool = shared.pool(name).ok_or(ErrorCode::NotFound)?;
    let (_, ordered) = crate::generation::pool_exec::order_pool(&pool, shared, false);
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
        "meter": {
            "total_cost_microusd": null,
            "currency": "USD",
        },
    })))
}
