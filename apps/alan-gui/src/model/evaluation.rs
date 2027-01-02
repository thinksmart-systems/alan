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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Evaluation {
    pub action: String,
    pub submission: String,
    call: String,
    pub owner_scope: Option<String>,
    pub source: String,
    pub revision: Option<String>,
    pub input_digest: Option<String>,
    pub observation: Option<(Value, Value)>,
    pub observed_output: Value,
    pub effect_class: EffectClass,
}

impl Evaluation {
    pub(crate) fn in_scope(self: Arc<Self>, scope: &str) -> Arc<Self> {
        let mut e = (*self).clone();
        let key = format!("action:{}", e.action);
        let id = ObjectIdentity::new(scope, &key, IdentitySourceKind::ActionReceipt);
        e.owner_scope = id.map(|i| i.owner_scope);
        Arc::new(e)
    }
}

impl ActionReceipt {
    pub(crate) fn accepts_program(&self) -> bool {
        self.status == "completed" && matches!(self.name.as_str(), "codemode" | "check_command")
    }

    fn envelopes(&self, result: &str, bytes: &[u8]) -> Option<(Value, Value, String, String)> {
        if !self.accepts_program() || bytes.is_empty() || bytes.len() > 2 * LIMIT {
            return None;
        }
        let r: Value = serde_json::from_str(result).ok()?;
        let b: Value = serde_json::from_slice(bytes).ok()?;
        let unk = |v: &Value| {
            v["effect_status"] == "unknown" || v["outcome"]["effect_status"] == "unknown"
        };
        let sub = r["submission_id"].as_str()?.to_owned();
        let call = r["call_id"].as_str()?.to_owned();
        let ok = r.is_object() && b.is_object() && r["exit_code"] == 0;
        let clean = b.get("error_code").is_none() && !unk(&r) && !unk(&b);
        (ok && clean && !sub.is_empty() && !call.is_empty()).then_some((r, b, sub, call))
    }

    pub(crate) fn checked_output(&self, result: &str, bytes: &[u8]) -> Option<Arc<Evaluation>> {
        let (receipt, body, submission, call) = self.envelopes(result, bytes)?;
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
        let effect_class = extract_effects(&receipt, &body, false)?;
        let program: Program = serde_json::from_value(proposal.clone()).ok()?;
        let rev = revision.as_str()?.to_owned();
        if !effect_class.allows_pure_replay() || program.revision().ok()? != rev {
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
        let out_key = if self.name == "codemode" {
            "value"
        } else {
            "result"
        };
        let source = serde_json::to_string(&program).ok()?;
        (!source.is_empty()).then(|| {
            Arc::new(Evaluation {
                action: self.id.clone(),
                submission,
                call,
                owner_scope: None,
                observation,
                observed_output: body[out_key].clone(),
                revision: Some(rev),
                input_digest,
                effect_class,
                source,
            })
        })
    }

    pub(crate) fn observed_output(&self, result: &str, bytes: &[u8]) -> Option<Arc<Evaluation>> {
        if self.name != "codemode" {
            return None;
        }
        let (receipt, body, submission, call) = self.envelopes(result, bytes)?;
        let ks = ["elapsed_ms", "ap_calls", "bytes_read", "decisions_used"];
        let stats_ok = body["stats"].as_object().is_some_and(|s| {
            ks.iter()
                .any(|k| s.get(*k).and_then(Value::as_u64).is_some())
        });
        if body["success"] != true || body["truncated"] != false || !stats_ok {
            return None;
        }
        Some(Arc::new(Evaluation {
            action: self.id.clone(),
            submission,
            call,
            owner_scope: None,
            source: String::new(),
            revision: None,
            input_digest: None,
            observation: None,
            observed_output: body.get("value")?.clone(),
            effect_class: extract_effects(&receipt, &body, true)?,
        }))
    }

    pub fn provenance(&self) -> ProvenanceResolution {
        let Some(e) = self
            .evaluation
            .as_ref()
            .or(self.observed_evaluation.as_ref())
        else {
            return ProvenanceResolution::InsufficientEvidence("Action has no verified evaluation");
        };
        let key = format!("action:{}", self.id);
        let scope = e.owner_scope.as_deref().filter(|_| !self.id.is_empty());
        let Some(identity) =
            scope.and_then(|s| ObjectIdentity::new(s, &key, IdentitySourceKind::ActionReceipt))
        else {
            return ProvenanceResolution::InsufficientEvidence(
                "Action has no valid scoped identity",
            );
        };
        ProvenanceResolution::Resolved(Box::new(ProvenanceRecord {
            identity,
            binding_site: None,
            revision: e.revision.clone(),
            input_digest: e.input_digest.clone(),
            effect_class: e.effect_class.clone(),
            evaluation: Some(e.clone()),
        }))
    }
}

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
    pub taint_provenance: Option<(String, String)>,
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
        namespace_reads: Option<NamespaceReadReceipt>,
        budgeted_decisions: Option<usize>,
        read_only_mcp: Option<String>,
        proposals: Option<ProposalReceipt>,
    },
}

impl EffectClass {
    pub const fn allows_pure_replay(&self) -> bool {
        matches!(self, Self::Pure)
    }

