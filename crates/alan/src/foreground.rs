use super::*;

mod issue_submit;
mod login;
mod login_providers;
mod oneshot_cwd;
mod routing;
mod workstreams;

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "legacy helper retained for existing foreground tests"
    )
)]
fn interactive_config(
    root: alan_ap::InProcessTransport,
    root_model: Option<String>,
    project_candidate: Option<PathBuf>,
    store: &alan_os_host::SystemStorePaths,
) -> Result<alan_tui::FileBackedRunConfig> {
    interactive_config_with_posture(
        root,
        root_model,
        project_candidate,
        store,
        alan_agent_engine::TrustPosture::Governed,
    )
}

fn interactive_config_with_posture(
    root: alan_ap::InProcessTransport,
    root_model: Option<String>,
    project_candidate: Option<PathBuf>,
    store: &alan_os_host::SystemStorePaths,
    trust_posture: alan_agent_engine::TrustPosture,
) -> Result<alan_tui::FileBackedRunConfig> {
    let mut config = alan_tui::FileBackedRunConfig::new(root, "/agent/root");
    config.connection_configured = Some(root_model.is_some());
    config.effective_model = root_model;
    config.project_candidate = project_candidate;
    config.history_path = Some(store.service("shell-ui")?.join("composer-history"));
    config.sandbox_backend = Some(if trust_posture.is_unsandboxed_host_account() {
        "unsandboxed host-account".to_string()
    } else {
        alan_agent_engine::tools::active_backend_name().to_string()
    });
    config.trust_posture_label = trust_posture.tui_badge_label().map(str::to_string);
    config.release_channel = Some(
        cli::update::effective_channel(Some(store))
            .0
            .as_str()
            .to_string(),
    );
    Ok(config)
}

#[cfg(test)]
#[path = "foreground_tests.rs"]
mod tests;

pub(super) fn foreground_runtime_dir(
    isolated: bool,
) -> Result<(HostEndpointPaths, PathBuf, bool, bool)> {
    if isolated {
        let runtime_dir = generated_foreground_runtime_dir(&std::env::temp_dir())?;
        let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir)?;
        return Ok((paths, runtime_dir, true, false));
    }
    if let Some(runtime_dir) = std::env::var_os(cli::host::INSTANCE_RUNTIME_DIR_ENV)
        && !runtime_dir.is_empty()
    {
        let dir = PathBuf::from(runtime_dir);
        let paths = HostEndpointPaths::resolve(Some(&dir))?;
        return Ok((paths, dir, false, false));
    }

    let paths = HostEndpointPaths::canonical()?;
    let runtime_dir = paths.root.clone();
    Ok((paths, runtime_dir, false, true))
}

