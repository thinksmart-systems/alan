//! History belongs to the attached workstation. Closing or reopening the sheet
//! can check a pending switch but cannot issue the same command again.
use super::{AlanIosController, MessageStatus, TapeEntry};
use crate::history::{
    HistoryCatalog, ResumeOutcome, observe_resume, read_history, resume_confirmed,
};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryAction {
    Open,
    Recent(Option<String>),
    Evidence(String, Arc<alan_agent_protocol::continuity::Observation>),
    Choose(String),
    Confirm(String),
    Cancel,
    Close,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HistoryPanel {
    #[default]
    Closed,
    Loading,
    Browse(Arc<HistoryCatalog>),
    Messages(Arc<super::recent::Conversation>),
    Confirm(Arc<HistoryCatalog>, String),
    Switching,
    Pending(Arc<HistoryCatalog>, String),
    Restored,
    RootChanged,
    Problem(String),
}

impl HistoryPanel {
    fn problem(message: &str) -> Self {
        Self::Problem(message.to_owned())
    }

    fn dismissed(&self) -> Self {
        match self {
            Self::Pending(..) => self.clone(),
            _ => Self::Closed,
        }
    }
}

impl AlanIosController {
    fn has_unfinished_input(&self) -> bool {
        !self.capture_draft.trim().is_empty()
            || self
                .guidance_drafts
                .values()
                .chain(self.yield_drafts.values())
                .any(|s| !s.trim().is_empty())
            || self.tape_by_agent.values().flatten().any(|entry| {
                matches!(
                    entry,
                    TapeEntry::User {
                        status: MessageStatus::Waiting { .. } | MessageStatus::Unknown,
                        ..
                    }
                )
            })
    }

    pub(super) fn expire_history(&mut self, snapshot: &super::MobileSnapshot) {
        let changed = self.snapshot.root_agent != snapshot.root_agent;
        let stale = match &self.history {
            HistoryPanel::Messages(view) => {
                !snapshot.workstreams.iter().any(|ws| {
                    ws.agent_path == view.path
                        && view.evidence.as_ref().is_none_or(|(expected, _)| {
                            ws.continuity
                                .as_ref()
                                .is_some_and(|(current, _)| current.same_source(expected))
                        })
                }) || (snapshot.root_agent.as_ref() == Some(&view.path)) != view.root
            }
            HistoryPanel::Browse(_) | HistoryPanel::Confirm(..) | HistoryPanel::Restored => changed,
            _ => false,
        };
        if stale {
            self.history = HistoryPanel::problem("The session changed. Refresh before continuing.");
        }
    }

    pub(super) fn dismiss_history(&mut self) {
        self.history = self.history.dismissed();
    }

    pub(super) async fn history_action(&mut self, action: HistoryAction) {
        use HistoryAction as Action;
        use HistoryPanel as Panel;
        if matches!(action, Action::Close) || self.in_background || !self.is_connected() {
            self.dismiss_history();
            return;
        }
        let Some(shell) = self.attachment.as_ref().map(|a| a.shell.clone()) else {
            return;
        };
        let state = self.history.clone();
        self.history = match (action, state) {
            (Action::Open, Panel::Pending(catalog, id)) => {
                let Ok(outcome) = observe_resume(&shell, &catalog, &id).await else {
                    return;
                };
                // A delayed observation cannot replace a newer composer choice.
                self.finish_history_switch(outcome).await
            }
            (Action::Recent(_) | Action::Evidence(..), Panel::Pending(..)) => return,
            (Action::Evidence(path, expected), _) => {
                match self.inspect_evidence(&shell, &path, expected).await {
                    Some(view) => Panel::Messages(Arc::new(view)),
                    None => {
                        Panel::problem("Evidence unavailable or changed. Refresh this workstream.")
                    }
                }
            }
            (Action::Recent(target), _) => {
                match self.recent_messages(&shell, target.as_deref()).await {
                    Some(view) => Panel::Messages(Arc::new(view)),
                    None => {
                        Panel::problem("Messages unavailable. Check the workstation and try again.")
                    }
                }
            }
            (Action::Open, _) => match read_history(&shell).await {
                Ok(catalog) => Panel::Browse(Arc::new(catalog)),
                Err(_) => Panel::problem("History is unavailable on this workstation."),
            },
            (Action::Choose(id), Panel::Browse(catalog)) if catalog.can_resume(&id) => {
                Panel::Confirm(catalog, id)
            }
            (Action::Cancel, Panel::Confirm(catalog, _)) => Panel::Browse(catalog),
            (Action::Confirm(id), Panel::Confirm(catalog, selected)) if id == selected => {
                if self.has_unfinished_input() {
                    Panel::problem(
                        "Finish your drafts and check outstanding messages before switching.",
                    )
                } else if !self.snapshot.yields.is_empty() {
                    Panel::problem("Finish pending decisions before switching.")
                } else {
                    self.history = Panel::Pending(catalog.clone(), id.clone());
                    match resume_confirmed(&shell, &catalog, &id).await {
                        Ok(ResumeOutcome::Unconfirmed) => return,
                        Ok(outcome) => {
                            // Only the explicit switch can reset an empty composer.
                            self.set_selected_capture_agent(None);
                            self.finish_history_switch(outcome).await
                        }
                        Err(err) => Panel::problem(&err.to_string()),
                    }
                }
            }
            // A second tap or an event from an old sheet is never authority.
            _ => return,
        };
    }

    pub(crate) async fn finish_history_switch(&mut self, outcome: ResumeOutcome) -> HistoryPanel {
        if outcome == ResumeOutcome::Unconfirmed {
            return self.history.clone();
        }
        if self.refresh_once().await.is_err() {
            return HistoryPanel::problem(
                "The session switched. Refresh Alan to see the new work.",
            );
        }
        if let ResumeOutcome::Confirmed { boot_id, pid } = outcome {
            // A different device may replace the verified Root before this
            // refresh. Its receipt must not be applied to the next process.
            if self.host_boot_id.as_ref() != Some(&boot_id)
                || self.snapshot.root_agent.as_ref() != Some(&format!("/agent/{pid}"))
            {
                return HistoryPanel::problem("The session changed. Refresh before continuing.");
            }
            HistoryPanel::Restored
        } else {
            HistoryPanel::RootChanged
        }
    }
}
