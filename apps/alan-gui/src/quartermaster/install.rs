//! Unified Install / Import view inside Quartermaster: Local Directory, `SKILL.md` Bundle,
//! and `mcp.json` import with pre-install Capability Bill & `unpinned_runner` preview.

use std::path::PathBuf;

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::{InputParts, use_part};

use crate::agent_bridge::ids;
use crate::components::*;
use crate::state::Store;

use super::types::{InstallSourceTab, StagePreviewItem};

const SAMPLE_MCP_JSON: &str = r#"{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
    }
  }
}"#;

pub(super) fn render_install(store: Store) -> View {
    let mcp_parts = use_part::<InputParts>(ids::QUARTERMASTER_MCP_JSON_INPUT);

    let mut tab_bar = segmented_bar();
    for tab in InstallSourceTab::ALL {
        tab_bar = tab_bar.child(segment(
            tab.label(),
            move || store.quartermaster.with(|qm| qm.install_tab == tab),
            move || {
                store.quartermaster.update(|qm| {
                    qm.install_tab = tab;
                    qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                    qm.stage_preview.clear();
                    qm.stage_error = None;
                });
            },
        ));
    }

    let local_form = column()
        .gap(px(10.0))
        .child(small(move || {
            if store
                .quartermaster
                .with(|qm| qm.install_tab == InstallSourceTab::SkillBundle)
            {
                "Select a folder containing SKILL.md (or skills/*/SKILL.md). Quartermaster normalizes it into a manuals-only package."
            } else {
                "Select a local package directory containing alan-package.toml (v1 or v2) or SKILL.md. Packages install into Catalog with zero authority."
            }
        }))
        .child(
            row()
                .gap(px(8.0))
                .child(
                    view()
                        .flex_1()
                        .h(px(30.0))
                        .px(px(8.0))
                        .rounded(px(R_SM))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::well)
                        .flex()
                        .items_center()
                        .child(
                            input()
                                .w_full()
                                .text_size(px(ts::SMALL))
                                .placeholder("/path/to/package-or-skill-dir")
                                .value(move || {
                                    store.quartermaster.with(|qm| qm.install_dir_draft.clone())
                                })
                                .on_change(move |v: &str| {
                                    store.quartermaster.update(|qm| {
                                        qm.install_dir_draft = v.to_string();
                                        qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                                    });
                                }),
                        ),
                )
                .child(button_sized("Choose folder…", Tone::Plain, BtnSize::Sm, move || {
                    store.pick_quartermaster_source_dir();
                })),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(caption("Optional ID"))
                .child(
                    view()
                        .flex_1()
                        .h(px(28.0))
                        .px(px(8.0))
                        .rounded(px(R_SM))
                        .border_1()
                        .border_color(ink::line_strong)
                        .bg(ink::well)
                        .flex()
                        .items_center()
                        .child(
                            input()
                                .w_full()
                                .text_size(px(ts::SMALL))
                                .placeholder("Defaults to folder name (e.g. my-skill)")
                                .value(move || {
                                    store.quartermaster.with(|qm| qm.install_name_draft.clone())
                                })
                                .on_change(move |v: &str| {
                                    store.quartermaster.update(|qm| {
                                        qm.install_name_draft = v.to_string();
                                        qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                                    });
                                }),
                        ),
                ),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(button_sized("Preview Capability Bill", Tone::Plain, BtnSize::Sm, move || {
                    let (dir, name) = store.quartermaster.with_untracked(|qm| {
                        (qm.install_dir_draft.clone(), qm.install_name_draft.clone())
                    });
                    if !dir.trim().is_empty() {
                        store.stage_quartermaster_dir(
                            PathBuf::from(dir.trim()),
                            (!name.trim().is_empty()).then_some(name),
                        );
                    }
                }))
                .child(view().flex_1())
                .child(button_sized("Install to Catalog", Tone::Primary, BtnSize::Md, move || {
                    let (dir, name) = store.quartermaster.with_untracked(|qm| {
                        (qm.install_dir_draft.clone(), qm.install_name_draft.clone())
                    });
                    if !dir.trim().is_empty() {
                        store.install_quartermaster_dir(
                            PathBuf::from(dir.trim()),
                            (!name.trim().is_empty()).then_some(name),
                        );
                    }
                })),
        );

    let mcp_form = column()
        .gap(px(10.0))
        .child(small(
            "Paste standard mcp.json. Imported servers run strictly through mcp2fs at /mnt/mcp/<id> and start in Catalog mode (zero runtime authority until enabled).",
        ))
        .child(
            view()
                .w_full()
                .h(px(156.0))
                .p(px(10.0))
                .rounded(px(R_MD))
                .border_1()
                .border_color(ink::line_strong)
                .bg(ink::well)
                .child({
                    let inp = input()
                        .multiline(true)
                        .placeholder(SAMPLE_MCP_JSON)
                        .value(move || store.quartermaster.with(|qm| qm.mcp_json_draft.clone()));
                    if let Some(p) = &mcp_parts {
                        p.bind_text_input(inp)
                    } else {
                        inp.on_change(move |v: &str| {
                            store.quartermaster.update(|qm| {
                                qm.mcp_json_draft = v.to_string();
                                qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                            });
                        })
                    }
                }),
        )
        .child(
            row()
                .flex_wrap()
                .gap(px(10.0))
                .child(caption("Manifest stdio network"))
                .child(
                    segmented_bar()
                        .child(segment(
                            "Offline",
                            move || store.quartermaster.with(|qm| !qm.mcp_allow_network),
                            move || {
                                store.quartermaster.update(|qm| {
                                    qm.mcp_allow_network = false;
                                    qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                                });
                            },
                        ))
                        .child(segment(
                            "Declares network",
                            move || store.quartermaster.with(|qm| qm.mcp_allow_network),
                            move || {
                                store.quartermaster.update(|qm| {
                                    qm.mcp_allow_network = true;
                                    qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                                });
                            },
                        )),
                )
                .child(caption("Runtime network still requires explicit grant in Inspector")),
        )
        .child(
            row()
                .gap(px(8.0))
                .child(button_sized("Insert sample", Tone::Plain, BtnSize::Sm, move || {
                    store.quartermaster.update(|qm| {
                        qm.mcp_json_draft = SAMPLE_MCP_JSON.to_string();
                        qm.mcp_allow_network = false;
                        qm.intake_draft_seq = qm.intake_draft_seq.wrapping_add(1);
                    });
                    store.stage_quartermaster_mcp_json(SAMPLE_MCP_JSON.to_string(), false);
                }))
                .child(button_sized("Preview Capability Bill", Tone::Plain, BtnSize::Sm, move || {
                    let (raw, net) = store
                        .quartermaster
                        .with_untracked(|qm| (qm.mcp_json_draft.clone(), qm.mcp_allow_network));
                    if !raw.trim().is_empty() {
                        store.stage_quartermaster_mcp_json(raw, net);
                    }
                }))
                .child(view().flex_1())
                .child(button_sized("Import to Catalog", Tone::Primary, BtnSize::Md, move || {
                    let (raw, net) = store
                        .quartermaster
                        .with_untracked(|qm| (qm.mcp_json_draft.clone(), qm.mcp_allow_network));
                    if !raw.trim().is_empty() {
                        store.import_quartermaster_mcp_json(raw, net);
                    }
                })),
        );

    let preview_panel = column()
        .gap(px(8.0))
        .child(when(
            move || store.quartermaster.with(|qm| qm.stage_error.is_some()),
            move || {
                view()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(R_SM))
                    .border_1()
                    .border_color(ink::danger)
                    .bg(ink::danger_wash)
                    .child(
                        small(move || {
                            store
                                .quartermaster
                                .with(|qm| qm.stage_error.clone().unwrap_or_default())
                        })
                        .text_color(ink::danger),
                    )
            },
        ))
        .child(when(
            move || store.quartermaster.with(|qm| !qm.stage_preview.is_empty()),
            move || {
                column()
                    .gap(px(8.0))
                    .child(section("Pre-Install Capability Bill"))
                    .child(each(
                        move || store.quartermaster.with(|qm| qm.stage_preview.clone()),
                        |item: &StagePreviewItem| item.package_id.clone(),
                        |item_sig, _| render_preview_card(&item_sig.get()),
                    ))
            },
        ));

    column()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(0.0))
        .child(
            scroll().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
                column()
                    .w_full()
                    .p(px(20.0))
                    .gap(px(14.0))
                    .child(
                        row()
                            .gap(px(10.0))
                            .child(display("Install / Import Package").flex_1())
                            .child(button_sized(
                                "Back to Inspector",
                                Tone::Quiet,
                                BtnSize::Xs,
                                move || {
                                    store.quartermaster.update(|qm| qm.install_open = false);
                                },
                            )),
                    )
                    .child(tab_bar)
                    .child(divider_h())
                    .child(when(
                        move || {
                            store
                                .quartermaster
                                .with(|qm| qm.install_tab != InstallSourceTab::McpJson)
                        },
                        move || local_form.clone(),
                    ))
                    .child(when(
                        move || {
                            store
                                .quartermaster
                                .with(|qm| qm.install_tab == InstallSourceTab::McpJson)
                        },
                        move || mcp_form.clone(),
                    ))
                    .child(preview_panel),
            ),
        )
}

