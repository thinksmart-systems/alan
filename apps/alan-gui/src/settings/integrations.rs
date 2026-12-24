//! External client integrations tab (`Settings → Integrations`):
//! one-click `alan-external-control` skill sync + Codex & Antigravity MCP setup.

use std::path::PathBuf;

use nsh_core::prelude::*;

use crate::components::*;
use crate::integrations::{self, AntigravityMcpStatus, CliLinkStatus, CodexMcpStatus, SkillStatus};
use crate::state::Store;

use super::{page_header, page_shell, section_head, setting_row, status_pill};

#[derive(Clone, Debug, PartialEq, Eq)]
struct IntegrationsSnapshot {
    alan_bin: PathBuf,
    alan_bin_found: bool,
    cli_link_status: Option<CliLinkStatus>,
    skill_path: Option<PathBuf>,
    skill_status: SkillStatus,
    codex_config_path: Option<PathBuf>,
    codex_status: CodexMcpStatus,
    antigravity_status: AntigravityMcpStatus,
}

fn inspect_default() -> IntegrationsSnapshot {
    let (alan_bin, alan_bin_found) = integrations::resolve_mcp_alan_bin();
    let cli_link_status = integrations::inspect_cli_link();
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

fn warn_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::wait, ink::warn_wash)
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
    let state: Signal<IntegrationsSnapshot> = signal(inspect_default());

    let refresh = move || {
        state.set(inspect_default());
    };

    let cli_link_group = {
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
            let (label, tone, target_pair) = match status {
                Some(CliLinkStatus::Linked {
                    link_path,
                    target_path,
                }) => ("Relink CLI", Tone::Plain, Some((link_path, target_path))),
                Some(CliLinkStatus::Drifted {
                    link_path,
                    expected_target,
                    ..
                }) => (
                    "Relink CLI",
                    Tone::Primary,
                    Some((link_path, expected_target)),
                ),
                Some(CliLinkStatus::Missing {
                    link_path,
                    expected_target,
                }) => (
                    "Link CLI",
                    Tone::Primary,
                    Some((link_path, expected_target)),
                ),
                Some(CliLinkStatus::BundleUnavailable { .. }) | None => {
                    return view();
                }
            };
            button_sized(label, tone, BtnSize::Sm, move || {
                let Some((link_path, expected_target)) = target_pair.clone() else {
                    return;
                };
                match integrations::relink_cli_to_bundle_at(&link_path, &expected_target) {
                    Ok(()) => {
                        state.set(inspect_default());
                        store.toast.set(Some((
                            format!("Linked {} to Alan.app CLI.", link_path.display()),
                            true,
                        )));
                    }
                    Err(err) => {
                        store
                            .toast
                            .set(Some((format!("CLI relink failed: {err:#}"), false)));
                    }
                }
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
                            "Points to {} instead of {}. Relink to keep CLI in sync with Alan.app.",
                            actual.display(),
                            expected_target.display()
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
                        None => "HOME is not set; cannot inspect ~/.local/bin/alan.".to_string(),
                    })
                },
                row().gap(px(8.0)).child(status_view).child(action_btn),
            ))
    };

    let skill_group = {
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
            button_sized(label, tone, BtnSize::Sm, move || {
                let Some(target) = state.with_untracked(|s| s.skill_path.clone()) else {
                    store.toast.set(Some((
                        "HOME is not set; cannot locate ~/.agents/skills.".into(),
                        false,
                    )));
                    return;
                };
                match integrations::install_skill(&target) {
                    Ok(()) => {
                        state.set(inspect_default());
                        let verb = if status == SkillStatus::NotInstalled {
                            "Installed"
                        } else {
                            "Updated"
                        };
                        store
                            .toast
                            .set(Some((format!("{verb} alan-external-control skill."), true)));
                    }
                    Err(err) => {
                        store
                            .toast
                            .set(Some((format!("Skill install failed: {err:#}"), false)));
                    }
                }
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
                match integrations::configure_codex_mcp(&path, &alan_bin) {
                    Ok(()) => {
                        state.set(inspect_default());
                        store.toast.set(Some((
                            "Updated [mcp_servers.alan] in ~/.codex/config.toml.".into(),
                            true,
                        )));
                    }
                    Err(err) => {
                        store
                            .toast
                            .set(Some((format!("Codex MCP setup failed: {err:#}"), false)));
                    }
                }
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
                "Integrations",
                "One-click setup for Codex, Antigravity, and external agent clients.",
                button_sized("Refresh", Tone::Plain, BtnSize::Xs, refresh),
            ))
            .child(binary_banner)
            .child(cli_link_group)
            .child(skill_group)
            .child(codex_group)
            .child(antigravity_group),
    )
}
