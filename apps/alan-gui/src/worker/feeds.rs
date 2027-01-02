//! One stream subscription per open process per Host, independent of keyboard focus.
use super::*;
use tokio::sync::watch;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Route {
    pub epoch: Option<u64>,
    pub ticket: Option<u64>,
}

pub(super) async fn start_project(
    session: &Session,
    agent: &str,
    mut request: Box<crate::client::ProjectStart>,
    updates: &mpsc::UnboundedSender<Update>,
    observers: &mut tokio::task::JoinSet<()>,
) -> Update {
    if session.root_agent().await.as_deref().ok() != Some(agent) {
        return Update::Receipt {
            key: request.boot_id,
            message: "Root changed. Review the destination again.".into(),
            ok: false,
        };
    }
    match request.launch(session).await {
        Ok(target) => {
            // A new Process has no earlier submissions. Catch even a completion
            // that arrived before the Host returned the launch receipt.
            let key = request.boot_id.clone();
            request.goal.clear();
            let saved =
                crate::submissions::recovery::remember_dispatch(session, &target, &request).await;
            let update = Update::ProjectStarted(request, target.clone(), saved);
            if let Ok(tail) = session
                .shell
                .tail_from(&format!("{target}/machine/ui/events"), 0)
                .await
            {
                watch_receipt(
                    &key,
                    &update,
                    Some((target, tail, false)),
                    None,
                    updates,
                    observers,
                );
            }
            update
        }
        Err(e) => Update::Receipt {
            key: request.boot_id,
            message: format!("Start unconfirmed · {e:#} · Check running Agents before retrying"),
            ok: false,
        },
    }
}

pub(super) fn watch_receipt(
    key: &str,
    update: &Update,
    observer: Option<(String, alan_shell::Tail, bool)>,
    steer: Option<String>,
    updates: &mpsc::UnboundedSender<Update>,
    observers: &mut tokio::task::JoinSet<()>,
) {
    let Some((agent, tail, partial)) = observer else {
        return;
    };
    let id = match update {
        Update::ProjectStarted(r, target, _) if target == &agent => r.submission_id.clone(),
        Update::Answered {
            agent: target,
            submission,
            ..
        } if target == &agent => submission.clone(),
        Update::InputWritten { write, .. } if write.agent == agent => write.id.clone(),
        _ => return,
    };
    let tx = updates.clone();
    let key = key.to_owned();
    observers.spawn(async move {
        if let Some((status, missed)) =
            crate::submissions::wait_for_receipt(tail, &id, partial).await
        {
            let _ = tx.send(Update::InputEnded {
                key,
                agent,
                id,
                status,
                missed_steer: steer.filter(|_| missed),
            });
        }
    });
}

type Observation = Option<(u64, Result<Snapshot, String>)>;

struct Stream {
    selected: watch::Receiver<Observation>,
    dirty: std::sync::Arc<Notify>,
    route: watch::Sender<Route>,
    _guard: AbortOnDrop,
}

#[derive(Default)]
pub(super) struct Feeds {
    census: Option<(watch::Sender<u64>, AbortOnDrop)>,
    open: HashMap<String, u64>,
    streams: HashMap<String, Stream>,
    pub dirty: std::sync::Arc<Notify>,
}

impl Feeds {
    pub(super) fn selected(&self, agent: &str) -> watch::Receiver<Observation> {
        self.streams[agent].selected.clone()
    }

    pub(super) fn refresh(&self, agent: &str) {
        self.streams[agent].dirty.notify_one();
    }

