//! Desktop bookmarks only. The local Host checks the current project binding
//! and the original recording. Never resume a Process to recover a reply.
use super::{ReplyKey, Store};
use crate::{client::Session, worker::Update};
use alan_agent_protocol::continuity::DecisionRef;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pin {
    key: ReplyKey,
    target: DecisionRef,
    delivered: bool,
    #[serde(default)]
    pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    boot: String,
    pin: Pin,
    text: Option<String>,
}

fn path() -> Result<std::path::PathBuf> {
    Ok(crate::prefs::prefs_path()
        .context("No desktop settings directory")?
        .with_file_name("reviewed-decisions.json"))
}

fn load() -> Result<Vec<Pin>> {
    let path = path()?;
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= 65536,
        "Invalid decision references"
    );
    let pins: Vec<Pin> = serde_json::from_reader(fs::File::open(path)?)?;
    ensure!(pins.len() <= 8, "Too many decision references");
    Ok(pins)
}

fn edit(change: impl FnOnce(&mut Vec<Pin>)) -> Result<()> {
    let path = path()?;
    let dir = path.parent().context("Missing preferences directory")?;
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.try_lock()?;
    let mut pins = load()?;
    let before = pins.clone();
    change(&mut pins);
    if pins == before {
        return Ok(());
    }
    let mut out = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut out, &pins)?;
    out.flush()?;
    out.as_file().sync_all()?;
    out.persist(&path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Follow {
    pub submission: String,
    pub project: Option<String>,
    pub origin: Option<(String, std::path::PathBuf)>,
}

pub(crate) async fn respond(
    session: &Session,
    agent: &str,
    request: &str,
    follow: Option<&Follow>,
    bytes: &[u8],
) -> Result<bool> {
    if let Some(f) = follow
        && let Some(expected) = &f.origin
    {
        let actual = session
            .confirmed_project(agent, &f.submission)
            .await
            .context("Project access changed. Answer withheld.")?;
        ensure!(
            &actual == expected && Some(&actual.0) == f.project.as_ref(),
            "Project changed. Answer withheld."
        );
    }
    let pin = prepare(session, agent, request, follow, false).await;
    session.respond(agent, request, bytes).await?;
    Ok(match pin {
        Some(pin) => pin.confirm(),
        None => follow.is_none_or(|f| f.project.is_none()),
    })
}

async fn prepare(
    session: &Session,
    agent: &str,
    request: &str,
    follow: Option<&Follow>,
    pending: bool,
) -> Option<Pin> {
    let f = follow?;
    let submission = &f.submission;
    let project_key = f.project.as_ref()?;
    if !crate::state::same_dir(
        &crate::discovery::canonical_runtime_dir()?,
        &session.runtime_dir,
    ) {
        return None;
    }
    let h = crate::session_snapshot::read_history_continuity(session, agent, false).await?;
    let pin = Pin {
        key: (session.boot_id.clone(), agent.into(), submission.clone()),
        target: DecisionRef {
            project_key: project_key.clone(),
            scope: h.session_scope?,
            rollout_id: h.current_rollout_id?,
            submission: submission.clone(),
            request: request.into(),
        },
        delivered: false,
        pending,
    };
    edit(|pins| pin.record(pins)).ok()?;
    Some(pin)
}

/// A reference only. Do not turn a late observation into a retry of an uncertain delivery.
pub(crate) async fn observe_question(
    session: &Session,
    agent: &str,
    request: &str,
    submission: &str,
    project: &str,
) {
    let f = Follow {
        submission: submission.into(),
        project: Some(project.into()),
        origin: None,
    };
    prepare(session, agent, request, Some(&f), true).await;
}

impl Pin {
    fn record(&self, pins: &mut Vec<Pin>) {
        if self.pending && pins.iter().any(|p| p.target == self.target) {
            return;
        }
        pins.retain(|p| p.key != self.key);
        pins.insert(0, self.clone());
        pins.truncate(8);
    }

    // Same-boot requests must be answered through the live Process. A consumed
    // reference with no ACK stays visible as uncertain, never as a question.
    fn readable(&self, boot: &str) -> bool {
        if self.key.2 != self.target.submission {
            return false;
        }
        match (self.pending, self.delivered) {
            (true, false) => self.key.0 != boot,
            (false, true) => true,
            _ => false,
        }
    }

    fn claim(&mut self, target: &DecisionRef) -> bool {
        if !self.pending || self.delivered || &self.target != target {
            return false;
        }
        self.pending = false;
        true
    }

    fn confirm(self) -> bool {
        let mut confirmed = false;
        let result = edit(|pins| {
            if let Some(p) = pins.iter_mut().find(|p| **p == self) {
                p.delivered = true;
                confirmed = true;
            }
        });
        result.is_ok() && confirmed
    }
}

#[derive(Deserialize)]
struct Response {
    boot_id: String,
    project_reply: Option<String>,
    project_question: Option<String>,
}

pub(crate) async fn restore(session: Session, tx: UnboundedSender<Update>) {
    let Ok(pins) = load() else {
        let _ = tx.send(Update::Receipt {
            key: session.boot_id,
            message: "Check project history · unreadable decision references".into(),
            ok: false,
        });
        return;
    };
    let mut rows = Vec::new();
    for pin in pins {
        let mut text = None;
        if pin.readable(&session.boot_id) {
            let req = serde_json::json!({"op":"read_project_reply","boot_id":session.boot_id,"decision":pin.target,"question":pin.pending});
            if let Ok(response) = session.local_query::<Response>(&req).await
                && response.boot_id == session.boot_id
            {
                text = if pin.pending {
                    response.project_question
                } else {
                    response.project_reply
                };
            }
        }
        if pin.pending && text.is_none() {
            continue;
        }
        rows.push(Recovered {
            boot: session.boot_id.clone(),
            pin,
            text,
        });
    }
    let _ = tx.send(Update::Recovered(rows));
}

/// Consume before sending. A lost ACK must never enable a second continuation.
pub(crate) fn claim(target: &DecisionRef) -> Result<()> {
    let mut found = false;
    edit(|pins| {
        for pin in pins {
            if pin.claim(target) {
                found = true;
            }
        }
    })?;
    ensure!(found, "Question already handled. Check project history.");
    Ok(())
}

impl Store {
    pub(crate) fn interrupted(&self, key: &ReplyKey) -> Option<(DecisionRef, String)> {
        let boot = crate::desktop::delegation::dispatch::root(*self)?;
        self.recovered.with(|rows| {
            let row = rows
                .iter()
                .find(|r| r.boot == boot && &r.pin.key == key && r.pin.pending)?;
            Some((row.pin.target.clone(), row.text.clone()?))
        })
    }

    pub(crate) fn revisit(&self, key: &ReplyKey) {
        let Some((target, prompt)) = self.interrupted(key) else {
            return;
        };
        let Some(boot) = crate::desktop::delegation::dispatch::root(*self) else {
            return;
        };
        let dir = self.projects.with_untracked(|ps| {
            ps.iter()
                .find(|p| p.project_key == target.project_key)
                .map(|p| p.canonical_root_path.clone())
        });
        if let Some(dir) = dir {
            crate::desktop::delegation::dispatch::choose_goal(
                *self,
                &boot,
                &target.project_key,
                &dir,
                String::new(),
                Some((target.clone(), prompt)),
            );
        }
    }

    pub(crate) fn retire_question(&self, target: &DecisionRef) {
        let key = self.recovered.with_untracked(|rows| {
            rows.iter()
                .find(|r| r.pin.target == *target)
                .map(|r| r.pin.key.clone())
        });
        if let Some(key) = key {
            self.dismiss_reply(&key)
        }
    }

    pub(crate) fn root_replies(&self) -> Vec<(ReplyKey, String)> {
        let mut replies = self.live_replies();
        self.with_focused(|i| {
            if !i.focused_root() {
                return;
            }
            self.recovered.with(|rows| {
                self.projects.with(|projects| {
                    for row in rows {
                        if row.boot != i.key() || replies.iter().any(|(key, _)| key == &row.pin.key)
                        {
                            continue;
                        }
                        let project = projects
                            .iter()
                            .find(|p| p.project_key == row.pin.target.project_key);
                        let label = project
                            .map(|p| p.decision_label(projects))
                            .unwrap_or_else(|| "Project unavailable".into());
                        let preview = project
                            .and(row.text.as_deref())
                            .map(|s| crate::state::preview(s, 180))
                            .unwrap_or_else(|| "Unverified · check project history".into());
                        let status = if row.pin.pending {
                            "Interrupted · unanswered"
                        } else {
                            "History"
                        };
                        replies.push((
                            row.pin.key.clone(),
                            format!("{label} · {status}  {preview}"),
                        ));
                    }
                })
            });
        });
        replies
    }
    pub(crate) fn dismiss_reply(&self, key: &ReplyKey) {
        if edit(|pins| pins.retain(|p| &p.key != key)).is_err() {
            self.toast
                .set(Some(("Could not save dismissal".into(), false)));
        }
        self.answered.update(|ids| ids.retain(|id| id != key));
        self.recovered
            .update(|rows| rows.retain(|r| &r.pin.key != key));
    }
}

#[test]
fn only_the_recorded_unanswered_question_can_be_consumed_once() {
    let pending = Pin {
        key: ("boot".into(), "/agent/12".into(), "a".into()),
        target: DecisionRef {
            project_key: "alpha".into(),
            scope: "scope".into(),
            rollout_id: "rollout".into(),
            submission: "a".into(),
            request: "r".into(),
        },
        delivered: false,
        pending: true,
    };
    let mut other = pending.clone();
    other.key.1 = "/agent/13".into();
    other.target.project_key = "beta".into();
    let mut pins = Vec::new();
    pending.record(&mut pins);
    other.record(&mut pins);
    assert_eq!(pins, [other.clone(), pending.clone()]);
    assert!(!pins[0].claim(&pending.target));
    assert!(!pins[1].readable("boot"));
    assert!(pins[1].readable("new"));
    assert!(pins[1].claim(&pending.target));
    assert!(!pins[1].readable("new"));
    pending.record(&mut pins);
    assert!(!pins[1].claim(&pending.target));
    assert_eq!(pins[0], other);
    let mut sending = other.clone();
    sending.pending = false;
    sending.record(&mut pins);
    assert_eq!(pins[0], sending);
    sending.delivered = true;
    sending.record(&mut pins);
    other.record(&mut pins);
    assert_eq!(pins[0], sending);
    assert!(pins[0].readable("new"));
    assert!(pins[0].readable("boot"));
    assert!(!pins[0].claim(&other.target));
    pins[0].pending = true;
    assert!(!pins[0].claim(&other.target));
    assert!(!pins[0].readable("new"));
    pins[0].delivered = false;
    pins[0].key.2 = "unrelated".into();
    assert!(!pins[0].readable("new"));
}

#[test]
fn interrupted_review_requires_the_exact_row_and_current_host() {
    use crate::desktop::delegation::dispatch;
    use nsh_core::prelude::*;
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        dispatch::test_root(store, "now");
        assert_eq!(dispatch::root(store).as_deref(), Some("now"));
        use crate::desktop::scope::{HostScope, MachineScope};
        store
            .desktop
            .scope
            .set(MachineScope::Host(HostScope::LocalVm));
        assert!(dispatch::root(store).is_none());
        store.desktop.scope.set(MachineScope::All);
        assert_eq!(dispatch::root(store).as_deref(), Some("now"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        store.projects.set(vec![
            serde_json::from_value(serde_json::json!({
                "project_key":"p","canonical_root_path":path
            }))
            .unwrap(),
        ]);
        let target = DecisionRef {
            project_key: "p".into(),
            scope: "s".into(),
            rollout_id: "r".into(),
            submission: "i".into(),
            request: "q".into(),
        };
        let key = ("then".into(), "/agent/12".into(), "i".into());
        let mut row = Recovered {
            boot: "before".into(),
            pin: Pin {
                key: key.clone(),
                target: target.clone(),
                pending: true,
                delivered: false,
            },
            text: Some("Title?".into()),
        };
        store.recovered.set(vec![row.clone()]);
        assert!(store.interrupted(&key).is_none());
        row.boot = "now".into();
        row.pin.pending = false;
        store.recovered.set(vec![row.clone()]);
        assert!(store.interrupted(&key).is_none());
        row.pin.pending = true;
        store.recovered.set(vec![row]);
        assert!(
            store
                .interrupted(&("then".into(), "/agent/13".into(), "i".into()))
                .is_none()
        );
        assert_eq!(store.root_replies().len(), 1);
        assert_eq!(store.root_replies()[0].0, key);
        dispatch::choose(store, "other", "p", &path);
        assert!(store.desktop.dispatch.get().is_none());
        dispatch::choose(store, "now", "missing", &path);
        assert!(store.desktop.dispatch.get().is_none());
        dispatch::choose(store, "now", "p", &path);
        let fresh = store.desktop.dispatch.get().unwrap();
        assert!(fresh.interrupted.is_none());
        use std::os::unix::fs::MetadataExt;
        let meta = path.metadata().unwrap();
        assert_eq!((fresh.device, fresh.inode), (meta.dev(), meta.ino()));
        store.desktop.dispatch.set(None);
        store.revisit(&key);
        let request = store.desktop.dispatch.get().unwrap();
        assert_eq!(request.directory, path);
        assert_eq!(request.interrupted, Some((target, "Title?".into())));
        assert_eq!(request.boot_id, "now");
        assert!(request.goal.is_empty());
    });
}

#[test]
fn pending_claim_survives_a_lost_ack_and_desktop_restart() {
    // Test the on-disk lock and replacement across fresh processes without
    // changing HOME in the parent or touching a real desktop's preferences.
    const PHASE: &str = "ALAN_TEST_PENDING_CLAIM";
    let Ok(phase) = std::env::var(PHASE) else {
        let home = tempfile::tempdir().unwrap();
        for step in ["initial", "reopened"] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "submissions::recovery::pending_claim_survives_a_lost_ack_and_desktop_restart",
                ])
                .env("HOME", home.path())
                .env(PHASE, step)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        }
        return;
    };
    let target = DecisionRef {
        project_key: "alpha".into(),
        scope: "s".into(),
        rollout_id: "r".into(),
        submission: "i".into(),
        request: "q".into(),
    };
    let mut beta = target.clone();
    beta.project_key = "beta".into();
    if phase == "initial" {
        assert!(load().unwrap().is_empty());
        assert!(claim(&target).is_err());
        let pin = Pin {
            key: ("old".into(), "/agent/12".into(), "i".into()),
            target: target.clone(),
            delivered: false,
            pending: true,
        };
        edit(|pins| pin.record(pins)).unwrap();
        assert!(claim(&beta).is_err());
        assert_eq!(load().unwrap(), [pin]);
        claim(&target).unwrap();
        // No acknowledgement arrives before the desktop exits.
    } else {
        assert_eq!(phase, "reopened");
        let saved = load().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].target, target);
        assert!(!saved[0].pending);
        assert!(!saved[0].delivered);
        assert!(claim(&target).is_err());
        assert!(claim(&beta).is_err());
    }
}
