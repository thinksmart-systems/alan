//! External client setup tab (`Settings → System → External Clients`):
//! one-click `alan-external-control` skill sync + Codex & Antigravity MCP setup.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::prelude::*;

use crate::components::*;
use crate::integrations::{self, AntigravityMcpStatus, CliLinkStatus, CodexMcpStatus, SkillStatus};
use crate::platform_chrome::PlatformChrome;
use crate::state::{Store, spawn_detached};

use super::{page_header, page_shell, section_head, setting_row, status_pill};

#[derive(Clone, Debug, PartialEq, Eq)]
struct IntegrationsSnapshot {
    loading: bool,
    alan_bin: PathBuf,
    alan_bin_found: bool,
    cli_link_status: Option<CliLinkStatus>,
    skill_path: Option<PathBuf>,
    skill_status: SkillStatus,
    codex_config_path: Option<PathBuf>,
    codex_status: CodexMcpStatus,
    antigravity_status: AntigravityMcpStatus,
}

impl Default for IntegrationsSnapshot {
    fn default() -> Self {
        Self {
            loading: true,
            alan_bin: PathBuf::from("alan"),
            alan_bin_found: false,
            cli_link_status: None,
            skill_path: None,
            skill_status: SkillStatus::NotInstalled,
            codex_config_path: None,
            codex_status: CodexMcpStatus::NotConfigured,
            antigravity_status: AntigravityMcpStatus::NotConfigured { path: None },
        }
    }
}

fn inspect_for_chrome(chrome: PlatformChrome) -> IntegrationsSnapshot {
    let (alan_bin, alan_bin_found) = integrations::resolve_mcp_alan_bin();
    let cli_link_status = if chrome.supports_app_bundle_relaunch {
        integrations::inspect_cli_link()
    } else {
        None
    };
    let skill_path = integrations::default_skill_path();
    let skill_status = skill_path
        .as_deref()
        .map(integrations::inspect_skill)
        .unwrap_or(SkillStatus::NotInstalled);
    let codex_config_path = integrations::default_codex_config_path();
    let codex_status = codex_config_path
        .as_deref()
        .map(|p| integrations::inspect_codex_config(p, &alan_bin))
        .unwrap_or(CodexMcpStatus::NotConfigured);
    let antigravity_candidates = integrations::default_antigravity_config_candidates();
    let antigravity_status =
        integrations::inspect_antigravity_configs(&antigravity_candidates, &alan_bin);

    IntegrationsSnapshot {
        loading: false,
        alan_bin,
        alan_bin_found,
        cli_link_status,
        skill_path,
        skill_status,
        codex_config_path,
        codex_status,
        antigravity_status,
    }
}

fn inspect_default() -> IntegrationsSnapshot {
    inspect_for_chrome(PlatformChrome::current())
}

fn trigger_relink_action(
    store: Store,
    status: &CliLinkStatus,
    on_run: impl Fn(PathBuf, PathBuf, bool) + Clone + Send + Sync + 'static,
) {
    let (link_path, expected_target) = match status {
        CliLinkStatus::Linked {
            link_path,
            target_path,
        } => (link_path.clone(), target_path.clone()),
        CliLinkStatus::Drifted {
            link_path,
            expected_target,
            ..
        }
        | CliLinkStatus::Missing {
            link_path,
            expected_target,
        } => (link_path.clone(), expected_target.clone()),
        CliLinkStatus::BundleUnavailable { .. } => return,
    };
    if let Some(warning) = status.overwrite_warning() {
        let lp = link_path.clone();
        let target = expected_target;
        store.request_confirm(
            format!("Replace {}?", link_path.display()),
            warning,
            "Replace CLI Link",
            move || on_run(lp.clone(), target.clone(), true),
        );
    } else {
        on_run(link_path, expected_target, false);
    }
}

