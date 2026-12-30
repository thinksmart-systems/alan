//! Live `/mnt/llm` routing, pool status, events, and active-account quota reads.

use std::time::Duration;

use serde_json::Value;

use super::Session;
use crate::model::{
    ActiveAccountQuota, PoolLiveStatus, RoutingEvent, parse_llm_events, parse_pool_status,
};

fn is_safe_llm_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && id != "."
        && id != ".."
}

impl Session {
    pub(super) async fn llm_routing(
        &self,
    ) -> (Vec<String>, Vec<PoolLiveStatus>, Vec<RoutingEvent>) {
        let mut summary = Vec::new();
        let mut pool_statuses = Vec::new();
        for (dir, label) in [
            ("/mnt/llm/accounts", "accounts"),
            ("/mnt/llm/pools", "pools"),
        ] {
            let Ok(entries) = self.shell.ls(dir).await else {
                continue;
            };
            let names: Vec<String> = entries
                .into_iter()
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty())
                .take(8)
                .collect();
            if label == "pools" {
                for pool in &names {
                    if let Ok(bytes) = self
                        .shell
                        .cat(&format!("/mnt/llm/pools/{pool}/status"))
                        .await
                        && let Some(status) = parse_pool_status(&bytes)
                    {
                        pool_statuses.push(status);
                    }
                }
            }
            if !names.is_empty() {
                summary.push(format!("{label}: {}", names.join(", ")));
            }
        }
        let llm_events = match self.shell.stat("/mnt/llm/events").await {
            Ok(stat) if stat.length > 0 => {
                let start = stat.length.saturating_sub(16 * 1024);
                let len = stat.length - start;
                self.shell
                    .read_range_bounded(
                        "/mnt/llm/events",
                        start,
                        Some(len),
                        len,
                        Duration::from_secs(1),
                    )
                    .await
                    .map(|bytes| parse_llm_events(&bytes, 8))
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };
        (summary, pool_statuses, llm_events)
    }

    pub(super) async fn read_active_account_quota(
        &self,
        account_id: &str,
        pool: Option<String>,
    ) -> Option<ActiveAccountQuota> {
        if !is_safe_llm_id(account_id) {
            return None;
        }
        let quota_path = format!("/mnt/llm/accounts/{account_id}/quota");
        let quota_bytes = self.shell.cat(&quota_path).await.ok()?;
        let quota: Value = serde_json::from_slice(&quota_bytes).ok()?;
        let cooldown = self
            .shell
            .cat(&format!("/mnt/llm/accounts/{account_id}/cooldown"))
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .filter(|v| !v.is_null());
        Some(ActiveAccountQuota {
            account_id: account_id.to_string(),
            pool,
            quota,
            cooldown,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use alan_agent_protocol::{ReasoningControls, UiModelBinding, UiModelControlSource};
    use alan_ap::{Fid, FileKind, FileServer, reference::MemFs};
    use alan_shell::Shell;
    use serde_json::json;

    use super::*;
    use crate::model::{Activity, resolve_active_account};

    #[tokio::test]
    async fn reads_live_active_account_and_pool_candidate_quota_from_mnt_llm() {
        let fs = Arc::new(MemFs::writable());
        let entries = [
            (Fid::ROOT, Fid::new(201), "mnt", FileKind::Dir),
            (Fid::new(201), Fid::new(202), "llm", FileKind::Dir),
            (Fid::new(202), Fid::new(203), "accounts", FileKind::Dir),
            (
                Fid::new(203),
                Fid::new(204),
                "openrouter-main",
                FileKind::Dir,
            ),
            (Fid::new(204), Fid::new(205), "quota", FileKind::File),
            (Fid::new(204), Fid::new(206), "cooldown", FileKind::File),
            (Fid::new(202), Fid::new(207), "pools", FileKind::Dir),
            (Fid::new(207), Fid::new(208), "coding", FileKind::Dir),
            (Fid::new(208), Fid::new(209), "status", FileKind::File),
        ];
        for (base, id, name, kind) in entries {
            fs.create(base, id, name, kind).await.unwrap();
        }
        for (_, fid, _, _) in entries {
            fs.clunk(fid).await.unwrap();
        }

        let session = Session {
            shell: Shell::new(alan_ap::InProcessTransport::new(fs)),
            boot_id: "boot-1".into(),
            runtime_dir: PathBuf::new(),
        };

        let quota_json = json!({
            "preset": "openrouter",
            "captured_at_unix": 1_767_080_000,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 42.5, "currency": "USD" },
            "windows": []
        });
        session
            .shell
            .write(
                "/mnt/llm/accounts/openrouter-main/quota",
                &serde_json::to_vec(&quota_json).unwrap(),
            )
            .await
            .unwrap();
        session
            .shell
            .write(
                "/mnt/llm/pools/coding/status",
                &serde_json::to_vec(&json!({
                    "version": 1,
                    "pool": "coding",
                    "strategy": "ordered",
                    "pin": null,
                    "sticky": "openrouter-main",
                    "order": [{"account": "openrouter-main", "model": "claude-sonnet-4"}],
                    "candidates": [{"account": "openrouter-main", "model": "claude-sonnet-4", "cooling": false}]
                }))
                .unwrap(),
            )
            .await
            .unwrap();

        let (_summary, pools, _events) = session.llm_routing().await;
        assert_eq!(pools.len(), 1);
        assert_eq!(pools[0].sticky.as_deref(), Some("openrouter-main"));

        let pool_binding = UiModelBinding {
            provider: "pool".into(),
            profile: "coding".into(),
            model: String::new(),
            reasoning: ReasoningControls::default(),
            control_source: UiModelControlSource::AgentConfig,
        };
        let (acc_id, pool_name) =
            resolve_active_account(Activity::Idle, None, Some(&pool_binding), None, &pools)
                .expect("resolved pool candidate");
        assert_eq!(acc_id, "openrouter-main");
        assert_eq!(pool_name.as_deref(), Some("coding"));

        let live = session
            .read_active_account_quota(&acc_id, pool_name)
            .await
            .expect("live quota");
        assert_eq!(live.account_id, "openrouter-main");
        assert_eq!(live.pool.as_deref(), Some("coding"));
        assert_eq!(live.quota["balance"]["amount"], 42.5);

        // Path traversal account IDs are rejected fail-closed.
        assert!(
            session
                .read_active_account_quota("../escape", None)
                .await
                .is_none()
        );

        // Pool candidate priority follows eligible routing order (`primary_account`)
        // over cooling/disabled pin or sticky metadata; falls back to affinity only
        // when `order` is empty.
        let mut p = pools[0].clone();
        p.pin = Some("cooling-pin".into());
        p.sticky = Some("cooling-sticky".into());
        p.primary_account = Some("first-eligible".into());
        assert_eq!(
            resolve_active_account(
                Activity::Idle,
                None,
                Some(&pool_binding),
                None,
                &[p.clone()]
            ),
            Some(("first-eligible".into(), Some("coding".into())))
        );
        p.primary_account = None;
        assert_eq!(
            resolve_active_account(
                Activity::Idle,
                None,
                Some(&pool_binding),
                None,
                &[p.clone()]
            ),
            Some(("cooling-pin".into(), Some("coding".into())))
        );
        p.pin = None;
        assert_eq!(
            resolve_active_account(Activity::Idle, None, Some(&pool_binding), None, &[p]),
            Some(("cooling-sticky".into(), Some("coding".into())))
        );
    }
}