pub(super) fn generated_foreground_runtime_dir(temp_root: &Path) -> Result<PathBuf> {
    let instance_name = format!("alan-{}", uuid::Uuid::new_v4());
    let runtime_dir = temp_root.join(&instance_name);
    if HostEndpointPaths::from_runtime_dir(&runtime_dir).is_ok() {
        return Ok(runtime_dir);
    }

    // macOS's sockaddr path is short; its default TMPDIR can exceed that limit.
    let runtime_dir = Path::new("/tmp").join(instance_name);
    HostEndpointPaths::from_runtime_dir(&runtime_dir)?;
    Ok(runtime_dir)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Foreground CLI entrypoint passes parsed invocation options directly without bundling mutable state"
)]
pub(super) async fn run_bare_in_foreground_instance(
    paths: HostEndpointPaths,
    attach_first: bool,
    isolated: bool,
    mode: BareRunMode,
    resume_root: bool,
    resume_rollout_id: Option<String>,
    ephemeral: bool,
    no_resume_update: bool,
    cwd: Option<std::path::PathBuf>,
    no_auto_mount: bool,
    shadow_evaluator: Option<String>,
    trust_options: cli::trust::ResolvedBareTrustOptions,
) -> Result<i32> {
    anyhow::ensure!(
        !(ephemeral && resume_root),
        "`--ephemeral` cannot be combined with `--resume`"
    );
    let trust_posture = trust_options.posture;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .context("listen for Alan foreground interrupt")?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("listen for Alan instance shutdown")?;
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("listen for Alan terminal hangup")?;
    let shadow_surface = match mode {
        BareRunMode::Interactive { .. } => {
            alan_agent_engine::runtime::EvaluationSurface::Interactive
        }
        BareRunMode::OneShot { .. } => alan_agent_engine::runtime::EvaluationSurface::Redirected,
    };
    let is_json_mode = matches!(&mode, BareRunMode::OneShot { json: true, .. });
    let explicit_cwd = cwd;
    let ambient_cwd = std::env::current_dir().ok();
    let oneshot_grant_cwd = if matches!(mode, BareRunMode::OneShot { .. }) {
        let store = alan_os_host::SavedProjectGrantStore::system().ok();
        match oneshot_cwd::resolve_oneshot_grant_cwd(
            store.as_ref(),
            &trust_options.grants,
            explicit_cwd.as_deref(),
            ambient_cwd.as_deref(),
        ) {
            Ok(resolved) => resolved,
            Err(error) => {
                if is_json_mode {
                    println!(
                        "{}",
                        serde_json::json!({
                            "type": "error",
                            "message": format!("{error:#}"),
                        })
                    );
                }
                return Err(error);
            }
        }
    } else {
        None
    };
    let candidate_cwd = oneshot_grant_cwd
        .as_ref()
        .map(|resolved| resolved.host_path.clone())
        .or(explicit_cwd)
        .or(ambient_cwd);

    // Attach-first: if a canonical instance is already live, query its live posture and validate boot-only options before attaching.
    if attach_first && paths.probe_live_host()?.is_some() {
        let verified_posture = match async {
            let live_posture = alan_os_host::HostCommandPlane::new(paths.clone())
                .root_trust_posture()
                .await?;
            validate_attached_bare_invocation(
                live_posture,
                &trust_options,
                ephemeral,
                resume_root,
                resume_rollout_id.as_deref(),
                shadow_evaluator.as_deref(),
            )
        }
        .await
        {
            Ok(posture) => posture,
            Err(error) => {
                if is_json_mode {
                    println!(
                        "{}",
                        serde_json::json!({
                            "type": "error",
                            "message": format!("{error:#}"),
                        })
                    );
                }
                return Err(error);
            }
        };
        return run_bare_attached_client(
            paths,
            mode,
            ephemeral,
            no_resume_update,
            candidate_cwd,
            oneshot_grant_cwd,
            no_auto_mount,
            verified_posture,
            alan_agent_engine::MemoryDomain::Default,
            &mut interrupt,
            &mut terminate,
            &mut hangup,
        )
        .await;
    }

    let owner_kind = if isolated {
        alan_os_host::HostOwnerKind::Isolated
    } else {
        alan_os_host::HostOwnerKind::Cli
    };
    let attach_trust_options = trust_options.clone();
    let attach_resume_rollout_id = resume_rollout_id.clone();
    let attach_shadow_evaluator = shadow_evaluator.clone();
    let base_config = cli::trust::apply_boot_trust_options(
        HostBootConfig::product_with_root_resume(resume_root)?.with_owner_kind(owner_kind),
        trust_options,
        resume_rollout_id,
        ephemeral,
        no_resume_update,
        shadow_evaluator,
        shadow_surface,
    )?;
    let config = if ephemeral {
        base_config
    } else {
        let store = alan_os_host::SystemStorePaths::detect()?;
        let projects_root = store.projects()?;
        apply_project_startup_context(
            base_config,
            &projects_root,
            candidate_cwd.as_deref(),
            ephemeral,
        )?
    };
    let active_memory_domain = config
        .project_startup_context()
        .and_then(|ctx| alan_agent_engine::MemoryDomain::project(&ctx.store.project_key).ok())
        .unwrap_or(alan_agent_engine::MemoryDomain::Default);
    let host = match AlanOsHost::boot(config, paths.clone()).await {
        Ok(host) => host,
        Err(error)
            if attach_first
                && error
                    .downcast_ref::<alan_os_host::HostAlreadyRunning>()
                    .is_some() =>
        {
            let verified_posture = match async {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                loop {
                    if paths.probe_live_host()?.is_some() {
                        break;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        anyhow::bail!(
                            "timed out waiting for canonical Alan host at {} to become ready",
                            paths.socket.display()
                        );
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                let live_posture = alan_os_host::HostCommandPlane::new(paths.clone())
                    .root_trust_posture()
                    .await?;
                validate_attached_bare_invocation(
                    live_posture,
                    &attach_trust_options,
                    ephemeral,
                    resume_root,
                    attach_resume_rollout_id.as_deref(),
                    attach_shadow_evaluator.as_deref(),
                )
            }
            .await
            {
                Ok(posture) => posture,
                Err(error) => {
                    if is_json_mode {
                        println!(
                            "{}",
                            serde_json::json!({
                                "type": "error",
                                "message": format!("{error:#}"),
                            })
                        );
                    }
                    return Err(error);
                }
            };
            return run_bare_attached_client(
                paths,
                mode,
                ephemeral,
                no_resume_update,
                candidate_cwd,
                oneshot_grant_cwd,
                no_auto_mount,
                verified_posture,
                active_memory_domain,
                &mut interrupt,
                &mut terminate,
                &mut hangup,
            )
            .await;
        }
        Err(error) => {
            if is_json_mode {
                println!(
                    "{}",
                    serde_json::json!({
                        "type": "error",
                        "message": format!("{error:#}"),
                    })
                );
            }
            return Err(error);
        }
    };
    let project_boot = host.status().boot_id;
    let root_model = host.root_model().map(str::to_string);
    let (shutdown, shutdown_requested) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_requested.await;
        })
        .await
    });

    let run_result = run_bare_client_session(
        paths,
        Some(project_boot),
        root_model,
        mode,
        ephemeral,
        no_resume_update,
        candidate_cwd,
        oneshot_grant_cwd,
        no_auto_mount,
        trust_posture,
        active_memory_domain,
        &mut interrupt,
        &mut terminate,
        &mut hangup,
    )
    .await;

    let _ = shutdown.send(());
    let server_result = server
        .await
        .context("Alan OS foreground instance task failed")?;
    let exit_code = run_result?;
    server_result?;
    Ok(exit_code)
}

