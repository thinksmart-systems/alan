//! A read-only, bounded observation of this Process. Never expose action payloads,
//! host paths, prompts or the contents of another Process.
use super::{AgentFs, ErrorCode, State};
use serde_json::{Value, json};

pub(super) type RuntimeObservation = Box<dyn Fn() -> Value + Send + Sync>;

pub(super) type ArtifactReader = Box<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = &'static str> + Send>>
        + Send
        + Sync,
>;
impl AgentFs {
    /// Attach the owner goal's bounded, read-only artifact comparison.
    pub fn bind_artifacts<F>(&self, read: impl Fn() -> F + Send + Sync + 'static)
    where
        F: std::future::Future<Output = &'static str> + Send + 'static,
    {
        let _ = self.artifacts.set(Box::new(move || Box::pin(read())));
    }
    /// Register the owning runtime's in-memory identity and live mount observation.
    pub async fn bind_continuity(&self, observe: impl Fn() -> Value + Send + Sync + 'static) {
        let mut state = self.state.lock().await;
        state.continuity = Some(Box::new(observe));
        state.scoped_history = self.history.get().is_some();
        state.bump(&super::Node::UiDir);
    }
}

impl State {
    pub(super) fn continuity_bytes(&self, artifacts: Option<&str>) -> Result<Vec<u8>, ErrorCode> {
        let runtime = self.continuity.as_ref().ok_or(ErrorCode::NotFound)?();
        let mut latest = None;
        let mut latest_tool = None;
        let mut unresolved = 0;
        let mut completed = 0;
        let mut failed = 0;
        for (id, action) in &self.actions {
            let Some(number) = id.strip_prefix('a').and_then(|n| n.parse::<u64>().ok()) else {
                continue;
            };
            if latest.is_none_or(|prior| number > prior) {
                latest = Some(number);
                let name = action.name.trim();
                latest_tool = (!name.is_empty()
                    && name.len() <= 64
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
                .then_some(name);
            }
            match action.status.trim() {
                "completed" => completed += 1,
                "failed" | "cancelled" | "rejected" => failed += 1,
                _ => unresolved += 1,
            }
        }
        let queue = serde_json::from_str::<Value>(&self.ui_queue).ok();
        let uncertain = queue
            .filter(|q| {
                q["known"] == true
                    && q["version"] == 1
                    && q["revision"].as_u64().is_some_and(|r| r > 0)
            })
            .and_then(|q| q["uncertain_submission_ids"].as_array().map(Vec::len));
        let pending = self
            .requests
            .iter()
            .filter(|(_, r)| r.status == "pending")
            .map(|(id, _)| id)
            .take(33)
            .collect::<Vec<_>>();
        let identity: Value = serde_json::from_slice(&self.identity).unwrap_or_default();
        let activity: Value = serde_json::from_str(&self.ui_activity).unwrap_or_default();
        let work: Value = serde_json::from_slice(&self.work).unwrap_or_default();
        serde_json::to_vec(&json!({
            "version":1, "artifacts":artifacts, "runtime":runtime, "stream":identity["stream_name"],
            "activity":activity["state"], "completed":completed, "failed":failed,
            "unresolved":unresolved, "uncertain":uncertain, "pending":pending,
            "last_action":latest, "last_tool":latest_tool, "has_work":work["work"].is_object(),
            "observed_at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
        })).map_err(|_| ErrorCode::Io)
    }
}
