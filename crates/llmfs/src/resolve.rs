//! Walk resolution: map a `(node, name)` pair to a child node.
//!
//! Resolution is pure over the shared routing state; it never allocates a
//! Generation or mutates a fid.

use alan_ap::ErrorCode;

use crate::drivers::driver_for_name;
use crate::tree::{Callable, Node};
use crate::{LlmFs, State, operation_key};

/// Resolve the child of `node` named `name`.
pub(crate) fn child(state: &State, fs: &LlmFs, node: &Node, name: &str) -> Result<Node, ErrorCode> {
    let shared = &fs.shared;
    let unrestricted = fs.allowed_connections.is_none();
    match node {
        Node::Root => match name {
            "drivers" => Ok(Node::DriversDir),
            "accounts" => Ok(Node::AccountsDir),
            "pools" if unrestricted => Ok(Node::PoolsDir),
            "events" if unrestricted => Ok(Node::Events),
            "ctl" if unrestricted => Ok(Node::Ctl),
            "connections" => Ok(Node::ConnectionsDir),
            _ => Err(ErrorCode::NotFound),
        },
        Node::DriversDir if driver_for_name(name).is_some() => Ok(Node::Driver(name.to_string())),
        Node::DriversDir => Err(ErrorCode::NotFound),
        Node::Driver(driver) => match name {
            "capabilities" => Ok(Node::DriverCapabilities(driver.clone())),
            "status" => Ok(Node::DriverStatus(driver.clone())),
            _ => Err(ErrorCode::NotFound),
        },
        Node::AccountsDir if fs.connection_visible(name) && shared.account(name).is_some() => {
            Ok(Node::Account(name.to_string()))
        }
        Node::AccountsDir => Err(ErrorCode::NotFound),
        Node::Account(account) => {
            shared.account(account).ok_or(ErrorCode::NotFound)?;
            match name {
                "info" => Ok(Node::AccountInfo(account.clone())),
                "models" => Ok(Node::AccountModels(account.clone())),
                "quota" => Ok(Node::AccountQuota(account.clone())),
                "cooldown" => Ok(Node::AccountCooldown(account.clone())),
                "ctl" if unrestricted => Ok(Node::AccountCtl(account.clone())),
                "call" => Ok(Node::AccountCallDir(account.clone())),
                _ => Err(ErrorCode::NotFound),
            }
        }
        Node::AccountCallDir(account) => {
            let entry = shared.account(account).ok_or(ErrorCode::NotFound)?;
            let model = decode_model_id(name);
            if encode_model_id(&model) == name && entry.call(&model).is_some() {
                Ok(Node::Callable(Callable::AccountCall {
                    account: account.clone(),
                    model,
                }))
            } else {
                Err(ErrorCode::NotFound)
            }
        }
        Node::PoolsDir if shared.pool(name).is_some() => Ok(Node::Pool(name.to_string())),
        Node::PoolsDir => Err(ErrorCode::NotFound),
        Node::Pool(pool) => {
            let entry = shared.pool(pool).ok_or(ErrorCode::NotFound)?;
            match name {
                "rules" => Ok(Node::PoolRules(pool.clone())),
                "status" => Ok(Node::PoolStatus(pool.clone())),
                "affinity" => Ok(Node::PoolAffinity(pool.clone())),
                "ctl" => Ok(Node::PoolCtl(pool.clone())),
                "clone" => Ok(Node::CallableClone(Callable::Pool(pool.clone()))),
                "evaluate" => Ok(Node::CallableEvaluate(Callable::Pool(pool.clone()))),
                "decide" => Ok(Node::CallableDecide(Callable::Pool(pool.clone()))),
                "capabilities" => Ok(Node::CallableCapabilities(Callable::Pool(pool.clone()))),
                "meter" => Ok(Node::CallableMeter(Callable::Pool(pool.clone()))),
                id => generation_child(
                    state,
                    fs.view_id,
                    &Callable::Pool(entry.name.clone()).key(),
                    id,
                ),
            }
        }
        Node::ConnectionsDir if fs.connection_visible(name) && shared.legacy(name).is_some() => {
            Ok(Node::Callable(Callable::Connection(name.to_string())))
        }
        Node::ConnectionsDir => Err(ErrorCode::NotFound),
        Node::Callable(callable) => callable_child(state, callable, name, fs.view_id),
        Node::Gen(id) => match name {
            "data" => Ok(Node::GenData(id.clone())),
            "events" => Ok(Node::GenEvents(id.clone())),
            "ctl" => Ok(Node::GenCtl(id.clone())),
            "status" => Ok(Node::GenStatus(id.clone())),
            _ => Err(ErrorCode::NotFound),
        },
        _ => Err(ErrorCode::NotDirectory),
    }
}

/// Resolve a child of a callable Connection directory.
fn callable_child(
    state: &State,
    callable: &Callable,
    name: &str,
    view_id: u64,
) -> Result<Node, ErrorCode> {
    let key = callable.key();
    match name {
        "clone" => Ok(Node::CallableClone(callable.clone())),
        "evaluate" => Ok(Node::CallableEvaluate(callable.clone())),
        "decide" => Ok(Node::CallableDecide(callable.clone())),
        "capabilities" => Ok(Node::CallableCapabilities(callable.clone())),
        "meter" => Ok(Node::CallableMeter(callable.clone())),
        "provider" if matches!(callable, Callable::Connection(_)) => {
            let Callable::Connection(name) = callable else {
                unreachable!()
            };
            Ok(Node::ConnectionProvider(name.clone()))
        }
        "profile" if matches!(callable, Callable::Connection(_)) => {
            let Callable::Connection(name) = callable else {
                unreachable!()
            };
            Ok(Node::ConnectionProfile(name.clone()))
        }
        "models" if matches!(callable, Callable::Connection(_)) => {
            let Callable::Connection(name) = callable else {
                unreachable!()
            };
            Ok(Node::ConnectionModels(name.clone()))
        }
        id => generation_child(state, view_id, &key, id),
    }
}

fn generation_child(
    state: &State,
    view_id: u64,
    callable: &str,
    id: &str,
) -> Result<Node, ErrorCode> {
    let key = operation_key(view_id, id);
    if state
        .gens
        .get(&key)
        .is_some_and(|g| g.connection_name() == callable)
    {
        Ok(Node::Gen(key))
    } else {
        Err(ErrorCode::NotFound)
    }
}

/// Encode a provider model slug as one file-tree component.
pub fn encode_model_id(model: &str) -> String {
    model.replace('%', "%25").replace('/', "%2F")
}

/// Decode a canonical callable path component into the raw model slug.
pub fn decode_model_id(component: &str) -> String {
    component.replace("%2F", "/").replace("%25", "%")
}
