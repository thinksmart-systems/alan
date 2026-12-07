//! Async CLI helpers on [`Store`] for projects, workstreams, inbox digests,
//! and Settings & Extensions hubs. Kept separate from `state.rs` so each
//! module stays concise and focused.

use std::path::{Path, PathBuf};

use nsh_core::prelude::*;

use crate::cli_bridge::{
    ProjectRecordDto, ack_project_inbox_sync, archive_workstream_sync, create_workstream_sync,
    disable_package_sync, enable_package_sync, install_mcp_json_sync, list_host_grants_sync,
    list_memory_sync, list_packages_sync, list_project_inbox_sync, list_projects_sync,
    load_routing_sync, show_memory_sync, uninstall_package_sync,
};
use crate::state::{Store, same_dir};

fn inbox_matches_project(focused: Option<&ProjectRecordDto>, dir: &Path, report_key: &str) -> bool {
    focused.is_some_and(|p| p.project_key == report_key && same_dir(&p.canonical_root_path, dir))
}

impl Store {
    pub fn refresh_host_grants(&self) {
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
                if let Ok(Ok(grants)) = blocking(list_host_grants_sync).await {
                    let paths: Vec<String> = grants
                        .iter()
                        .map(|g| g.canonical_path.display().to_string())
                        .collect();
                    store.saved_grants.set(grants);
                    store.recent_mount_grants.update(|recent| {
                        for p in paths {
                            if !p.trim().is_empty() && !recent.iter().any(|r| r == &p) {
                                recent.push(p);
                            }
                        }
                        if recent.len() > 24 {
                            recent.truncate(24);
                        }
                    });
                }
            }));
        });
    }

    pub fn refresh_projects(&self) {
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(list_projects_sync).await;
                match res {
                    Ok(Ok(projects)) => {
                        let current = store.selected_project.get_untracked();
                        let still_present = current
                            .as_ref()
                            .is_some_and(|key| projects.iter().any(|p| &p.project_key == key));
                        store.projects.set(projects.clone());
                        if !still_present {
                            if let Some(dir) = store.focused().and_then(|i| i.project_dir) {
                                if let Some(matched) = projects
                                    .iter()
                                    .find(|p| crate::state::same_dir(&p.canonical_root_path, &dir))
                                {
                                    store
                                        .selected_project
                                        .set(Some(matched.project_key.clone()));
                                    store
                                        .refresh_project_inbox(matched.canonical_root_path.clone());
                                    return;
                                }
                            } else if let Some(saved_key) = store.last_saved_project.get_untracked()
                                && let Some(matched) = projects
                                    .iter()
                                    .find(|p| p.project_key == saved_key && p.path_exists())
                            {
                                store
                                    .selected_project
                                    .set(Some(matched.project_key.clone()));
                                store.refresh_project_inbox(matched.canonical_root_path.clone());
                                return;
                            }
                            store.selected_project.set(None);
                        } else if let Some(project) = store.focused_project() {
                            let loaded_for_same = store
                                .project_inbox
                                .get_untracked()
                                .is_some_and(|box_dto| box_dto.project_key == project.project_key);
                            if !loaded_for_same {
                                store.refresh_project_inbox(project.canonical_root_path);
                            }
                        }
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn refresh_project_inbox(&self, dir: PathBuf) {
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
                let target = dir.clone();
                let res = blocking(move || list_project_inbox_sync(&dir)).await;
                if let Ok(Ok(report)) = res {
                    let focused = store.focused_project();
                    if inbox_matches_project(focused.as_ref(), &target, &report.project_key) {
                        store.project_inbox.set(Some(report));
                    }
                }
            }));
        });
    }

    pub fn ack_project_inbox(&self, dir: PathBuf) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let target = dir.clone();
                let res = blocking(move || ack_project_inbox_sync(&dir)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(report)) => {
                        let acked = report.acknowledged_count.unwrap_or(0);
                        let focused = store.focused_project();
                        if inbox_matches_project(focused.as_ref(), &target, &report.project_key) {
                            store.project_inbox.set(Some(report));
                        }
                        store.refresh_projects();
                        store
                            .toast
                            .set(Some((format!("Acknowledged {acked} inbox item(s)"), true)));
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn create_workstream(
        &self,
        dir: PathBuf,
        name: String,
        scope: String,
        persistence: String,
        write_mode: String,
        on_success: impl FnOnce() + 'static,
    ) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let n = name.clone();
                let res = blocking(move || {
                    create_workstream_sync(&dir, &name, &scope, &persistence, &write_mode)
                })
                .await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(report)) => {
                        store.projects.update(|list| {
                            if let Some(p) = list
                                .iter_mut()
                                .find(|p| p.project_key == report.project_key)
                            {
                                p.counts = report.counts.clone();
                                p.active_non_archived = report.counts.active_non_archived();
                                p.streams = report.streams.clone();
                            }
                        });
                        on_success();
                        store.workstream_form_open.set(false);
                        store
                            .toast
                            .set(Some((format!("Created workstream {n}"), true)));
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn archive_workstream(&self, dir: PathBuf, name: String) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let n = name.clone();
                let res = blocking(move || archive_workstream_sync(&dir, &name)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(report)) => {
                        store.projects.update(|list| {
                            if let Some(p) = list
                                .iter_mut()
                                .find(|p| p.project_key == report.project_key)
                            {
                                p.counts = report.counts.clone();
                                p.active_non_archived = report.counts.active_non_archived();
                                p.streams = report.streams.clone();
                            }
                        });
                        store
                            .toast
                            .set(Some((format!("Archived workstream {n}"), true)));
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn refresh_packages(&self) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(list_packages_sync).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(pkgs)) => store.packages.set(pkgs),
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn install_mcp_json(&self, raw: String, allow_stdio_network: bool) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res =
                    blocking(move || install_mcp_json_sync(&raw, allow_stdio_network, true)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(ids)) => {
                        store
                            .toast
                            .set(Some((format!("Installed MCP: {}", ids.join(", ")), true)));
                        store.refresh_packages();
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn toggle_package(&self, id: &str, enable: bool) {
        let store = *self;
        let pkg_id = id.to_string();
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(move || {
                    if enable {
                        enable_package_sync(&pkg_id)
                    } else {
                        disable_package_sync(&pkg_id)
                    }
                })
                .await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(_)) => {
                        store.toast.set(Some((
                            if enable {
                                "Package enabled"
                            } else {
                                "Package disabled"
                            }
                            .into(),
                            true,
                        )));
                        store.refresh_packages();
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn uninstall_package(&self, id: &str) {
        let store = *self;
        let pkg_id = id.to_string();
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(move || uninstall_package_sync(&pkg_id)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(_)) => {
                        store.toast.set(Some(("Package uninstalled".into(), true)));
                        store.refresh_packages();
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn refresh_routing(&self) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(load_routing_sync).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(overview)) => store.routing.set(Some(overview)),
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn refresh_memory(&self, domain: String, query: String) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(move || list_memory_sync(Some(&domain), Some(&query))).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(report)) => store.memory_list.set(report),
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn inspect_memory(&self, domain: String, target: String) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res = blocking(move || show_memory_sync(Some(&domain), &target)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(report)) => store.memory_show.set(Some(report)),
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_bridge::ProjectCountsDto;

    #[test]
    fn stale_inbox_response_for_previous_project_is_rejected() {
        let focused = ProjectRecordDto {
            project_key: "proj-b".into(),
            canonical_root_path: PathBuf::from("/tmp/proj-b"),
            grant_ref: None,
            counts: ProjectCountsDto::default(),
            active_non_archived: 0,
            unread_inbox_count: 1,
            streams: Vec::new(),
        };
        assert!(!inbox_matches_project(
            Some(&focused),
            Path::new("/tmp/proj-a"),
            "proj-a"
        ));
        assert!(inbox_matches_project(
            Some(&focused),
            Path::new("/tmp/proj-b"),
            "proj-b"
        ));
        assert!(!inbox_matches_project(
            None,
            Path::new("/tmp/proj-b"),
            "proj-b"
        ));
    }
}