fn render_preview_card(item: &StagePreviewItem) -> View {
    let mut chips = row().flex_wrap().gap(px(4.0));
    for tag in &item.facet_tags {
        let label = match tag.as_str() {
            "manuals" => "Man",
            "commands" => "CLI",
            "fileserver" => "FS",
            "mcp_bridge" => "MCP Bridge",
            "llm_driver" => "LLM Driver",
            other => other,
        };
        chips = chips.child(tag_toned(label.to_string(), ink::accent, ink::accent_wash));
    }
    if item.has_unpinned_runner() {
        chips = chips.child(tag_toned("unpinned_runner", ink::wait, ink::warn_wash));
    }

    let mut card_col = card().p(px(12.0)).gap(px(6.0)).child(
        row()
            .gap(px(8.0))
            .child(body(item.package_id.clone()).font_weight(FontWeight::SEMIBOLD))
            .child(chips),
    );

    if let Some(desc) = item.description.as_deref() {
        card_col = card_col.child(small(desc.to_string()));
    }
    if !item.mount_paths.is_empty() {
        card_col = card_col.child(path(format!("mounts: {}", item.mount_paths.join(", "))));
    }
    if !item.command_paths.is_empty() {
        card_col = card_col.child(path(format!("commands: {}", item.command_paths.join(", "))));
    }
    if !item.network_domains.is_empty() {
        card_col = card_col.child(caption(format!(
            "network_domains: {}",
            item.network_domains.join(", ")
        )));
    }
    if !item.required_secrets.is_empty() {
        let names = item
            .required_secrets
            .iter()
            .map(|s| s.credential_id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        card_col = card_col.child(caption(format!("required_secrets: {names}")));
    }
    if item.has_unpinned_runner() {
        card_col = card_col.child(
            small("Warning: unpinned external runner (npx/uvx/bunx/pip) downloads unpinned code at runtime.")
                .text_color(ink::wait),
        );
    }
    card_col
}