    pub(super) fn select(
        &mut self,
        session: &Session,
        agent: &str,
        epoch: u64,
        updates: &mpsc::UnboundedSender<Update>,
        open: Option<Vec<(String, u64)>>,
    ) {
        // Selection updates the delivery epoch, never the membership of a scan.
        let (current, _) = self.census.get_or_insert_with(|| {
            let (tx, rx) = watch::channel(epoch);
            let task = tokio::spawn(census(session.clone(), rx, updates.clone()));
            (tx, AbortOnDrop(vec![task]))
        });
        current.send_if_modified(|e| std::mem::replace(e, epoch) != epoch);
        if let Some(open) = open {
            self.open = open
                .into_iter()
                .filter(|(path, _)| {
                    path.strip_prefix("/agent/")
                        .is_some_and(|p| p.parse::<u64>().is_ok())
                })
                .collect();
        }
        self.streams
            .retain(|path, _| path == agent || self.open.contains_key(path));
        for path in std::iter::once(agent)
            .chain(self.open.keys().map(String::as_str).filter(|p| *p != agent))
        {
            let route = Route {
                epoch: (path == agent).then_some(epoch),
                ticket: self.open.get(path).copied(),
            };
            if let Some(entry) = self.streams.get(path) {
                entry.route.send_if_modified(|old| {
                    if *old == route {
                        false
                    } else {
                        *old = route;
                        true
                    }
                });
            } else {
                self.streams
                    .insert(path.into(), start(session, path, route, updates));
            }
        }
    }
}

async fn census(
    session: Session,
    epoch: watch::Receiver<u64>,
    updates: mpsc::UnboundedSender<Update>,
) {
    loop {
        let start = std::time::Instant::now();
        let (peers, complete) = session.process_details().await.unwrap_or_default();
        if updates
            .send(Update::Peers {
                key: session.boot_id.clone(),
                epoch: *epoch.borrow(),
                peers,
                observed: complete.then_some(start),
            })
            .is_err()
        {
            break;
        }
        tokio::time::sleep(HEARTBEAT).await;
    }
}

fn start(
    session: &Session,
    agent: &str,
    route: Route,
    updates: &mpsc::UnboundedSender<Update>,
) -> Stream {
    let (tx, rx) = watch::channel(route);
    let dirty = std::sync::Arc::new(Notify::new());
    let mut tasks = Vec::new();
    for stream in ["events", "requests/events", "actions/events"] {
        tasks.push(tokio::spawn(hint_tail(
            session.clone(),
            format!("{agent}/{stream}"),
            dirty.clone(),
        )));
    }
    tasks.push(tokio::spawn(output_tail(
        session.clone(),
        agent.into(),
        rx.clone(),
        session.boot_id.clone(),
        updates.clone(),
    )));
    let (selected_tx, selected) = watch::channel(None);
    tasks.push(tokio::spawn(observe(
        session.clone(),
        agent.into(),
        rx,
        dirty.clone(),
        selected_tx,
        updates.clone(),
    )));
    Stream {
        selected,
        dirty,
        route: tx,
        _guard: AbortOnDrop(tasks),
    }
}