#[allow(
    clippy::too_many_arguments,
    reason = "shared bare client session runner"
)]
async fn run_bare_attached_client(
    paths: HostEndpointPaths,
    mode: BareRunMode,
    ephemeral: bool,
    no_resume_update: bool,
    candidate_cwd: Option<PathBuf>,
    oneshot_grant_cwd: Option<oneshot_cwd::ResolvedOneShotCwd>,
    no_auto_mount: bool,
    trust_posture: alan_agent_engine::TrustPosture,
    active_memory_domain: alan_agent_engine::MemoryDomain,
    interrupt: &mut tokio::signal::unix::Signal,
    terminate: &mut tokio::signal::unix::Signal,
    hangup: &mut tokio::signal::unix::Signal,
) -> Result<i32> {
    run_bare_client_session(
        paths,
        None,
        None,
        mode,
        ephemeral,
        no_resume_update,
        candidate_cwd,
        oneshot_grant_cwd,
        no_auto_mount,
        trust_posture,
        active_memory_domain,
        interrupt,
        terminate,
        hangup,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "shared bare client session runner"
)]
async fn run_bare_client_session(
    paths: HostEndpointPaths,
    owned_boot_id: Option<uuid::Uuid>,
    root_model: Option<String>,
    mode: BareRunMode,
    ephemeral: bool,
    no_resume_update: bool,
    candidate_cwd: Option<PathBuf>,
    oneshot_grant_cwd: Option<oneshot_cwd::ResolvedOneShotCwd>,
    no_auto_mount: bool,
    trust_posture: alan_agent_engine::TrustPosture,
    active_memory_domain: alan_agent_engine::MemoryDomain,
    interrupt: &mut tokio::signal::unix::Signal,
    terminate: &mut tokio::signal::unix::Signal,
    hangup: &mut tokio::signal::unix::Signal,
) -> Result<i32> {
    let mut scoped_session_pid: Option<u64> = None;
    let session_paths = paths.clone();
    let result = tokio::select! {
        result = async {
            let attachment = LocalAttachment::new(paths.clone()).connect().await?;
            let project_boot = owned_boot_id.unwrap_or(attachment.boot_id);
            match mode {
                BareRunMode::Interactive { images } => {
                    let store = alan_os_host::SystemStorePaths::detect()?;
                    let initial_attachments = cli::attachments::collect_cli_image_attachments(
                        None,
                        candidate_cwd.as_deref(),
                        &images,
                    )?;
                    let initial_project_mount = if owned_boot_id.is_some()
                        && !no_auto_mount
                        && let Some(candidate) = candidate_cwd.as_deref()
                        && should_auto_mount_cwd(candidate)
                    {
                        auto_mount_initial_project(
                            &paths,
                            project_boot,
                            candidate,
                            attachment.root.clone(),
                        )
                        .await
                    } else {
                        None
                    };
                    let is_unconfigured = owned_boot_id.is_some() && root_model.is_none();
                    let workstream_root = attachment.root.clone();
                    let mut config = interactive_config_with_posture(
                        attachment.root,
                        root_model,
                        candidate_cwd.clone(),
                        &store,
                        trust_posture,
                    )?
                    .with_routing_control(routing::build_routing_control_handler(
                        store.connection_bindings()?,
                        paths.clone(),
                    )?);
                    config.initial_attachments = initial_attachments;
                    config.initial_project_mount = initial_project_mount;
                    config.ephemeral = ephemeral;
                    config.no_resume_update = no_resume_update;
                    config.initial_workstream_overview = workstreams::load_initial_workstream_overview(
                        &store,
                        candidate_cwd.as_deref(),
                        ephemeral,
                    );
                    config.workstream_control = Some(workstreams::build_workstream_control_handler(
                        store.projects().ok(),
                        candidate_cwd,
                        workstream_root,
                        config.initial_workstream_overview.as_ref().and_then(|o|o.project_key.clone()),
                        ephemeral,
                    ));
                    config.update_notice =
                        cli::update::prepare_passive_tui_update_notice(&store, ephemeral);
                    config.morning_brief = cli::memory::prepare_startup_morning_brief(
                        &store,
                        &active_memory_domain,
                        ephemeral,
                    )
                    .unwrap_or_default();
                    config.login_control = Some(login::build_login_control_handler(paths.clone()));
                    config.issue_control = Some(issue_submit::build_issue_control_handler());
                    config.auto_setup_on_unconfigured =
                        is_unconfigured && std::env::var_os("ALAN_NO_SETUP").is_none();
                    let settings_paths = paths.clone();
                    config.settings_control = Some(Arc::new(move |command| {
                        let paths = settings_paths.clone();
                        Box::pin(async move {
                            match command {
                                alan_tui::SettingsControl::Reset { scope } => {
                                    let host_scope = match scope {
                                        alan_tui::SettingsResetScope::Settings => {
                                            alan_os_host::ResetScope::Settings
                                        }
                                        alan_tui::SettingsResetScope::All => {
                                            alan_os_host::ResetScope::All
                                        }
                                    };
                                    let system = alan_os_host::SystemStorePaths::detect()?;
                                    let host = alan_os_host::HostStorePaths::detect()?;
                                    let report = alan_os_host::reset_alan_stores(
                                        &system,
                                        &host,
                                        host_scope,
                                    )?;
                                    alan_os_host::HostCommandPlane::new(paths)
                                        .reload_connections()
                                        .await?;
                                    Ok(alan_tui::SettingsResult::ResetCompleted {
                                        scope,
                                        removed_count: report.removed_paths.len(),
                                    })
                                }
                                alan_tui::SettingsControl::SetReleaseChannel { channel } => {
                                    let parsed = cli::update::ReleaseChannel::parse(&channel)?;
                                    let system = alan_os_host::SystemStorePaths::detect()?;
                                    let matches_binary =
                                        cli::update::set_configured_channel(&system, parsed)?;
                                    Ok(alan_tui::SettingsResult::ReleaseChannelUpdated {
                                        channel: parsed.as_str().to_string(),
                                        matches_binary,
                                    })
                                }
                            }
                        })
                    }));
                    let project_paths = paths.clone();
                    let project_control: alan_tui::ProjectControlHandler = Arc::new(move |command| {
                        let paths = project_paths.clone();
                        Box::pin(async move {
                            let host = alan_os_host::HostCommandPlane::new(paths);
                            match command {
                                alan_tui::ProjectControl::Mount { operation_id, host_path, access } => {
                                    let access = match access {
                                        alan_tui::ProjectAccess::ReadOnly => {
                                            alan_service_manager::HostMountAccess::ReadOnly
                                        }
                                        alan_tui::ProjectAccess::ReadWrite => {
                                            alan_service_manager::HostMountAccess::ReadWrite
                                        }
                                    };
                                    let mounted = match host.mount_project(uuid::Uuid::parse_str(&operation_id)?, project_boot, host_path, access).await {
                                        Ok(mounted) => mounted,
                                        Err(error) => return Ok(if let Some(rejected) = error.downcast_ref::<alan_os_host::ProjectMountRejected>() {
                                            alan_tui::ProjectControlResult::MountRejected { message: rejected.to_string() }
                                        } else {
                                            alan_tui::ProjectControlResult::MountUncertain { message: error.to_string() }
                                        }),
                                    };
                                    let label = mounted
                                        .host_path
                                        .file_name()
                                        .and_then(|name| name.to_str())
                                        .unwrap_or("project")
                                        .to_string();
                                    Ok(alan_tui::ProjectControlResult::Mounted {
                                        receipt: alan_tui::ProjectMountReceipt {
                                            grant_id: mounted.grant.id,
                                            namespace_path: mounted.grant.namespace_path,
                                            label,
                                            access: match access {
                                                alan_service_manager::HostMountAccess::ReadOnly => {
                                                    alan_tui::ProjectAccess::ReadOnly
                                                }
                                                alan_service_manager::HostMountAccess::ReadWrite => {
                                                    alan_tui::ProjectAccess::ReadWrite
                                                }
                                            },
                                        },
                                        completion_root: mounted.host_path,
                                    })
                                }
                                alan_tui::ProjectControl::Revoke { grant_id } => {
                                    host.revoke_host_mount(grant_id).await?;
                                    Ok(alan_tui::ProjectControlResult::Revoked)
                                }
                            }
                        })
                    });
                    config.project_control = Some(project_control);
                    tokio::select! {
                        result = alan_tui::run_file_backed(config) => {
                            result?;
                            Ok(0)
                        }
                        _ = interrupt.recv() => Ok(130),
                    }
                }
                BareRunMode::OneShot {
                    prompt,
                    json,
                    images,
                    response_schema,
                } => {
                    let target_agent = if owned_boot_id.is_none() {
                        let session = alan_os_host::HostCommandPlane::new(paths.clone())
                            .open_session(alan_os_host::OpenSessionRequest {
                                cwd: None,
                                trust_posture: Some(trust_posture),
                                llm_connection: None,
                                ephemeral_rollout: Some(ephemeral),
                                host_mounts: Vec::new(),
                            })
                            .await?;
                        scoped_session_pid = Some(session.pid);
                        session.agent_path
                    } else {
                        "/agent/root".to_string()
                    };
                    if let Some(resolved) = &oneshot_grant_cwd {
                        let command = format!(
                            "project-cwd-v1 {}",
                            serde_json::json!({
                                "id": uuid::Uuid::new_v4().to_string(),
                                "path": resolved.namespace_path,
                            })
                        );
                        alan_shell::Shell::new(attachment.root.clone())
                            .write(&format!("{target_agent}/machine/ctl"), command.as_bytes())
                            .await
                            .context("set initial OneShot project directory")?;
                    }
                    let input = if let Some(prompt) = prompt {
                        prompt
                    } else {
                        let (input_tx, input_rx) = tokio::sync::oneshot::channel();
                        // A detached OS thread keeps cancelled stdin reads out of Tokio's blocking pool.
                        std::thread::spawn(move || {
                            let input = (|| -> Result<String> {
                                let mut input = Vec::new();
                                std::io::stdin()
                                    .read_to_end(&mut input)
                                    .context("read Agent task from stdin")?;
                                String::from_utf8(input).context("stdin task is not valid UTF-8")
                            })();
                            let _ = input_tx.send(input);
                        });
                        tokio::select! {
                            biased;
                            _ = interrupt.recv() => return Ok(130),
                            input = input_rx => input.context("stdin reader stopped")??,
                        }
                    };
                    let parts = cli::attachments::collect_cli_image_attachments(
                        Some(&input),
                        candidate_cwd.as_deref(),
                        &images,
                    )?;
                    let exit_code = alan_tui::run_stdio_task_with_options(
                        attachment.root,
                        &target_agent,
                        &input,
                        alan_tui::StdioTaskOptions {
                            parts,
                            json,
                            response_schema,
                        },
                        async {
                            interrupt.recv().await;
                            Ok::<(), anyhow::Error>(())
                        },
                    )
                    .await?;
                    Ok(exit_code)
                }
            }
        }
        => result,
        _ = terminate.recv() => Ok(143),
        _ = hangup.recv() => Ok(129),
    };
    if let Some(pid) = scoped_session_pid {
        let _ = alan_os_host::HostCommandPlane::new(session_paths)
            .close_session(pid)
            .await;
    }
    result
}

