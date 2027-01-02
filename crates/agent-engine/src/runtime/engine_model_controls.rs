//! Model selection and capture at the Process loop's serialized intake boundary.
use super::*;
use crate::runtime::model_binding::{CallableIdentity, CapturedCallable, DEFAULT_GENERATION_ROLE};

pub(super) const NO_CONFIRMED_CALLABLE: &str =
    "No confirmed callable binding; generation input not admitted.";

#[derive(Debug)]
pub(super) struct NoConfirmedCallable;
impl std::fmt::Display for NoConfirmedCallable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NO_CONFIRMED_CALLABLE)
    }
}
impl std::error::Error for NoConfirmedCallable {}

fn is_direct_command(input: &Submission) -> bool {
    input.intent == alan_agent_protocol::InputIntent::Command
        && matches!(input.op, alan_agent_protocol::Op::Input { .. })
}

impl RuntimeSubmissionQueues {
    pub(super) async fn initialize_bindings(
        &self,
        config: &crate::Config,
        intent: crate::RequestControlIntent,
    ) -> Result<()> {
        let environment = self.environment.as_ref().context("missing environment")?;
        let mut bindings = environment.model_bindings.lock().await;
        bindings.runtime_intent = intent;
        let recovered = self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .confirmed_binding
            .clone();
        if recovered.is_none()
            && let Some(authority) = &bindings.authority
        {
            bindings.confirmed = authority.capture_initial().await?;
            return Ok(());
        }
        bindings.confirmed = Some(if let Some(binding) = recovered {
            let authority = bindings
                .authority
                .as_ref()
                .context("confirmed selection restore authority unavailable")?;
            authority.restore(&binding.callable_binding).await?
        } else if let Some(authority) = &bindings.authority {
            authority.capture(None).await?
        } else {
            let uses_role = environment.has_default_generation_role();
            CapturedCallable {
                identity: CallableIdentity {
                    profile: environment.llm_connection_name().to_owned(),
                    provider: config.llm_provider.as_str().into(),
                    model: config.effective_model().into(),
                    credential_ref: None,
                    revision: "namespace-launch".into(),
                },
                root: environment.root_transport(),
                connection: if uses_role {
                    DEFAULT_GENERATION_ROLE.into()
                } else {
                    environment.llm_connection_name().to_owned()
                },
                config: config.clone(),
            }
        });
        Ok(())
    }

    pub(super) async fn capture_input(&self, input: &Submission) -> Result<()> {
        // Deterministic commands and authenticated MCP file calls do not need generation.
        let is_mcp_file = crate::runtime::mcp::inbox::is_submission(input)
            && self
                .environment
                .as_ref()
                .is_some_and(|env| env.mcp_inbox().contains(&input.id));
        if is_direct_command(input) || is_mcp_file {
            return Ok(());
        }
        if !matches!(
            input.op,
            alan_agent_protocol::Op::Turn { .. } | alan_agent_protocol::Op::Input { .. }
        ) {
            return Ok(());
        }
        if self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .admitted_ids
            .contains(&input.id)
        {
            return Ok(());
        }
        let Some(environment) = &self.environment else {
            return Ok(());
        };
        let mut bindings = environment.model_bindings.lock().await;
        if let Some(authority) = bindings.authority.clone()
            && let Some(confirmed) = bindings.confirmed.as_mut()
        {
            authority.refresh_callable_catalog(confirmed).await;
        }
        let (selection, submission_effort) = environment.submission_controls(&input.id);
        let admitted = if let Some(model) = selection {
            // Capture an immutable operation view. Never install or persist a Root selection.
            if !environment.has_default_generation_role() {
                return Err(NoConfirmedCallable.into());
            }
            let authority = bindings.authority.as_ref().ok_or(NoConfirmedCallable)?;
            let captured = match authority.capture(Some(&model)).await {
                Ok(captured) => captured,
                Err(error) => {
                    warn!(
                        %error,
                        submission_id = %input.id,
                        "Per-submission model selection failed at Connection authority"
                    );
                    return Err(error.context(NoConfirmedCallable));
                }
            };
            Some(captured)
        } else if let Some(authority) = &bindings.authority {
            authority
                .capture_admitted(bindings.confirmed.as_ref())
                .await?
        } else {
            bindings.confirmed.clone()
        };
        let callable = admitted.ok_or(NoConfirmedCallable)?;
        let binding = bindings.resolve_with_effort(&callable, input, submission_effort)?;
        bindings.captured.insert(input.id.clone(), callable);
        self.outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .bindings
            .insert(input.id.clone(), binding);
        Ok(())
    }

