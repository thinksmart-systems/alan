//! Coalesced, owner-pinned model/Skill reads never wait in the terminal loop.
use super::*;

pub(super) type Request = tokio::sync::watch::Sender<(u64, String)>;

#[derive(Clone, Copy)]
enum Kind {
    Model,
    Skills,
    Usage,
    Budget,
    System1,
    Routing,
    Metrics,
}

pub(super) enum Snapshot {
    Model(Option<alan_agent_protocol::UiModelSnapshot>),
    Skills(Option<alan_agent_protocol::UiSkillSnapshot>),
    Usage(Option<alan_agent_protocol::UiUsageSnapshot>),
    Budget(Option<alan_agent_protocol::UiBudgetSnapshot>),
    System1(Option<alan_agent_protocol::UiSystem1Snapshot>),
    Routing(Option<routing::RoutingSnapshot>),
    Metrics(Option<String>),
}

pub(super) struct Readers {
    pub model: Request,
    pub skills: Request,
    pub usage: Request,
    pub budget: Request,
    pub system1: Request,
    pub routing: Request,
    pub metrics: Request,
}

impl Readers {
    pub(super) fn start(
        shell: alan_shell::Shell,
        tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
        jobs: &mut tokio::task::JoinSet<()>,
    ) -> Self {
        Self {
            model: start(shell.clone(), true, tx.clone(), jobs),
            skills: start(shell.clone(), false, tx.clone(), jobs),
            usage: start_usage(shell.clone(), tx.clone(), jobs),
            budget: start_budget(shell.clone(), tx.clone(), jobs),
            system1: start_system1(shell.clone(), tx.clone(), jobs),
            routing: start_routing(shell.clone(), tx.clone(), jobs),
            metrics: start_metrics(shell, tx, jobs),
        }
    }

    pub(super) fn refresh_all(&self, app: &FileBackedApp) {
        if !app.model.owner.is_empty() {
            request(&self.model, app.model.owner.clone());
        }
        if !app.skills.owner.is_empty() {
            request(&self.skills, app.skills.owner.clone());
        }
        if !app.usage.owner.is_empty() {
            request(&self.usage, app.usage.owner.clone());
        }
        if !app.budget.owner.is_empty() {
            request(&self.budget, app.budget.owner.clone());
        }
        if !app.system1.owner.is_empty() {
            request(&self.system1, app.system1.owner.clone());
        }
        if !app.routing.owner.is_empty() {
            request(&self.routing, app.routing.owner.clone());
        }
        if !app.agent_path.is_empty() {
            request(&self.metrics, app.agent_path.clone());
        }
    }

    pub(super) fn handle_event(&self, app: &mut FileBackedApp, event: FileBackedEvent) {
        match event {
            FileBackedEvent::ModelChanged { owner } => {
                if owner == app.model.owner {
                    request(&self.model, owner.clone());
                    request(&self.routing, owner);
                }
            }
            FileBackedEvent::ModelUnavailable { owner } => {
                if owner == app.model.owner {
                    request(&self.model, String::new());
                    request(&self.routing, String::new());
                    app.model.apply(&owner, None);
                    app.apply_routing(&owner, None);
                    app.reconcile_model_chooser();
                }
            }
            FileBackedEvent::SkillsChanged { owner } => {
                if owner == app.skills.owner {
                    request(&self.skills, owner);
                }
            }
            FileBackedEvent::SkillsUnavailable { owner } => {
                if owner == app.skills.owner {
                    request(&self.skills, String::new());
                    app.apply_skills(&owner, None);
                }
            }
            FileBackedEvent::UsageChanged { owner } => {
                if owner == app.usage.owner {
                    request(&self.usage, owner.clone());
                    request(&self.metrics, owner);
                }
            }
            FileBackedEvent::UsageUnavailable { owner } => {
                if owner == app.usage.owner {
                    request(&self.usage, String::new());
                    app.usage.apply(&owner, None);
                }
            }
            FileBackedEvent::BudgetChanged { owner } => {
                if owner == app.budget.owner {
                    request(&self.budget, owner.clone());
                    request(&self.metrics, owner);
                }
            }
            FileBackedEvent::BudgetUnavailable { owner } => {
                if owner == app.budget.owner {
                    request(&self.budget, String::new());
                    app.budget.apply(&owner, None);
                    refresh_status_modal_if_open(app);
                }
            }
            FileBackedEvent::System1Changed { owner } => {
                if owner == app.system1.owner {
                    request(&self.system1, owner);
                }
            }
            FileBackedEvent::System1Unavailable { owner } => {
                if owner == app.system1.owner {
                    request(&self.system1, String::new());
                    app.system1.apply(&owner, None);
                    refresh_status_modal_if_open(app);
                }
            }
            FileBackedEvent::ObservationRead {
                revision,
                owner,
                snapshot,
            } => {
                let req = match &snapshot {
                    Snapshot::Model(_) => &self.model,
                    Snapshot::Skills(_) => &self.skills,
                    Snapshot::Usage(_) => &self.usage,
                    Snapshot::Budget(_) => &self.budget,
                    Snapshot::System1(_) => &self.system1,
                    Snapshot::Routing(_) => &self.routing,
                    Snapshot::Metrics(_) => &self.metrics,
                };
                apply(app, req, revision, &owner, snapshot);
            }
            _ => {}
        }
    }
}

