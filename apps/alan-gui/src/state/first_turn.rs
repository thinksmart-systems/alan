//! Deliver pending input only to the Root reported by this launch.
use super::*;

impl Store {
    pub(super) fn handle_open_failure(&self, dir: &Path, project: Option<String>, err: String) {
        let inputs = self
            .pending_start_prompts
            .with(|map| map.remove(dir).unwrap_or_default());
        self.restore_launch(project, inputs);
        self.toast
            .set(Some((format!("Start failed: {err}"), false)));
    }

    fn restore_launch(&self, project: Option<String>, inputs: Vec<PendingStartPrompt>) {
        for (body, _, mounts) in inputs {
            if let Some(project) = &project {
                self.restore_draft(
                    crate::desktop::Target::Project(project.clone()),
                    body,
                    mounts,
                );
            } else {
                self.recover_blank(body);
            }
        }
    }

    pub(super) fn release_start_prompts(&self, key: &str, active: Option<&str>) {
        let Some(pending) = self.awaiting_root.with(|map| map.remove(key)) else {
            return;
        };
        if active == Some(&pending.root) {
            for (body, steer, mounts) in pending.inputs {
                let key = key.to_owned();
                let agent = pending.root.clone();
                self.send(if !steer && mounts.is_empty() {
                    Intent::FirstInput { key, agent, body }
                } else {
                    Intent::Submit {
                        key,
                        agent,
                        body,
                        steer,
                        mounts,
                    }
                });
            }
        } else {
            self.restore_launch(pending.project, pending.inputs);
            self.toast.set(Some((
                "Start target changed. Input withheld.".into(),
                false,
            )));
        }
    }
}
