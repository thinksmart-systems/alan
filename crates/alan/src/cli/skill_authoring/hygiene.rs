//! Static skill package hygiene checks: bundled `scripts/` reference integrity
//! and always-on metadata / trigger description footprint validation.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path};

use alan_agent_engine::skills::{Skill, name_to_id};

use super::{SkillDiagnosticSeverity, SkillPackageDiagnostic, push_diagnostic};

/// Recommended character budget for always-on `description` metadata in the prompt catalog.
const MAX_ALWAYS_ON_DESCRIPTION_CHARS: usize = 1_024;
/// Recommended character budget for `short-description` metadata.
const MAX_ALWAYS_ON_SHORT_DESCRIPTION_CHARS: usize = 160;
/// Recommended combined character budget for always-on Level 1 skill metadata
/// (`name` + `description` + `short-description` + `tags`).
const MAX_ALWAYS_ON_METADATA_CHARS: usize = 1_280;

pub(crate) fn validate_skill_hygiene(
    skill: &Skill,
    skill_path: &Path,
    package_root: &Path,
    diagnostics: &mut Vec<SkillPackageDiagnostic>,
) {
    validate_always_on_metadata(skill, skill_path, diagnostics);
    validate_bundled_script_references(skill, skill_path, package_root, diagnostics);
}

fn validate_always_on_metadata(
    skill: &Skill,
    skill_path: &Path,
    diagnostics: &mut Vec<SkillPackageDiagnostic>,
) {
    let trimmed_description = skill.metadata.description.trim();
    if trimmed_description.is_empty() {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "missing_description",
            "Skill package must define a non-empty description in SKILL.md".to_string(),
            Some(skill_path.to_path_buf()),
        );
    } else if is_placeholder_description(trimmed_description) {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Warning,
            "placeholder_description",
            "Skill description contains a TODO placeholder; replace it with an actionable trigger description"
                .to_string(),
            Some(skill_path.to_path_buf()),
        );
    }

    let short_description = skill
        .metadata
        .effective_short_description()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if short_description.is_none() {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Warning,
            "missing_short_description",
            "Skill package does not define a short description in SKILL.md metadata or compatibility metadata"
                .to_string(),
            Some(skill_path.to_path_buf()),
        );
    }

    let normalized_name_slug = name_to_id(&skill.metadata.name);
    if !normalized_name_slug.is_empty() && normalized_name_slug != skill.metadata.id {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Warning,
            "skill_name_slug_mismatch",
            format!(
                "SKILL.md name `{}` normalizes to `{}`, which differs from package skill id `{}`",
                skill.metadata.name, normalized_name_slug, skill.metadata.id
            ),
            Some(skill_path.to_path_buf()),
        );
    }

    let description_chars = trimmed_description.chars().count();
    if description_chars > MAX_ALWAYS_ON_DESCRIPTION_CHARS {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Warning,
            "excessive_description_length",
            format!(
                "Always-on skill description is {description_chars} chars (recommended <= {MAX_ALWAYS_ON_DESCRIPTION_CHARS} chars); move detailed instructions into SKILL.md body or references/"
            ),
            Some(skill_path.to_path_buf()),
        );
    }

    let short_chars = short_description.map_or(0, |value| value.chars().count());
    if short_chars > MAX_ALWAYS_ON_SHORT_DESCRIPTION_CHARS {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Warning,
            "excessive_short_description_length",
            format!(
                "Always-on short description is {short_chars} chars (recommended <= {MAX_ALWAYS_ON_SHORT_DESCRIPTION_CHARS} chars)"
            ),
            Some(skill_path.to_path_buf()),
        );
    }

    let tags_chars: usize = skill
        .metadata
        .tags
        .iter()
        .map(|tag| tag.trim().chars().count())
        .sum();
    let total_always_on_chars =
        skill.metadata.name.trim().chars().count() + description_chars + short_chars + tags_chars;
    if total_always_on_chars > MAX_ALWAYS_ON_METADATA_CHARS {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Warning,
            "excessive_always_on_metadata",
            format!(
                "Always-on skill metadata footprint is {total_always_on_chars} chars (budget <= {MAX_ALWAYS_ON_METADATA_CHARS} chars); keep prompt catalog metadata concise"
            ),
            Some(skill_path.to_path_buf()),
        );
    }
}

