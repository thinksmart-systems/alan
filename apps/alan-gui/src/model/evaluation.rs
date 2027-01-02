//! Project a completed command check, provider-owned identities, and lossless `EffectClass`.
//! The receipt owns identity. The structured output is data only, never an instruction to run.
use super::ActionReceipt;
use crate::method::program::{LIMIT, Program};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentitySourceKind {
    ActionReceipt,
    BindingSite,
    NamespaceResource,
    ProviderItem,
}

/// Provider-owned identity (never row indices, coordinates, tile numbers, or display text).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectIdentity {
    pub owner_scope: String,
    pub stable_item_key: String,
    pub source_kind: IdentitySourceKind,
}

impl ObjectIdentity {
    pub fn new(scope: &str, key: &str, source_kind: IdentitySourceKind) -> Option<Self> {
        let id = Self {
            owner_scope: scope.into(),
            stable_item_key: key.into(),
            source_kind,
        };
        id.is_valid().then_some(id)
    }

    pub fn is_valid(&self) -> bool {
        valid_token(&self.owner_scope) && valid_token(&self.stable_item_key)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct NamespaceReadReceipt {
    pub ap_calls: usize,
    pub bytes_read: usize,
    pub read_paths: BTreeSet<String>,
    pub taint_sources: BTreeSet<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetedDecisionReceipt {
    pub decisions_used: usize,
    pub models: BTreeSet<String>,
    pub providers: BTreeSet<String>,
    pub receipt_digest: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadOnlyMcpReceipt {
    pub calls: BTreeSet<String>,
    pub third_party_mcp_taint: bool,
    pub taint_sources: BTreeSet<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ProposalReceipt {
    pub count: usize,
    pub dispatched: bool,
    pub kinds: BTreeSet<String>,
    pub receipt_digest: Option<String>,
}

/// Lossless effect classification; only `Pure` allows direct pure offline replay.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffectClass {
    Pure,
    Observed {
        namespace_reads: Option<Box<NamespaceReadReceipt>>,
        budgeted_decisions: Option<Box<BudgetedDecisionReceipt>>,
        read_only_mcp: Option<Box<ReadOnlyMcpReceipt>>,
        proposals: Option<Box<ProposalReceipt>>,
    },
}

impl EffectClass {
    pub const fn allows_pure_replay(&self) -> bool {
        matches!(self, Self::Pure)
    }

    pub fn has_third_party_mcp_taint(&self) -> bool {
        matches!(self, Self::Observed { read_only_mcp: Some(m), .. } if m.third_party_mcp_taint)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Evaluation {
    pub action: String,
    pub submission: String,
    call: String,
    pub owner_scope: Option<String>,
    pub source: String,
    pub revision: Option<String>,
    pub input_digest: Option<String>,
    pub receipt_digest: String,
    pub observation: Option<(Value, Value)>,
    pub observed_output: Value,
    pub effect_class: EffectClass,
}

impl Evaluation {
    pub(crate) fn in_scope(self: Arc<Self>, scope: &str) -> Arc<Self> {
        let mut e = (*self).clone();
        let key = format!("action:{}", e.action);
        e.owner_scope = ObjectIdentity::new(scope, &key, IdentitySourceKind::ActionReceipt)
            .map(|id| id.owner_scope);
        Arc::new(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProvenanceRecord {
    pub identity: ObjectIdentity,
    pub(crate) evaluation: Option<Arc<Evaluation>>,
    pub binding_site: Option<String>,
    pub revision: Option<String>,
    pub input_digest: Option<String>,
    pub effect_class: EffectClass,
}

impl ProvenanceRecord {
    pub fn from_binding(
        identity: ObjectIdentity,
        site: &str,
        revision: Option<String>,
        input_digest: Option<String>,
        effect_class: EffectClass,
    ) -> Option<Self> {
        (identity.is_valid() && !site.trim().is_empty()).then(|| Self {
            identity,
            evaluation: None,
            binding_site: Some(site.into()),
            revision,
            input_digest,
            effect_class,
        })
    }
}

/// Explicit fail-closed resolution outcome for a pointed or selected target.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ProvenanceResolution {
    Resolved(Box<ProvenanceRecord>),
    MultiSource(Vec<ObjectIdentity>),
    InsufficientEvidence(&'static str),
    Ambiguous(Vec<ObjectIdentity>),
    HiddenOrRemoved(Option<ObjectIdentity>),
}

impl ProvenanceResolution {
    pub const fn status_code(&self) -> &'static str {
        match self {
            Self::Resolved(_) => "resolved",
            Self::MultiSource(_) => "multi_source",
            Self::InsufficientEvidence(_) => "insufficient_evidence",
            Self::Ambiguous(_) => "ambiguous",
            Self::HiddenOrRemoved(_) => "hidden_or_removed",
        }
    }

    pub fn resolved(&self) -> Option<&ProvenanceRecord> {
        if let Self::Resolved(r) = self {
            Some(r)
        } else {
            None
        }
    }

    pub fn from_candidates(candidates: Vec<ProvenanceRecord>) -> Self {
        let Some(first) = candidates.first() else {
            return Self::InsufficientEvidence("No recorded provenance");
        };
        if candidates.iter().any(|c| !c.identity.is_valid()) {
            return Self::InsufficientEvidence("Non-provider object identity");
        }
        let ids: Vec<_> = candidates
            .iter()
            .map(|c| c.identity.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if ids.len() > 1 {
            Self::MultiSource(ids)
        } else if candidates.iter().skip(1).any(|o| o != first) {
            Self::Ambiguous(ids)
        } else {
            Self::Resolved(Box::new(first.clone()))
        }
    }

    pub fn resolve_identity(target: &ObjectIdentity, visible: &[ProvenanceRecord]) -> Self {
        if !target.is_valid() {
            return Self::InsufficientEvidence("Non-provider object identity");
        }
        let hits: Vec<_> = visible
            .iter()
            .filter(|r| &r.identity == target)
            .cloned()
            .collect();
        if hits.is_empty() {
            Self::HiddenOrRemoved(Some(target.clone()))
        } else {
            Self::from_candidates(hits)
        }
    }
}

pub fn json_sha256(value: &Value) -> Option<String> {
    Some(sha256_prefixed(&serde_json::to_vec(value).ok()?))
}

fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut out = String::from("sha256:");
    for b in Sha256::digest(bytes) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn valid_token(raw: &str) -> bool {
    const BAD: &[&str] = &[
        "row:", "row#", "row-", "row_", "index:", "index#", "idx:", "idx#", "tile:", "tile#",
        "tile-", "tile_", "coord:", "coords:", "point:", "xy:", "rect:", "bounds:", "text:",
        "display:", "label:", "excerpt:",
    ];
    let low = raw.to_ascii_lowercase();
    let bare = low.strip_prefix('#').unwrap_or(&low);
    let is_int = !bare.is_empty() && bare.bytes().all(|b| b.is_ascii_digit());
    if raw.is_empty()
        || raw.len() > 256
        || is_int
        || BAD.iter().any(|p| low.starts_with(p))
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let parts: Vec<_> = low
        .trim_start_matches('(')
        .trim_end_matches(')')
        .split([',', 'x', ':'])
        .filter(|p| !p.is_empty())
        .collect();
    !((2..=4).contains(&parts.len())
        && parts.iter().all(|p| {
            let n = p.strip_prefix(['-', '+']).unwrap_or(p);
            !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && n.matches('.').count() <= 1
        }))
}

fn extract_effects(receipt: &Value, body: &Value, force_observed: bool) -> Option<EffectClass> {
    let u = |m: &serde_json::Map<String, Value>, k| match m.get(k) {
        None | Some(Value::Null) => Some(0usize),
        Some(v) => usize::try_from(v.as_u64()?).ok(),
    };
    let mut ns = NamespaceReadReceipt::default();
    let mut dec = BudgetedDecisionReceipt::default();
    let mut mcp = ReadOnlyMcpReceipt::default();
    if let Some(v) = body.get("stats").filter(|v| !v.is_null()) {
        let s = v.as_object()?;
        (ns.ap_calls, ns.bytes_read, dec.decisions_used) = (
            u(s, "ap_calls")?,
            u(s, "bytes_read")?,
            u(s, "decisions_used")?,
        );
    }
    for src in [receipt, body] {
        for t in src
            .get("taint_provenance")
            .into_iter()
            .chain(src["taint_provenances"].as_array().into_iter().flatten())
        {
            if let (Some(k), Some(s)) = (t["kind"].as_str(), t["source"].as_str())
                && !k.is_empty()
                && !s.is_empty()
            {
                if k == "third_party_mcp" {
                    mcp.taint_sources.insert((k.into(), s.into()));
                } else {
                    ns.taint_sources.insert((k.into(), s.into()));
                }
            }
        }
        if let Some(a) = src["observed_read_paths"].as_array() {
            for p in a
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .take(64)
            {
                ns.read_paths.insert(p.into());
            }
        }
        if let Some(v) = src.get("decisions").filter(|v| !v.is_null()) {
            let arr = v.as_array()?;
            dec.decisions_used = dec.decisions_used.max(arr.len());
            if !arr.is_empty() && dec.receipt_digest.is_none() {
                dec.receipt_digest = json_sha256(v);
            }
            for i in arr.iter().take(64) {
                if let Some(m) = i["model"].as_str().filter(|s| !s.is_empty()) {
                    dec.models.insert(m.into());
                }
                if let Some(p) = i["provider"].as_str().filter(|s| !s.is_empty()) {
                    dec.providers.insert(p.into());
                }
            }
        }
        for key in ["observed_mcp_calls", "mcp_calls"] {
            if let Some(v) = src.get(key).filter(|v| !v.is_null()) {
                for i in v.as_array()?.iter().take(64) {
                    if let Some(s) = i.as_str().filter(|s| !s.is_empty()) {
                        let lbl = s
                            .strip_prefix("/mnt/mcp/")
                            .and_then(|r| r.split_once("/tools/"))
                            .map_or_else(|| s.into(), |(a, b)| format!("{a}/{b}"));
                        mcp.calls.insert(lbl);
                    } else if let (Some(a), Some(b)) = (i["server"].as_str(), i["tool"].as_str()) {
                        mcp.calls.insert(format!("{a}/{b}"));
                    }
                }
            }
        }
    }
    if mcp.calls.is_empty() {
        mcp.calls
            .extend(mcp.taint_sources.iter().map(|(_, s)| s.clone()));
    }
    let proposals = match body.get("proposals") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            let dispatched = body["dispatched"].as_bool().unwrap_or(false);
            (!items.is_empty() || dispatched).then(|| {
                Box::new(ProposalReceipt {
                    count: items.len(),
                    dispatched,
                    kinds: items
                        .iter()
                        .filter_map(|p| p["kind"].as_str().map(Into::into))
                        .collect(),
                    receipt_digest: json_sha256(&body["proposals"]),
                })
            })
        }
        Some(_) => return None,
    };
    let namespace_reads = (ns.ap_calls > 0
        || ns.bytes_read > 0
        || !ns.read_paths.is_empty()
        || !ns.taint_sources.is_empty())
    .then(|| Box::new(ns));
    let budgeted_decisions =
        (dec.decisions_used > 0 || !dec.models.is_empty() || !dec.providers.is_empty())
            .then(|| Box::new(dec));
    let read_only_mcp = (!mcp.calls.is_empty() || !mcp.taint_sources.is_empty()).then(|| {
        mcp.third_party_mcp_taint = true;
        Box::new(mcp)
    });
    if !force_observed
        && namespace_reads.is_none()
        && budgeted_decisions.is_none()
        && read_only_mcp.is_none()
        && proposals.is_none()
    {
        Some(EffectClass::Pure)
    } else {
        Some(EffectClass::Observed {
            namespace_reads,
            budgeted_decisions,
            read_only_mcp,
            proposals,
        })
    }
}

impl ActionReceipt {
    pub(crate) fn accepts_program(&self) -> bool {
        self.status == "completed" && matches!(self.name.as_str(), "codemode" | "check_command")
    }

    pub(crate) fn checked_output(&self, result: &str, bytes: &[u8]) -> Option<Arc<Evaluation>> {
        if !self.accepts_program() || bytes.is_empty() || bytes.len() > 2 * LIMIT {
            return None;
        }
        let receipt: Value = serde_json::from_str(result).ok()?;
        let body: Value = serde_json::from_slice(bytes).ok()?;
        let unknown = |v: &Value| {
            v["effect_status"] == "unknown" || v["outcome"]["effect_status"] == "unknown"
        };
        if !receipt.is_object()
            || !body.is_object()
            || receipt["exit_code"] != 0
            || body.get("error_code").is_some()
            || unknown(&receipt)
            || unknown(&body)
        {
            return None;
        }
        if self.name == "codemode" && body.get("command").is_none() {
            let has_stats = body["stats"].as_object().is_some_and(|s| {
                ["elapsed_ms", "ap_calls", "bytes_read", "decisions_used"]
                    .iter()
                    .any(|k| s.get(*k).and_then(Value::as_u64).is_some())
            });
            if body["success"] != true
                || body["truncated"] != false
                || body.get("value").is_none()
                || !has_stats
            {
                return None;
            }
            let out = body["value"].clone();
            let obs = body
                .get("input")
                .filter(|v| !v.is_null())
                .map(|i| (i.clone(), out.clone()));
            let input_digest = match obs.as_ref() {
                Some((i, _)) => Some(json_sha256(i)?),
                None => None,
            };
            return Some(Arc::new(Evaluation {
                action: self.id.clone(),
                submission: receipt["submission_id"].as_str()?.to_owned(),
                call: receipt["call_id"].as_str()?.to_owned(),
                owner_scope: None,
                source: String::new(),
                revision: None,
                input_digest,
                receipt_digest: sha256_prefixed(bytes),
                observation: obs,
                observed_output: out,
                effect_class: extract_effects(&receipt, &body, true)?,
            }))
            .filter(|item| !item.submission.is_empty() && !item.call.is_empty());
        }
        let (proposal, revision) = if self.name == "codemode" {
            let checked = &body["command"];
            if body.get("value").is_none()
                || body["success"] != true
                || body["truncated"] != false
                || body["value"] != checked["verification"]["result"]
                || checked["example"]["want"] != body["value"]
                || checked["example"]["run"] != checked["proposal"]["run"]
                || checked["proposal"]["examples"].as_array()?.as_slice()
                    != std::slice::from_ref(&checked["example"])
            {
                return None;
            }
            (&checked["proposal"], &checked["verification"]["revision"])
        } else {
            if body.get("success").is_some_and(|v| v != true)
                || body["truncated"] == true
                || body.get("result").is_none()
            {
                return None;
            }
            (&body["proposal"], &body["revision"])
        };
        let program: Program = serde_json::from_value(proposal.clone()).ok()?;
        let rev = revision.as_str()?.to_owned();
        if program.revision().ok()? != rev {
            return None;
        }
        let observation = if self.name == "codemode" {
            Some((
                body["command"]["example"].get("input")?.clone(),
                body["value"].clone(),
            ))
        } else {
            body.get("input")
                .map(|input| (input.clone(), body["result"].clone()))
        };
        let input_digest = match observation.as_ref() {
            Some((i, _)) => Some(json_sha256(i)?),
            None => None,
        };
        let observed_output = if self.name == "codemode" {
            body["value"].clone()
        } else {
            body["result"].clone()
        };
        Some(Arc::new(Evaluation {
            action: self.id.clone(),
            submission: receipt["submission_id"].as_str()?.to_owned(),
            call: receipt["call_id"].as_str()?.to_owned(),
            owner_scope: None,
            observation,
            observed_output,
            revision: Some(rev),
            input_digest,
            receipt_digest: sha256_prefixed(bytes),
            effect_class: extract_effects(&receipt, &body, false)?,
            source: serde_json::to_string(&program).ok()?,
        }))
        .filter(|item| !item.submission.is_empty() && !item.call.is_empty())
    }
}
