use super::*;
use nsh_core::{EventKind, EventPayload, MountItem};
use nsh_ui_sdk::AgentCoreHarness;

// Native Press only. GUI automation IPC intentionally cannot grant approvals.
pub(super) fn press_id(h: &mut AgentCoreHarness, expected: &str) -> String {
    let core = h.core_mut();
    let frame = core
        .commit()
        .unwrap_or_else(|| panic!("no frame for {expected}"));
    let mut labels = String::new();
    let mut target = None;
    for item in frame.items {
        match item {
            MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(expected) => {
                assert!(target.replace(id).is_none(), "ambiguous {expected}");
            }
            MountItem::Text { text, .. } => {
                labels.push_str(&text.text);
                labels.push('\n');
            }
            _ => {}
        }
    }
    let id = target.unwrap_or_else(|| panic!("missing {expected}: {labels}"));
    assert!(core.component_event(id, EventKind::Press, &EventPayload::None));
    labels
}

fn wait<T: 'static>(
    h: &mut AgentCoreHarness,
    store: Store,
    stage: &str,
    observe: impl Fn(Store) -> Option<T> + Clone + 'static,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        h.flush_tasks();
        let check = observe.clone();
        if let Some(value) = h.with_agent(move |_| check(store)) {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "waiting for {stage}: {:?}",
            h.with_agent(move |_| (
                store.toast.get(),
                store.focused_project().map(|p| p.display_name()),
                store.attention().len(),
                store.inbox_caption()
            ))
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "requires the isolated product gate Host and two real workflow inboxes"]
fn project_decisions() -> anyhow::Result<()> {
    let home = std::path::PathBuf::from(std::env::var("ALAN_ATTENTION_FIXTURE")?);
    assert_eq!(std::env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    let runtime = home.join("Library/Application Support/Alan/run");
    let host = crate::discovery::inspect_live(&runtime).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let boot = std::env::var("ALAN_FIXTURE_BOOT")?;
    assert_eq!(host.status.boot_id, boot);
    let rt = tokio::runtime::Runtime::new()?;
    let _guard = rt.enter();
    let session = rt.block_on(crate::client::attach(&host))?;
    crate::attach_on_launch(runtime);
    let (mut h, (store, screen)) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::agent_bridge::install_agent_bridge(store);
        crate::desktop::install(store);
        store.start();
        on_host_event("inspect", move |_| store.open_agents_monitor());
        let screen = element_ref();
        (
            crate::desktop::render(store).element_ref(&screen),
            (store, screen),
        )
    });

    let mut projects = Vec::new();
    for name in ["alpha", "beta"] {
        let path = home.join(name);
        let key = wait(&mut h, store, name, move |s| {
            s.projects.with(|ps| {
                ps.iter()
                    .find(|p| p.canonical_root_path == path)
                    .map(|p| p.project_key.clone())
            })
        });
        let project = key.clone();
        h.with_agent(move |_| {
            store.select_project(&project);
            store.draft.set(format!("decision-for-{name}"));
            store.submit(false);
        });
        let a = wait(&mut h, store, "pending decision", move |s| {
            s.attention()
                .into_iter()
                .find(|a| a.request.title.contains(name))
        });
        assert_eq!(a.key, boot);
        let snap = rt.block_on(session.snapshot(&a.agent))?;
        assert_eq!(snap.requests.len(), 1);
        assert_eq!(snap.requests[0].id, a.request.id);
        projects.push((name, key, a));
    }
    assert_ne!(projects[0].1, projects[1].1);
    assert_ne!(projects[0].2.agent, projects[1].2.agent);

    // Leave both requests pending while reading one report. Switch to Beta, reject
    // its request, then return to Alpha and approve its original request.
    for (index, unread, answer) in [
        (0, 2, None),
        (1, 1, Some("Reject")),
        (0, 1, Some("Allow once")),
    ] {
        let (name, key, request) = &projects[index];
        let key = key.clone();
        h.with_agent(move |_| {
            store.close_monitor();
            store.select_project(&key);
        });
        let selected = request.clone();
        let report = wait(&mut h, store, "project focus and fresh inbox", move |s| {
            let i = s.focused()?;
            let report = s.inbox_report()?;
            (!s.cli_busy.get()
                && i.snap_current()
                && i.snap.agent == selected.agent
                && i.snap.requests.iter().any(|r| r.id == selected.request.id)
                && report.unread_count == unread)
                .then_some(report)
        });
        assert_eq!(&report.project_key, &projects[index].1);
        let run = &report
            .entries
            .iter()
            .find(|r| r.digested_at.is_none())
            .unwrap()
            .run_id;
        h.core_mut().host_event("inspect", &serde_json::Value::Null);
        let header = press_id(&mut h, "alan.monitor.project");
        assert!(
            header.contains("Replies 1") && header.contains(&format!("Unread {unread}")),
            "{header}"
        );
        let action = if answer.is_some() {
            format!("alan.monitor.project.request.{}", request.identity())
        } else {
            format!("alan.monitor.project.ack.{run}")
        };
        let expanded = press_id(&mut h, &action);
        let other = projects[1 - index].0;
        assert!(
            expanded.contains(&format!("Review {name}"))
                && expanded.contains(&format!("Receipt {name}")),
            "{expanded}"
        );
        assert!(
            !expanded.contains(&format!("Review {other}"))
                && !expanded.contains(&format!("Receipt {other}")),
            "{expanded}"
        );
        if let Some(label) = answer {
            let respond = find_press(&mut h, label, 0);
            let shown = h.with_agent(move |_| store.current_yield().unwrap().2);
            assert_eq!(shown.identity(), request.identity());
            respond(&mut h);
            wait(&mut h, store, "Host receipt", move |s| {
                let snap = s.focused()?.snap;
                (snap.requests_complete
                    && snap.requests.is_empty()
                    && snap.messages.iter().any(|m| m.text.contains("Resolved ")))
                .then_some(())
            });
            let text = panel_text(&mut h, screen);
            assert!(text.contains("Replies 0"), "{text}");
            assert!(
                rt.block_on(session.snapshot(&request.agent))?
                    .requests
                    .is_empty()
            );
        } else {
            wait(
                &mut h,
                store,
                "unread count after acknowledgement",
                move |s| (s.inbox_report()?.unread_count == 1).then_some(()),
            );
            let persisted =
                crate::cli_bridge::list_project_inbox_sync(&home.join(name), &projects[index].1)?;
            assert_eq!(persisted.unread_count, 1);
            assert!(
                persisted
                    .entries
                    .iter()
                    .any(|e| &e.run_id == run && e.digested_at.is_some())
            );
            let text = panel_text(&mut h, screen);
            assert!(
                text.contains("Unread 1") && text.contains("Replies 1"),
                "{text}"
            );
        }
        if answer != Some("Allow once") {
            let alpha = &projects[0].2;
            let snap = rt.block_on(session.snapshot(&alpha.agent))?;
            assert_eq!(snap.requests.len(), 1);
            assert_eq!(snap.requests[0].id, alpha.request.id);
        }
    }
    // Exercise the same evidence navigation against settled, real AgentFS files.
    // The native uncertainty test drives the buttons with controlled transitions.
    use crate::desktop::namespace::PageContent;
    for source in ["actions", "machine/ui/queue", "machine/ui/continuity"] {
        let agent = projects[0].2.agent.clone();
        let path = format!("{agent}/{source}");
        let key = boot.clone();
        h.with_agent(move |_| {
            store.close_monitor();
            store.open_agents_monitor();
            store.visit_monitored_source(&key, &agent, Some(source));
        });
        let key = boot.clone();
        wait(&mut h, store, source, move |s| {
            s.desktop.pages.with(|pages| {
                let p = pages.get(&key)?;
                if p.path != path || matches!(p.content, PageContent::Loading) {
                    return None;
                }
                match &p.content {
                    PageContent::Directory(rows) if source == "actions" => {
                        assert!(!rows.is_empty())
                    }
                    PageContent::File(file) if source != "actions" => {
                        assert_eq!(file.path, path);
                        assert!(serde_json::from_str::<serde_json::Value>(&file.content).is_ok());
                    }
                    other => panic!("unexpected {source} evidence: {other:?}"),
                }
                Some(())
            })
        });
        h.with_agent(move |_| assert!(store.exit_monitor()));
    }
    Ok(())
}
