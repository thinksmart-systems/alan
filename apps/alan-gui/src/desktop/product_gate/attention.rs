use super::*;
use nsh_core::{EventKind, EventPayload, MountItem};
use nsh_ui_sdk::AgentCoreHarness;

pub(in crate::desktop) fn button_id(items: &[MountItem], expected: &str) -> Option<u32> {
    let mut ids = items.iter().filter_map(|item| match item {
        MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(expected) => {
            Some(*id)
        }
        _ => None,
    });
    let id = ids.next()?;
    assert!(ids.next().is_none(), "ambiguous {expected}");
    Some(id)
}

fn press(h: &mut AgentCoreHarness, id: u32) {
    assert!(
        h.core_mut()
            .component_event(id, EventKind::Press, &EventPayload::None)
    );
}

// Native Press only. GUI automation IPC intentionally cannot grant approvals.
pub(in crate::desktop) fn press_id(h: &mut AgentCoreHarness, expected: &str) -> String {
    let core = h.core_mut();
    let frame = core
        .commit()
        .unwrap_or_else(|| panic!("no frame for {expected}"));
    let mut labels = String::new();
    for item in &frame.items {
        if let MountItem::Text { text, .. } = item {
            labels.push_str(&text.text);
            labels.push('\n');
        }
    }
    let id =
        button_id(&frame.items, expected).unwrap_or_else(|| panic!("missing {expected}: {labels}"));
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
                store.inbox_caption(),
                store.focused().map(|i| (
                    i.snap.agent,
                    i.snap.root_agent,
                    i.snap.queue.known,
                    i.snap.peers.len()
                )),
                store.inline_attention().len(),
                store.answered.get()
            ))
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn decision_trigger(h: &mut AgentCoreHarness) -> u32 {
    wait_button(h, "alan.chat.decisions")
}

fn wait_button(h: &mut AgentCoreHarness, expected: &str) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let core = h.core_mut();
        core.run_component_tasks();
        if let Some(id) = core
            .commit()
            .and_then(|frame| button_id(&frame.items, expected))
        {
            break id;
        }
        assert!(Instant::now() < deadline, "no {expected} in Root chat");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "requires the isolated product gate Host and two real workflow inboxes"]