/// Resolve an explicit `ProjectBinding` for `candidate_dir` and attach its read-only
/// `ProjectLedger` + unread `inbox/` digests onto `HostBootConfig` for Root Agent startup.
///
/// Skips completely when `ephemeral` is true, and returns `boot_config` unchanged when
/// `candidate_dir` is unbound or a foreign checkout.
pub(super) fn apply_project_startup_context(
    boot_config: HostBootConfig,
    projects_root: &Path,
    candidate_dir: Option<&Path>,
    ephemeral: bool,
) -> Result<HostBootConfig> {
    if ephemeral || boot_config.ephemeral_rollout() {
        return Ok(boot_config.with_project_startup_context(None));
    }
    let Some(dir) = candidate_dir else {
        return Ok(boot_config);
    };
    let startup_context =
        alan_agent_engine::ProjectStartupContext::resolve_and_load_read_only(projects_root, dir)?;
    Ok(boot_config.with_project_startup_context(startup_context))
}

/// Whether `candidate` is an ordinary project directory eligible for default `ReadWrite`
/// auto-mount (excluding `/`, `$HOME`, and system `/tmp` / `TMPDIR` roots).
pub(super) fn should_auto_mount_cwd(candidate: &Path) -> bool {
    let canonical = std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    if !canonical.is_dir() {
        return false;
    }
    if canonical == Path::new("/") {
        return false;
    }
    if let Some(home) = dirs::home_dir() {
        let canonical_home = std::fs::canonicalize(&home).unwrap_or(home);
        if canonical == canonical_home {
            return false;
        }
    }
    for blocked_tmp in [PathBuf::from("/tmp"), std::env::temp_dir()] {
        let canonical_tmp = std::fs::canonicalize(&blocked_tmp).unwrap_or(blocked_tmp);
        if canonical == canonical_tmp {
            return false;
        }
    }
    true
}

