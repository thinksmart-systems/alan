//! Deliver pending input only to the Root reported by this launch.
use super::*;
use crate::desktop::Target;

impl Store {
    pub(super) fn start_with_input(
        &self,
        project: &ProjectRecordDto,
        body: String,
        steer: bool,
        mounts: Vec<MountChip>,
    ) -> Result<(), String> {
        let dir = &project.canonical_root_path;
        if self.has_project_boot(dir) {
            return Err("Select the running instance before sending".into());
        }
        if self.is_starting_project(dir)
            && !self.pending_start_prompts.with(|m| m.contains_key(dir))
        {
            return Err("A separate instance is starting. Select it before sending".into());
        }
        self.pending_start_prompts
            .with(|m| enqueue_start_prompt(m, dir, body, steer, mounts.clone()));
        self.spawn_project_host(
            dir.clone(),
            self.default_mode.get_untracked(),
            self.default_posture.get_untracked(),
            mounts,
            None,
            None,
        );
        Ok(())
    }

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
                self.restore_draft(Target::Project(project.clone()), body, mounts);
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
            // A launch may finish after focus has moved to another tile.
            self.desktop.rebind(
                Target::Agent(key.into(), "/agent/root".into()),
                &Target::Agent(key.into(), pending.root.clone()),
            );
            for (body, steer, mounts) in pending.inputs {
                let key = key.to_owned();
                let agent = pending.root.clone();
                let model = self.desktop.chat_model(&key, &agent);
                self.send(if !steer && mounts.is_empty() {
                    Intent::FirstInput {
                        key,
                        agent,
                        body,
                        model,
                    }
                } else {
                    Intent::Submit {
                        model,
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