fn project_decisions() -> anyhow::Result<()> {
    let home = std::path::PathBuf::from(std::env::var("ALAN_ATTENTION_FIXTURE")?);
    assert_eq!(std::env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    let runtime = crate::discovery::canonical_runtime_dir().unwrap();
    let host = crate::discovery::inspect_live(&runtime).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let boot = std::env::var("ALAN_FIXTURE_BOOT")?;
    assert_eq!(host.status.boot_id, boot);
    let rt = tokio::runtime::Runtime::new()?;
    let _guard = rt.enter();
    let session = rt.block_on(crate::client::attach(&host))?;
    crate::attach_on_launch(runtime);
    let (mut h, (store, screen)) = AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        crate::agent_bridge::install_agent_bridge(store);
        crate::desktop::install(store);
        store.start();
        store.attach(host);
        on_host_event("inspect", move |_| store.open_agents_monitor());
        on_host_event("compose", move |value| {
            let cmd = value.as_str().unwrap();
            store.draft.set(cmd.to_owned());
            crate::canvas::submit_composer_or_slash(store, false);
            assert_eq!(store.draft.get(), cmd);
        });
        on_host_event("delegate", move |value| {
            let cmd = value.as_str().unwrap();
            store.draft.set(cmd.to_owned());
            assert!(crate::canvas::run_local_slash_command(store, cmd));
            assert_eq!(store.draft.get(), cmd);
            assert!(store.desktop.route.get().is_some());
        });
        on_host_event("start", move |key| {
            let item = crate::palette::items(store)
                .into_iter()
                .find(|i| matches!(&i.command, crate::palette::Command::StartProject(_,k,_) if Some(k.as_str())==key.as_str()))
                .expect("Start from Root");
            crate::palette::run(store, &item.command);
        });
        let screen = element_ref();
        (
            crate::desktop::render(store)
                .element_ref(&screen)
                .child(crate::overlay(
                    store,
                    move || store.desktop.delegation.get(),
                    crate::desktop::delegation::render,
                )),
            (store, screen),
        )
    });

    let inline = std::env::var_os("ALAN_INLINE_FIXTURE").is_some();
    let reopen = std::env::var("ALAN_PENDING_STAGE").unwrap_or_default();
    let resume = (reopen == "resume").then(|| wait_button(&mut h, "alan.root.continue"));
    let mut early_trigger = (reopen == "answer").then(|| decision_trigger(&mut h));
    let root = rt.block_on(session.root_agent())?;
    let before = rt.block_on(session.snapshot(&root))?.tape_hash;
    if inline {
        wait(&mut h, store, "cold Root", |s| {
            let i = s.focused()?;
            (i.focused_root() && i.snap.peers_observed.is_some()).then_some(())
        });
        let cold = rt.block_on(session.snapshot(&root))?;
        assert!(cold.queue.known && cold.queue.revision > 0 && cold.messages.is_empty());
        assert_eq!(cold.continuity.unwrap().needs_verification(), Some(false));
        let text = panel_text(&mut h, screen);
        assert!(!text.contains("Status incomplete"), "{text}");
    }
    if let Ok(stage) = std::env::var("ALAN_REPLY_RESTART") {
        if stage.starts_with("direct") || stage.starts_with("continued") {
            let pair = stage.starts_with("direct");
            let after = stage.ends_with("-after");
            let expected = 1 + usize::from(pair) - usize::from(after);
            let rows = wait(&mut h, store, "unacknowledged dispatch results", move |s| {
                let rows = s.root_replies();
                (rows.len() == expected && s.projects.with(|ps| ps.len() == 2)).then_some(rows)
            });
            if stage == "direct-running" {
                assert!(
                    rows.iter()
                        .any(|(_, r)| r.contains("/beta/shared · History  Unverified"))
                );
                std::fs::write(home.join("release-beta"), "")?;
                wait(&mut h, store, "completion after reconnect", |s| {
                    s.root_replies()
                        .iter()
                        .any(|(_, r)| r.ends_with("Receipt beta"))
                        .then_some(())
                });
            }
            let text = panel_text(&mut h, screen);
            let alpha = if pair {
                format!("{}/alpha/shared · History  Receipt alpha", home.display())
            } else {
                "alpha · History  Continued alpha".into()
            };
            assert_eq!(text.contains(&alpha), !after, "{text}");
            assert_eq!(
                text.contains("/beta/shared · History  Receipt beta"),
                pair,
                "{text}"
            );
            if stage.ends_with("-ack") {
                let key = rows.into_iter().find(|(_, s)| s == &alpha).unwrap().0;
                h.with_agent(move |_| store.dismiss_reply(&key));
            }
            assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
            return Ok(());
        }
        let expected = if stage == "dismissed" { 1 } else { 2 };
        let rows = wait(&mut h, store, "restored Root decisions", move |s| {
            let rows = s.root_replies();
            (rows.len() == expected && s.projects.with(|ps| ps.len() == 2)).then_some(rows)
        });
        let text = panel_text(&mut h, screen);
        let verified = stage != "no-final";
        assert_eq!(
            text.contains("alpha · History  alpha received Pine17"),
            verified && stage == "inline",
            "{stage}: {text}"
        );
        assert_eq!(
            text.contains("beta · History  beta received Lake26"),
            verified,
            "{stage}: {text}"
        );
        assert_eq!(
            text.matches("Unverified · check project history").count(),
            match stage.as_str() {
                "no-final" => 2,
                "rebound" | "uncertain" => 1,
                _ => 0,
            },
            "{stage}: {text}"
        );
        assert!(!text.contains("History  Preparing "));
        if stage == "rebound" {
            let (key, _) = rows
                .into_iter()
                .find(|(_, s)| s.contains("Unverified"))
                .unwrap();
            h.with_agent(move |_| store.dismiss_reply(&key));
        }
        assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
        return Ok(());
    }
    let natural = std::env::var("ALAN_INLINE_FIXTURE").as_deref() == Ok("natural");
    let direct = natural || std::env::var("ALAN_INLINE_FIXTURE").as_deref() == Ok("direct");
    let from_root = direct || std::env::var("ALAN_INLINE_FIXTURE").as_deref() == Ok("inline");
    let mut projects = Vec::new();
    let original = h.with_agent(move |_| store.desktop.active_id());
    let inspecting = h.with_agent(move |_| signal(false));
    if from_root {
        h.with_agent(move |_| {
            store.draft.set("Unsent personal note".into());
            let owner = store.desktop.owner.get();
            effect(move || {
                assert_eq!(store.desktop.owner.get(), owner);
                assert_eq!(store.desktop.monitor_open(), inspecting.get());
                assert_eq!(store.desktop.active_id(), original);
                if !direct {
                    assert_eq!(store.draft.get(), "Unsent personal note");
                }
            });
        });
    }
    for name in ["alpha", "beta"] {
        let dir = if direct {
            home.join(name).join("shared")
        } else {
            home.join(name)
        };
        let path = dir.clone();
        let key = wait(&mut h, store, name, move |s| {
            s.projects.with(|ps| {
                ps.iter()
                    .find(|p| p.canonical_root_path == path)
                    .map(|p| p.project_key.clone())
            })
        });
        if reopen == "answer" {
            let project = key.clone();
            let a = wait(&mut h, store, "reconnected pending owner", move |s| {
                s.inline_attention().into_iter().find(|a| {
                    s.focused().is_some_and(|i| {
                        i.snap.siblings().any(|p| {
                            p.path == a.agent
                                && p.pending_origin
                                    .as_ref()
                                    .is_some_and(|(k, _)| *k == project)
                        })
                    })
                })
            });
            let snap = rt.block_on(session.snapshot(&a.agent))?;
            assert_eq!(snap.requests, std::slice::from_ref(&a.request));
            assert!(
                snap.messages
                    .iter()
                    .any(|m| m.text == format!("text-for-{name}"))
            );
            projects.push((name, key, a));
            continue;
        }
        if from_root {
            let addressed = if name == "alpha" {
                "请在 alpha/shared 项目中核对 digest-for-alpha"
            } else {
                "In the beta/shared project, check digest-for-beta"
            };
            if let Some(button) = resume {
                assert_eq!(name, "alpha");
                h.with_agent(move |_| {
                    let rows = store.root_replies();
                    assert_eq!(rows.len(), 1);
                    assert!(
                        rows[0]
                            .1
                            .contains("alpha · Interrupted · unanswered  Title?"),
                        "{rows:?}"
                    );
                    assert!(store.inline_attention().is_empty());
                    assert!(!store.desktop.monitor_open());
                });
                assert!(h.core_mut().component_event(
                    button,
                    EventKind::Press,
                    &EventPayload::None
                ));
            } else if natural {
                if name == "alpha" {
                    let before = rt.block_on(session.shell.ls("/agent"))?;
                    h.core_mut()
                        .host_event("compose", &serde_json::json!("请在 shared 项目中核对报告"));
                    h.with_agent(move |_| {
                        assert!(!store.desktop.delegation.get());
                        assert!(
                            store
                                .toast
                                .get()
                                .unwrap()
                                .0
                                .starts_with("Draft kept. Name one")
                        );
                    });
                    assert_eq!(rt.block_on(session.shell.ls("/agent"))?, before);
                }
                h.core_mut()
                    .host_event("compose", &serde_json::json!(addressed));
            } else if direct {
                h.core_mut().host_event(
                    "delegate",
                    &serde_json::json!(format!("/delegate !digest-for-{name}")),
                );
                press_id(&mut h, &format!("alan.root.route.{key}"));
            } else {
                h.core_mut().host_event("start", &serde_json::json!(key));
            }
            let body = if resume.is_some() {
                "fresh-for-alpha".to_owned()
            } else if natural {
                addressed.into()
            } else if direct {
                format!("!digest-for-{name}")
            } else {
                format!("text-for-{name}")
            };
            let core = h.core_mut();
            let frame = core.commit().expect("project goal editor");
            let action = if natural {
                "alan.root.confirm"
            } else {
                "alan.root.review"
            };
            let review = button_id(&frame.items, action).unwrap();
            let mut edits = frame.items.iter().filter_map(|m| match m {
                MountItem::Create { id, .. } if core.listens(*id, EventKind::ChangeText) => {
                    Some(*id)
                }
                _ => None,
            });
            let editor = edits.next().unwrap();
            assert!(edits.next().is_none());
            let mut request = h.with_agent(move |_| store.desktop.dispatch.get().unwrap());
            assert_eq!(request.directory, dir);
            if direct {
                assert_eq!(request.goal, body);
            }
            let before_agents = rt.block_on(session.shell.ls("/agent")).unwrap();
            if direct {
                let stale = home.join("stale");
                std::fs::create_dir_all(&stale)?;
                let old = crate::cli_bridge::bind_project_sync(&stale, None)?;
                use std::os::unix::fs::MetadataExt;
                let meta = stale.metadata()?;
                let review = crate::client::ProjectStart {
                    boot_id: request.boot_id.clone(),
                    submission_id: request.submission_id.clone(),
                    directory: stale.clone(),
                    device: meta.dev(),
                    inode: meta.ino(),
                    project_key: old.project_key,
                    goal: "revoked".into(),
                    interrupted: None,
                };
                crate::cli_bridge::unbind_project_sync(&review.project_key)?;
                let replacement = crate::cli_bridge::bind_project_sync(&stale, None)?;
                assert_ne!(replacement.project_key, review.project_key);
                assert!(rt.block_on(review.launch(&session)).is_err());
                crate::cli_bridge::unbind_project_sync(&replacement.project_key)?;
            }
            for mismatch in (0..2).filter(|_| resume.is_none()) {
                let mut bad = request.clone();
                bad.goal = "wrong project".into();
                if mismatch == 0 {
                    bad.project_key.push('x');
                } else {
                    bad.inode ^= 1;
                }
                assert!(rt.block_on(bad.launch(&session)).is_err());
            }
            assert_eq!(
                rt.block_on(session.shell.ls("/agent")).unwrap(),
                before_agents
            );
            if natural {
                press(&mut h, review);
            } else {
                let change = |h: &mut AgentCoreHarness, text: String| {
                    assert!(h.core_mut().component_event(
                        editor,
                        EventKind::ChangeText,
                        &EventPayload::Text { text, count: 1 }
                    ));
                };
                change(&mut h, String::new());
                press(&mut h, review);
                let invalid = h.core_mut().commit().unwrap();
                assert!(button_id(&invalid.items, "alan.root.confirm").is_none());
                change(&mut h, "outdated".into());
                press(&mut h, review);
                let confirm = wait_button(&mut h, "alan.root.confirm");
                change(&mut h, body.clone());
                // Simulate a late press against an obsolete review before repaint.
                let _ =
                    h.core_mut()
                        .component_event(confirm, EventKind::Press, &EventPayload::None);
                press_id(&mut h, "alan.root.review");
                press_id(&mut h, "alan.root.confirm");
            }
            if resume.is_some() {
                let id = request.submission_id.clone();
                let peer = wait(
                    &mut h,
                    store,
                    "new message on the reviewed recording",
                    move |s| {
                        assert_eq!(s.draft.get(), "Unsent personal note");
                        assert!(!s.desktop.monitor_open());
                        s.root_replies()
                            .into_iter()
                            .find_map(|((_, agent, input), reply)| {
                                (input == id && reply.ends_with("Continued alpha")).then_some(agent)
                            })
                    },
                );
                h.with_agent(move |_| assert_eq!(store.root_replies().len(), 1));
                request.goal = body;
                let duplicate = rt.block_on(request.launch(&session)).unwrap_err();
                assert_eq!(
                    duplicate.to_string(),
                    "Question already handled. Check project history."
                );
                let receipt = rt
                    .block_on(crate::session_snapshot::read_history_continuity(
                        &session, &peer, false,
                    ))
                    .unwrap();
                assert_eq!(
                    receipt.source_rollout_id,
                    Some(request.interrupted.unwrap().0.rollout_id)
                );
                assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
                return Ok(());
            }
            if direct {
                let id = request.submission_id;
                if name == "beta" {
                    wait(&mut h, store, "dispatch before completion", move |s| {
                        s.answered
                            .with(|ids| ids.iter().any(|(_, _, sub)| sub == &id))
                            .then_some(())
                    });
                    return Ok(());
                }
                let expected = format!("{} · ", dir.display());
                let peer = wait(&mut h, store, "same-name project reply", move |s| {
                    s.root_replies()
                        .into_iter()
                        .find_map(|((_, agent, submission), label)| {
                            (submission == id
                                && label.starts_with(&expected)
                                && label.ends_with(&format!("Receipt {name}")))
                            .then_some(agent)
                        })
                });
                h.with_agent(move |_| assert!(store.draft.get().is_empty()));
                let snap = rt.block_on(session.snapshot(&peer))?;
                assert!(snap.messages.iter().any(|m| m.text == body));
                continue;
            }
            if early_trigger.is_none() {
                early_trigger = Some(decision_trigger(&mut h));
            }
            let project = key.clone();
            let a = wait(&mut h, store, "project request in Root", move |s| {
                assert_eq!(s.desktop.active_id(), original);
                assert_eq!(s.draft.get(), "Unsent personal note");
                assert!(!s.desktop.monitor_open());
                s.inline_attention().into_iter().find(|a| {
                    s.project_key_for_scoped_agent(&a.key, &a.agent).as_ref() == Some(&project)
                })
            });
            let snap = rt.block_on(session.snapshot(&a.agent))?;
            assert!(snap.messages.iter().any(
                |m| m.text == body && m.submission_id.as_ref() == Some(&request.submission_id)
            ));
            request.goal = body;
            assert!(rt.block_on(request.launch(&session)).is_err());
            projects.push((name, key, a));
            continue;
        }
        let project = key.clone();
        h.with_agent(move |_| {
            let command = crate::palette::Command::SelectProject(project);
            assert!(
                crate::palette::items(store)
                    .iter()
                    .any(|i| i.command == command)
            );
            crate::palette::run(store, &command)
        });
        let selected = key.clone();
        wait(&mut h, store, "project editor", move |s| {
            (s.desktop.owner.get() == Target::Project(selected.clone())).then_some(())
        });
        h.with_agent(move |_| {
            let kind = if inline { "text" } else { "decision" };
            store.draft.set(format!("{kind}-for-{name}"));
            store.submit(false);
        });
        let a = wait(&mut h, store, "pending decision", move |s| {
            s.attention().into_iter().find(|a| {
                s.focused()
                    .is_some_and(|i| i.snap_current() && i.snap.agent == a.agent)
            })
        });
        assert_eq!(a.key, boot);
        let snap = rt.block_on(session.snapshot(&a.agent))?;
        assert_eq!(snap.requests.len(), 1);
        assert_eq!(snap.requests[0].id, a.request.id);
        projects.push((name, key, a));
    }
    if direct {
        assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
        h.with_agent(move |_| assert_eq!(store.root_replies().len(), 2));
        return Ok(());
    }
    assert_ne!(projects[0].1, projects[1].1);
    assert_ne!(projects[0].2.agent, projects[1].2.agent);

    if inline {
        let target = Target::Agent(boot, root.clone());
        if !from_root {
            h.with_agent(move |_| store.open_tile(target, false));
        }
        if std::env::var("ALAN_INLINE_FIXTURE")? == "unbound" {
            wait(&mut h, store, "unverified project notice", |s| {
                (s.unverified_project_pending() && s.attention().len() == 2).then_some(())
            });
            h.with_agent(move |_| assert!(store.inline_attention().is_empty()));
            let text = panel_text(&mut h, screen);
            assert!(text.contains("Project not verified"), "{text}");
            return Ok(());
        }
        if reopen == "leave" {
            assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
            return Ok(());
        }
        let trigger = early_trigger.unwrap_or_else(|| decision_trigger(&mut h));
        let original = wait(&mut h, store, "both pending in Root", |s| {
            (s.inline_attention().len() == 2).then(|| s.desktop.active_id().unwrap())
        });
        h.with_agent(move |_| store.draft.set("Unsent personal note".into()));
        assert_eq!(projects[0].2.request.id, projects[1].2.request.id);
        assert_eq!(projects[0].2.request.title, projects[1].2.request.title);
        for remaining in [1, 0] {
            let att = h.with_agent(move |_| store.current_inline_attention().unwrap().2);
            let (name, _, _) = projects
                .iter()
                .find(|(_, _, a)| a.agent == att.agent)
                .unwrap();
            let answer = if *name == "alpha" { "Pine17" } else { "Lake26" };
            let route = reopen == "answer" && remaining == 1;
            if route {
                h.with_agent(move |_| {
                    on_host_event("review", move |_| {
                        batch(|| {
                            inspecting.set(true);
                            store.open_agents_monitor();
                        })
                    });
                });
                h.core_mut().commit();
                h.core_mut().host_event("review", &serde_json::Value::Null);
                press_id(
                    &mut h,
                    &format!("alan.monitor.row.{}.{}", att.key, att.agent),
                );
            } else {
                assert!(h.core_mut().component_event(
                    trigger,
                    EventKind::Press,
                    &EventPayload::None
                ));
            }
            let core = h.core_mut();
            let frame = core.commit().unwrap();
            let mut editors = frame.items.iter().filter_map(|item| match item {
                MountItem::Create { id, .. } if core.listens(*id, EventKind::SubmitEditing) => {
                    Some(*id)
                }
                _ => None,
            });
            let editor = editors.next().expect("text answer editor");
            assert!(editors.next().is_none());
            if route {
                let open_tape = press_in(&mut h, &frame.items, "Tape ↗", 0);
                open_tape(&mut h);
                let back = find_press(&mut h, "← Return", 0);
                let selected = att.clone();
                wait(&mut h, store, "independent Agent Tape", move |s| {
                    let d = s.desktop;
                    let tape = Target::Record(selected.key.clone(), selected.agent.clone());
                    let agent = Target::Agent(selected.key.clone(), selected.agent.clone());
                    assert_eq!(d.active_id(), Some(original));
                    assert_eq!(s.draft.get(), "Unsent personal note");
                    assert_eq!(s.yield_selection.get().as_ref(), Some(&selected));
                    assert!(s.focused()?.focused_root());
                    assert!(d.contains(&tape) && !d.contains(&agent));
                    d.frames.with(|frames| {
                        let snap = frames.get(&agent)?.snap.as_ref()?;
                        (!snap.tape_frames.is_empty() && snap.agent == selected.agent).then_some(())
                    })
                });
                let text = panel_text(&mut h, screen);
                assert!(
                    text.contains("Timeline")
                        && text.contains(&format!("{}/machine/tape", att.agent)),
                    "{text}"
                );
                back(&mut h);
                h.with_agent(move |_| {
                    batch(|| {
                        inspecting.set(false);
                        store.close_monitor();
                    })
                });
            }
            let text = panel_text(&mut h, screen);
            assert!(text.contains(&format!("{name} · {}", att.agent)), "{text}");
            assert!(h.core_mut().component_event(
                editor,
                EventKind::SubmitEditing,
                &EventPayload::Text {
                    text: answer.into(),
                    count: 1
                }
            ));
            if std::env::var("ALAN_INLINE_FIXTURE")? == "no-final" {
                // The question includes assistant text. An empty terminal response
                // must not promote that progress to the project's final reply.
                let path = att.agent.clone();
                wait(&mut h, store, "settled without reply", move |s| {
                    let i = s.focused()?;
                    let peer = i.snap.siblings().find(|p| p.path == path)?;
                    let last = peer.messages.last()?;
                    (peer.activity == crate::model::Activity::Idle
                        && peer.queue.known
                        && peer.queue.active_submission_ids.is_empty()
                        && peer.requests.is_empty()
                        && last.text.starts_with("Preparing ")
                        && s.receipts.with(|rs| rs.iter().any(|r| r.agent == path)))
                    .then_some(())
                });
                let snap = rt.block_on(session.snapshot(&att.agent))?;
                assert_eq!(
                    snap.messages.last().unwrap().text,
                    format!("Preparing {name}")
                );
                h.with_agent(move |_| assert!(store.root_replies().is_empty()));
                assert!(!panel_text(&mut h, screen).contains("  Preparing "));
                continue;
            }
            let expected = format!("{name} received {answer}");
            let check = expected.clone();
            wait(&mut h, store, "matching Root reply", move |s| {
                assert_eq!(s.desktop.active_id(), Some(original));
                assert_eq!(s.draft.get(), "Unsent personal note");
                assert!(!s.desktop.monitor_open());
                (s.inline_attention().len() == remaining
                    && s.root_replies()
                        .iter()
                        .any(|(_, text)| text.contains(&check)))
                .then_some(())
            });
            let text = panel_text(&mut h, screen);
            assert!(text.contains(&expected), "{text}");
            let snap = rt.block_on(session.snapshot(&att.agent))?;
            assert!(snap.requests.is_empty() && snap.messages.last().unwrap().text == expected);
        }
        assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
        return Ok(());
    }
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
            // Selecting a project member switches the keyboard owner to Root.
            // Wait for its verified peer list and the actual inline action.
            let deadline = Instant::now() + Duration::from_secs(20);
            let respond = loop {
                h.core_mut().run_component_tasks();
                if let Some(frame) = h.core_mut().commit()
                    && frame.items.iter().any(
                        |item| matches!(item, MountItem::Text { text, .. } if text.text == label),
                    )
                {
                    break press_in(&mut h, &frame.items, label, 0);
                }
                assert!(
                    Instant::now() < deadline,
                    "missing {label} in {}",
                    panel_text(&mut h, screen)
                );
                std::thread::sleep(Duration::from_millis(25));
            };
            let shown = h.with_agent(move |_| {
                assert!(store.focused().unwrap().focused_root());
                assert!(!store.yield_inspect_open.get());
                store.current_inline_attention().unwrap().2
            });
            assert_eq!(shown, *request);
            respond(&mut h);
            let agent = request.agent.clone();
            wait(&mut h, store, "Host receipt at Root", move |s| {
                let i = s.focused()?;
                let p = i.snap.siblings().find(|p| p.path == agent)?;
                (i.focused_root()
                    && p.requests_complete
                    && p.requests.is_empty()
                    && p.messages.iter().any(|m| m.text.contains("Resolved ")))
                .then_some(())
            });
            let key = projects[index].1.clone();
            h.with_agent(move |_| store.select_project(&key));
            let selected = request.agent.clone();
            wait(&mut h, store, "project report after reply", move |s| {
                let i = s.focused()?;
                (i.snap_current()
                    && i.snap.agent == selected
                    && i.snap.requests_complete
                    && i.snap.requests.is_empty())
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
    // Independently started project Agents now ask the *same* question while
    // the user is composing an unrelated message in Personal.
    let target = Target::Agent(boot, root.clone());
    h.with_agent(move |_| {
        store.close_monitor();
        store.open_tile(target, false);
    });
    let original = wait(&mut h, store, "Root Agent", |s| {
        (s.focused()?.focused_root() && s.inline_attention().is_empty())
            .then(|| s.desktop.active_id().unwrap())
    });
    const DRAFT: &str = "Unsent personal note";
    h.with_agent(move |_| store.draft.set(DRAFT.into()));
    let before = rt.block_on(session.snapshot(&root))?.tape_hash;
    for (name, _, a) in &projects {
        rt.block_on(session.submit_draft(
            &a.agent,
            &format!("follow-up-for-{name}"),
            false,
            &[],
            None,
        ))?;
    }
    let trigger = decision_trigger(&mut h);
    for (index, label) in [(1, "Allow once"), (0, "Reject")] {
        let (name, _, a) = &projects[index];
        let first = wait(&mut h, store, "Root pending requests", move |s| {
            let (_, n, first) = s.current_inline_attention()?;
            (n == index + 1).then_some(first.agent)
        });
        if index == 1 {
            // A second observation must not add another card or send a turn.
            let (observed, pending) = h.with_agent(move |_| {
                (
                    store.focused().unwrap().snap.peers_observed.unwrap(),
                    store.inline_attention(),
                )
            });
            wait(&mut h, store, "another peer observation", move |s| {
                (s.focused()?.snap.peers_observed? > observed).then_some(())
            });
            h.with_agent(move |_| assert_eq!(store.inline_attention(), pending));
        }
        assert!(
            h.core_mut()
                .component_event(trigger, EventKind::Press, &EventPayload::None)
        );
        if first != a.agent {
            find_press(&mut h, "›", 0)(&mut h);
        }
        let press = find_press(&mut h, label, 0);
        let shown = h.with_agent(move |_| store.yield_selection.get().unwrap());
        assert_eq!(shown.agent, a.agent);
        assert_eq!(shown.request.title, "Confirm changes");
        assert!(shown.request.review.is_some());
        let content = panel_text(&mut h, screen);
        assert!(
            content.contains(&format!("{name} · {}", a.agent)),
            "{content}"
        );
        press(&mut h);
        let agent = a.agent.clone();
        wait(&mut h, store, "peer receipt", move |s| {
            let snap = s.focused()?.snap;
            let peer = snap.peers.iter().find(|p| p.path == agent)?;
            (peer.requests_complete
                && peer.requests.is_empty()
                && peer.messages.iter().any(|m| m.text.contains("Confirmed ")))
            .then_some(())
        });
        h.with_agent(move |_| {
            assert_eq!(store.draft.get(), DRAFT);
            assert_eq!(store.desktop.active_id(), Some(original));
            assert!(!store.desktop.monitor_open());
            assert!(store.focused().unwrap().focused_root());
            assert_eq!(store.inline_attention().len(), index);
        });
    }
    assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
    Ok(())
}

// Replay the product journey against this exact desktop test executable.
// Useful when iterating on the client while holding the Host build fixed.
#[test]
#[ignore = "requires ALAN_PRODUCT_CLI built from the matching Host and Node"]
fn root_recovery_contract() -> anyhow::Result<()> {
    let cli = std::env::var("ALAN_PRODUCT_CLI")?;
    let root = tempfile::tempdir()?;
    let status = std::process::Command::new("node")
        .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args([
            "--input-type=module",
            "-e",
            r#"import {recoverQuestions} from "./scripts/harness/product_attention.mjs";
              await recoverQuestions(...process.argv.slice(1));"#,
        ])
        .arg(cli)
        .arg(std::env::current_exe()?)
        .arg(root.path())
        .status()?;
    assert!(status.success(), "{status}");
    Ok(())
}
