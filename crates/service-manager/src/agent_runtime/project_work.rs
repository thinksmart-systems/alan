use super::{AgentRuntimeService, RuntimeHandle};

impl AgentRuntimeService {
    pub(crate) fn project_root(
        &self,
        store: &alan_agent_engine::ProjectWorkstreamStoreRef,
    ) -> Option<(u64, RuntimeHandle)> {
        let pid = (*self.active_root_pid.lock().ok()?)?;
        let templates = self.process_templates.lock().ok()?;
        let t = templates.get(&pid)?;
        if t.ephemeral_rollout
            || t.process.ephemeral_context
            || &t.process.project_startup_context.as_ref()?.store != store
        {
            return None;
        }
        drop(templates);
        Some((
            pid,
            self.root_runtime_handles.lock().ok()?.get(&pid)?.clone(),
        ))
    }

    /// Keep a Root's registry paired with its own launch binding. A different
    /// session under the same boot may lack that binding.
    pub(crate) fn project_workstreams(
        &self,
        store: &alan_agent_engine::ProjectWorkstreamStoreRef,
    ) -> Vec<(u64, alan_agent_engine::runtime::DispatchObservation)> {
        let mut roots: Vec<_> = self
            .process_templates
            .lock()
            .expect("process templates mutex poisoned")
            .iter()
            .filter(|(_, t)| {
                !t.ephemeral_rollout
                    && !t.process.ephemeral_context
                    && t.process
                        .project_startup_context
                        .as_ref()
                        .is_some_and(|c| c.store == *store)
            })
            .map(|(&pid, _)| pid)
            .collect();
        roots.sort_unstable();
        let handles = self
            .root_runtime_handles
            .lock()
            .expect("Root runtime handles mutex poisoned");
        roots
            .into_iter()
            .filter_map(|pid| Some((pid, handles.get(&pid)?.dispatch_observations())))
            .flat_map(|(pid, entries)| entries.into_iter().map(move |entry| (pid, entry)))
            .collect()
    }
}