fn is_placeholder_description(description: &str) -> bool {
    let upper = description.to_ascii_uppercase();
    upper == "TODO" || upper.starts_with("TODO:") || upper.starts_with("TODO ")
}

fn validate_bundled_script_references(
    skill: &Skill,
    skill_path: &Path,
    package_root: &Path,
    diagnostics: &mut Vec<SkillPackageDiagnostic>,
) {
    let mut package_local_refs = BTreeSet::new();
    for declared in &skill.frontmatter.capabilities.disclosure.level3.scripts {
        let trimmed = declared.trim().split('#').next().unwrap_or_default().trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = trimmed.strip_prefix("./").unwrap_or(trimmed);
        if normalized.starts_with("scripts/") {
            package_local_refs.insert(normalized.to_string());
        } else {
            package_local_refs.insert(format!("scripts/{normalized}"));
        }
    }

    let has_scripts_dir = package_root.join("scripts").symlink_metadata().is_ok();
    for script_ref in extract_relative_script_references(&skill.content) {
        if script_ref.is_package_local || has_scripts_dir || has_escape_component(&script_ref.path)
        {
            package_local_refs.insert(script_ref.path);
        }
    }

    for script_ref in package_local_refs {
        validate_single_script_reference(&script_ref, skill_path, package_root, diagnostics);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ExtractedScriptReference {
    pub(crate) path: String,
    /// True when the reference syntax itself marks the path as relative to `SKILL.md`
    /// (for example, a Markdown link target `[label](scripts/...)` or `[label](./scripts/...)`).
    pub(crate) is_package_local: bool,
}

pub(crate) fn extract_relative_script_references(
    content: &str,
) -> BTreeSet<ExtractedScriptReference> {
    let mut refs = BTreeSet::new();
    let bytes = content.as_bytes();
    let needle = "scripts/";
    let mut search_from = 0;

    while let Some(rel_idx) = content[search_from..].find(needle) {
        let idx = search_from + rel_idx;
        search_from = idx + needle.len();

        let has_dot_slash = idx >= 2 && bytes[idx - 2] == b'.' && bytes[idx - 1] == b'/';
        let token_start = if has_dot_slash { idx - 2 } else { idx };

        if token_start > 0 {
            let Some(prev) = content[..token_start].chars().next_back() else {
                continue;
            };
            if !is_script_ref_boundary(prev) {
                continue;
            }
        }

        let rest_start = idx + needle.len();
        let rest_end = content[rest_start..]
            .find(is_script_ref_terminator)
            .map_or(content.len(), |offset| rest_start + offset);

        let raw_rest = &content[rest_start..rest_end];
        let without_fragment = raw_rest.split('#').next().unwrap_or(raw_rest);
        let rest = trim_trailing_prose_punctuation(without_fragment);
        if rest.is_empty()
            || rest == "."
            || is_placeholder_or_glob(rest)
            || (rest.ends_with('/') && !rest.contains(".."))
        {
            continue;
        }

        let is_package_local = is_markdown_link_target(content, token_start, rest_end);
        refs.insert(ExtractedScriptReference {
            path: format!("scripts/{rest}"),
            is_package_local,
        });
    }

    refs
}

fn is_markdown_link_target(content: &str, token_start: usize, rest_end: usize) -> bool {
    let prefix = content[..token_start].trim_end_matches([' ', '\t', '<']);
    if !prefix.ends_with("](") {
        return false;
    }
    let after_dest = content[rest_end..].trim_start_matches('>');
    let trimmed = after_dest.trim_start_matches([' ', '\t']);
    if trimmed.starts_with(')') {
        return true;
    }
    if trimmed.len() == after_dest.len() {
        return false;
    }
    // CommonMark allows an optional link title separated from the destination by whitespace:
    // `[label](scripts/verify.sh "title")`, `'title'`, or `(title)`.
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    let close_delim = match first {
        '"' => '"',
        '\'' => '\'',
        '(' => ')',
        _ => return false,
    };
    let mut chars = trimmed[first.len_utf8()..].chars();
    let mut escaped = false;
    let mut closed = false;
    for ch in chars.by_ref() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == close_delim {
            closed = true;
            break;
        }
        if ch == '\n' || ch == '\r' {
            return false;
        }
    }
    if !closed {
        return false;
    }
    chars
        .as_str()
        .trim_start_matches([' ', '\t'])
        .starts_with(')')
}

fn has_escape_component(script_ref: &str) -> bool {
    Path::new(script_ref).components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn is_script_ref_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '`' | '"' | '\'' | '(' | '[' | '{' | '<' | '=' | ':' | ',' | ';' | '!' | '*' | '|'
        )
}

