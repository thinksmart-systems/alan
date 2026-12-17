use super::*;

pub fn collect_attention(list: &[Instance]) -> Vec<Attention> {
    let mut out = Vec::new();
    for instance in list
        .iter()
        .filter(|i| i.link == Link::Live && i.snap_current())
    {
        let start = out.len();
        for (path, requests) in std::iter::once((&instance.snap.agent, &instance.snap.requests))
            .chain(instance.snap.peers.iter().map(|p| (&p.path, &p.requests)))
        {
            let agent = path.clone();
            for request in requests {
                out.push(Attention {
                    key: instance.key().to_string(),
                    agent: agent.clone(),
                    instance_label: instance.label(),
                    source: format!("{agent}/requests/{}", request.id),
                    request: request.clone(),
                });
            }
        }
        // Keep cycling stable as the focused Agent trades places with a peer.
        out[start..].sort_by(|a, b| a.agent.cmp(&b.agent));
    }
    out
}

/// Short, single-line preview for desktop and Quick Open entries.
pub fn preview(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .replace('`', "");
    if line.chars().count() <= max {
        line
    } else {
        format!(
            "{}…",
            line.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

impl Instance {
    pub(crate) fn belongs_to(&self, dir: &Path) -> bool {
        self.project_dir
            .as_deref()
            .is_some_and(|path| same_dir(path, dir))
    }
}

/// A directory is sufficient only when it has one possible boot.
pub fn primary_instance_for_dir<'a>(instances: &'a [Instance], dir: &Path) -> Option<&'a Instance> {
    let mut matching = instances.iter().filter(|i| i.belongs_to(dir));
    let mut connected = matching
        .clone()
        .filter(|i| !matches!(i.link, Link::Lost(_)));
    if let Some(only) = connected.next() {
        return connected.next().is_none().then_some(only);
    }
    let only = matching.next()?;
    matching.next().is_none().then_some(only)
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

pub(super) fn matched_project_for_instance_in<'a>(
    instances: &[Instance],
    projects: &'a [crate::cli_bridge::ProjectRecordDto],
    key: &str,
) -> Option<&'a crate::cli_bridge::ProjectRecordDto> {
    let dir = instances
        .iter()
        .find(|i| i.key() == key)
        .and_then(|i| i.project_dir.as_ref())?;
    projects
        .iter()
        .find(|p| same_dir(&p.canonical_root_path, dir))
}

pub(super) fn upsert_bound_project_in(list: &mut Vec<ProjectRecordDto>, bound: ProjectRecordDto) {
    if let Some(existing) = list.iter_mut().find(|p| p.project_key == bound.project_key) {
        existing.canonical_root_path = bound.canonical_root_path;
        if bound.grant_ref.is_some() {
            existing.grant_ref = bound.grant_ref;
        }
    } else {
        list.push(bound);
        list.sort_by(|a, b| a.canonical_root_path.cmp(&b.canonical_root_path));
    }
}

pub(super) fn managed_instance_metadata(
    project_name: &str,
    project_dir: &Path,
    scratchpad: bool,
) -> (String, Option<PathBuf>) {
    if scratchpad {
        ("No project · Temporary".to_string(), None)
    } else {
        (project_name.to_string(), Some(project_dir.to_path_buf()))
    }
}

pub(super) fn should_sync_instance_for_focus(
    current_focus: Option<&str>,
    selected_project: Option<&str>,
    target_key: &str,
    expected_project: Option<&str>,
) -> bool {
    current_focus != Some(target_key) || selected_project != expected_project
}

pub(super) type PendingStartPrompt = (String, bool, Vec<MountChip>);
pub(super) struct BoundPrompts {
    pub(super) project: Option<String>,
    pub(super) root: String,
    pub(super) inputs: Vec<PendingStartPrompt>,
}

pub(super) fn enqueue_start_prompt(
    map: &mut HashMap<PathBuf, Vec<PendingStartPrompt>>,
    dir: &Path,
    body: String,
    steer: bool,
    mounts: Vec<MountChip>,
) {
    map.entry(dir.to_owned())
        .or_default()
        .push((body, steer, mounts));
}

pub(super) fn take_start_prompts(
    map: &mut HashMap<PathBuf, Vec<PendingStartPrompt>>,
    dir: &Path,
) -> Vec<PendingStartPrompt> {
    map.remove(dir).unwrap_or_default()
}

pub(super) fn mark_waking(set: &mut HashSet<PathBuf>, dir: &Path) -> bool {
    if set.iter().any(|p| same_dir(p, dir)) {
        return false;
    }
    set.insert(dir.to_path_buf());
    true
}

pub(super) fn clear_waking(set: &mut HashSet<PathBuf>, dir: &Path) {
    set.retain(|p| !same_dir(p, dir));
}

pub(super) fn update_queued_mount_grants(
    map: &mut HashMap<PathBuf, Vec<PendingStartPrompt>>,
    dir: &Path,
    resolved: &[MountChip],
) {
    let Some(queue) = map.get_mut(dir) else {
        return;
    };
    for (_, _, mounts) in queue {
        for chip in mounts {
            if let Some(found) = resolved
                .iter()
                .find(|r| same_dir(&r.path, &chip.path) && r.read_write == chip.read_write)
            {
                chip.grant_id = found.grant_id.clone();
                chip.namespace_path = found.namespace_path.clone();
            }
        }
    }
}

pub(super) fn add_mount_chip_in(
    chips: &mut Vec<MountChip>,
    path: PathBuf,
    read_write: bool,
    grant_id: Option<String>,
    namespace_path: Option<String>,
) {
    if let Some(existing) = chips.iter_mut().find(|c| same_dir(&c.path, &path)) {
        existing.read_write = read_write;
        existing.grant_id = grant_id;
        existing.namespace_path = namespace_path;
    } else {
        chips.push(MountChip {
            path,
            read_write,
            grant_id,
            namespace_path,
        });
    }
}

pub(super) fn toggle_mount_chip_rw_in(
    chips: &mut [MountChip],
    path: &Path,
    grant_id: Option<String>,
    namespace_path: Option<String>,
) {
    if let Some(existing) = chips.iter_mut().find(|c| same_dir(&c.path, path)) {
        existing.read_write = !existing.read_write;
        existing.grant_id = grant_id;
        existing.namespace_path = namespace_path;
    }
}

pub(super) fn remove_mount_chip_in(chips: &mut Vec<MountChip>, path: &Path) {
    chips.retain(|c| !same_dir(&c.path, path));
}

pub(super) fn record_recent_mount_in(recent: &mut Vec<String>, path: String) {
    if path.trim().is_empty() {
        return;
    }
    recent.retain(|existing| existing != &path);
    recent.insert(0, path);
    if recent.len() > 24 {
        recent.truncate(24);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DraftSubmitGate {
    IgnoreEmpty,
    Reject(String),
    Proceed,
}

pub(super) fn evaluate_draft_submit(body: &str) -> DraftSubmitGate {
    if body.trim().is_empty() {
        return DraftSubmitGate::IgnoreEmpty;
    }
    match parse_submission_intent(body) {
        Ok(_) => DraftSubmitGate::Proceed,
        Err(msg) => DraftSubmitGate::Reject(msg.into()),
    }
}
