//! Pure Root local-rule matcher shared between the Root composer and P9
//! offline evaluation. Keeping rule evaluation side-effect-free lets baseline
//! qualification exercise the exact shipped matcher without launching work.

use std::path::{Path, PathBuf};

use crate::{
    cli_bridge::ProjectRecordDto,
    palette::Command,
    work::{Choice, Destination},
};

#[cfg(test)]
mod baseline_tests;

/// Concrete outcome of the shipped P8 local natural-language address rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CurrentRuleOutcome {
    BypassExplicit,
    DirectAnswer,
    HoldAttachments,
    HoldUnresolved,
    StartProject {
        boot: String,
        project_key: String,
        directory: PathBuf,
    },
    ResumeWork(Box<Choice>),
}

impl CurrentRuleOutcome {
    pub(crate) fn into_command(self) -> Option<Command> {
        match self {
            Self::StartProject {
                boot,
                project_key,
                directory,
            } => Some(Command::StartProject(boot, project_key, directory)),
            Self::ResumeWork(work) => Some(Command::Work(work)),
            Self::BypassExplicit
            | Self::DirectAnswer
            | Self::HoldAttachments
            | Self::HoldUnresolved => None,
        }
    }
}

// Only an addressed request can open a review. Never mine model output or
// the conversation history for a destination.
#[derive(Debug, PartialEq, Eq)]
enum Address<'a> {
    Project(&'a str),
    Stream(&'a str),
}

const PATTERNS: [(&str, &str, bool); 5] = [
    ("在", "项目", false),
    ("让", "项目", false),
    ("继续", "工作流", true),
    ("in ", " project,", false),
    ("continue ", " workstream,", true),
];

fn address(text: &str) -> Option<(Address<'_>, &str)> {
    let text = text.trim_start();
    let text = text
        .strip_prefix("请帮我")
        .or_else(|| text.strip_prefix("帮我"))
        .or_else(|| text.strip_prefix("请"))
        .or_else(|| text.strip_prefix("please "))
        .unwrap_or(text)
        .trim_start();
    for (lead, marker, stream) in PATTERNS {
        let Some(body) = text.strip_prefix(lead) else {
            continue;
        };
        let (name, task) = body
            .strip_prefix("the ")
            .unwrap_or(body)
            .split_once(marker)?;
        let name = name.trim();
        let task = task.trim_start_matches(['中', '里', ' ', '，', ',', '：', ':']);
        if name.is_empty()
            || task.is_empty()
            || ["不要", "别", "do not ", "don't "]
                .iter()
                .any(|v| task.starts_with(v))
        {
            return None;
        }
        let owner = if stream {
            Address::Stream(name)
        } else {
            Address::Project(name)
        };
        return Some((owner, task));
    }
    None
}

pub(crate) fn has_explicit_address(draft: &str) -> bool {
    address(&draft.to_ascii_lowercase()).is_some()
}

pub(crate) fn is_explicit_bypass(draft: &str, steer: bool) -> bool {
    if steer {
        return true;
    }
    let trimmed = draft.trim_start();
    trimmed.starts_with('!')
        || trimmed.starts_with(':')
        || crate::canvas::is_composer_command(draft)
}

/// Evaluate the shipped P8 local-rule matcher against a pure candidate snapshot.
pub(crate) fn evaluate_current_rules(
    draft: &str,
    steer: bool,
    has_attachments: bool,
    boot: &str,
    projects: &[ProjectRecordDto],
    work: &[Choice],
) -> CurrentRuleOutcome {
    if is_explicit_bypass(draft, steer) {
        return CurrentRuleOutcome::BypassExplicit;
    }
    let text = draft.to_ascii_lowercase();
    let Some((owner, task)) = address(&text) else {
        return CurrentRuleOutcome::DirectAnswer;
    };
    if has_attachments {
        return CurrentRuleOutcome::HoldAttachments;
    }
    // A second address can belong to either kind of owner, including
    // one missing from this Host. Never send both tasks to the first.
    if PATTERNS.into_iter().any(|(lead, marker, _)| {
        task.rsplit_once(marker.trim_end_matches(','))
            .is_some_and(|(before, _)| before.contains(lead))
    }) {
        return CurrentRuleOutcome::HoldUnresolved;
    }
    match owner {
        Address::Project(name) => {
            let mut matches = projects.iter().filter(|p| {
                p.canonical_root_path
                    .to_str()
                    .is_some_and(|path| Path::new(&path.to_ascii_lowercase()).ends_with(name))
            });
            let Some(p) = matches.next() else {
                return CurrentRuleOutcome::HoldUnresolved;
            };
            if matches.next().is_some()
                || p.grant_ref.is_some()
                || projects.iter().any(|other| {
                    if other == p {
                        return false;
                    }
                    let label = other.display_name().to_ascii_lowercase();
                    task.match_indices(&label).any(|(i, _)| {
                        let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
                        !task[..i].ends_with(word) && !task[i + label.len()..].starts_with(word)
                    })
                })
            {
                return CurrentRuleOutcome::HoldUnresolved;
            }
            CurrentRuleOutcome::StartProject {
                boot: boot.to_owned(),
                project_key: p.project_key.clone(),
                directory: p.canonical_root_path.clone(),
            }
        }
        Address::Stream(name) => {
            let mut choices = work.iter().filter(|w| {
                w.name.eq_ignore_ascii_case(name)
                    && w.root.boot_id == boot
                    && matches!(w.destination, Destination::Resume(_))
            });
            let Some(choice) = choices.next() else {
                return CurrentRuleOutcome::HoldUnresolved;
            };
            if choices.next().is_some() {
                return CurrentRuleOutcome::HoldUnresolved;
            }
            CurrentRuleOutcome::ResumeWork(Box::new(choice.clone()))
        }
    }
}
