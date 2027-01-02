//! Real Host + native GUI product gate for P9.3 least-privilege autonomous
//! Root dispatch, true read-only enforcement, revocation, non-replay, and
//! GUI/Host restart reply recovery.
use super::*;
use nsh_ui_sdk::AgentCoreHarness;

fn wait_until<T: 'static>(
    h: &mut AgentCoreHarness,
    store: Store,
    stage: &str,
    observe: impl Fn(Store) -> Option<T> + Clone + 'static,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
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
                store.projects.with(|ps| ps.len()),
                store.saved_grants.with(|gs| gs.len()),
                store.root_replies(),
            ))
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "requires the isolated product gate Host driven by scripts/harness/product_attention.mjs"]
fn autonomous_root_dispatch() -> anyhow::Result<()> {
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
        on_host_event("compose", move |value| {
            let cmd = value.as_str().unwrap();
            store.draft.set(cmd.to_owned());
            crate::canvas::submit_composer_or_slash(store, false);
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

    let root = rt.block_on(session.root_agent())?;
    let before = rt.block_on(session.snapshot(&root))?.tape_hash;

    wait_until(&mut h, store, "cold Root + bound projects", |s| {
        let i = s.focused()?;
        (i.focused_root() && i.snap.peers_observed.is_some() && s.projects.with(|ps| ps.len() == 2))
            .then_some(())
    });

    if let Ok(stage) = std::env::var("ALAN_AUTONOMOUS_STAGE") {
        let expected_rows = if stage == "reboot-after" { 2 } else { 3 };
        let rows = wait_until(&mut h, store, "recovered autonomous replies", move |s| {
            let rows = s.root_replies();
            (rows.len() == expected_rows).then_some(rows)
        });
        let text = panel_text(&mut h, screen);
        assert_eq!(
            text.contains("RO-enforced alpha"),
            stage != "reboot-after",
            "{stage}: {text}"
        );
        assert!(text.contains("RW-updated alpha"), "{stage}: {text}");
        // Revoked docs grant must withhold the previously recorded reply.
        assert!(!text.contains("RO-read docs"), "{stage}: {text}");
        assert!(
            text.contains("Unverified · check project history"),
            "{stage}: {text}"
        );
        if stage == "reboot-ack" {
            let key = rows
                .into_iter()
                .find(|(_, line)| line.contains("RO-enforced alpha"))
                .expect("RO-enforced alpha row")
                .0;
            h.with_agent(move |_| store.dismiss_reply(&key));
        }
        assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
        return Ok(());
    }

    wait_until(&mut h, store, "saved grants loaded", |s| {
        s.saved_grants.with(|gs| gs.len() == 2).then_some(())
    });

    // Pin focus invariants: autonomous Root dispatch never switches focus or opens Monitor.
    let original_active = h.with_agent(move |_| store.desktop.active_id());
    h.with_agent(move |_| {
        let owner = store.desktop.owner.get();
        effect(move || {
            assert_eq!(store.desktop.owner.get(), owner);
            assert_eq!(store.desktop.active_id(), original_active);
            assert!(!store.desktop.monitor_open());
        });
    });

    let alpha_note = home.join("alpha").join("note.txt");
    let docs_file = home.join("docs").join("doc.txt");
    assert_eq!(std::fs::read_to_string(&alpha_note)?, "initial\n");
    assert_eq!(std::fs::read_to_string(&docs_file)?, "readonly\n");

    // 1. RW saved grant narrowed to true read-only (zero confirmation click, zero focus switch).
    h.core_mut().host_event(
        "compose",
        &serde_json::json!("Read-only audit of note.txt in alpha."),
    );
    h.with_agent(move |_| {
        assert!(!store.desktop.delegation.get());
        assert!(store.draft.get().is_empty());
    });
    wait_until(&mut h, store, "narrowed RO reply", |s| {
        s.root_replies()
            .into_iter()
            .find(|(_, line)| line.ends_with("RO-enforced alpha"))
    });
    assert_eq!(
        std::fs::read_to_string(&alpha_note)?,
        "initial\n",
        "read-only narrowed mount must not allow file modification"
    );

    // 2. RO saved grant refuses write escalation fail-closed without spawning an agent.
    let agents_before_escalate = rt.block_on(session.shell.ls("/agent"))?;
    let escalate = "Edit doc.txt in docs and add release notes.";
    h.core_mut()
        .host_event("compose", &serde_json::json!(escalate));
    h.with_agent(move |_| {
        assert!(!store.desktop.delegation.get());
        assert_eq!(store.draft.get(), escalate);
        assert!(store.toast.get().unwrap().0.contains("read-only"));
    });
    assert_eq!(
        rt.block_on(session.shell.ls("/agent"))?,
        agents_before_escalate
    );
    assert_eq!(std::fs::read_to_string(&docs_file)?, "readonly\n");

    // 3. RO saved grant covers a read-only task autonomously.
    h.core_mut()
        .host_event("compose", &serde_json::json!("Summarize doc.txt in docs."));
    h.with_agent(move |_| {
        assert!(!store.desktop.delegation.get());
        assert!(store.draft.get().is_empty());
    });
    wait_until(&mut h, store, "docs RO reply", |s| {
        s.root_replies()
            .into_iter()
            .find(|(_, line)| line.ends_with("RO-read docs"))
    });

    // 4. RW saved grant executes an explicit edit task autonomously.
    h.core_mut().host_event(
        "compose",
        &serde_json::json!("Edit note.txt in alpha to append approved."),
    );
    h.with_agent(move |_| {
        assert!(!store.desktop.delegation.get());
        assert!(store.draft.get().is_empty());
    });
    let rw_submission = wait_until(&mut h, store, "alpha RW reply", |s| {
        s.root_replies()
            .into_iter()
            .find_map(|((_, _, sub), line)| line.ends_with("RW-updated alpha").then_some(sub))
    });
    assert!(
        std::fs::read_to_string(&alpha_note)?.contains("approved"),
        "RW saved grant edit should persist to alpha/note.txt"
    );

    // 5. Duplicate submission_id is rejected fail-closed by the Host without spawning an agent.
    let agents_before_dup = rt.block_on(session.shell.ls("/agent"))?;
    let alpha_dir = home.join("alpha").canonicalize()?;
    use std::os::unix::fs::MetadataExt;
    let alpha_meta = alpha_dir.metadata()?;
    let (alpha_key, alpha_rev) = h.with_agent(move |_| {
        let key = store.projects.with_untracked(|ps| {
            ps.iter()
                .find(|p| p.canonical_root_path == alpha_dir)
                .unwrap()
                .project_key
                .clone()
        });
        let rev = store.saved_grants.with_untracked(|gs| {
            gs.iter()
                .find(|g| g.id == "grant-alpha-rw")
                .unwrap()
                .revision
        });
        (key, rev)
    });
    let dup = crate::client::ProjectStart {
        boot_id: boot,
        project_key: alpha_key,
        directory: home.join("alpha").canonicalize()?,
        device: alpha_meta.dev(),
        inode: alpha_meta.ino(),
        submission_id: rw_submission,
        goal: "Duplicate delivery must fail".into(),
        access: Some("read_only".into()),
        saved_grant_id: Some("grant-alpha-rw".into()),
        saved_grant_revision: Some(alpha_rev),
        interrupted: None,
    };
    assert!(rt.block_on(dup.launch(&session)).is_err());
    assert_eq!(rt.block_on(session.shell.ls("/agent"))?, agents_before_dup);

    // 6. Revoking docs grant blocks subsequent autonomous dispatch fail-closed.
    let alan_bin = crate::host_runner::resolve_alan_bin().expect("ALAN_BIN");
    let revoke = std::process::Command::new(alan_bin)
        .args(["host", "grant", "revoke", "grant-docs-ro", "--json"])
        .output()?;
    assert!(revoke.status.success(), "{revoke:?}");
    h.with_agent(move |_| store.refresh_host_grants());
    wait_until(&mut h, store, "revoked grant removed from store", |s| {
        s.saved_grants
            .with(|gs| !gs.iter().any(|g| g.id == "grant-docs-ro"))
            .then_some(())
    });
    let after_revoke = "Summarize doc.txt in docs again.";
    h.core_mut()
        .host_event("compose", &serde_json::json!(after_revoke));
    h.with_agent(move |_| {
        assert!(!store.desktop.delegation.get());
        assert_eq!(store.draft.get(), after_revoke);
        assert!(store.toast.get().unwrap().0.contains("revoked"));
    });
    assert_eq!(rt.block_on(session.shell.ls("/agent"))?, agents_before_dup);
    assert_eq!(before, rt.block_on(session.snapshot(&root))?.tape_hash);
    Ok(())
}
