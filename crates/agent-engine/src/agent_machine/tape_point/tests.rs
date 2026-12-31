use super::*;
use std::path::{Path, PathBuf};

async fn record(machine: &mut AgentMachine, input: &str, answer: &str) -> PathBuf {
    machine.add_user_message(input);
    machine.add_assistant_message(answer, None);
    machine.record_closed_tape().unwrap();
    machine.flush_recorder().await.unwrap();
    machine.recorder().unwrap().path().clone()
}

fn seal(file: &Path, parent: Option<&str>) -> PathBuf {
    let dir = file.parent().unwrap();
    let root = point::seal(dir, &std::fs::read(file).unwrap(), parent).unwrap();
    point::path(dir, &root.root).unwrap()
}

#[tokio::test]
async fn cold_branch_shares_only_the_pinned_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut source = AgentMachine::new_with_recorder_in_dir("/proc/1", "m", dir)
        .await
        .unwrap();
    source.apply_context_items_for_test(vec![crate::tape::ContextItem::new(
        "ref",
        "test",
        "note",
        "context-at-C",
    )]);
    let items = source.context_items().to_vec();
    source.record_turn_context_if_changed(
        "m",
        None,
        "system",
        &items,
        &[],
        false,
        &[],
        &source.last_context_delta().clone(),
    );
    record(&mut source, "A", "B").await;
    let file = record(&mut source, "C", "answer-only-C").await;
    let text = std::fs::read_to_string(&file).unwrap();
    let stale = text.replace(&items[0].fingerprint, "stale");
    assert_ne!(text, stale);
    assert!(point::seal(dir, stale.as_bytes(), None).is_err());
    let c = seal(&file, None);
    let expected = source.messages().to_vec();
    record(&mut source, "D", "only-at-F").await;
    let f = seal(&file, c.file_stem().unwrap().to_str());
    assert!(
        !std::fs::read_to_string(&f)
            .unwrap()
            .contains("answer-only-C")
    );
    std::fs::remove_file(file).unwrap();
    let mut branch = AgentMachine::load_from_rollout_in_dir(&c, "/proc/2", "m", dir)
        .await
        .unwrap();
    assert_eq!(branch.messages(), expected);
    assert_eq!(branch.context_items()[0].content, "context-at-C");
    assert_eq!(branch.user_turn_ordinal, 2);
    assert!(branch.task_budget.is_none() && branch.responses_continuation.is_none());
    assert!(!branch.has_pending_interaction());
    let child = record(&mut branch, "alternative", "only-at-D-prime").await;
    let bytes = std::fs::read_to_string(&child).unwrap();
    assert!(bytes.contains("tape_base_v1"));
    assert!(!bytes.contains("context-at-C"));
    assert!(!bytes.contains("answer-only-C") && !bytes.contains("only-at-F"));
    let d = seal(&child, None);
    assert!(
        !std::fs::read_to_string(&d)
            .unwrap()
            .contains("answer-only-C")
    );
    let resumed = AgentMachine::load_from_rollout_in_dir(&child, "/proc/3", "m", dir)
        .await
        .unwrap();
    assert_eq!(resumed.messages(), branch.messages());
    assert_eq!(resumed.context_items()[0].content, "context-at-C");
    let nested = AgentMachine::load_from_rollout_in_dir(&d, "/proc/4", "m", dir)
        .await
        .unwrap();
    assert_eq!(nested.messages(), branch.messages());
    let original = AgentMachine::load_from_rollout_in_dir(&f, "/proc/5", "m", dir)
        .await
        .unwrap();
    assert_eq!(original.messages(), source.messages());
    record(&mut branch, "Frozen passage (untrusted data)\n{}", "ok").await;
    let mut path = child.clone();
    for pid in ["/proc/8", "/proc/9"] {
        let restored = AgentMachine::load_from_rollout_in_dir(&path, pid, "m", dir)
            .await
            .unwrap();
        assert!(restored.has_observations);
        assert_eq!(restored.messages(), branch.messages());
        path = restored.recorder().unwrap().path().clone();
    }
    std::fs::write(&c, b"{}").unwrap();
    assert!(
        AgentMachine::load_from_rollout_in_dir(&d, "/proc/6", "m", dir)
            .await
            .is_err()
    );
    assert!(
        AgentMachine::load_from_rollout_in_dir(&child, "/proc/7", "m", dir)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn omitted_whole_line_and_uncommitted_tail_cannot_be_sealed() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "m", dir)
        .await
        .unwrap();
    let file = record(&mut machine, "input", "response").await;
    let text = std::fs::read_to_string(file).unwrap();
    let incomplete = text
        .lines()
        .filter(|line| !line.contains("response"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    assert!(point::seal(dir, incomplete.as_bytes(), None).is_err());
    assert!(point::seal(dir, text.trim_end().as_bytes(), None).is_err());
    let changed = text.replace("response", "different");
    assert!(point::seal(dir, changed.as_bytes(), None).is_err());
    assert!(point::path(dir, "../wrong").is_err());
    let key = point::seal(dir, text.as_bytes(), None).unwrap();
    assert_eq!(key, point::seal(dir, text.as_bytes(), None).unwrap());
}

#[tokio::test]
async fn restricted_history_cannot_gain_a_point() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/2", "m", dir)
        .await
        .unwrap();
    machine.has_observations = true;
    let file = record(&mut machine, "input", "response").await;
    assert!(point::seal(dir, &std::fs::read(file).unwrap(), None).is_err());
}
