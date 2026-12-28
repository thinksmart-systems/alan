//! Compare only the declared inputs of a pinned owner goal with its existing
//! check receipt. No assertions are run and the goal service is never written.
use super::HostMountService;
use alan_kernel::Pid;
use alan_shell::Shell;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

#[derive(Clone)]
pub(super) struct GoalBinding {
    path: PathBuf,
    id: uuid::Uuid,
    revision: u64,
}

#[derive(Deserialize, PartialEq)]
struct Document {
    id: uuid::Uuid,
    revision: u64,
    grant: String,
    grant_revision: u64,
    last_check: Option<Receipt>,
}

#[derive(Deserialize, PartialEq)]
struct Receipt {
    revision: u64,
    accepted: bool,
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize, PartialEq)]
struct Artifact {
    path: String,
    sha256: Option<String>,
}

impl GoalBinding {
    pub fn from_parent(
        parent: &super::RootAgentTemplate,
        request: &alan_agent_engine::AgentExecutableRequest,
    ) -> Option<Self> {
        let goal = request.spawn.launch.goal_ref.as_ref()?;
        let id = goal.id.parse::<uuid::Uuid>().ok()?;
        let path = parent
            .process
            .goals_dir
            .as_ref()?
            .join(format!("{id}.json"));
        Some(Self {
            path,
            id,
            revision: goal.revision,
        })
    }

    async fn load(&self) -> Option<Document> {
        let path = self.path.clone();
        let doc: Document = tokio::task::spawn_blocking(move || {
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let file = options.open(path).ok()?;
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            let mut raw = Vec::new();
            file.take(131073).read_to_end(&mut raw).ok()?;
            if raw.len() > 131072 {
                return None;
            }
            serde_json::from_slice(&raw).ok()
        })
        .await
        .ok()??;
        (doc.id == self.id && doc.revision == self.revision).then_some(doc)
    }

    pub fn bind(self, agent: &alan_agentfs::AgentFs, mounts: &Arc<HostMountService>, pid: Pid) {
        let mounts = Arc::downgrade(mounts);
        agent.bind_artifacts(move || {
            let binding = self.clone();
            let weak = mounts.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(2), binding.inspect(weak, pid))
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or("unavailable")
            }
        });
    }

    async fn inspect(&self, weak: Weak<HostMountService>, pid: Pid) -> Option<&'static str> {
        let mounts = weak.upgrade()?;
        let doc = self.load().await?;
        let valid = || {
            mounts.process_holds_grant(pid, &doc.grant)
                && mounts.grant_record(&doc.grant).is_some_and(|r| {
                    r.active && r.provenance == format!("saved-grant-rev-{}", doc.grant_revision)
                })
        };
        if !valid() {
            return None;
        }
        let receipt = doc.last_check.as_ref()?;
        if receipt.revision != self.revision || !(1..=8).contains(&receipt.artifacts.len()) {
            return None;
        }
        let (_, export) = mounts.active_grant_export(&doc.grant)?;
        let tree = Shell::new(export.file_tree_for_process(pid.as_u64()));
        for artifact in &receipt.artifacts {
            let parts: Vec<_> = artifact.path.split('/').map(str::to_owned).collect();
            if artifact.path.len() > 512
                || parts.iter().any(|p| {
                    matches!(p.as_str(), "" | "." | "..") || p.chars().any(char::is_control)
                })
                || export.is_layer1_excluded(&parts)
                || export.is_layer2_redacted(&parts)
                || !valid()
            {
                return None;
            }
        }
        let verdict = compare(receipt, &tree).await?;
        (valid() && self.load().await? == doc && valid()).then_some(verdict)
    }
}

async fn compare(receipt: &Receipt, tree: &Shell) -> Option<&'static str> {
    for artifact in &receipt.artifacts {
        let path = format!("/{}", artifact.path);
        let before = tree.stat(&path).await.ok()?;
        if before.qid.kind != alan_ap::FileKind::File {
            return None;
        }
        let bytes = tree
            .read_range_bounded(&path, 0, None, 512 * 1024, Duration::from_secs(1))
            .await
            .ok()?;
        let after = tree.stat(&path).await.ok()?;
        if before.qid != after.qid
            || before.length != after.length
            || after.length != bytes.len() as u64
        {
            return None;
        }
        if &super::history_discovery::hex_prefix(&Sha256::digest(&bytes), 64)
            != artifact.sha256.as_ref()?
        {
            return Some(if receipt.accepted {
                "changed_after_pass"
            } else {
                "changed_after_fail"
            });
        }
    }
    Some(if receipt.accepted {
        "matching_pass"
    } else {
        "matching_fail"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{InProcessTransport, reference::MemFs};

    #[tokio::test]
    async fn goal_evidence_tracks_two_artifacts_across_rollback_and_repair() {
        let mut receipt = Receipt {
            revision: 2,
            accepted: true,
            artifacts: ["report", "data"]
                .map(|name| Artifact {
                    path: name.into(),
                    sha256: Some(super::super::history_discovery::hex_prefix(
                        &Sha256::digest(b"B"),
                        64,
                    )),
                })
                .into(),
        };
        let tree = |bytes: &[u8]| {
            Shell::new(InProcessTransport::new(Arc::new(
                MemFs::with_read_only_files([
                    ("report".into(), b"B".to_vec()),
                    ("data".into(), bytes.to_vec()),
                ]),
            )))
        };
        assert_eq!(compare(&receipt, &tree(b"B")).await, Some("matching_pass"));
        assert_eq!(
            compare(&receipt, &tree(b"A")).await,
            Some("changed_after_pass")
        );
        receipt.accepted = false;
        receipt.artifacts[1].sha256 = Some(super::super::history_discovery::hex_prefix(
            &Sha256::digest(b"A"),
            64,
        ));
        assert_eq!(compare(&receipt, &tree(b"A")).await, Some("matching_fail"));
        assert_eq!(
            compare(&receipt, &tree(b"B")).await,
            Some("changed_after_fail")
        );
        receipt.artifacts[1].sha256 = None;
        assert_eq!(compare(&receipt, &tree(b"B")).await, None);
    }
}