async fn observe(
    session: Session,
    agent: String,
    mut route: watch::Receiver<Route>,
    dirty: std::sync::Arc<Notify>,
    selected: watch::Sender<Observation>,
    updates: mpsc::UnboundedSender<Update>,
) {
    // The cursor, invalidations, heartbeat and file reads all outlive selection.
    // A freshly selected writer waits for its own epoch. It never executes on
    // a cached tile frame or waits for a debounce intended for file events.
    let mut cursor = None;
    let mut rollback = None;
    loop {
        let before = *route.borrow_and_update();
        let start = std::time::Instant::now();
        let result = match session.snapshot(&agent).await {
            Ok(mut snap) => {
                rollback = rollback_hint(&session, &agent, &mut cursor)
                    .await
                    .or(rollback);
                snap.rollback_event = rollback;
                snap.observed = Some(start);
                Ok(snap)
            }
            Err(e) => Err(format!("{e:#}")),
        };
        let now = *route.borrow();
        if let Some(epoch) = before.epoch
            && now.epoch == Some(epoch)
        {
            if selected.send(Some((epoch, result))).is_err() {
                break;
            }
        } else if let Some(ticket) = before.ticket
            && now.ticket == Some(ticket)
            && let Ok(snap) = result
            && updates
                .send(Update::TileSnapshot {
                    key: session.boot_id.clone(),
                    ticket,
                    snap: Box::new(snap),
                })
                .is_err()
        {
            break;
        }
        loop {
            tokio::select! {
                _=dirty.notified()=>{tokio::time::sleep(COALESCE).await;break;},
                _=tokio::time::sleep(HEARTBEAT)=>break,
                changed=route.changed()=>{
                    if changed.is_err(){return;}
                    let next=*route.borrow_and_update();
                    if next.epoch.is_some() || next.ticket!=before.ticket {break;}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn project_start_watches_only_the_launched_process() {
        let session = super::super::tests::fixture_session(true).await;
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut observers = tokio::task::JoinSet::new();
        let request = crate::client::ProjectStart {
            boot_id: "b".into(),
            project_key: "p".into(),
            directory: "/project".into(),
            device: 1,
            inode: 2,
            submission_id: "input".into(),
            goal: String::new(),
            access: None,
            saved_grant_id: None,
            saved_grant_revision: None,
            interrupted: None,
        };
        let update = Update::ProjectStarted(Box::new(request), "/agent/7".into(), true);
        for (agent, count) in [("/agent/8", 0), ("/agent/7", 1)] {
            let tail = session.shell.tail("/agent/7/machine/tape").await.unwrap();
            watch_receipt(
                "b",
                &update,
                Some((agent.into(), tail, false)),
                None,
                &tx,
                &mut observers,
            );
            assert_eq!(observers.len(), count);
        }
    }

    #[tokio::test]
    async fn rotating_focus_reuses_both_subscriptions_until_the_last_view_closes() {
        let session = super::super::tests::fixture_session(true).await;
        let sh = &session.shell;
        sh.write("/mnt/service-manager/units/root-agent/pid", b"7")
            .await
            .unwrap();
        sh.write(
            "/agent/7/machine/tape",
            br#"{"kind":"message","role":"user","content":"offscreen"}"#,
        )
        .await
        .unwrap();
        let mut feeds = Feeds::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let root = "/agent/7";
        let child = "/agent/8";
        feeds.select(
            &session,
            root,
            1,
            &tx,
            Some(vec![(root.into(), 2), (child.into(), 3), (root.into(), 2)]),
        );
        let scan = feeds.census.as_ref().unwrap().1.0[0].id();
        let channel = feeds.streams[root].route.clone();
        let other = feeds.streams[child].route.clone();
        let reader = feeds.selected(root);
        let child_reader = feeds.selected(child);
        for epoch in 2..=20 {
            feeds.select(
                &session,
                if epoch % 2 == 0 { child } else { root },
                epoch,
                &tx,
                None,
            );
            assert_eq!(feeds.streams.len(), 2);
            assert!(reader.same_channel(&feeds.selected(root)));
            assert!(child_reader.same_channel(&feeds.selected(child)));
            assert_eq!(scan, feeds.census.as_ref().unwrap().1.0[0].id());
            assert!(channel.same_channel(&feeds.streams[root].route));
            assert!(other.same_channel(&feeds.streams[child].route));
        }
        let found = async {
            while let Some(item) = rx.recv().await {
                if let Update::TileSnapshot {
                    key,
                    ticket: 2,
                    snap,
                } = item
                {
                    assert_eq!(key, "first");
                    assert_eq!(snap.agent, root);
                    assert_eq!(snap.messages[0].text, "offscreen");
                    return;
                }
            }
            panic!("subscriptions closed");
        };
        tokio::time::timeout(Duration::from_secs(5), found)
            .await
            .unwrap();
        feeds.select(&session, child, 20, &tx, Some(vec![]));
        assert_eq!(feeds.streams.len(), 1);
        assert!(!feeds.streams.contains_key(root));
        tokio::time::timeout(Duration::from_secs(2), channel.closed())
            .await
            .unwrap();
    }
}
