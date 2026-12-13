//! Workstream names are local to a project. The live registry in a bound
//! Host takes precedence over cached actions and Process arguments.
use super::streams::{
    WorkstreamEntryDto, WorkstreamLease, WorkstreamOverviewDto, WorkstreamStatusKind,
};
use alan_ap::ErrorCode;
use alan_shell::Shell;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct Catalog {
    version: u32,
    boot_id: String,
    root_pid: Option<u64>,
    project_key: String,
    active: Vec<Child>,
    streams: Vec<WorkstreamEntryDto>,
    leases: BTreeMap<String, WorkstreamLease>,
}
#[derive(Deserialize)]
struct Child {
    root_pid: u64,
    child_pid: u64,
    child_run_id: String,
    running: Option<bool>,
    stream_name: Option<String>,
}

/// None means this Host does not expose a work catalog. A refused read,
/// stale Root or ambiguous live name never permits a fallback to cached PIDs.
pub async fn live_workstream_pids(
    shell: &Shell,
    expected_project: Option<&str>,
) -> Result<Option<BTreeMap<String, u64>>> {
    Ok(read_catalog(shell, expected_project)
        .await?
        .map(|(_, owners)| owners))
}

async fn read_catalog(
    shell: &Shell,
    expected_project: Option<&str>,
) -> Result<Option<(Catalog, BTreeMap<String, u64>)>> {
    let bytes = match shell.cat("/mnt/work/catalog").await {
        Ok(bytes) => bytes,
        Err(ErrorCode::NotFound) => return Ok(None),
        Err(e) => anyhow::bail!("Workstream catalog unavailable: {e}"),
    };
    let mut cat: Catalog = serde_json::from_slice(&bytes).context("Invalid Workstream catalog")?;
    ensure!(
        cat.version == 1
            && !cat.project_key.trim().is_empty()
            && expected_project.is_none_or(|key| key == cat.project_key),
        "Workstream project changed"
    );
    let boot = shell
        .cat("/proc/host/boot_id")
        .await
        .map_err(|e| anyhow::anyhow!("Host identity unavailable: {e}"))?;
    ensure!(
        !cat.boot_id.trim().is_empty() && std::str::from_utf8(&boot)?.trim() == cat.boot_id,
        "Workstream Host changed"
    );
    let root = super::tail::current_root_agent_pid(shell)
        .await?
        .context("Root unavailable")?;
    ensure!(cat.root_pid == Some(root), "Workstream Root changed");

    // A single Process must not be reachable under two dispatch identities.
    let mut seen = BTreeSet::new();
    let duplicates: BTreeSet<_> = cat
        .active
        .iter()
        .filter_map(|c| (!seen.insert(c.child_pid)).then_some(c.child_pid))
        .collect();
    let mut names = BTreeSet::new();
    let mut map = BTreeMap::new();
    for child in std::mem::take(&mut cat.active) {
        let Some(name) = child.stream_name.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if child.root_pid != root {
            continue;
        }
        if !names.insert(name.clone()) {
            map.remove(&name);
            continue;
        }
        if child.running == Some(true)
            && child.child_pid > 0
            && child.child_pid != root
            && !child.child_run_id.trim().is_empty()
            && !duplicates.contains(&child.child_pid)
            && shell
                .cat(&format!("/proc/{}/parent", child.child_pid))
                .await
                .ok()
                .and_then(|b| std::str::from_utf8(&b).ok()?.trim().parse::<u64>().ok())
                == Some(root)
        {
            map.insert(name, child.child_pid);
        }
    }
    Ok(Some((cat, map)))
}

#[derive(Deserialize)]
struct Unread {
    project_key: String,
    boot_id: String,
    count: usize,
}

pub(super) async fn overview(
    shell: &Shell,
    expected_project: Option<&str>,
) -> Result<Option<WorkstreamOverviewDto>> {
    let Some((cat, owners)) = read_catalog(shell, expected_project).await? else {
        return Ok(None);
    };
    let bytes = shell
        .cat("/mnt/work/unread")
        .await
        .map_err(|e| anyhow::anyhow!("Inbox unavailable: {e}"))?;
    let unread: Unread = serde_json::from_slice(&bytes).context("Invalid unread count")?;
    ensure!(
        unread.project_key == cat.project_key && unread.boot_id == cat.boot_id,
        "Inbox identity changed"
    );
    let mut result = WorkstreamOverviewDto {
        project_key: Some(cat.project_key),
        leases: cat.leases,
        streams: cat.streams,
        read_only: true,
        ..Default::default()
    };
    result.counts.unread_inbox = unread.count;
    let mut names = BTreeSet::new();
    for entry in &mut result.streams {
        ensure!(
            !entry.name.trim().is_empty() && names.insert(entry.name.clone()),
            "Invalid Workstream name"
        );
        entry.child_pid = owners.get(&entry.name).copied();
        match entry.state {
            WorkstreamStatusKind::Running => result.counts.running += 1,
            WorkstreamStatusKind::Idle => result.counts.idle += 1,
            WorkstreamStatusKind::Archived => result.counts.archived += 1,
            WorkstreamStatusKind::PausedError => result.counts.paused_error += 1,
        }
    }
    result.streams.sort_by_key(|s| {
        (
            s.child_pid.is_none(),
            std::cmp::Reverse(s.updated_at.clone()),
        )
    });
    Ok(Some(result))
}