    pub const fn has_third_party_mcp_taint(&self) -> bool {
        matches!(
            self,
            Self::Observed {
                read_only_mcp: Some(_),
                ..
            }
        )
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
    pub fn resolved(&self) -> Option<&ProvenanceRecord> {
        match self {
            Self::Resolved(r) => Some(r),
            _ => None,
        }
    }

    pub fn from_candidates(cs: Vec<ProvenanceRecord>) -> Self {
        let Some(first) = cs.first() else {
            return Self::InsufficientEvidence("No recorded provenance");
        };
        if cs.iter().any(|c| !c.identity.is_valid()) {
            return Self::InsufficientEvidence("Non-provider object identity");
        }
        let set: BTreeSet<_> = cs.iter().map(|c| c.identity.clone()).collect();
        let ids: Vec<_> = set.into_iter().collect();
        if ids.len() > 1 {
            Self::MultiSource(ids)
        } else if cs.iter().skip(1).any(|o| o != first) {
            Self::Ambiguous(ids)
        } else {
            Self::Resolved(Box::new(first.clone()))
        }
    }

    pub fn resolve_identity(id: &ObjectIdentity, visible: &[ProvenanceRecord]) -> Self {
        if !id.is_valid() {
            return Self::InsufficientEvidence("Non-provider object identity");
        }
        let hits: Vec<_> = visible
            .iter()
            .filter(|r| &r.identity == id)
            .cloned()
            .collect();
        if hits.is_empty() {
            Self::HiddenOrRemoved(Some(id.clone()))
        } else {
            Self::from_candidates(hits)
        }
    }
}

pub fn json_sha256(value: &Value) -> Option<String> {
    let mut out = String::from("sha256:");
    for b in Sha256::digest(serde_json::to_vec(value).ok()?) {
        let _ = write!(out, "{b:02x}");
    }
    Some(out)
}

fn valid_token(raw: &str) -> bool {
    const BAD: &[&str] = &[
        "row", "index", "idx", "tile", "coord", "coords", "point", "xy", "rect", "bounds", "text",
        "display", "label", "excerpt",
    ];
    let low = raw.to_ascii_lowercase();
    let bare = low.strip_prefix('#').unwrap_or(&low);
    let pfx = low
        .split_once([':', '#', '-', '_'])
        .is_some_and(|(p, _)| BAD.contains(&p));
    let int = !bare.is_empty() && bare.bytes().all(|b| b.is_ascii_digit());
    let ws = raw.chars().any(|c| c.is_control() || c.is_whitespace());
    if raw.is_empty() || raw.len() > 256 || pfx || int || ws {
        return false;
    }
    let ps: Vec<_> = low
        .trim_matches(['(', ')'])
        .split([',', 'x', ':'])
        .filter(|p| !p.is_empty())
        .collect();
    !((2..=4).contains(&ps.len())
        && ps
            .iter()
            .all(|p| p.parse::<f64>().is_ok_and(f64::is_finite)))
}

fn extract_effects(receipt: &Value, body: &Value, observed: bool) -> Option<EffectClass> {
    let u = |k| match body["stats"].get(k) {
        None | Some(Value::Null) => Some(0usize),
        Some(v) => usize::try_from(v.as_u64()?).ok(),
    };
    let (ap, bytes, dec) = match body.get("stats") {
        None | Some(Value::Null) => (0, 0, 0),
        Some(Value::Object(_)) => (u("ap_calls")?, u("bytes_read")?, u("decisions_used")?),
        Some(_) => return None,
    };
    let (mut taint, mut mcp) = (None, None);
    if let Some(t) = receipt.get("taint_provenance").filter(|v| !v.is_null()) {
        let (k, s) = (t["kind"].as_str()?, t["source"].as_str()?);
        if k.is_empty() || s.is_empty() {
            return None;
        }
        if k == "third_party_mcp" {
            mcp = Some(s.into());
        } else {
            taint = Some((k.into(), s.into()));
        }
    }
    let prop = match body.get("proposals") {
        None | Some(Value::Null) => None,
        Some(Value::Array(xs)) => {
            let disp = body["dispatched"].as_bool().unwrap_or(false);
            let kinds = xs
                .iter()
                .filter_map(|p| p["kind"].as_str().map(Into::into))
                .collect();
            (!xs.is_empty() || disp).then(|| ProposalReceipt {
                count: xs.len(),
                dispatched: disp,
                kinds,
                receipt_digest: json_sha256(&body["proposals"]),
            })
        }
        Some(_) => return None,
    };
    let ns = (ap > 0 || bytes > 0 || taint.is_some()).then_some(NamespaceReadReceipt {
        ap_calls: ap,
        bytes_read: bytes,
        taint_provenance: taint,
    });
    let bd = (dec > 0).then_some(dec);
    let any = observed || ns.is_some() || bd.is_some() || mcp.is_some() || prop.is_some();
    Some(if any {
        EffectClass::Observed {
            namespace_reads: ns,
            budgeted_decisions: bd,
            read_only_mcp: mcp,
            proposals: prop,
        }
    } else {
        EffectClass::Pure
    })
}
