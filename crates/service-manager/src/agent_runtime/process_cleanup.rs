use std::{sync::Weak, time::Duration};

use alan_kernel::Pid;

use super::{AgentRuntimeService, wait_for_process_exit};

pub(super) struct ProcessCleanup {
    service: Weak<AgentRuntimeService>,
    pid: Pid,
    budget: Option<alan_agent_engine::TaskBudgetBinding>,
}

impl ProcessCleanup {
    pub(super) fn new(service: Weak<AgentRuntimeService>, pid: Pid) -> Self {
        Self {
            service,
            pid,
            budget: None,
        }
    }

    pub(super) fn bind_budget(&mut self, budget: alan_agent_engine::TaskBudgetBinding) {
        self.budget = Some(budget);
    }
}

impl Drop for ProcessCleanup {
    fn drop(&mut self) {
        if let Some(budget) = &self.budget {
            budget.process_exited();
        }
        let service = self.service.clone();
        let pid = self.pid;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Some(service) = service.upgrade() {
                    if let Err(error) =
                        wait_for_process_exit(&service.procfs, pid, Duration::from_secs(12)).await
                    {
                        tracing::warn!(pid = pid.as_u64(), %error, "Agent Process cleanup deferred");
                        return;
                    }
                    let managed_root = service
                        .root_runtime_handles
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains_key(&pid.as_u64());
                    if managed_root {
                        return;
                    }
                    if let Err(error) = service.release_process(pid).await {
                        tracing::warn!(pid = pid.as_u64(), %error, "Agent Process cleanup failed");
                    }
                }
            });
        }
    }
}