fn is_script_ref_terminator(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '`' | '"' | '\'' | ')' | ']' | '}' | '>' | ',' | ';' | '|' | '&'
        )
}

fn trim_trailing_prose_punctuation(mut value: &str) -> &str {
    while let Some(last) = value.chars().next_back() {
        match last {
            ':' | '?' | '!' => {
                value = &value[..value.len() - last.len_utf8()];
            }
            '.' if !value.ends_with("/.") && !value.ends_with("..") => {
                value = &value[..value.len() - 1];
            }
            _ => break,
        }
    }
    value
}

fn is_placeholder_or_glob(rest: &str) -> bool {
    rest.chars()
        .any(|ch| matches!(ch, '*' | '?' | '<' | '>' | '{' | '}' | '$'))
}

fn validate_single_script_reference(
    script_ref: &str,
    skill_path: &Path,
    package_root: &Path,
    diagnostics: &mut Vec<SkillPackageDiagnostic>,
) {
    let rel_path = Path::new(script_ref);
    if has_escape_component(script_ref) {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "escaping_script_reference",
            format!(
                "Referenced helper script `{script_ref}` escapes the package scripts/ directory"
            ),
            Some(skill_path.to_path_buf()),
        );
        return;
    }

    let scripts_dir = package_root.join("scripts");
    let target_path = package_root.join(rel_path);

    if !target_path.exists() {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "missing_script_reference",
            format!("Referenced helper script `{script_ref}` does not exist inside scripts/"),
            Some(target_path),
        );
        return;
    }

    let Ok(canonical_package_root) = fs::canonicalize(package_root) else {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "missing_script_reference",
            format!("Referenced helper script `{script_ref}` cannot be resolved inside package"),
            Some(target_path),
        );
        return;
    };
    let Ok(canonical_scripts_dir) = fs::canonicalize(&scripts_dir) else {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "missing_script_reference",
            format!("Referenced helper script `{script_ref}` cannot be resolved inside scripts/"),
            Some(target_path),
        );
        return;
    };
    if !canonical_scripts_dir.starts_with(&canonical_package_root) {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "escaping_script_reference",
            format!(
                "Package scripts/ directory resolves outside the package root for `{script_ref}`"
            ),
            Some(scripts_dir),
        );
        return;
    }
    let Ok(canonical_target) = fs::canonicalize(&target_path) else {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "missing_script_reference",
            format!("Referenced helper script `{script_ref}` cannot be resolved inside scripts/"),
            Some(target_path),
        );
        return;
    };

    if !canonical_target.starts_with(&canonical_scripts_dir) {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "escaping_script_reference",
            format!(
                "Referenced helper script `{script_ref}` resolves outside the package scripts/ directory"
            ),
            Some(target_path),
        );
        return;
    }

    if !canonical_target.is_file() {
        push_diagnostic(
            diagnostics,
            SkillDiagnosticSeverity::Error,
            "missing_script_reference",
            format!("Referenced helper script `{script_ref}` is not a file inside scripts/"),
            Some(target_path),
        );
    }
}