fn code_block(snippet: impl IntoReactive<SharedString>) -> View {
    view()
        .w_full()
        .p(px(12.0))
        .rounded(px(R_MD))
        .border_1()
        .border_color(ink::line)
        .bg(ink::well)
        .child(mono_small(snippet).text_color(ink::text))
}

/// Stacked integration row: title + status badge on top, full-width description below,
/// and action buttons cleanly aligned on their own row so long labels never squeeze copy.
fn integration_row(
    title: impl IntoReactive<SharedString>,
    status: impl IntoElement,
    description: impl IntoReactive<SharedString>,
    actions: impl IntoElement,
) -> View {
    column()
        .py(px(8.0))
        .gap(px(8.0))
        .child(
            row()
                .flex_wrap()
                .gap(px(8.0))
                .child(body(title).font_weight(FontWeight::MEDIUM))
                .child(status),
        )
        .child(small(description))
        .child(row().pt(px(2.0)).flex_wrap().gap(px(8.0)).child(actions))
}

pub fn render(store: Store) -> View {
    let chrome = PlatformChrome::current();
    let state: Signal<IntegrationsSnapshot> = signal(IntegrationsSnapshot::default());
    let inspect_gen = Arc::new(AtomicU64::new(0));

    let refresh_gen = Arc::clone(&inspect_gen);
    let refresh = move || {
        let gen_id = refresh_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let gen_check = Arc::clone(&refresh_gen);
        spawn_detached(async move {
            let Ok(snap) = blocking(inspect_default).await else {
                return;
            };
            if gen_check.load(Ordering::SeqCst) != gen_id {
                return;
            }
            let _ = state.try_set(snap);
        });
    };
    refresh();

    let cli_link_group = if chrome.supports_app_bundle_relaunch {
        let relink_gen = Arc::clone(&inspect_gen);
        let run_relink =
            move |link_path: PathBuf, expected_target: PathBuf, allow_overwrite: bool| {
                let gen_id = relink_gen.fetch_add(1, Ordering::SeqCst) + 1;
                let gen_check = Arc::clone(&relink_gen);
                spawn_detached(async move {
                    let lp = link_path.clone();
                    let res = blocking(move || {
                        integrations::relink_cli_to_bundle_guarded(
                            &lp,
                            &expected_target,
                            allow_overwrite,
                        )?;
                        Ok::<_, anyhow::Error>(inspect_default())
                    })
                    .await
                    .map_err(|err| format!("{err}"))
                    .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
                    match res {
                        Ok(snap) => {
                            if gen_check.load(Ordering::SeqCst) == gen_id {
                                let _ = state.try_set(snap);
                            }
                            let _ = store.toast.try_set(Some((
                                format!(
                                    "Linked {} to {} CLI.",
                                    link_path.display(),
                                    chrome.app_label
                                ),
                                true,
                            )));
                        }
                        Err(err) => {
                            let _ = store
                                .toast
                                .try_set(Some((format!("CLI relink failed: {err}"), false)));
                        }
                    }
                });
            };

        let status_view = dynamic(move || match state.with(|s| s.cli_link_status.clone()) {
            Some(CliLinkStatus::Linked { .. }) => status_pill("Linked", true),
            Some(CliLinkStatus::Drifted { .. }) => warn_pill("Drifted"),
            Some(CliLinkStatus::Missing { .. }) => status_pill("Not linked", false),
            Some(CliLinkStatus::BundleUnavailable { .. }) | None => {
                status_pill("Unavailable", false)
            }
        });

        let action_btn = dynamic(move || {
            let status = state.with(|s| s.cli_link_status.clone());
            let (label, tone) = match &status {
                Some(CliLinkStatus::Linked { .. }) => ("Relink CLI", Tone::Plain),
                Some(CliLinkStatus::Drifted { .. }) => ("Relink CLI", Tone::Primary),
                Some(CliLinkStatus::Missing { .. }) => ("Link CLI", Tone::Primary),
                Some(CliLinkStatus::BundleUnavailable { .. }) | None => return view(),
            };
            let run_relink = run_relink.clone();
            button_sized(label, tone, BtnSize::Sm, move || {
                let Some(ref st) = status else {
                    return;
                };
                trigger_relink_action(store, st, run_relink.clone());
            })
        });

        column()
            .gap(px(0.0))
            .child(section_head("Bundled CLI", Some("~/.local/bin/alan")))
            .child(setting_row(
                "alan CLI symlink",
                move || {
                    state.with(|s| match &s.cli_link_status {
                        Some(CliLinkStatus::Linked { target_path, .. }) => {
                            format!("Symlinked to {}.", target_path.display())
                        }
                        Some(CliLinkStatus::Drifted {
                            actual_target: Some(actual),
                            expected_target,
                            ..
                        }) => format!(
                            "Points to {} instead of {}. Relink to keep CLI in sync with {}.",
                            actual.display(),
                            expected_target.display(),
                            chrome.app_label
                        ),
                        Some(CliLinkStatus::Drifted {
                            actual_target: None,
                            expected_target,
                            ..
                        }) => format!(
                            "Standalone binary copy found instead of symlink to {}. Relink to keep CLI in sync.",
                            expected_target.display()
                        ),
                        Some(CliLinkStatus::Missing { expected_target, .. }) => format!(
                            "Link ~/.local/bin/alan to {} for terminal access.",
                            expected_target.display()
                        ),
                        Some(CliLinkStatus::BundleUnavailable { expected_target, .. }) => format!(
                            "Bundled CLI not found at {}.",
                            expected_target.display()
                        ),
                        None if s.loading => "Checking ~/.local/bin/alan…".to_string(),
                        None => "HOME is not set; cannot inspect ~/.local/bin/alan.".to_string(),
                    })
                },
                row().gap(px(8.0)).child(status_view).child(action_btn),
            ))
    } else {
        view()
    };

    let skill_group = {
        let skill_gen = Arc::clone(&inspect_gen);
        let status_view = dynamic(move || match state.with(|s| s.skill_status) {
            SkillStatus::Installed => status_pill("Installed", true),
            SkillStatus::Outdated => warn_pill("Outdated"),
            SkillStatus::NotInstalled => status_pill("Not installed", false),
        });

        let action_btn = dynamic(move || {
            let status = state.with(|s| s.skill_status);
            let (label, tone) = match status {
                SkillStatus::Installed => ("Reinstall Skill", Tone::Plain),
                SkillStatus::Outdated => ("Update Skill", Tone::Primary),
                SkillStatus::NotInstalled => ("Install Skill", Tone::Primary),
            };
            let gen_ref = Arc::clone(&skill_gen);
            button_sized(label, tone, BtnSize::Sm, move || {
                let Some(target) = state.with_untracked(|s| s.skill_path.clone()) else {
                    store.toast.set(Some((
                        "HOME is not set; cannot locate ~/.agents/skills.".into(),
                        false,
                    )));
                    return;
                };
                let gen_id = gen_ref.fetch_add(1, Ordering::SeqCst) + 1;
                let gen_check = Arc::clone(&gen_ref);
                spawn_detached(async move {
                    let res = blocking(move || {
                        integrations::install_skill(&target)?;
                        Ok::<_, anyhow::Error>(inspect_default())
                    })
                    .await
                    .map_err(|err| format!("{err}"))
                    .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
                    match res {
                        Ok(snap) => {
                            if gen_check.load(Ordering::SeqCst) == gen_id {
                                let _ = state.try_set(snap);
                            }
                            let verb = if status == SkillStatus::NotInstalled {
                                "Installed"
                            } else {
                                "Updated"
                            };
                            let _ = store.toast.try_set(Some((
                                format!("{verb} alan-external-control skill."),
                                true,
                            )));
                        }
                        Err(err) => {
                            let _ = store
                                .toast
                                .try_set(Some((format!("Skill install failed: {err}"), false)));
                        }
                    }
                });
            })
        });

        column()
            .gap(px(0.0))
            .child(section_head(
                "External Control Skill",
                Some("~/.agents/skills/alan-external-control/SKILL.md"),
            ))
            .child(integration_row(
                "alan-external-control",
                status_view,
                move || {
                    state.with(|s| match s.skill_status {
                        SkillStatus::Installed => {
                            "Skill is up to date for Codex, Antigravity, and other agents."
                                .to_string()
                        }
                        SkillStatus::Outdated => {
                            crate::platform_chrome::PlatformChrome::current().skill_outdated_copy()
                        }
                        SkillStatus::NotInstalled => {
                            "Teaches external agents how to delegate confined work via Alan MCP and RPC."
                                .to_string()
                        }
                    })
                },
                action_btn,
            ))
    };

    let codex_group = {
        let codex_gen = Arc::clone(&inspect_gen);
        let status_view = dynamic(move || match state.with(|s| s.codex_status.clone()) {
            CodexMcpStatus::Configured => status_pill("Configured", true),
            CodexMcpStatus::Outdated { .. } => warn_pill("Outdated"),
            CodexMcpStatus::NotConfigured => status_pill("Not configured", false),
        });

        let configure_btn = dynamic(move || {
            let status = state.with(|s| s.codex_status.clone());
            let (label, tone) = match status {
                CodexMcpStatus::Configured => ("Reconfigure Codex MCP", Tone::Plain),
                CodexMcpStatus::Outdated { .. } => ("Update Codex MCP", Tone::Primary),
                CodexMcpStatus::NotConfigured => ("Configure Codex MCP", Tone::Primary),
            };
            let gen_ref = Arc::clone(&codex_gen);
            button_sized(label, tone, BtnSize::Sm, move || {
                let (path_opt, alan_bin) =
                    state.with_untracked(|s| (s.codex_config_path.clone(), s.alan_bin.clone()));
                let Some(path) = path_opt else {
                    store.toast.set(Some((
                        "HOME is not set; cannot locate ~/.codex/config.toml.".into(),
                        false,
                    )));
                    return;
                };
                let gen_id = gen_ref.fetch_add(1, Ordering::SeqCst) + 1;
                let gen_check = Arc::clone(&gen_ref);
                spawn_detached(async move {
                    let res = blocking(move || {
                        integrations::configure_codex_mcp(&path, &alan_bin)?;
                        Ok::<_, anyhow::Error>(inspect_default())
                    })
                    .await
                    .map_err(|err| format!("{err}"))
                    .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
                    match res {
                        Ok(snap) => {
                            if gen_check.load(Ordering::SeqCst) == gen_id {
                                let _ = state.try_set(snap);
                            }
                            let _ = store.toast.try_set(Some((
                                "Updated [mcp_servers.alan] in ~/.codex/config.toml.".into(),
                                true,
                            )));
                        }
                        Err(err) => {
                            let _ = store
                                .toast
                                .try_set(Some((format!("Codex MCP setup failed: {err}"), false)));
                        }
                    }
                });
            })
        });

        let copy_btn = button_sized("Copy TOML", Tone::Plain, BtnSize::Sm, move || {
            let snippet =
                state.with_untracked(|s| integrations::format_codex_toml_snippet(&s.alan_bin));
            drop(set_clipboard_text(snippet));
            store
                .toast
                .set(Some(("Copied Codex MCP TOML snippet.".into(), true)));
        });

        column()
            .gap(px(8.0))
            .child(section_head("Codex MCP", Some("~/.codex/config.toml")))
            .child(integration_row(
                "[mcp_servers.alan]",
                status_view,
                move || {
                    state.with(|s| match &s.codex_status {
                        CodexMcpStatus::Configured => {
                            format!("Points to {}", s.alan_bin.display())
                        }
                        CodexMcpStatus::Outdated { current_command } => match current_command {
                            Some(cmd) => format!(
                                "Currently points to {cmd}; update to {}.",
                                s.alan_bin.display()
                            ),
                            None => "Section exists but is missing command or args.".to_string(),
                        },
                        CodexMcpStatus::NotConfigured => {
                            "Adds [mcp_servers.alan] while preserving all other TOML sections and comments."
                                .to_string()
                        }
                    })
                },
                row().flex_wrap().gap(px(8.0)).child(configure_btn).child(copy_btn),
            ))
            .child(code_block(move || {
                state.with(|s| integrations::format_codex_toml_snippet(&s.alan_bin))
            }))
    };

    let antigravity_group = {
        let status_view = dynamic(move || match state.with(|s| s.antigravity_status.clone()) {
            AntigravityMcpStatus::Configured { .. } => status_pill("Configured", true),
            AntigravityMcpStatus::Outdated { .. } => warn_pill("Outdated"),
            AntigravityMcpStatus::NotConfigured { .. } => status_pill("Not configured", false),
        });

        let copy_btn = button_sized("Copy MCP JSON", Tone::Primary, BtnSize::Sm, move || {
            let snippet =
                state.with_untracked(|s| integrations::format_antigravity_mcp_json(&s.alan_bin));
            drop(set_clipboard_text(snippet));
            store
                .toast
                .set(Some(("Copied Antigravity MCP JSON snippet.".into(), true)));
        });

        column()
            .gap(px(8.0))
            .child(section_head(
                "Antigravity MCP",
                Some("~/.gemini/config/mcp_config.json"),
            ))
            .child(integration_row(
                "mcpServers.alan",
                status_view,
                move || {
                    state.with(|s| match &s.antigravity_status {
                        AntigravityMcpStatus::Configured { path, server_name } => {
                            format!("Detected `{server_name}` in {}.", path.display())
                        }
                        AntigravityMcpStatus::Outdated {
                            path,
                            server_name,
                            current_command,
                        } => match current_command {
                            Some(cmd) => format!(
                                "Detected `{server_name}` in {} pointing to {cmd}. Copy updated JSON to refresh.",
                                path.display()
                            ),
                            None => format!(
                                "Detected `{server_name}` in {} with unexpected args. Copy JSON to refresh.",
                                path.display()
                            ),
                        },
                        AntigravityMcpStatus::NotConfigured { path } => match path {
                            Some(p) => format!(
                                "No `alan` entry found in {}. Copy JSON and add it under Antigravity MCP Servers.",
                                p.display()
                            ),
                            None => {
                                "Copy JSON and paste into Antigravity (Additional Options → MCP Servers or ~/.gemini/config/mcp_config.json)."
                                    .to_string()
                            }
                        },
                    })
                },
                copy_btn,
            ))
            .child(code_block(move || {
                state.with(|s| integrations::format_antigravity_mcp_json(&s.alan_bin))
            }))
    };

    let setup_refresh = refresh.clone();
    let pending = signal(false);
    let setup = button_sized(
        "Set up Codex & Antigravity",
        Tone::Primary,
        BtnSize::Sm,
        move || {
            if pending.get() {
                return;
            }
            pending.set(true);
            let refresh = setup_refresh.clone();
            spawn_detached(async move {
                let result = blocking(|| integrations::setup_agents(false)).await;
                let toast = match result {
                    Ok(Ok(message)) => (message, true),
                    Ok(Err(err)) => (format!("Setup failed: {err:#}"), false),
                    Err(err) => (format!("Setup failed: {err}"), false),
                };
                let _ = pending.try_set(false);
                let _ = store.toast.try_set(Some(toast));
                refresh();
            });
        },
    );
    let binary_banner = row()
        .py(px(10.0))
        .px(px(12.0))
        .rounded(px(R_MD))
        .border_1()
        .border_color(ink::line)
        .bg(ink::card)
        .gap(px(12.0))
        .child(
            column()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(body("Resolved alan binary").font_weight(FontWeight::MEDIUM))
                .child(path(move || {
                    state.with(|s| s.alan_bin.display().to_string())
                })),
        )
        .child(dynamic(move || {
            let found = state.with(|s| s.alan_bin_found);
            status_pill(if found { "Ready" } else { "Fallback" }, found)
        }));

    page_shell(
        column()
            .child(page_header(
                "External Clients",
                "CLI symlink and setup for Codex, Antigravity, and external agent clients.",
                button_sized("Refresh", Tone::Plain, BtnSize::Xs, refresh),
            ))
            .child(binary_banner)
            .child(small("Back up changed files, register both MCP clients and share one skill. Reload both clients after setup."))
            .child(setup)
            .child(cli_link_group)
            .child(skill_group)
            .child(codex_group)
            .child(antigravity_group),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn relink_triggers_confirm_modal_for_file_and_non_alan_symlink_and_linux_skips_bundle() {
        let linux_snap = inspect_for_chrome(PlatformChrome::linux());
        assert!(
            linux_snap.cli_link_status.is_none(),
            "Linux must not inspect or expose .app bundle relink UI"
        );

        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let ran = Arc::new(AtomicBool::new(false));
            let ran_cb = Arc::clone(&ran);
            let regular_file = CliLinkStatus::Drifted {
                link_path: PathBuf::from("/tmp/.local/bin/alan"),
                actual_target: None,
                expected_target: PathBuf::from(
                    "/Applications/Alan.app/Contents/Resources/bin/alan",
                ),
            };
            trigger_relink_action(store, &regular_file, move |_, _, allow_overwrite| {
                assert!(allow_overwrite);
                ran_cb.store(true, Ordering::SeqCst);
            });
            assert!(
                !ran.load(Ordering::SeqCst),
                "regular file overwrite must wait for explicit confirmation"
            );
            assert!(store.confirm_action.with_untracked(|c| c.is_some()));
            store.accept_confirm();
            assert!(ran.load(Ordering::SeqCst));

            // Non-Alan symlink must also prompt confirmation.
            let ran2 = Arc::new(AtomicBool::new(false));
            let ran2_cb = Arc::clone(&ran2);
            let non_alan_link = CliLinkStatus::Drifted {
                link_path: PathBuf::from("/tmp/.local/bin/alan"),
                actual_target: Some(PathBuf::from("/opt/homebrew/bin/alan")),
                expected_target: PathBuf::from(
                    "/Applications/Alan.app/Contents/Resources/bin/alan",
                ),
            };
            trigger_relink_action(store, &non_alan_link, move |_, _, allow_overwrite| {
                assert!(allow_overwrite);
                ran2_cb.store(true, Ordering::SeqCst);
            });
            assert!(!ran2.load(Ordering::SeqCst));
            assert!(store.confirm_action.with_untracked(|c| c.is_some()));
            store.cancel_confirm();
            assert!(!ran2.load(Ordering::SeqCst));

            // Missing link proceeds directly without confirmation modal.
            let ran3 = Arc::new(AtomicBool::new(false));
            let ran3_cb = Arc::clone(&ran3);
            let missing = CliLinkStatus::Missing {
                link_path: PathBuf::from("/tmp/.local/bin/alan"),
                expected_target: PathBuf::from(
                    "/Applications/Alan.app/Contents/Resources/bin/alan",
                ),
            };
            trigger_relink_action(store, &missing, move |_, _, allow_overwrite| {
                assert!(!allow_overwrite);
                ran3_cb.store(true, Ordering::SeqCst);
            });
            assert!(ran3.load(Ordering::SeqCst));
            assert!(store.confirm_action.with_untracked(|c| c.is_none()));
        });
    }
}
