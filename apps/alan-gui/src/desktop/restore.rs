use super::*;

impl Store {
    pub(crate) fn draft_and_stage_for_agent(
        &self,
        boot: &str,
        agent: &str,
        primary: bool,
        active_stage: &str,
    ) -> (String, String) {
        let matches_agent =
            |path: &str| (primary && path == "/agent/root") || (!agent.is_empty() && path == agent);
        let owns_draft = match self.desktop.owner.get_untracked() {
            Target::Agent(owner_boot, owner_path) => {
                owner_boot == boot && matches_agent(&owner_path)
            }
            _ => {
                self.focus.get_untracked().as_deref() == Some(boot)
                    && self.instances.with_untracked(|list| {
                        list.iter()
                            .find(|i| i.key() == boot)
                            .is_some_and(|i| matches_agent(&i.agent_path()))
                    })
            }
        };
        if owns_draft {
            return (self.draft.get_untracked(), active_stage.to_string());
        }
        self.desktop.drafts.with_untracked(|map| {
            for (target, draft) in map {
                if let Target::Agent(t_boot, t_path) = target
                    && t_boot == boot
                    && matches_agent(t_path)
                {
                    return (draft.text.clone(), draft.stage.to_wire().to_string());
                }
            }
            (String::new(), "conversation".to_string())
        })
    }
}

#[cfg(test)]
mod tests;