async fn auto_mount_initial_project(
    paths: &HostEndpointPaths,
    project_boot: uuid::Uuid,
    candidate: &Path,
    root_transport: alan_ap::InProcessTransport,
) -> Option<(alan_tui::ProjectMountReceipt, PathBuf)> {
    let canonical = match std::fs::canonicalize(candidate) {
        Ok(path) => path,
        Err(error) => {
            tracing::warn!(%error, path = %candidate.display(), "failed to canonicalize initial project cwd");
            return None;
        }
    };
    let host = alan_os_host::HostCommandPlane::new(paths.clone());
    let mounted = match host
        .mount_project(
            uuid::Uuid::new_v4(),
            project_boot,
            canonical,
            alan_service_manager::HostMountAccess::ReadWrite,
        )
        .await
    {
        Ok(mounted) => mounted,
        Err(error) => {
            tracing::warn!(%error, "auto-mount of initial cwd skipped");
            return None;
        }
    };
    let label = mounted
        .host_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project")
        .to_string();
    let command = format!(
        "project-cwd-v1 {}",
        serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "path": mounted.grant.namespace_path,
        })
    );
    if let Err(error) = alan_shell::Shell::new(root_transport)
        .write("/agent/root/machine/ctl", command.as_bytes())
        .await
    {
        tracing::warn!(%error, "failed to write initial project-cwd-v1 control");
    }
    Some((
        alan_tui::ProjectMountReceipt {
            grant_id: mounted.grant.id,
            namespace_path: mounted.grant.namespace_path,
            label,
            access: alan_tui::ProjectAccess::ReadWrite,
        },
        mounted.host_path,
    ))
}

