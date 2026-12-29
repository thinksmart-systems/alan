//! The shelf is a projection of the same observations as Monitor. A change
//! in ordinary progress never opens a panel or promotes a new message.
use crate::{
    activity::fresh,
    desktop::agents_monitor::{AgentEntry, AgentState, project_agents},
    state::{Instance, Store},
};

#[derive(Clone, PartialEq)]
pub(super) struct Row {
    pub agent: AgentEntry,
    pub alert: Option<&'static str>,
}

fn alert(i: &Instance, agent: &AgentEntry) -> Option<&'static str> {
    let snap = &i.snap;
    let current = agent.agent_path == snap.agent;
    let (complete, observation) = if current {
        (
            snap.requests_complete && snap.census_complete && fresh(snap.peers_observed),
            snap.continuity.as_ref(),
        )
    } else if let Some(p) = snap.siblings().find(|p| p.path == agent.agent_path) {
        let reviewable = p
            .requests
            .iter()
            .all(|r| r.review.as_ref().is_some_and(|t| !t.is_empty()));
        (p.requests_complete && reviewable, p.continuity.as_ref())
    } else {
        return Some("Status unavailable");
    };
    let (sources, covered) = observation
        .map(|o| o.verification_sources(crate::worker::HEARTBEAT * 3))
        .unwrap_or_default();
    if !sources.is_empty() {
        return Some("Outcome unconfirmed");
    }
    match agent.state {
        AgentState::WaitingPermission | AgentState::Held | AgentState::Paused => {
            Some(agent.state.label())
        }
        AgentState::Unknown => Some("Status unavailable"),
        _ if !complete || (!covered && agent.state == AgentState::Idle) => {
            Some("Status incomplete")
        }
        _ => None,
    }
}

pub(super) fn local_agents(store: Store, i: &Instance) -> Vec<Row> {
    let focused = i.agent_path();
    let mut rows: Vec<_> = project_agents(std::slice::from_ref(i))
        .into_iter()
        .filter_map(|mut agent| {
            if agent.agent_path != focused {
                agent.title = store.root_peer_label(i, &agent.agent_path)?;
            }
            let alert = if i.focused_root() {
                alert(i, &agent)
            } else if i.snap_current() && i.snap.agent == i.snap.root_agent {
                Some("Status unavailable")
            } else {
                None
            };
            Some(Row { agent, alert })
        })
        .collect();
    rows.sort_by_key(|r| r.alert.is_none());
    rows
}

pub(super) fn summary(rows: &[Row]) -> Option<String> {
    let mut alerts = rows.iter().filter_map(|row| row.alert);
    if let Some(first) = alerts.next() {
        return Some(match alerts.count() {
            0 => first.to_owned(),
            n => format!("{} to check", n + 1),
        });
    }
    let running = rows
        .iter()
        .filter(|r| r.agent.state == AgentState::Running)
        .count();
    (running > 0).then(|| format!("{running} running"))
}

#[test]
fn root_summarizes_exceptions_once_and_retires_them_only_with_evidence() {
    use crate::model::{Activity, ProcessNode};
    use alan_agent_protocol::continuity::Observation;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    let observation = |pid, uncertain| {
        let data = serde_json::json!({
            "version":1, "runtime":{"boot_id":"boot", "pid":pid, "backend":"local", "recovered":false,
                "effects":{"revision":1,"count":0,"operations":[]}},
            "observed_at":SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs(),
            "completed":0,"failed":0,"unresolved":0,"uncertain":uncertain,"pending":[],"has_work":false
        });
        Observation::parse(
            data.to_string().as_bytes(),
            "boot",
            &format!("/agent/{pid}"),
        )
    };
    let (mut h, store) =
        nsh_ui_sdk::AgentCoreHarness::mount_with(|| (nsh_core::prelude::view(), Store::new()));
    h.with_agent(move |_| {
        let mut i = crate::agent_bridge::tests::mock_live_instance("boot", "/agent/1", "/agent/1");
        i.snap.root_known = true;
        i.snap.observed = Some(Instant::now());
        i.snap.peers_observed = i.snap.observed;
        i.snap.census_complete = true;
        i.snap.activity = Activity::Idle;
        i.snap.requests_complete = true;
        i.snap.continuity = observation(1, 0);
        i.snap.processes.push(ProcessNode {
            pid: 2,
            parent_pid: Some(1),
            agent_path: "/agent/2".into(),
            status: "running".into(),
            title: "Independent verification".into(),
        });
        i.snap.peers.push(crate::client::Peer {
            path: "/agent/2".into(),
            activity: Activity::Paused,
            requests_complete: true,
            continuity: observation(2, 0),
            ..Default::default()
        });
        let caption = |i: &Instance| summary(&local_agents(store, i));
        assert_eq!(caption(&i).as_deref(), Some("Paused"));
        i.snap.peers[0].activity = Activity::Idle;
        i.snap.peers[0].continuity = observation(2, 1);
        assert_eq!(caption(&i).as_deref(), Some("Outcome unconfirmed"));
        i.snap.peers[0].continuity = None;
        assert_eq!(caption(&i).as_deref(), Some("Status incomplete"));
        i.snap.peers[0].continuity = observation(2, 0);
        assert_eq!(caption(&i), None);
        i.snap.peers_observed = None;
        assert_eq!(caption(&i).as_deref(), Some("Status incomplete"));
        i.snap.root_known = false;
        assert_eq!(caption(&i).as_deref(), Some("Status unavailable"));
    });
}