    pub(super) async fn model_control(&mut self, input: &Submission) -> bool {
        let alan_agent_protocol::Op::SelectModel { model } = &input.op else {
            return false;
        };
        use alan_agent_protocol::UiInputStatus;
        let previous = self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .model_selection_outcomes
            .get(&input.id)
            .copied();
        let status = if let Some(status) = previous {
            status
        } else {
            let result = self.install_model_selection(input, model).await;
            let status = match result {
                Ok(()) => UiInputStatus::Completed,
                Err(error) => {
                    warn!(%error, submission_id=%input.id, "Model selection failed at Connection authority");
                    if let Err(error) = crate::agent_machine::input_queue::persist_input_event(
                        self.recorder.as_ref(),
                        "machine_model_selection_failed_v1",
                        serde_json::json!({"submission_id":input.id}),
                    )
                    .await
                    {
                        // A broken recorder cannot promise recovery deduplication; retain the
                        // terminal failure locally so redelivery never repeats capture here.
                        warn!(%error, submission_id=%input.id, "Model failure receipt is not durable");
                    }
                    UiInputStatus::Failed
                }
            };
            self.outer_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .model_selection_outcomes
                .insert(input.id.clone(), status);
            status
        };
        self.observe_models().await;
        if let Some(files) = self
            .environment
            .as_ref()
            .map(|environment| environment.agent_files())
        {
            let detail = (status == UiInputStatus::Failed).then(|| {
                "Model selection not installed; Connection validation or persistence failed."
                    .to_owned()
            });
            let event = alan_agent_protocol::UiEvent::InputCompleted {
                submission_ids: vec![input.id.clone()],
                status,
                error: detail.clone(),
            };
            if let Err(error) = files.append_ui_event(&event).await {
                warn!(%error, "selection settlement publication failed");
            }
            self.emit_ctl_result(
                &files,
                &input.id,
                status == UiInputStatus::Completed,
                detail.or_else(|| Some(format!("selected model {model}"))),
            )
            .await;
        }
        true
    }

    async fn install_model_selection(&self, input: &Submission, model: &str) -> Result<()> {
        anyhow::ensure!(
            input.intent == alan_agent_protocol::InputIntent::Agent,
            "model selection requires Agent intent"
        );
        let environment = self
            .environment
            .as_ref()
            .context("missing Connection authority")?;
        let mut bindings = environment.model_bindings.lock().await;
        let authority = bindings
            .authority
            .as_ref()
            .context("Connection catalog unavailable")?
            .clone();
        let mut callable = authority.capture(Some(model)).await?;
        let controls = crate::resolve_runtime_request_controls(
            &callable.config,
            crate::provider_capabilities_for_config(&callable.config),
            bindings.runtime_intent,
        )?;
        // The existing selection event owns installation; UI receipt delivery does not.
        crate::agent_machine::input_queue::persist_input_event(
            self.recorder.as_ref(),
            "machine_model_selected_v1",
            serde_json::json!({"submission_id": input.id,
                "callable_binding": callable.identity, "request_controls": controls}),
        )
        .await?;
        authority.persist_selection(&mut callable).await;
        self.outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .confirmed_binding = Some(crate::runtime::model_binding::InputBinding {
            callable_binding: callable.identity.clone(),
            request_controls: controls,
        });
        bindings.confirmed = Some(callable);
        Ok(())
    }

    pub(super) async fn activate_binding(&self, input: &Submission) -> Result<()> {
        if !matches!(
            input.op,
            alan_agent_protocol::Op::Input { .. } | alan_agent_protocol::Op::Turn { .. }
        ) {
            return Ok(());
        }
        let Some(environment) = &self.environment else {
            return Ok(());
        };
        let is_mcp_file = crate::runtime::mcp::inbox::is_submission(input)
            && environment.mcp_inbox().contains(&input.id);
        if is_direct_command(input) || is_mcp_file {
            // Also ignore legacy captured bindings: deterministic calls must not inherit generation authority.
            *environment
                .active_binding
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            return Ok(());
        }
        let binding = self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .bindings
            .get(&input.id)
            .cloned();
        let bindings = environment.model_bindings.lock().await;
        let Some(binding) = binding else {
            anyhow::ensure!(
                bindings.authority.is_none(),
                "legacy input has no captured callable binding; cannot restore safely"
            );
            *environment
                .active_binding
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            return Ok(());
        };
        let callable = bindings.restore(&input.id, &binding).await?;
        *environment
            .active_binding
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((binding, callable));
        Ok(())
    }

    pub(super) async fn reject_incompatible_steer(&mut self, input: &Submission) -> Result<bool> {
        if !matches!(
            input.op,
            alan_agent_protocol::Op::Input {
                mode: alan_agent_protocol::InputMode::Steer,
                ..
            }
        ) {
            return Ok(false);
        }
        let Some(environment) = &self.environment else {
            return Ok(false);
        };
        let admitted = self
            .outer_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .bindings
            .get(&input.id)
            .cloned();
        let active = environment
            .active_binding
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|(binding, _)| binding.clone());
        if admitted.is_none() || admitted == active {
            return Ok(false);
        }
        self.fail_accepted_input(
            input,
            &anyhow::anyhow!("incompatible steering binding"),
            "Steering callable or resolved controls differ from active work",
        )
        .await;
        Ok(true)
    }
}
