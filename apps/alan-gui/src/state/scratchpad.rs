use super::*;

impl Store {
    pub fn open_scratchpad(&self) {
        if let Some(existing) = self
            .instances
            .with_untracked(|list| list.iter().find(|i| i.is_scratchpad()).cloned())
        {
            self.select_instance(existing.key());
        } else if let Err(e) = self.start_scratchpad(None) {
            self.toast.set(Some((e, false)));
        }
    }

    pub(crate) fn start_scratchpad(&self, body: Option<String>) -> Result<(), String> {
        if self.quitting.get_untracked() {
            return Err("Alan is stopping".into());
        }
        let dir = std::env::temp_dir().join(format!(
            "alan-scratch-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        std::fs::create_dir(&dir).map_err(|e| format!("Quick Chat failed: {e}"))?;
        if let Some(body) = body {
            self.pending_start_prompts
                .with(|m| enqueue_start_prompt(m, &dir, body, false, vec![]));
        }
        self.spawn_project_host(
            dir,
            LaunchMode::Ephemeral,
            self.default_posture.get_untracked(),
            Vec::new(),
            true,
        );
        Ok(())
    }
}
