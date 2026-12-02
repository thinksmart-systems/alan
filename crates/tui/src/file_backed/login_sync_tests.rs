use super::*;
use alan_agent_protocol::{UiEvent, UiNoticeKind};

#[test]
fn typesafe_login_preserves_chat_model_and_skips_model_sync() {
    for (configured, model) in [
        (Some(true), Some("gpt-5.4")),
        (Some(false), None),
        (None, None),
    ] {
        let mut app = FileBackedApp::new("/agent/root".into());
        app.login_available = true;
        app.connection_configured = configured;
        app.set_effective_model(model.map(str::to_owned));
        if configured == Some(false) {
            assert!(app.start_first_run_setup().is_some());
        } else {
            assert!(app.login_command("typesafe").is_some());
        }
        app.last_input_failed = true;

        let selection = app.apply_login_step_result(
            app.login.generation,
            Ok(LoginResult::Connected {
                profile: "typesafe-main".into(),
                provider: "TypeSafe".into(),
                model: Some("jev-1.13.0".into()),
                message: None,
            }),
        );

        assert_eq!(selection, None);
        assert_eq!(app.effective_model.as_deref(), model);
        assert_eq!(app.connection_configured, configured);
        assert!(!app.login.is_active());
        assert!(!app.last_input_failed);
        assert_eq!(
            app.notice.as_deref(),
            Some("Connected TypeSafe (typesafe-main) · model jev-1.13.0")
        );
    }
}

#[tokio::test]
async fn post_login_selection_retries_and_never_marks_the_prompt_failed() {
    for succeeds in [true, false] {
        let (shell, _, _, pid) = super::super::stdio_tests::live_root_agent().await;
        let owner = format!("/agent/{pid}");
        let mut app = FileBackedApp::new("/agent/root".into());
        app.login_available = true;
        app.start_first_run_setup();
        let (profile, model) = app
            .apply_login_step_result(
                app.login.generation,
                Ok(LoginResult::Connected {
                    profile: "router".into(),
                    provider: "OpenRouter".into(),
                    model: Some("vendor/model".into()),
                    message: None,
                }),
            )
            .expect("saved login");
        let (reads, received_reads) = tokio::sync::watch::channel((0, String::new()));
        let mut tasks = LoginSyncTasks::new();
        app.start_post_login_model_sync(&shell, owner.clone(), profile, model, &reads, &mut tasks);
        assert!(app.notice.as_ref().unwrap().contains("Setup complete"));
        assert!(app.notice.as_ref().unwrap().contains("syncing model"));
        assert!(app.connection_configured.unwrap());
        let mut written = Vec::new();
        for attempt in 0..if succeeds { 2 } else { MODEL_SYNC_ATTEMPTS } {
            let id = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let path = format!("{owner}/events");
                    let events = String::from_utf8(shell.cat(&path).await.unwrap()).unwrap();
                    if let Some(id) = events.lines().find_map(|line| {
                        line.strip_prefix("ctl:select-model ")?
                            .strip_suffix(" router::vendor/model")
                            .filter(|id| !written.iter().any(|old| old == id))
                    }) {
                        break id.to_owned();
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("selection written");
            written.push(id.clone());
            let status = if attempt == 1 && succeeds {
                UiInputStatus::Completed
            } else {
                UiInputStatus::Failed
            };
            let event = UiEvent::InputCompleted {
                submission_ids: vec![id],
                status,
                error: (status == UiInputStatus::Failed).then(|| "Model selection failed".into()),
            };
            app.dispatch(FileBackedEvent::ModelReceipt {
                owner: owner.clone(),
                event: event.clone(),
            });
            app.dispatch(FileBackedEvent::Ui(event));
            assert!(!app.last_input_failed);
            assert!(app.last_diagnostic_notice.is_none());
        }

        let (generation, result) = tasks.join_next().await.unwrap().unwrap();
        assert_eq!(result.is_ok(), succeeds);
        app.finish_post_login_model_sync(generation, result);
        assert!(!app.login.is_syncing_model());
        assert_eq!(received_reads.borrow().1, owner);
        let notice = app.notice.as_ref().unwrap();
        assert!(notice.contains("Setup complete"), "{notice}");
        if succeeds {
            assert!(notice.contains("model ready"), "{notice}");
        } else {
            assert_eq!(notice.kind, UiNoticeKind::Warning);
            assert!(
                notice.contains("Login saved; model sync deferred"),
                "{notice}"
            );
        }
        assert!(!app.last_input_failed);
        app.dispatch(FileBackedEvent::Ui(UiEvent::InputCompleted {
            submission_ids: vec!["ordinary-input".into()],
            status: UiInputStatus::Failed,
            error: Some("ordinary input failed".into()),
        }));
        assert!(app.last_input_failed);
    }
}
