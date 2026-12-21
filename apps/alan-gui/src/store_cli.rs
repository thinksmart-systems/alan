//! Async CLI helpers on [`Store`] for projects, workstreams, inbox digests,
//! and Settings & Extensions hubs. Kept separate from `state.rs` so each
//! module stays concise and focused.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use nsh_core::prelude::*;
use serde::Deserialize;

use crate::cli_bridge::{
    ProjectInboxDto, ProjectRecordDto, ack_project_inbox_sync, archive_workstream_sync,
    create_workstream_sync, disable_package_sync, enable_package_sync, install_mcp_json_sync,
    list_host_grants_sync, list_memory_sync, list_packages_sync, list_project_inbox_sync,
    list_projects_sync, load_routing_sync, run_alan_sync, show_memory_sync, uninstall_package_sync,
};
use crate::state::{SettingsTab, Store, same_dir};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct DreamBriefConflictDto {
    pub target_path: String,
    pub summary: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct DreamReflectionProposalDto {
    pub id: String,
    pub target_kind: String,
    pub target_path: String,
    pub pattern_key: String,
    pub summary: String,
    #[serde(default)]
    pub evidence_rollouts: Vec<String>,
    #[serde(default)]
    pub unified_diff: Option<String>,
    #[serde(default)]
    pub eval_delta_summary: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PendingMorningBriefDto {
    pub updated_at: String,
    pub rollouts_consolidated: usize,
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<DreamBriefConflictDto>,
    #[serde(default)]
    pub reflections: Vec<DreamReflectionProposalDto>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MemoryBriefReport {
    pub domain: String,
    pub due: bool,
    pub dismissed: bool,
    pub brief_time: String,
    #[serde(default)]
    pub last_brief_local_date: Option<String>,
    #[serde(default)]
    pub last_commit_revisions: Vec<String>,
    #[serde(default)]
    pub brief: Option<PendingMorningBriefDto>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MemoryRevertRevisionDto {
    pub revision_id: String,
    pub bytes: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MemoryRevertReport {
    pub domain: String,
    pub relative_path: String,
    pub restored_revision: MemoryRevertRevisionDto,
}

pub fn fetch_memory_brief_sync(domain: &str) -> Result<MemoryBriefReport> {
    let out = run_alan_sync(&["memory", "brief", "--domain", domain, "--json"])?;
    serde_json::from_str(&out).context("decode `alan memory brief --json`")
}

pub fn dismiss_memory_brief_sync(domain: &str) -> Result<MemoryBriefReport> {
    let out = run_alan_sync(&["memory", "brief", "--domain", domain, "--dismiss", "--json"])?;
    serde_json::from_str(&out).context("decode `alan memory brief --dismiss --json`")
}

pub fn revert_memory_sync(domain: &str, target: &str) -> Result<MemoryRevertReport> {
    let mut args = vec!["memory", "revert", target, "--json"];
    if !domain.trim().is_empty() && domain != "all" {
        args.push("--domain");
        args.push(domain);
    }
    let out = run_alan_sync(&args)?;
    serde_json::from_str(&out).context("decode `alan memory revert --json`")
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ReflectionApplyReport {
    pub domain: String,
    pub id: String,
    pub target_path: String,
}

pub fn apply_reflection_sync(
    domain: &str,
    id: &str,
    skills_dir: Option<&Path>,
) -> Result<ReflectionApplyReport> {
    let mut args: Vec<String> = vec![
        "memory".into(),
        "reflect".into(),
        "apply".into(),
        id.into(),
        "--json".into(),
    ];
    if !domain.trim().is_empty() && domain != "all" {
        args.push("--domain".into());
        args.push(domain.into());
    }
    if let Some(dir) = skills_dir {
        args.push("--skills-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run_alan_sync(&arg_refs)?;
    serde_json::from_str(&out).context("decode `alan memory reflect apply --json`")
}

pub fn dismiss_reflection_sync(domain: &str, id: &str) -> Result<()> {
    let mut args = vec!["memory", "reflect", "dismiss", id, "--json"];
    if !domain.trim().is_empty() && domain != "all" {
        args.push("--domain");
        args.push(domain);
    }
    let _ = run_alan_sync(&args)?;
    Ok(())
}

fn inbox_matches_project(focused: Option<&ProjectRecordDto>, dir: &Path, report_key: &str) -> bool {
    focused.is_some_and(|p| p.project_key == report_key && same_dir(&p.canonical_root_path, dir))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Inbox {
    Unavailable,
    Loading(u64),
    Ready(ProjectInboxDto),
}

impl Store {
    pub(crate) fn inbox_report(&self) -> Option<ProjectInboxDto> {
        let Inbox::Ready(report) = self.project_inbox.get() else {
            return None;
        };
        self.focused_project()
            .filter(|p| p.project_key == report.project_key)
            .map(|_| report)
    }

    pub(crate) fn inbox_caption(&self) -> &'static str {
        if self.focused_project().is_none() {
            "Inbox unavailable · select a bound project."
        } else if self.project_inbox.with(|i| matches!(i, Inbox::Loading(_))) {
            "Loading Inbox…"
        } else if self.inbox_report().is_none() {
            "Inbox unavailable · refresh to retry."
        } else {
            "No scheduled runs have reported yet."
        }
    }

    fn finish_inbox_read(&self, seq: u64, dir: &Path, key: &str, report: Option<ProjectInboxDto>) {
        if self.project_inbox.get_untracked() != Inbox::Loading(seq) {
            return;
        }
        let current = inbox_matches_project(self.focused_project().as_ref(), dir, key);
        self.project_inbox.set(
            report
                .filter(|r| {
                    current
                        && r.project_key == key
                        && r.acknowledged_count.is_none()
                        && r.unread_count
                            == r.entries.iter().filter(|e| e.digested_at.is_none()).count()
                })
                .map_or(Inbox::Unavailable, Inbox::Ready),
        );
    }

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
                        store.refresh_memory_brief("default".to_string());
                        for proj in projects.iter().take(8) {
                            store.refresh_memory_brief(format!("project:{}", proj.project_key));
                        }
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
                            store.refresh_project_inbox(project.canonical_root_path);
                        }
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn refresh_project_inbox(&self, dir: PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let Some(p) = self
            .focused_project()
            .filter(|p| same_dir(&p.canonical_root_path, &dir))
        else {
            self.project_inbox.set(Inbox::Unavailable);
            return;
        };
        let key = p.project_key.clone();
        self.refresh_memory_brief(format!("project:{key}"));
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        self.project_inbox.set(Inbox::Loading(seq));
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
                let key = p.project_key.clone();
                let report = blocking(move || list_project_inbox_sync(&dir, &key))
                    .await
                    .ok()
                    .and_then(Result::ok);
                store.finish_inbox_read(seq, &p.canonical_root_path, &p.project_key, report);
            }));
        });
    }

    pub(crate) fn ack_project_inbox(&self, key: &str) {
        let Some(p) = self.focused_project().filter(|p| p.project_key == key) else {
            return;
        };
        if self.cli_busy.get_untracked() || !self.inbox_report().is_some_and(|r| r.unread_count > 0)
        {
            return;
        }
        let store = *self;
        store.cli_busy.set(true);
        store.project_inbox.set(Inbox::Unavailable);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let key = p.project_key.clone();
                let dir = p.canonical_root_path;
                let res = blocking(move || ack_project_inbox_sync(&dir, &key)).await;
                store.cli_busy.set(false);
                // Ack returns only changed entries. Re-read all digests, including already read ones.
                store.refresh_projects();
                let receipt = res
                    .ok()
                    .and_then(Result::ok)
                    .filter(|r| r.project_key == p.project_key)
                    .and_then(|r| r.acknowledged_count);
                store.toast.set(Some(match receipt {
                    Some(count) => (format!("Acknowledged {count} inbox item(s)"), true),
                    None => (
                        "Inbox acknowledgement unverified. Refresh before retrying.".into(),
                        false,
                    ),
                }));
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

    pub(crate) fn clear_mcp_draft_if_unchanged(&self, submitted: &str) {
        if self.mcp_json_draft.with_untracked(|cur| cur == submitted) {
            self.mcp_json_draft.set(String::new());
        }
    }

    pub fn install_mcp_json(&self, raw: String, allow_stdio_network: bool) {
        let store = *self;
        let submitted = raw.clone();
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let res =
                    blocking(move || install_mcp_json_sync(&raw, allow_stdio_network, true)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(ids)) => {
                        store.clear_mcp_draft_if_unchanged(&submitted);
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
                let res = blocking(move || {
                    let report = show_memory_sync(Some(&domain), &target)?;
                    let revisions = list_memory_sync(Some(&report.domain), None)
                        .ok()
                        .and_then(|list| {
                            list.entries
                                .into_iter()
                                .find(|e| {
                                    e.domain == report.domain
                                        && e.relative_path == report.relative_path
                                })
                                .map(|e| e.revisions)
                        })
                        .unwrap_or(0);
                    Ok::<_, anyhow::Error>((report, revisions))
                })
                .await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok((report, revisions))) => {
                        store.memory_show_revisions.set(revisions);
                        store.memory_show.set(Some(report));
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn active_memory_domain(&self) -> String {
        self.focused_project()
            .map(|p| format!("project:{}", p.project_key))
            .unwrap_or_else(|| "default".to_string())
    }

    pub fn due_memory_brief(&self, domain: &str) -> Option<MemoryBriefReport> {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        self.memory_briefs.with(|map| {
            map.get(domain)
                .filter(|(date, r)| date == &today && r.due && r.brief.is_some())
                .map(|(_, r)| r.clone())
        })
    }

    pub fn has_due_memory_brief(&self, domain: &str) -> bool {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        self.memory_briefs.with(|map| {
            map.get(domain)
                .is_some_and(|(date, r)| date == &today && r.due && r.brief.is_some())
        })
    }

    fn is_memory_brief_presented_today(&self, domain: &str) -> bool {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        self.memory_briefs_presented
            .with(|map| map.get(domain).is_some_and(|d| d == &today))
    }

    pub fn refresh_memory_brief(&self, domain: String) {
        if self.is_memory_brief_presented_today(&domain) {
            return;
        }
        let store = *self;
        Owner::detached().run(move || {
            drop(spawn(async move {
                let query_domain = domain.clone();
                let fetched_date = chrono::Local::now().format("%Y-%m-%d").to_string();
                if let Ok(Ok(report)) =
                    blocking(move || fetch_memory_brief_sync(&query_domain)).await
                {
                    if store.is_memory_brief_presented_today(&domain) {
                        return;
                    }
                    store.memory_briefs.update(|map| {
                        if report.due && report.brief.is_some() {
                            map.insert(domain, (fetched_date, report));
                        } else {
                            map.remove(&domain);
                        }
                    });
                }
            }));
        });
    }

    /// Persist once-per-local-day presentation when a Morning Brief card actually becomes visible,
    /// while retaining the displayed payload locally until the user dismisses it or submits a task.
    pub fn mark_memory_brief_presented(&self, domain: String) {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let newly_presented = self.memory_briefs_presented.with(|map| {
            map.insert(domain.clone(), today.clone()).as_deref() != Some(today.as_str())
        });
        if !newly_presented {
            return;
        }
        Owner::detached().run(move || {
            drop(spawn(async move {
                let _ = blocking(move || dismiss_memory_brief_sync(&domain)).await;
            }));
        });
    }

    pub fn dismiss_memory_brief(&self, domain: String) {
        self.memory_briefs.update(|map| {
            map.remove(&domain);
        });
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let newly_acknowledged = self.memory_briefs_presented.with(|map| {
            map.insert(domain.clone(), today.clone()).as_deref() != Some(today.as_str())
        });
        if !newly_acknowledged {
            return;
        }
        Owner::detached().run(move || {
            drop(spawn(async move {
                let _ = blocking(move || dismiss_memory_brief_sync(&domain)).await;
            }));
        });
    }

    pub fn revert_memory(&self, domain: String, target: String) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let d = domain.clone();
                let t = target.clone();
                let res = blocking(move || revert_memory_sync(&d, &t)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(report)) => {
                        store.toast.set(Some((
                            format!(
                                "Reverted {} to {}",
                                report.relative_path, report.restored_revision.revision_id
                            ),
                            true,
                        )));
                        store.refresh_memory(
                            store.memory_domain.get_untracked(),
                            store.memory_query.get_untracked(),
                        );
                        store.inspect_memory(domain, target);
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    fn remove_reflection_from_cached_brief(&self, domain: &str, id: &str) {
        self.memory_briefs.update(|map| {
            if let Some((_, report)) = map.get_mut(domain)
                && let Some(brief) = report.brief.as_mut()
            {
                brief.reflections.retain(|r| r.id != id);
            }
        });
    }

    pub fn apply_reflection(&self, domain: String, id: String, target_kind: String) {
        let needs_skills_dir = matches!(target_kind.as_str(), "skill_patch" | "skill_draft");
        let skills_dir = if needs_skills_dir {
            let Some(project) = self.focused_project() else {
                self.toast.set(Some((
                    format!(
                        "Open a bound project or run `alan memory reflect apply {id} --skills-dir <PATH>`."
                    ),
                    false,
                )));
                return;
            };
            Some(project.canonical_root_path)
        } else {
            None
        };

        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let d = domain.clone();
                let rid = id.clone();
                let res =
                    blocking(move || apply_reflection_sync(&d, &rid, skills_dir.as_deref())).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(report)) => {
                        store.remove_reflection_from_cached_brief(&domain, &id);
                        store.toast.set(Some((
                            format!("Applied reflection to {}", report.target_path),
                            true,
                        )));
                        store.refresh_memory(
                            store.memory_domain.get_untracked(),
                            store.memory_query.get_untracked(),
                        );
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn dismiss_reflection(&self, domain: String, id: String) {
        let store = *self;
        store.cli_busy.set(true);
        Owner::detached().run(move || {
            drop(spawn(async move {
                let d = domain.clone();
                let rid = id.clone();
                let res = blocking(move || dismiss_reflection_sync(&d, &rid)).await;
                store.cli_busy.set(false);
                match res {
                    Ok(Ok(())) => {
                        store.remove_reflection_from_cached_brief(&domain, &id);
                        store
                            .toast
                            .set(Some(("Dismissed reflection suggestion".into(), true)));
                    }
                    Ok(Err(err)) => store.toast.set(Some((format!("{err:#}"), false))),
                    Err(err) => store.toast.set(Some((format!("{err}"), false))),
                }
            }));
        });
    }

    pub fn open_memory_settings_for(&self, domain: String) {
        self.memory_domain.set(domain.clone());
        self.memory_query.set(String::new());
        self.memory_show.set(None);
        self.memory_show_revisions.set(0);
        self.settings_tab.set(SettingsTab::Memory);
        self.open_tile(crate::desktop::Target::Settings, false);
        self.refresh_memory(domain, String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_bridge::ProjectCountsDto;

    #[test]
    fn only_a_current_complete_read_can_publish_an_empty_inbox_or_enable_ack() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let path = Path::new("/tmp/project");
            let project = |key: &str| ProjectRecordDto {
                project_key: key.into(),
                canonical_root_path: path.into(),
                grant_ref: None,
                counts: ProjectCountsDto::default(),
                active_non_archived: 0,
                unread_inbox_count: 7,
                streams: Vec::new(),
            };
            store.projects.set(vec![project("a"), project("b")]);
            store.selected_project.set(Some("a".into()));
            assert!(store.inbox_caption().contains("unavailable"));
            let empty = ProjectInboxDto {
                project_key: "a".into(),
                ..Default::default()
            };
            store.project_inbox.set(Inbox::Loading(2));
            store.finish_inbox_read(1, path, "a", Some(empty.clone()));
            assert!(store.inbox_caption().contains("Loading"));
            store.finish_inbox_read(2, path, "a", None);
            assert!(store.inbox_caption().contains("unavailable"));
            for bad in [
                ProjectInboxDto {
                    acknowledged_count: Some(0),
                    ..empty.clone()
                },
                ProjectInboxDto {
                    unread_count: 1,
                    ..empty.clone()
                },
                ProjectInboxDto {
                    project_key: "b".into(),
                    ..empty.clone()
                },
            ] {
                store.project_inbox.set(Inbox::Loading(3));
                store.finish_inbox_read(3, path, "a", Some(bad));
                assert!(store.inbox_report().is_none());
            }
            store.project_inbox.set(Inbox::Loading(4));
            store.finish_inbox_read(4, path, "a", Some(empty));
            assert!(store.inbox_caption().contains("No scheduled runs"));
            let report = serde_json::from_str(
                r#"{"project_key":"a","unread_count":1,"entries":[
                {"run_id":"r","workflow_id":"w","status":"ok","summary":"ok","created_at":"t"}
            ]}"#,
            )
            .unwrap();
            store.project_inbox.set(Inbox::Loading(5));
            store.finish_inbox_read(5, path, "a", Some(report));
            assert_eq!(store.inbox_report().unwrap().unread_count, 1);
            store.selected_project.set(Some("b".into()));
            assert!(store.inbox_report().is_none());
            store.ack_project_inbox("a");
            assert!(!store.cli_busy.get_untracked());
        });
    }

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

    #[test]
    fn decodes_memory_brief_and_revert_reports_and_tracks_due_state() {
        let brief_json = r#"{
            "domain": "project:alpha",
            "due": true,
            "dismissed": false,
            "brief_time": "09:00",
            "last_brief_local_date": null,
            "last_commit_revisions": ["MEMORY.md:rev-0001"],
            "brief": {
                "updated_at": "2026-12-18T01:00:00Z",
                "rollouts_consolidated": 3,
                "highlights": ["Updated deploy note"],
                "conflicts": [{"target_path": "topics/deploy.md", "summary": "Two staging URLs"}]
            }
        }"#;
        let report: MemoryBriefReport = serde_json::from_str(brief_json).expect("decode brief");
        assert!(report.due);
        assert_eq!(report.brief.as_ref().unwrap().rollouts_consolidated, 3);

        let revert_json = r#"{
            "domain": "default",
            "relative_path": "MEMORY.md",
            "restored_revision": {"revision_id": "rev-0001", "bytes": 42}
        }"#;
        let reverted: MemoryRevertReport =
            serde_json::from_str(revert_json).expect("decode revert");
        assert_eq!(reverted.restored_revision.revision_id, "rev-0001");

        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            assert!(!store.has_due_memory_brief("project:alpha"));
            store.memory_briefs.update(|m| {
                m.insert(
                    "project:alpha".into(),
                    ("1999-01-01".into(), report.clone()),
                );
            });
            assert!(
                !store.has_due_memory_brief("project:alpha"),
                "stale previous-day brief payload must not appear due today"
            );
            store.memory_briefs.update(|m| {
                m.insert("project:alpha".into(), (today, report));
            });
            assert!(store.has_due_memory_brief("project:alpha"));
            assert!(store.due_memory_brief("project:alpha").is_some());
            assert!(!store.has_due_memory_brief("default"));
        });
    }

    #[test]
    fn decodes_brief_reflections_and_removes_applied_or_dismissed_item() {
        let brief_json = r#"{
            "domain": "default",
            "due": true,
            "dismissed": false,
            "brief_time": "09:00",
            "brief": {
                "updated_at": "2026-12-19T01:00:00Z",
                "rollouts_consolidated": 2,
                "highlights": [],
                "conflicts": [],
                "reflections": [
                    {
                        "id": "refl-abc123",
                        "target_kind": "skill_patch",
                        "target_path": "skills/tm/SKILL.md",
                        "pattern_key": "missing-fmt",
                        "summary": "Run cargo fmt before push",
                        "evidence_rollouts": ["r1", "r2"],
                        "unified_diff": "+Run cargo fmt --check",
                        "eval_delta_summary": "2/2 failure frames addressed, 0 regressions",
                        "created_at": "2026-12-19T01:00:00Z"
                    }
                ]
            }
        }"#;
        let report: MemoryBriefReport = serde_json::from_str(brief_json).expect("decode brief");
        let brief = report.brief.as_ref().unwrap();
        assert_eq!(brief.reflections.len(), 1);
        assert_eq!(brief.reflections[0].id, "refl-abc123");
        assert_eq!(
            brief.reflections[0].unified_diff.as_deref(),
            Some("+Run cargo fmt --check")
        );

        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            store.memory_briefs.update(|m| {
                m.insert("default".into(), (today, report));
            });
            store.remove_reflection_from_cached_brief("default", "refl-abc123");
            let updated = store.due_memory_brief("default").expect("brief cached");
            assert!(updated.brief.unwrap().reflections.is_empty());
        });
    }
}