fn refresh_status_modal_if_open(app: &mut FileBackedApp) {
    if app.modal.active && app.modal.mode == app::action_modal::ModalMode::Status {
        app.modal.rows = status_panel::build_rows(app);
    }
}

pub(super) fn start(
    shell: alan_shell::Shell,
    model: bool,
    tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
    jobs: &mut tokio::task::JoinSet<()>,
) -> Request {
    start_kind(
        shell,
        if model { Kind::Model } else { Kind::Skills },
        tx,
        jobs,
    )
}

pub(super) fn start_usage(
    shell: alan_shell::Shell,
    tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
    jobs: &mut tokio::task::JoinSet<()>,
) -> Request {
    start_kind(shell, Kind::Usage, tx, jobs)
}

pub(super) fn start_budget(
    shell: alan_shell::Shell,
    tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
    jobs: &mut tokio::task::JoinSet<()>,
) -> Request {
    start_kind(shell, Kind::Budget, tx, jobs)
}

pub(super) fn start_system1(
    shell: alan_shell::Shell,
    tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
    jobs: &mut tokio::task::JoinSet<()>,
) -> Request {
    start_kind(shell, Kind::System1, tx, jobs)
}

pub(super) fn start_routing(
    shell: alan_shell::Shell,
    tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
    jobs: &mut tokio::task::JoinSet<()>,
) -> Request {
    start_kind(shell, Kind::Routing, tx, jobs)
}

fn start_metrics(
    shell: alan_shell::Shell,
    tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
    jobs: &mut tokio::task::JoinSet<()>,
) -> Request {
    let req = start_kind(shell.clone(), Kind::Metrics, tx, jobs);
    let watcher_req = req.clone();
    jobs.spawn(async move {
        'reopen: loop {
            if watcher_req.is_closed() {
                break;
            }
            let Ok(mut stream) = shell.tail_from("/mnt/metrics/events", 0).await else {
                break;
            };
            request(&watcher_req, "/mnt/metrics".into());
            loop {
                let read_result = tokio::select! {
                    biased;
                    _ = watcher_req.closed() => {
                        let _ = stream.close().await;
                        break 'reopen;
                    }
                    res = stream.read(65_536) => res,
                };
                match read_result {
                    Ok(bytes) if bytes.is_empty() => {
                        let _ = stream.close().await;
                        break 'reopen;
                    }
                    Ok(bytes) => {
                        if watcher_req.is_closed() {
                            let _ = stream.close().await;
                            break 'reopen;
                        }
                        request(&watcher_req, "/mnt/metrics".into());
                        if bytes.split(|b| *b == b'\n').any(|line| {
                            serde_json::from_slice::<serde_json::Value>(line)
                                .ok()
                                .is_some_and(|v| v["reopen"].as_bool() == Some(true))
                        }) {
                            let _ = stream.close().await;
                            continue 'reopen;
                        }
                    }
                    Err(alan_ap::ErrorCode::NotFound) => {
                        let _ = stream.close().await;
                        continue 'reopen;
                    }
                    Err(_) => {
                        let _ = stream.close().await;
                        break 'reopen;
                    }
                }
            }
        }
    });
    req
}

