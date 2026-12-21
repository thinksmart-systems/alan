//! Delegated-task requirement classification and namespace eligibility checks.
//!
//! Requirements use Alan OS namespace vocabulary. Decisions are derived from
//! the assembled namespace and are audit records, never a second authority
//! registry.

use alan_agent_protocol::{
    DelegatedCapabilityDecision, DelegatedCapabilityRecovery, DelegatedCapabilityRequirement,
    DelegatedNamespaceSummary,
};
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};

const SHELL_TOOL_BINDINGS: &[&str] = &["bash", "shell", "exec_command"];
const NETWORK_TOOL_BINDINGS: &[&str] = &[
    "bash",
    "gh",
    "github",
    "curl",
    "browser",
    "agent-browser",
    "web",
];
const GITHUB_TOOL_BINDINGS: &[&str] = &["bash", "gh", "github"];
const BROWSER_TOOL_BINDINGS: &[&str] = &["browser", "agent-browser", "web"];

#[derive(Debug, Clone)]
pub(crate) struct DelegatedSpawnRejected {
    pub decision: DelegatedCapabilityDecision,
}

impl fmt::Display for DelegatedSpawnRejected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let missing = self
            .decision
            .unsatisfied
            .iter()
            .map(DelegatedCapabilityRequirement::label)
            .collect::<Vec<_>>()
            .join(", ");
        write!(
            formatter,
            "delegated namespace cannot satisfy the original task; missing: {missing}; recovery: {:?}",
            self.decision.recovery
        )
    }
}

impl std::error::Error for DelegatedSpawnRejected {}

/// Free-form tasks require only the working mount and model at launch.
pub(crate) fn delegated_launch_requirements(
    cwd: Option<&Path>,
) -> Vec<DelegatedCapabilityRequirement> {
    vec![
        DelegatedCapabilityRequirement::MountRead {
            path: cwd.map(Path::to_path_buf),
        },
        DelegatedCapabilityRequirement::LlmConnection,
    ]
}

pub(crate) fn evaluate_delegated_namespace(
    original_task: &str,
    requirements: &[DelegatedCapabilityRequirement],
    child_namespace: DelegatedNamespaceSummary,
    parent_namespace: &DelegatedNamespaceSummary,
) -> DelegatedCapabilityDecision {
    let unsatisfied = unsatisfied_requirements(requirements, &child_namespace);
    if unsatisfied.is_empty() {
        return DelegatedCapabilityDecision {
            requirements: requirements.to_vec(),
            namespace: child_namespace,
            unsatisfied,
            recovery: DelegatedCapabilityRecovery::Satisfied,
            narrowed_task: None,
        };
    }

    if unsatisfied_requirements(&unsatisfied, parent_namespace).is_empty() {
        return DelegatedCapabilityDecision {
            requirements: requirements.to_vec(),
            namespace: child_namespace,
            unsatisfied,
            recovery: DelegatedCapabilityRecovery::ParentPath,
            narrowed_task: None,
        };
    }

    if can_narrow_to_local_inspection(&unsatisfied, &child_namespace) {
        let withheld = unsatisfied
            .iter()
            .map(DelegatedCapabilityRequirement::label)
            .collect::<Vec<_>>()
            .join(", ");
        return DelegatedCapabilityDecision {
            requirements: requirements.to_vec(),
            namespace: child_namespace,
            unsatisfied,
            recovery: DelegatedCapabilityRecovery::Narrowed,
            narrowed_task: Some(format!(
                "[NARROWED DELEGATION SCOPE]\n\
                 Work only from mounted alan9 paths and return inspection or guidance; do not perform withheld operations.\n\
                 Withheld capabilities: {withheld}.\n\
                 Do not infer or substitute unavailable Host resources. The parent remains responsible for the withheld part.\n\
                 Original task: {original_task}"
            )),
        };
    }

    let recovery = if unsatisfied
        .iter()
        .any(|requirement| matches!(requirement, DelegatedCapabilityRequirement::LlmConnection))
    {
        DelegatedCapabilityRecovery::Limitation
    } else {
        DelegatedCapabilityRecovery::AskUser
    };
    DelegatedCapabilityDecision {
        requirements: requirements.to_vec(),
        namespace: child_namespace,
        unsatisfied,
        recovery,
        narrowed_task: None,
    }
}

pub(crate) fn namespace_summary_from_bindings(
    mounts: Vec<String>,
    writable_mounts: Vec<String>,
    bin_bindings: Vec<String>,
    cwd: Option<PathBuf>,
    llm_connection: Option<String>,
) -> DelegatedNamespaceSummary {
    DelegatedNamespaceSummary {
        mounts,
        writable_mounts,
        bin_bindings,
        cwd,
        llm_connection,
    }
}

fn unsatisfied_requirements(
    requirements: &[DelegatedCapabilityRequirement],
    namespace: &DelegatedNamespaceSummary,
) -> Vec<DelegatedCapabilityRequirement> {
    requirements
        .iter()
        .filter(|requirement| !namespace_satisfies(requirement, namespace))
        .cloned()
        .collect()
}

