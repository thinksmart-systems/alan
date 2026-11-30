//! Namespace tree nodes, identities, and access predicates for `LlmFs`.
//!
//! The canonical tree is `drivers/`, `accounts/`, `pools/`, `events`, and `ctl`
//! (ADR-0065 §3). A deprecated `connections/<name>` compatibility alias remains
//! until Slice 4 so existing callers keep working; it resolves to the same
//! callable Connection as `accounts/<name>/call/<model>`.

use std::hash::{Hash, Hasher};

use alan_ap::{FileKind, Offset};

/// A callable Connection: the unit that allocates `g<n>` operations.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Callable {
    /// Deprecated `connections/<name>` alias.
    Connection(String),
    /// `accounts/<account>/call/<model>`.
    AccountCall { account: String, model: String },
    /// `pools/<pool>`.
    Pool(String),
}

impl Callable {
    /// Server-unique identity key for this callable.
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Connection(name) => format!("connections/{name}"),
            Self::AccountCall { account, model } => format!("accounts/{account}/call/{model}"),
            Self::Pool(pool) => format!("pools/{pool}"),
        }
    }

    pub(crate) fn account(&self) -> Option<&str> {
        match self {
            Self::AccountCall { account, .. } => Some(account),
            _ => None,
        }
    }

    /// Human-readable name used in `status` documents.
    pub(crate) fn display_name(&self) -> String {
        match self {
            Self::Connection(name) => name.clone(),
            Self::AccountCall { account, model } => format!("{account}/call/{model}"),
            Self::Pool(pool) => pool.clone(),
        }
    }
}

/// What a fid points at within the llmfs tree.
#[derive(Clone)]
pub(crate) enum Node {
    Root,
    // Deprecated `connections/<name>` compatibility surface.
    ConnectionsDir,
    ConnectionProfile(String),
    ConnectionProvider(String),
    ConnectionModels(String),
    // `drivers/<driver>/{capabilities,status}`
    DriversDir,
    Driver(String),
    DriverCapabilities(String),
    DriverStatus(String),
    // `accounts/<account>/{info,models,quota,cooldown,ctl,call/<model>}`
    AccountsDir,
    Account(String),
    AccountInfo(String),
    AccountModels(String),
    AccountQuota(String),
    AccountCooldown(String),
    AccountCtl(String),
    AccountCallDir(String),
    // `pools/<pool>/{rules,status,affinity,ctl,...}`
    PoolsDir,
    Pool(String),
    PoolRules(String),
    PoolStatus(String),
    PoolAffinity(String),
    PoolCtl(String),
    // `/mnt/llm/{events,ctl}`
    Events,
    Ctl,
    // Duck-typed callable surfaces shared by connections, account calls, pools.
    Callable(Callable),
    CallableClone(Callable),
    CallableEvaluate(Callable),
    CallableDecide(Callable),
    CallableCapabilities(Callable),
    CallableMeter(Callable),
    // Generation lifecycle.
    Gen(String),
    GenData(String),
    GenEvents(String),
    GenCtl(String),
    GenStatus(String),
}

