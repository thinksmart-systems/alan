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
    change(&mut pins);
    let mut out = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut out, &pins)?;
    out.flush()?;
    out.as_file().sync_all()?;
    out.persist(&path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub(crate) async fn respond(
    session: &Session,
    agent: &str,
    request: &str,
    follow: Option<&(String, Option<String>)>,
    bytes: &[u8],
) -> Result<bool> {
    let pin = prepare(session, agent, request, follow).await;
    session.respond(agent, request, bytes).await?;
    Ok(match pin {
        Some(pin) => pin.confirm(),
        None => !matches!(follow, Some((_, Some(_)))),
    })
}

async fn prepare(
    session: &Session,
    agent: &str,
    request: &str,
    follow: Option<&(String, Option<String>)>,
) -> Option<Pin> {
    let (submission, Some(project_key)) = follow? else {
        return None;
    };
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
    };
    edit(|pins| {
        pins.retain(|p| p.key != pin.key);
        pins.insert(0, pin.clone());
        pins.truncate(8);
    })
    .ok()?;
    Some(pin)
}

impl Pin {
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
        if pin.delivered && pin.key.2 == pin.target.submission {
            let req = serde_json::json!({"op":"read_project_reply","boot_id":session.boot_id,"decision":pin.target});
            if let Ok(response) = session.local_query::<Response>(&req).await
                && response.boot_id == session.boot_id
            {
                text = response.project_reply;
            }
        }
        rows.push(Recovered {
            boot: session.boot_id.clone(),
            pin,
            text,
        });
    }
    let _ = tx.send(Update::Recovered(rows));
}

impl Store {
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
                        replies
                            .push((row.pin.key.clone(), format!("{label} · History  {preview}")));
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