pub(crate) fn validate_attached_bare_invocation(
    live_root_posture: alan_agent_engine::TrustPosture,
    trust_options: &cli::trust::ResolvedBareTrustOptions,
    ephemeral: bool,
    resume_root: bool,
    resume_rollout_id: Option<&str>,
    shadow_evaluator: Option<&str>,
) -> Result<alan_agent_engine::TrustPosture> {
    let posture = validate_attached_root_posture(live_root_posture, trust_options.posture)?;
    anyhow::ensure!(
        !ephemeral,
        "cannot attach `--ephemeral` to an already-running canonical Alan host; pass `--isolated` for an ephemeral instance"
    );
    anyhow::ensure!(
        !resume_root && resume_rollout_id.is_none(),
        "cannot apply `--resume` when attaching to an already-running canonical Alan host; pass `--isolated` or restart the canonical host"
    );
    anyhow::ensure!(
        trust_options.grants.is_empty()
            && trust_options.explicit_packages.is_empty()
            && trust_options.guardian_profile.is_none()
            && trust_options.smart_profile.is_none()
            && shadow_evaluator.is_none(),
        "cannot apply boot-time `--grant`, `--package`, `--fileserver`, `--guardian`, `--smart`, or `--shadow-evaluator` options when attaching to an already-running canonical Alan host; pass `--isolated` for an independent instance"
    );
    Ok(posture)
}

pub(crate) fn validate_attached_root_posture(
    actual: alan_agent_engine::TrustPosture,
    requested: alan_agent_engine::TrustPosture,
) -> Result<alan_agent_engine::TrustPosture> {
    anyhow::ensure!(
        actual == requested,
        "cannot attach bare `alan` with requested posture `{}` to running canonical host whose `/agent/root` runs with `{}` (pass `--isolated` for an independent instance, or restart the canonical host with the desired posture)",
        requested.as_str(),
        actual.as_str()
    );
    Ok(actual)
}