pub(super) async fn require_live(shell: &Shell, pid: u64) -> Result<()> {
    let status = shell
        .cat(&format!("/proc/{pid}/status"))
        .await
        .map_err(|e| anyhow::anyhow!("Agent /agent/{pid} unavailable: {e}"))?;
    ensure!(
        pid > 0
            && std::str::from_utf8(&status)?.trim() == "running"
            && shell.ls(&format!("/agent/{pid}")).await.is_ok(),
        "Agent /agent/{pid} is no longer live"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    fn session(cat: serde_json::Value) -> Shell {
        let fs = alan_ap::reference::MemFs::with_read_only_tree([
            ("mnt/work/catalog".into(), cat.to_string().into_bytes()),
            (
                "mnt/work/unread".into(),
                br#"{"project_key":"p","boot_id":"b","count":2}"#.to_vec(),
            ),
            ("proc/host/boot_id".into(), b"b\n".to_vec()),
            (
                "mnt/service-manager/units/root-agent/pid".into(),
                b"8\n".to_vec(),
            ),
            ("agent/9/machine/tape".into(), vec![]),
            ("agent/10/machine/tape".into(), vec![]),
            ("proc/9/parent".into(), b"8\n".to_vec()),
            ("proc/11/parent".into(), b"7\n".to_vec()),
            ("proc/9/status".into(), b"running".to_vec()),
            ("proc/10/status".into(), b"exited".to_vec()),
        ]);
        Shell::new(alan_ap::InProcessTransport::new(Arc::new(fs)))
    }
    #[tokio::test]
    async fn attached_overview_never_promotes_a_ledger_pid_or_lease_to_a_live_target() {
        let mut cat = json!({"version":1,"boot_id":"b","root_pid":8,"project_key":"p",
        "active":[{"root_pid":8,"stream_name":"review","child_run_id":"run","child_pid":9,"running":true}],
        "streams":[{"name":"scheduled","persistence":"persistent","state":"running","child_pid":11,"scope":"test"},
                   {"name":"review","persistence":"persistent","state":"idle","scope":"test"}],
        "leases":{"scheduled":{"state":"held","holder_hint":"cron"}}});
        let o = overview(&session(cat.clone()), Some("p"))
            .await
            .unwrap()
            .unwrap();
        assert!(o.read_only && o.unread_inbox.is_empty());
        assert_eq!(
            (o.counts.running, o.counts.idle, o.counts.unread_inbox),
            (1, 1, 2)
        );
        assert_eq!(o.streams[0].child_pid, Some(9));
        assert_eq!(o.streams[1].child_pid, None);
        assert_eq!(o.leases["scheduled"].suffix(), " · lease held (Cron)");
        cat["project_key"] = json!("q");
        assert!(overview(&session(cat), None).await.is_err());
    }
    #[tokio::test]
    async fn workstream_focus_requires_current_boot_project_root_and_live_child() {
        let child = json!({"root_pid":8,"stream_name":"review","child_run_id":"run","child_pid":9,"running":true});
        let mut cat = json!({"version":1,"boot_id":"b","root_pid":8,"project_key":"p","active":[child],"leases":{},"streams":[]});
        let shell = session(cat.clone());
        assert!(live_workstream_pids(&shell, Some("q")).await.is_err());
        assert_eq!(
            live_workstream_pids(&shell, Some("p"))
                .await
                .unwrap()
                .unwrap()
                .get("review"),
            Some(&9)
        );
        require_live(&shell, 9).await.unwrap();
        assert!(require_live(&shell, 10).await.is_err());
        for (key, value) in [
            ("boot_id", json!("a")),
            ("root_pid", json!(7)),
            ("version", json!(2)),
        ] {
            let mut stale = cat.clone();
            stale[key] = value;
            assert!(live_workstream_pids(&session(stale), None).await.is_err());
        }
        let mut alias = child.clone();
        alias["stream_name"] = json!("alias");
        let mut wrong_parent = child.clone();
        wrong_parent["child_pid"] = json!(11);
        let mut absent_parent = child.clone();
        absent_parent["child_pid"] = json!(12);
        for active in [
            json!([wrong_parent]),
            json!([absent_parent]),
            json!([child, alias]),
            json!([child, child]),
            json!([child, child, child]),
            json!([]),
        ] {
            cat["active"] = active;
            assert!(
                live_workstream_pids(&session(cat.clone()), None)
                    .await
                    .unwrap()
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
