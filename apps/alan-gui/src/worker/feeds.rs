//! One stream subscription per open process per Host, independent of keyboard focus.
use super::*;
use tokio::sync::watch;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Route {
    pub epoch: Option<u64>,
    pub ticket: Option<u64>,
}

struct Stream {
    route: watch::Sender<Route>,
    _guard: AbortOnDrop,
}

#[derive(Default)]
pub(super) struct Feeds {
    open: HashMap<String, u64>,
    streams: HashMap<String, Stream>,
    pub dirty: std::sync::Arc<Notify>,
}

impl Feeds {
    pub(super) fn select(
        &mut self,
        session: &Session,
        agent: &str,
        epoch: u64,
        updates: &mpsc::UnboundedSender<Update>,
        open: Option<Vec<(String, u64)>>,
    ) {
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
                self.streams.insert(
                    path.into(),
                    start(session, path, route, updates, self.dirty.clone()),
                );
            }
        }
    }
}

fn start(
    session: &Session,
    agent: &str,
    route: Route,
    updates: &mpsc::UnboundedSender<Update>,
    active: std::sync::Arc<Notify>,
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
    tasks.push(tokio::spawn(observe(
        session.clone(),
        agent.into(),
        rx,
        dirty,
        active,
        updates.clone(),
    )));
    Stream {
        route: tx,
        _guard: AbortOnDrop(tasks),
    }
}

async fn observe(
    session: Session,
    agent: String,
    mut route: watch::Receiver<Route>,
    dirty: std::sync::Arc<Notify>,
    active: std::sync::Arc<Notify>,
    updates: mpsc::UnboundedSender<Update>,
) {
    let mut initial = true;
    loop {
        if !initial {
            tokio::select! {
                _=dirty.notified()=>{},
                _=tokio::time::sleep(HEARTBEAT)=>{},
                event=route.changed()=>{if event.is_err(){break;}},
            }
        }
        initial = false;
        let before = *route.borrow_and_update();
        if before.epoch.is_some() {
            active.notify_one();
            continue;
        }
        let Some(ticket) = before.ticket else {
            continue;
        };
        tokio::time::sleep(COALESCE).await;
        if route.has_changed().unwrap_or(true) {
            continue;
        }
        let start = std::time::Instant::now();
        let Ok(mut snap) = session.snapshot(&agent).await else {
            continue;
        };
        if route.has_changed().unwrap_or(true) {
            continue;
        }
        snap.observed = Some(start);
        if updates
            .send(Update::TileSnapshot {
                key: session.boot_id.clone(),
                ticket,
                snap: Box::new(snap),
            })
            .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let channel = feeds.streams[root].route.clone();
        let other = feeds.streams[child].route.clone();
        for epoch in 2..=20 {
            feeds.select(
                &session,
                if epoch % 2 == 0 { child } else { root },
                epoch,
                &tx,
                None,
            );
            assert_eq!(feeds.streams.len(), 2);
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
