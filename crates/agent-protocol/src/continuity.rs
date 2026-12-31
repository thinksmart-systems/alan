//! Read-only AgentFS observations for desktop and mobile. Facts refer to one
//! Process at a single observation. No inference from an assistant message.
use serde::{Deserialize, Serialize};

/// Read-only locator for one reviewed project decision. Never an answer capability.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct DecisionRef {
    pub project_key: String,
    pub scope: String,
    pub rollout_id: String,
    pub submission: String,
    pub request: String,
}

/// Status of the latest checkpoint for one tracked Tool operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Applied,
    Failed,
    Unknown,
}

/// An opaque Machine-assigned operation identity, never the request or its key.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Effect {
    pub id: String,
    pub outcome: Outcome,
}

/// Complete only for the producing Machine's current dedupe index.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Effects {
    revision: u64,
    count: usize,
    operations: Vec<Effect>,
}

impl Effects {
    pub const LIMIT: usize = 64;

    /// No truncated prefixes. Reject duplicate IDs and noncanonical ordering.
    pub fn complete(revision: u64, operations: Vec<Effect>) -> Option<Self> {
        let value = Self {
            revision,
            count: operations.len(),
            operations,
        };
        value.valid().then_some(value)
    }
    fn valid(&self) -> bool {
        self.revision > 0
            && self.count == self.operations.len()
            && self.count <= Self::LIMIT
            && self.operations.windows(2).all(|w| w[0].id < w[1].id)
            && self.operations.iter().all(|o| {
                o.id.strip_prefix("ef-").is_some_and(|id| {
                    id.len() == 36
                        && id.bytes().enumerate().all(|(i, b)| {
                            if matches!(i, 8 | 13 | 18 | 23) {
                                b == b'-'
                            } else {
                                b.is_ascii_hexdigit()
                            }
                        })
                })
            })
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn operations(&self) -> &[Effect] {
        &self.operations
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Runtime {
    boot_id: String,
    pid: u64,
    backend: String,
    recording: Option<String>,
    scope: Option<String>,
    recovered: bool,
    #[serde(default)]
    recovered_unknown: bool,
    effects: Option<Effects>,
    mounts: Option<usize>,
    namespace_generation: Option<u32>,
}

/// Process-local evidence. The original aP files remain authoritative.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Observation {
    version: u8,
    runtime: Runtime,
    stream: Option<String>,
    activity: Option<String>,
    completed: u64,
    failed: u64,
    unresolved: u64,
    uncertain: Option<usize>,
    pending: Vec<String>,
    last_action: Option<u64>,
    last_tool: Option<String>,
    has_work: bool,
    artifacts: Option<String>,
    observed_at: u64,
}

impl Observation {
    /// Require an exact boot and Process, including after a reconnect.
    pub fn parse(bytes: &[u8], boot: &str, agent: &str) -> Option<Self> {
        if bytes.len() > 16384 || boot.is_empty() {
            return None;
        }
        let value: Self = serde_json::from_slice(bytes).ok()?;
        (value.version == 1
            && value.runtime.boot_id == boot
            && agent == format!("/agent/{}", value.runtime.pid)
            && value.observed_at > 0
            && value.pending.len() <= 33)
            .then_some(value)
    }

    /// Return evidence only for a complete, recent owner observation.
    pub fn effects(&self, max_age: std::time::Duration) -> Option<&Effects> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        let age = now.checked_sub(self.observed_at)?;
        self.runtime
            .effects
            .as_ref()
            .filter(|e| e.valid() && age <= max_age.as_secs())
    }

    /// Bind an evidence link to its original observation across a refresh.
    /// A repeated title or a reused PID alone never preserves the link.
    pub fn same_source(&self, other: &Self) -> bool {
        self.runtime == other.runtime
            && self.stream == other.stream
            && self.last_action == other.last_action
            && self.last_tool == other.last_tool
            && self.has_work == other.has_work
            && self.artifacts == other.artifacts
    }

    /// Last observed action number in this Process.
    pub fn action_id(&self) -> Option<u64> {
        self.last_action
    }

    /// Path for inspecting the latest action receipt in the same namespace.
    pub fn evidence(&self) -> String {
        let base = format!("/agent/{}", self.runtime.pid);
        if let Some(id) = self.last_action {
            format!("{base}/actions/a{id}/result")
        } else if self.has_work {
            format!("{base}/machine/work")
        } else {
            format!("{base}/machine/tape")
        }
    }

    /// Agent-relative evidence for independent kinds of uncertainty, plus coverage.
    /// The last action can be unrelated. A complete live index supersedes the
    /// recovery flag, which was sampled only once at startup.
    pub fn verification_sources(&self, max_age: std::time::Duration) -> (Vec<&'static str>, bool) {
        let mut sources = Vec::new();
        if self.unresolved > 0 {
            sources.push("actions");
        }
        if self.uncertain.is_some_and(|n| n > 0) {
            sources.push("machine/ui/queue");
        }
        let effects = self.effects(max_age);
        if effects.map_or(self.runtime.recovered_unknown, |index| {
            index
                .operations()
                .iter()
                .any(|op| op.outcome == Outcome::Unknown)
        }) {
            sources.push("machine/ui/continuity");
        }
        (sources, effects.is_some() && self.uncertain.is_some())
    }

    /// Verdict at observation time. Live surfaces must additionally check freshness.
    pub fn needs_verification(&self) -> Option<bool> {
        let (sources, covered) = self.verification_sources(std::time::Duration::MAX);
        (covered || !sources.is_empty()).then_some(!sources.is_empty())
    }

    /// Reconcile independent request reads. A truncated or stale list cannot prove zero.
    pub fn summary(&self, live: bool, requests: Option<&[&str]>) -> [String; 5] {
        let r = &self.runtime;
        let matched = live
            && self.pending.len() <= 32
            && requests.is_some_and(|ids| {
                ids.len() == self.pending.len()
                    && self.pending.iter().all(|id| ids.contains(&id.as_str()))
            });
        let activity = match self.activity.as_deref() {
            Some("paused") => "Paused",
            Some("running") => "Running",
            Some("idle") => "Idle",
            _ => "Activity unknown",
        };
        let age = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .saturating_sub(self.observed_at);
        let label = self.stream.as_deref().unwrap_or("Agent");
        let scope = r.scope.as_deref().map_or_else(
            || "scope unavailable".to_owned(),
            |s| {
                s.strip_prefix("bound-")
                    .unwrap_or(s)
                    .chars()
                    .take(8)
                    .collect::<String>()
            },
        );
        let header = format!(
            "{label} #{} · {} · {}s ago{}",
            r.pid,
            scope,
            age,
            if live { "" } else { " · last seen" }
        );
        let latest = self.last_action.map_or_else(String::new, |id| {
            let name = self.last_tool.as_deref().unwrap_or("action");
            format!(" · last {name} (a{id})")
        });
        let history = format!(
            "{activity} · {} actions completed, {} failed or stopped{}{latest}",
            self.completed,
            self.failed,
            if r.recovered { " · recovered" } else { "" }
        );
        let mounts = r.mounts.map_or_else(
            || "Host mounts unknown".into(),
            |n| {
                if n == 1 {
                    "1 Host mount".into()
                } else {
                    format!("{n} Host mounts")
                }
            },
        );
        let recording = r.recording.as_deref().map_or_else(
            || "no durable recording confirmed".into(),
            |id| format!("recording {}", id.chars().take(8).collect::<String>()),
        );
        let environment = format!("{} · {mounts} · {recording}", r.backend);
        let results = self.results(live);
        let decisions = if !live {
            "Reconnect to check requests".into()
        } else if !matched {
            "Request list incomplete. Refresh before deciding.".into()
        } else if self.pending.is_empty() {
            "No pending requests on this Agent".into()
        } else {
            format!(
                "{} pending · review {}",
                self.pending.len(),
                self.pending.join(", ")
            )
        };
        [header, history, environment, results, decisions]
    }

    fn results(&self, live: bool) -> String {
        let (sources, covered) = self.verification_sources(std::time::Duration::MAX);
        if !live {
            // A cached warning can still prevent a duplicate retry. A cached
            // verdict cannot establish current artifact or tool state.
            return if sources.is_empty() {
                "Goal and tool outcomes unverified.".into()
            } else {
                "Unconfirmed. Check receipts before retrying.".into()
            };
        }
        let verdict = if let Some(verdict) = self.artifacts.as_deref() {
            match verdict {
                "matching_pass" => "Goal passed. Checked artifact bytes still match.",
                "matching_fail" => "Goal failed. Checked artifact bytes still match.",
                "changed_after_pass" => "Previously passed. Artifacts changed. Recheck the goal.",
                "changed_after_fail" => "Previously failed. Artifacts changed. Recheck the goal.",
                _ => "Current goal or artifact evidence unavailable.",
            }
        } else if self.has_work {
            "Work receipt available. Artifact validity needs a new check."
        } else if self.uncertain.is_none() {
            "Incomplete evidence. Current results unverified."
        } else {
            "Past actions only. Current artifacts unverified."
        };
        if self.runtime.recovered_unknown && sources.contains(&"machine/ui/continuity") {
            format!(
                "{verdict} Recovery found unconfirmed outcomes. Check external receipts before retrying."
            )
        } else if !sources.is_empty() {
            format!("{verdict} Unconfirmed outcomes. Inspect receipts before retrying.")
        } else if !covered && self.uncertain.is_some() {
            format!("{verdict} Tool outcome evidence incomplete.")
        } else {
            verdict.to_owned()
        }
    }
}

/// A request observed under the AgentFS settlement lock. The opaque token
/// changes when the boot, process, request or reviewed fields change.
#[derive(Deserialize)]
pub struct Review {
    pub token: String,
    pub status: String,
    pub kind: String,
    pub prompt: String,
    pub options: String,
}

/// Preserve legacy response bytes when the Host lacks the review file.
pub fn reviewed_response(token: Option<&str>, answer: Vec<u8>) -> Vec<u8> {
    let Some(token) = token else { return answer };
    let mut frame = format!("\0review-v1 {token}\n").into_bytes();
    frame.extend(answer);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn effect_coverage_requires_fresh_complete_identified_operations() {
        let mut doc = json!({"version":1,"runtime":{"boot_id":"host","pid":2,"backend":"local","recovered":false},
        "completed":0,"failed":0,"unresolved":1,"has_work":false,"pending":[],"observed_at":1});
        let read = |v: &serde_json::Value| {
            Observation::parse(&serde_json::to_vec(v).unwrap(), "host", "/agent/2")
                .unwrap()
                .effects(std::time::Duration::from_secs(12))
                .cloned()
        };
        assert!(read(&doc).is_none());
        let op = Effect {
            id: "ef-00000000-0000-4000-8000-000000000001".into(),
            outcome: Outcome::Unknown,
        };
        assert!(Effects::complete(2, vec![op.clone(), op.clone()]).is_none());
        assert!(Effects::complete(0, vec![]).is_none());
        doc["runtime"]["effects"] = json!(Effects::complete(2, vec![op.clone()]));
        assert!(read(&doc).is_none());
        doc["observed_at"] = json!(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        );
        assert_eq!(read(&doc).unwrap().operations(), &[op]);
        doc["runtime"]["effects"]["count"] = json!(2);
        assert!(read(&doc).is_none());
    }

    #[test]
    fn partial_observation_never_proves_zero_or_current_artifact_validity() {
        let mut doc = json!({"version":1,"runtime":{"boot_id":"yesterday","pid":7,"mounts":1,"backend":"local","recovered":true},
            "stream":"same name","activity":"paused","completed":2,"failed":0,"unresolved":0,"uncertain":1,
            "last_action":12,"has_work":true,"observed_at":1,"pending":["r2"]});
        let bytes = serde_json::to_vec(&doc).unwrap();
        assert!(Observation::parse(&bytes, "today", "/agent/7").is_none());
        assert!(Observation::parse(&bytes, "yesterday", "/agent/8").is_none());
        let obs = Observation::parse(&bytes, "yesterday", "/agent/7").unwrap();
        assert!(obs.summary(true, None)[2].contains("1 Host mount"));
        assert_eq!(obs.evidence(), "/agent/7/actions/a12/result");
        assert_eq!(obs.needs_verification(), Some(true));
        assert!(obs.summary(true, Some(&["r2"]))[3].contains("Unconfirmed"));
        assert!(obs.summary(true, Some(&[]))[4].contains("incomplete"));
        assert!(obs.summary(false, Some(&["r2"]))[4].contains("Reconnect"));
        doc["artifacts"] = json!("matching_pass");
        let checked =
            Observation::parse(&serde_json::to_vec(&doc).unwrap(), "yesterday", "/agent/7")
                .unwrap();
        assert!(checked.summary(true, None)[3].contains("still match"));
        assert!(checked.summary(true, None)[3].contains("Unconfirmed"));
        assert!(!checked.summary(false, None)[3].contains("still match"));
        assert!(checked.summary(false, None)[3].contains("Check receipts before retrying"));
        doc["artifacts"] = json!("changed_after_pass");
        let changed =
            Observation::parse(&serde_json::to_vec(&doc).unwrap(), "yesterday", "/agent/7")
                .unwrap();
        assert!(changed.summary(true, None)[3].contains("Recheck"));
        doc["artifacts"] = json!(null);
        doc["pending"] = json!([]);
        doc["uncertain"] = json!(0);
        let bytes = serde_json::to_vec(&doc).unwrap();
        let obs = Observation::parse(&bytes, "yesterday", "/agent/7").unwrap();
        assert!(obs.summary(true, None)[4].contains("incomplete"));
        assert_eq!(obs.needs_verification(), None);
        assert!(obs.summary(true, Some(&[]))[4].contains("No pending"));
        assert!(obs.summary(true, Some(&[]))[3].contains("new check"));
        assert!(obs.summary(true, None)[0].contains("scope unavailable"));
        doc["runtime"]["recovered_unknown"] = json!(true);
        let replay =
            Observation::parse(&serde_json::to_vec(&doc).unwrap(), "yesterday", "/agent/7")
                .unwrap();
        assert!(replay.summary(true, None)[3].contains("Recovery found"));
        assert_eq!(replay.needs_verification(), Some(true));
        assert!(!obs.same_source(&replay));
        let mut settled = replay;
        settled.runtime.effects = Effects::complete(3, vec![]);
        assert_eq!(settled.needs_verification(), Some(false));
        assert!(!settled.summary(true, None)[3].contains("Recovery found"));
        assert_eq!(
            settled.verification_sources(std::time::Duration::from_secs(12)),
            (vec!["machine/ui/continuity"], false)
        );
        settled.uncertain = Some(1);
        let results = &settled.summary(true, None)[3];
        assert!(results.contains("Unconfirmed") && !results.contains("Recovery found"));
    }

    #[test]
    fn missing_queue_evidence_alone_does_not_signal_an_unconfirmed_outcome() {
        let doc = json!({"version":1,"runtime":{"boot_id":"boot","pid":7,"backend":"local","recovered":false},
            "completed":0,"failed":0,"unresolved":0,"has_work":false,"observed_at":1,"pending":[]});
        let mut obs =
            Observation::parse(&serde_json::to_vec(&doc).unwrap(), "boot", "/agent/7").unwrap();
        assert_eq!(obs.needs_verification(), None);
        assert!(obs.summary(true, Some(&[]))[3].contains("Incomplete evidence"));
        obs.unresolved = 1;
        assert_eq!(obs.needs_verification(), Some(true));
    }
}