fn namespace_satisfies(
    requirement: &DelegatedCapabilityRequirement,
    namespace: &DelegatedNamespaceSummary,
) -> bool {
    let tool_names = namespace
        .bin_bindings
        .iter()
        .map(|binding| binding.strip_prefix("/bin/").unwrap_or(binding))
        .collect::<BTreeSet<_>>();
    match requirement {
        DelegatedCapabilityRequirement::MountRead { path } => {
            mount_path_is_covered(path.as_deref(), &namespace.mounts)
        }
        DelegatedCapabilityRequirement::MountWrite { path } => {
            mount_path_is_covered(path.as_deref(), &namespace.writable_mounts)
        }
        DelegatedCapabilityRequirement::Shell => contains_binding(&tool_names, SHELL_TOOL_BINDINGS),
        DelegatedCapabilityRequirement::Network => {
            contains_binding(&tool_names, NETWORK_TOOL_BINDINGS)
        }
        DelegatedCapabilityRequirement::Github => {
            contains_binding(&tool_names, GITHUB_TOOL_BINDINGS)
        }
        DelegatedCapabilityRequirement::Browser => {
            contains_binding(&tool_names, BROWSER_TOOL_BINDINGS)
        }
        DelegatedCapabilityRequirement::LlmConnection => namespace.llm_connection.is_some(),
        DelegatedCapabilityRequirement::SideEffects => {
            !namespace.writable_mounts.is_empty()
                || contains_binding(&tool_names, NETWORK_TOOL_BINDINGS)
        }
    }
}

fn mount_path_is_covered(required: Option<&Path>, mounts: &[String]) -> bool {
    let Some(required) = required.and_then(normalize_absolute_requirement_path) else {
        return required.is_none() && !mounts.is_empty();
    };
    mounts.iter().any(|mounted| {
        normalize_absolute_requirement_path(Path::new(mounted))
            .is_some_and(|mounted| required.starts_with(mounted))
    })
}

fn normalize_absolute_requirement_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Some(normalized)
}

fn contains_binding(bindings: &BTreeSet<&str>, candidates: &[&str]) -> bool {
    candidates
        .iter()
        .any(|candidate| bindings.contains(candidate))
}

fn can_narrow_to_local_inspection(
    unsatisfied: &[DelegatedCapabilityRequirement],
    namespace: &DelegatedNamespaceSummary,
) -> bool {
    namespace_satisfies(
        &DelegatedCapabilityRequirement::MountRead { path: None },
        namespace,
    ) && namespace_satisfies(&DelegatedCapabilityRequirement::LlmConnection, namespace)
        && unsatisfied.iter().all(|requirement| {
            matches!(
                requirement,
                DelegatedCapabilityRequirement::MountWrite { .. }
                    | DelegatedCapabilityRequirement::Shell
                    | DelegatedCapabilityRequirement::Network
                    | DelegatedCapabilityRequirement::Github
                    | DelegatedCapabilityRequirement::Browser
                    | DelegatedCapabilityRequirement::SideEffects
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(tools: &[&str], writable: bool) -> DelegatedNamespaceSummary {
        namespace_summary_from_bindings(
            vec!["/agent".into(), "/mnt/source".into(), "/mnt/llm".into()],
            writable.then(|| "/mnt/source".into()).into_iter().collect(),
            tools.iter().map(|tool| format!("/bin/{tool}")).collect(),
            Some("/mnt/source".into()),
            Some("default".into()),
        )
    }

    #[test]
    fn local_review_needs_no_external_bindings() {
        let requirements = delegated_launch_requirements(Some(Path::new("/mnt/source")));
        let namespace = summary(&["read_file"], false);
        let task = "Review PR notes in README.md. Do not access GitHub, edit files or run tests.";
        let decision =
            evaluate_delegated_namespace(task, &requirements, namespace.clone(), &namespace);
        assert_eq!(decision.recovery, DelegatedCapabilityRecovery::Satisfied);
        assert!(decision.narrowed_task.is_none());
    }

    #[test]
    fn read_only_mount_cannot_satisfy_write() {
        let requirements = vec![DelegatedCapabilityRequirement::MountWrite {
            path: Some("/mnt/source".into()),
        }];
        let decision = evaluate_delegated_namespace(
            "edit source",
            &requirements,
            summary(&["read_file"], false),
            &summary(&["write_file"], true),
        );
        assert_eq!(decision.recovery, DelegatedCapabilityRecovery::ParentPath);
    }

    #[test]
    fn writable_mount_and_tool_satisfy_task() {
        let mut requirements = delegated_launch_requirements(Some(Path::new("/mnt/source")));
        requirements.extend([
            DelegatedCapabilityRequirement::MountWrite {
                path: Some("/mnt/source".into()),
            },
            DelegatedCapabilityRequirement::Shell,
            DelegatedCapabilityRequirement::SideEffects,
        ]);
        let namespace = summary(&["read_file", "write_file", "bash"], true);
        let decision = evaluate_delegated_namespace(
            "implement the fix",
            &requirements,
            namespace.clone(),
            &namespace,
        );
        assert_eq!(decision.recovery, DelegatedCapabilityRecovery::Satisfied);
    }

    #[test]
    fn service_mounts_do_not_satisfy_the_inherited_project_requirement() {
        let requirements = delegated_launch_requirements(Some(Path::new("/mnt/source")));
        let mut child = summary(&["read_file"], false);
        child.mounts = vec!["/agent".into(), "/mnt/host-mount".into(), "/mnt/llm".into()];
        child.writable_mounts = child.mounts.clone();
        let decision = evaluate_delegated_namespace(
            "Read fixture.txt via read_file.",
            &requirements,
            child,
            &summary(&["read_file"], false),
        );
        assert_eq!(decision.recovery, DelegatedCapabilityRecovery::ParentPath);
        assert_eq!(
            decision.unsatisfied,
            vec![DelegatedCapabilityRequirement::MountRead {
                path: Some("/mnt/source".into()),
            }]
        );
    }
}
