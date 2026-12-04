//! Dogfood friction regressions: slash-trigger trap, CJK composer wrap, calm
//! runtime notices, and the user-requested stop line.

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn press(app: &mut FileBackedApp, code: KeyCode) -> Option<FileBackedAction> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn type_text(app: &mut FileBackedApp, text: &str) {
    for ch in text.chars() {
        press(app, KeyCode::Char(ch));
    }
}

#[test]
fn esc_on_bare_slash_trigger_clears_draft_so_retype_runs_the_command() {
    let mut app = FileBackedApp::new("/agent/root".into());
    press(&mut app, KeyCode::Char('/'));
    assert!(app.completion.is_some());
    assert!(press(&mut app, KeyCode::Esc).is_none());
    assert!(app.completion.is_none());
    assert_eq!(app.composer.text(), "", "bare trigger must not linger");

    // A real query is kept when the menu is dismissed.
    type_text(&mut app, "/he");
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.composer.text(), "/he");
}

#[test]
fn doubled_slash_known_command_is_not_sent_to_the_model() {
    let mut app = FileBackedApp::new("/agent/root".into());
    app.composer.set_text("//help");
    app.refresh_completion();
    let action = press(&mut app, KeyCode::Enter);
    assert!(
        !matches!(action, Some(FileBackedAction::Submit(_))),
        "{action:?}"
    );
    assert_eq!(app.composer.text(), "//help", "draft is kept for editing");
    assert!(app.notice.as_deref().is_some_and(|n| n.contains("/help")));

    // Path-like text that is not a known command still reaches the model.
    app.composer.set_text("//usr/share is odd");
    app.notice = None;
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        Some(FileBackedAction::Submit(_))
    ));
}

#[test]
fn long_cjk_draft_starts_on_the_prompt_row_with_cursor_at_its_end() {
    use ratatui::{Terminal, backend::TestBackend};
    let text = "你好，这是一个很长的中文输入测试，用于检查换行和光标位置是否正确，\
                以及宽字符在终端中的渲染情况是否合理。";
    let mut app = FileBackedApp::new("/agent/root".into());
    app.composer.set_text(text);
    let (width, height) = (60u16, 16u16);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| layout::draw(f, &app)).unwrap();
    let buffer = terminal.backend().buffer();
    let rows: Vec<String> = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer.cell((x, y)).unwrap().symbol())
                .collect()
        })
        .collect();
    let prompt = rows.iter().position(|r| r.starts_with(": ")).unwrap();
    // Wide glyphs occupy two cells; compare the visible text without padding.
    assert!(
        rows[prompt].replace(' ', "").starts_with(":你好"),
        "{rows:#?}"
    );
    assert!(rows[prompt + 1].starts_with("  否"), "{rows:#?}");
    let cursor = terminal.backend().cursor_position();
    let wrapped = app.composer_lines(width as usize);
    let last = wrapped.last().unwrap().to_string();
    assert_eq!(cursor.y as usize, prompt + wrapped.len() - 1);
    assert_eq!(
        cursor.x as usize,
        unicode_width::UnicodeWidthStr::width(last.as_str())
    );
}

#[test]
fn trust_posture_and_queue_resume_notices_are_calm_human_copy() {
    use alan_agent_protocol::{UiNoticeKind, UiNoticeSnapshot};
    let mut app = FileBackedApp::new("/agent/root".into());
    for (raw, expected) in [
        (
            "Trust posture set to ConfinedSmart (adaptive confined smart review enabled).",
            "Trust: smart — System 1 reviews risky actions inside the sandbox",
        ),
        (
            "Trust posture set to Governed (confirmation prompts enabled).",
            "Trust: governed — asks before risky actions",
        ),
        (
            "Trust posture set to ConfinedTrusted (confined trust enabled; OS sandbox active).",
            "Trust: trusted — runs without asking (OS sandbox still applies)",
        ),
        ("Input queue resumed", "Queue resumed"),
    ] {
        app.apply_ui_notice_snapshot(UiNoticeSnapshot::new(UiNoticeKind::Warning, raw));
        let notice = app.notice.as_ref().unwrap();
        assert_eq!(&**notice, expected);
        assert_eq!(notice.kind, UiNoticeKind::None, "no warning tone: {raw}");
    }
}

#[test]
fn stop_after_esc_is_one_calm_line_without_auto_continue_noise() {
    use alan_agent_protocol::{UiNoticeKind, UiNoticeSnapshot};
    let mut app = FileBackedApp::new("/agent/root".into());
    app.queue.apply(
        "/agent/root",
        Some(alan_agent_protocol::UiQueueSnapshot {
            known: true,
            revision: 1,
            paused: true,
            ..Default::default()
        }),
    );
    app.auto_continue_on_empty_cancel = true;
    app.notice = Some("Stopped".into());
    app.apply_ui_notice_snapshot(UiNoticeSnapshot::new(
        UiNoticeKind::Warning,
        "Input queue paused; use /continue or /discard for queued work",
    ));
    assert_eq!(
        app.notice.as_deref(),
        Some("Stopped"),
        "empty stop never asks for /continue"
    );
    assert!(app.take_ready_auto_continue_on_empty_cancel());
    app.apply_ui_notice_snapshot(UiNoticeSnapshot::new(
        UiNoticeKind::Warning,
        "Input queue resumed",
    ));
    assert_eq!(app.notice.as_deref(), Some("Stopped"));
    assert_eq!(interrupt::stopped_message(&app), "Stopped");

    if let Some(q) = app.queue.snapshot.as_mut() {
        q.pending_submission_ids.push("next".into());
    }
    assert_eq!(
        interrupt::stopped_message(&app),
        "Stopped · queued input continues"
    );
}

#[test]
fn ctrl_c_clears_running_draft_before_interrupting() {
    let mut app = FileBackedApp::new("/agent/root".into());
    app.activity = alan_agent_protocol::UiActivitySnapshot::running(1);
    app.composer.set_text("half-typed follow-up");
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(app.handle_key(ctrl_c).is_none());
    assert_eq!(app.composer.text(), "");
    assert_eq!(app.notice.as_deref(), Some("Draft cleared"));
    assert!(matches!(
        app.handle_key(ctrl_c),
        Some(FileBackedAction::Interrupt)
    ));
}

#[test]
fn housekeeping_is_a_muted_status_cue_not_an_attention_item() {
    let mut app = FileBackedApp::new("/agent/root".into());
    app.queue.apply(
        "/agent/root",
        Some(alan_agent_protocol::UiQueueSnapshot {
            known: true,
            revision: 1,
            deferred: true,
            ..Default::default()
        }),
    );
    assert!(app.attention_labels().is_empty());
    let row2 = status_bar::row2_line(&app, 100).to_string();
    assert!(row2.contains("Updating memory…"), "{row2}");
    assert!(app.queue.label().contains("housekeeping"));
}

#[test]
fn ctrl_c_with_active_form_preserves_hidden_composer_draft() {
    let mut app = FileBackedApp::new("/agent/root".into());
    app.activity = alan_agent_protocol::UiActivitySnapshot::running(1);
    app.composer.set_text("hidden follow-up draft");
    app.form = Some(crate::form::FormState::new(
        "r0".into(),
        ["first", "second"]
            .into_iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id": id,
                    "label": id,
                    "prompt": "Answer?",
                    "kind": "text",
                    "required": false
                }))
                .unwrap()
            })
            .collect(),
    ));
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    let action = app.handle_key(ctrl_c);
    assert!(matches!(action, Some(FileBackedAction::Interrupt)));
    assert_eq!(app.composer.text(), "hidden follow-up draft");
}