fn start_kind(
    shell: alan_shell::Shell,
    kind: Kind,
    tx: tokio::sync::mpsc::Sender<FileBackedEvent>,
    jobs: &mut tokio::task::JoinSet<()>,
) -> Request {
    let (request, mut rx) = tokio::sync::watch::channel((0, String::new()));
    jobs.spawn(async move {
        while rx.changed().await.is_ok() {
            let (revision, owner) = rx.borrow_and_update().clone();
            if owner.is_empty() {
                continue;
            }
            let snapshot = match kind {
                Kind::Model => Snapshot::Model(model::read_model(&shell, &owner).await),
                Kind::Skills => Snapshot::Skills(skills::read_skills(&shell, &owner).await),
                Kind::Usage => Snapshot::Usage(usage::read_usage(&shell, &owner).await),
                Kind::Budget => Snapshot::Budget(budget::read_budget(&shell, &owner).await),
                Kind::System1 => Snapshot::System1(system1::read_system1(&shell, &owner).await),
                Kind::Routing => Snapshot::Routing(routing::read_routing(&shell, &owner).await),
                Kind::Metrics => Snapshot::Metrics(read_metrics_summary(&shell).await),
            };
            if tx
                .send(FileBackedEvent::ObservationRead {
                    revision,
                    owner,
                    snapshot,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    });
    request
}

pub(super) fn request(sender: &Request, owner: String) {
    sender.send_modify(|(revision, requested)| {
        *revision += 1;
        *requested = owner;
    });
}

pub(super) fn apply(
    app: &mut FileBackedApp,
    request: &Request,
    revision: u64,
    owner: &str,
    snapshot: Snapshot,
) {
    if request.borrow().0 != revision {
        return;
    }
    match snapshot {
        Snapshot::Model(snapshot) if app.model.owner == owner => {
            app.model.apply(owner, snapshot);
            app.reconcile_model_chooser();
            app.refresh_welcome_header();
        }
        Snapshot::Skills(snapshot) if app.skills.owner == owner => {
            app.apply_skills(owner, snapshot)
        }
        Snapshot::Usage(snapshot) if app.usage.owner == owner => app.usage.apply(owner, snapshot),
        Snapshot::Budget(snapshot) if app.budget.owner == owner => {
            app.budget.apply(owner, snapshot);
            refresh_status_modal_if_open(app);
        }
        Snapshot::System1(snapshot) if app.system1.owner == owner => {
            app.system1.apply(owner, snapshot);
            refresh_status_modal_if_open(app);
        }
        Snapshot::Routing(snapshot) if app.routing.owner == owner => {
            app.apply_routing(owner, snapshot);
            refresh_status_modal_if_open(app);
        }
        Snapshot::Metrics(summary) => {
            app.metrics_summary = summary;
        }
        _ => {}
    }
}

async fn read_metrics_summary(shell: &alan_shell::Shell) -> Option<String> {
    let bytes = shell.cat("/mnt/metrics/summary.json").await.ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let active = value["active_workstreams"].as_u64().unwrap_or(0);
    let idle = value["idle_workstreams"].as_u64().unwrap_or(0);
    let tokens = match value["total_tokens"].as_u64() {
        Some(total) => format!("{total} tok"),
        None => "tokens partial".to_string(),
    };
    let partial = if value["partial"].as_bool() == Some(true) {
        " · partial"
    } else {
        ""
    };
    Some(format!(
        "{tokens} · {active} active / {idle} idle workstreams{partial}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn held_old_walk_times_out_then_latest_owner_reads_without_gate_release() {
        let (shell, root, namespace, pid) = stdio_tests::live_root_agent().await;
        let fault = Arc::new(stdio_tests::FaultingFileServer::new(root));
        namespace.replace_mount(
            "/agent",
            InProcessTransport::new(fault.clone()),
            alan_kernel::Access::ReadWrite,
        );
        let (reached, release) = fault.pause_next_walk_with_suffix("/machine/ui/models");
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let mut jobs = tokio::task::JoinSet::new();
        let request = start(shell, true, tx, &mut jobs);
        let owner = format!("/agent/{pid}");
        let result = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            request.send_replace((1, "/agent/root".into()));
            reached.await.map_err(|_| "old walk did not reach gate")?;
            super::request(&request, owner.clone());
            loop {
                let event = rx.recv().await.ok_or("observation worker ended")?;
                if let FileBackedEvent::ObservationRead {
                    revision: 2,
                    owner: actual,
                    snapshot,
                } = event
                {
                    return Ok::<_, &str>((actual, matches!(snapshot, Snapshot::Model(Some(_)))));
                }
            }
        })
        .await;
        // No assertions run until both normal and failed phases have awaited cleanup.
        drop(request);
        if result.is_err() {
            jobs.abort_all();
        }
        let cleanup = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while jobs.join_next().await.is_some() {}
        })
        .await;
        if cleanup.is_err() {
            jobs.abort_all();
            while jobs.join_next().await.is_some() {}
        }
        let (actual, readable) = result
            .expect("latest owner cannot be starved by held old walk")
            .expect("observation completed");
        cleanup.expect("worker cleanup bounded");
        assert_eq!(actual, owner);
        assert!(readable, "latest owner actually read");
        assert!(
            release.send(()).is_err(),
            "old walk cancelled without releasing gate"
        );
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while fault
                .open_paths()
                .iter()
                .any(|p| p.ends_with("/machine/ui/models"))
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("read and backing walk fid cleanup");
    }
}