/// The kind and a server-unique identity key for a node.
pub(crate) fn node_identity(node: &Node) -> (FileKind, String) {
    match node {
        Node::Root => (FileKind::Dir, "/".to_string()),
        Node::ConnectionsDir => (FileKind::Dir, "connections".to_string()),
        Node::ConnectionProfile(c) => (FileKind::File, format!("connections/{c}/profile")),
        Node::ConnectionProvider(c) => (FileKind::File, format!("connections/{c}/provider")),
        Node::ConnectionModels(c) => (FileKind::File, format!("connections/{c}/models")),
        Node::DriversDir => (FileKind::Dir, "drivers".to_string()),
        Node::Driver(d) => (FileKind::Dir, format!("drivers/{d}")),
        Node::DriverCapabilities(d) => (FileKind::File, format!("drivers/{d}/capabilities")),
        Node::DriverStatus(d) => (FileKind::File, format!("drivers/{d}/status")),
        Node::AccountsDir => (FileKind::Dir, "accounts".to_string()),
        Node::Account(a) => (FileKind::Dir, format!("accounts/{a}")),
        Node::AccountInfo(a) => (FileKind::File, format!("accounts/{a}/info")),
        Node::AccountModels(a) => (FileKind::File, format!("accounts/{a}/models")),
        Node::AccountQuota(a) => (FileKind::File, format!("accounts/{a}/quota")),
        Node::AccountCooldown(a) => (FileKind::File, format!("accounts/{a}/cooldown")),
        Node::AccountCtl(a) => (FileKind::File, format!("accounts/{a}/ctl")),
        Node::AccountCallDir(a) => (FileKind::Dir, format!("accounts/{a}/call")),
        Node::PoolsDir => (FileKind::Dir, "pools".to_string()),
        Node::Pool(p) => (FileKind::Dir, format!("pools/{p}")),
        Node::PoolRules(p) => (FileKind::File, format!("pools/{p}/rules")),
        Node::PoolStatus(p) => (FileKind::File, format!("pools/{p}/status")),
        Node::PoolAffinity(p) => (FileKind::File, format!("pools/{p}/affinity")),
        Node::PoolCtl(p) => (FileKind::File, format!("pools/{p}/ctl")),
        Node::Events => (FileKind::Stream, "events".to_string()),
        Node::Ctl => (FileKind::File, "ctl".to_string()),
        Node::Callable(c) => (FileKind::Dir, c.key()),
        Node::CallableClone(c) => (FileKind::Clone, format!("{}/clone", c.key())),
        Node::CallableEvaluate(c) => (FileKind::Clone, format!("{}/evaluate", c.key())),
        Node::CallableDecide(c) => (FileKind::Clone, format!("{}/decide", c.key())),
        Node::CallableCapabilities(c) => (FileKind::File, format!("{}/capabilities", c.key())),
        Node::CallableMeter(c) => (FileKind::File, format!("{}/meter", c.key())),
        Node::Gen(id) => (FileKind::Dir, format!("gen/{id}")),
        Node::GenData(id) => (FileKind::File, format!("gen/{id}/data")),
        Node::GenEvents(id) => (FileKind::Stream, format!("gen/{id}/events")),
        Node::GenCtl(id) => (FileKind::File, format!("gen/{id}/ctl")),
        Node::GenStatus(id) => (FileKind::File, format!("gen/{id}/status")),
    }
}

pub(crate) fn hash_path(key: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

pub(crate) fn render_json_doc(value: serde_json::Value) -> String {
    let mut rendered = serde_json::to_string(&value).expect("serialize llmfs introspection doc");
    rendered.push('\n');
    rendered
}

/// Whether a node accepts a write intent.
pub(crate) fn is_writable(node: &Node) -> bool {
    matches!(
        node,
        Node::CallableClone(_)
            | Node::CallableEvaluate(_)
            | Node::CallableDecide(_)
            | Node::GenData(_)
            | Node::GenCtl(_)
            | Node::Ctl
            | Node::AccountCtl(_)
            | Node::PoolCtl(_)
    )
}

/// Whether a node has a readable surface. `data` and `ctl` are write-only sinks;
/// `clone`, `evaluate`, and `decide` are readable (the caller reads the id back).
pub(crate) fn is_readable(node: &Node) -> bool {
    !matches!(
        node,
        Node::GenData(_) | Node::GenCtl(_) | Node::Ctl | Node::AccountCtl(_) | Node::PoolCtl(_)
    )
}

pub(crate) fn slice(bytes: Vec<u8>, offset: Offset, count: u32) -> Vec<u8> {
    let start = (offset as usize).min(bytes.len());
    let end = bytes.len().min(start + count as usize);
    bytes[start..end].to_vec()
}
