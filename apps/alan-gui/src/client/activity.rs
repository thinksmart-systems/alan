//! One projection for both the selected agent and its siblings.
use super::{Activity, Session, UiQueueSnapshot};
use alan_agent_protocol::UiActivitySnapshot;

pub(super) struct WorkState {
    pub activity: Activity,
    pub queue: UiQueueSnapshot,
    pub delegation: Option<(&'static str, u64)>,
    pub external_progress: Option<String>,
}

impl Session {
    pub(super) async fn work_state(&self, path: &str) -> WorkState {
        let activity_path = format!("{path}/machine/ui/activity");
        let bytes = self.shell.cat(&activity_path).await.unwrap_or_default();
        let delegation = self
            .shell
            .cat(&format!("{path}/machine/delegation"))
            .await
            .ok()
            .and_then(|bytes| crate::desktop::delegation::parse_control(&bytes));
        let external_progress = delegation
            .filter(|(action, _)| *action == "takeover")
            .and_then(|(_, revision)| UiActivitySnapshot::external_progress(&bytes, revision));
        let queue = self
            .shell
            .cat(&format!("{path}/machine/ui/queue"))
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<UiQueueSnapshot>(&b).ok())
            .filter(UiQueueSnapshot::is_valid)
            .unwrap_or_default();
        WorkState {
            activity: Activity::parse(&bytes),
            queue,
            delegation,
            external_progress,
        }
    }
}
