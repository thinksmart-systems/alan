//! Orthogonal reflection dimensions, transferable experience metadata, companion
//! helper scripts, and fail-closed static skill validation for Memory Dream
//! reflection proposals.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use super::reflection::{
    DreamAnalyzedReflection, DreamReflectionProposal, ReflectionTargetKind,
    record_reflection_pre_image, write_atomic_synced,
};
use crate::evidence::redact_secret_tokens;
use crate::rollout::RolloutItem;
use crate::runtime::executable_arena::{
    ArenaContrastRecord, ArenaProbeDimension, ArenaVerdictKind,
};
use crate::skills::{SkillContentSource, SkillScope, load_skill_from_content};

const MAX_EXPERIENCE_FIELD_CHARS: usize = 400;
const MAX_COMPANION_SCRIPTS: usize = 8;
const MAX_COMPANION_SCRIPT_CHARS: usize = 16_000;
const MAX_SKILL_DESCRIPTION_CHARS: usize = 1_024;

/// Orthogonal friction axis for a behavioral reflection proposal.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ReflectionDimension {
    /// Procedure, tool invocation, verification, or recovery workflow friction (`INV`).
    Inv,
    /// Domain contract, practitioner knowledge, or architecture invariant gap (`DOM`).
    Dom,
}

impl std::fmt::Display for ReflectionDimension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Inv => write!(f, "inv"),
            Self::Dom => write!(f, "dom"),
        }
    }
}

/// Structured, searchable lesson extracted from recurring rollout evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransferableExperience {
    #[serde(default)]
    pub cue: String,
    #[serde(default)]
    pub lesson: String,
    #[serde(default)]
    pub evidence: String,
}

/// Bundled deterministic helper script proposed alongside a `SkillPatch` or `SkillDraft`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProposedSkillScript {
    /// Strictly relative path of the form `skills/<name>/scripts/<file>`.
    pub relative_path: String,
    /// Secret-scrubbed script content.
    pub content: String,
}

/// Result for one companion script written during `apply_reflection_proposal`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedCompanionScriptOutcome {
    pub target_path: PathBuf,
    pub relative_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<PathBuf>,
    pub created_new_file: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_unix_mode: Option<u32>,
}

/// Sanitize and bound a `TransferableExperience`, returning `None` if all fields are empty.
pub(super) fn sanitize_experience(raw: &TransferableExperience) -> Option<TransferableExperience> {
    let cue = sanitize_bounded_text(&raw.cue, MAX_EXPERIENCE_FIELD_CHARS);
    let lesson = sanitize_bounded_text(&raw.lesson, MAX_EXPERIENCE_FIELD_CHARS);
    let evidence = sanitize_bounded_text(&raw.evidence, MAX_EXPERIENCE_FIELD_CHARS);
    if cue.is_empty() && lesson.is_empty() && evidence.is_empty() {
        return None;
    }
    Some(TransferableExperience {
        cue,
        lesson,
        evidence,
    })
}

/// Filter, secret-scrub, deduplicate, and path-validate companion scripts during aggregation.
pub(super) fn sanitize_companion_scripts_for_aggregation(
    target_kind: ReflectionTargetKind,
    skill_target_path: &str,
    raw_scripts: &[ProposedSkillScript],
) -> Vec<ProposedSkillScript> {
    if !matches!(
        target_kind,
        ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft
    ) {
        return Vec::new();
    }

    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for script in raw_scripts {
        if out.len() >= MAX_COMPANION_SCRIPTS {
            break;
        }
        let Ok((normalized_path, _)) =
            validate_companion_script_path(&script.relative_path, skill_target_path)
        else {
            continue;
        };
        if !seen.insert(normalized_path.clone()) {
            continue;
        }
        let content = script.content.trim();
        if content.is_empty()
            || content.chars().count() > MAX_COMPANION_SCRIPT_CHARS
            || redact_secret_tokens(content) != content
        {
            continue;
        }
        out.push(ProposedSkillScript {
            relative_path: normalized_path,
            content: content.to_string(),
        });
    }
    out
}

/// Extract `(skill_dir_rel, skill_slug)` from a validated `SkillPatch`/`SkillDraft` target path
/// such as `skills/tm/SKILL.md` or `tm/SKILL.md`.
pub(super) fn extract_skill_dir_and_slug(skill_target_path: &str) -> Result<(String, String)> {
    let parts: Vec<&str> = skill_target_path.split('/').collect();
    ensure!(
        parts.len() >= 2 && parts.last().copied() == Some("SKILL.md"),
        "skill target path `{skill_target_path}` must reside in a named skill directory"
    );
    let slug = parts[parts.len() - 2];
    ensure!(
        !slug.is_empty() && !slug.starts_with('.'),
        "invalid skill directory slug `{slug}` in `{skill_target_path}`"
    );
    let dir_rel = parts[..parts.len() - 1].join("/");
    Ok((dir_rel, slug.to_string()))
}

/// Validate a companion script's `relative_path` against `skills/<name>/scripts/<file>` and
/// ensure `<name>` matches the target skill's directory slug.
///
/// Returns `(canonical_proposal_path, skill_root_relative_path)` where `skill_root_relative_path`
/// aligns with `skill_target_path`'s directory prefix (e.g. `tm/scripts/check.sh` when
/// `skill_target_path` is `tm/SKILL.md`, or `skills/tm/scripts/check.sh` when
/// `skill_target_path` is `skills/tm/SKILL.md`).
pub(super) fn validate_companion_script_path(
    raw_path: &str,
    skill_target_path: &str,
) -> Result<(String, String)> {
    let (skill_dir_rel, expected_slug) = extract_skill_dir_and_slug(skill_target_path)?;
    let trimmed = raw_path.trim().replace('\\', "/");
    ensure!(
        !trimmed.is_empty() && !trimmed.starts_with('/'),
        "companion script path `{raw_path}` must be strictly relative"
    );

    let mut normalized = Vec::new();
    for component in Path::new(&trimmed).components() {
        match component {
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| anyhow!("non-UTF-8 companion script path `{raw_path}`"))?;
                ensure!(
                    !s.is_empty() && !s.starts_with('.'),
                    "invalid path segment `{s}` in companion script `{raw_path}`"
                );
                normalized.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("refusing unsafe companion script path `{raw_path}`");
            }
        }
    }

    ensure!(
        normalized.len() >= 4 && normalized[0] == "skills" && normalized[2] == "scripts",
        "companion script `{raw_path}` must match `skills/<name>/scripts/<file>`"
    );
    ensure!(
        normalized[1] == expected_slug,
        "companion script `{raw_path}` belongs to skill `{}` but proposal targets `{expected_slug}`",
        normalized[1]
    );

    let script_subpath = normalized[3..].join("/");
    let canonical_proposal_path = normalized.join("/");
    let skill_root_rel = format!("{skill_dir_rel}/scripts/{script_subpath}");
    Ok((canonical_proposal_path, skill_root_rel))
}

/// Fail-closed static skill validation for a staged `SKILL.md` and its companion scripts:
/// 1. Validates YAML frontmatter and non-empty `name` + actionable `description` triggers.
/// 2. Scans `SKILL.md` for relative `scripts/<file>` references and rejects any path escape
///    or dangling script not present in staged `companion_scripts` or existing `<skill_dir>/scripts/`.
pub(super) fn validate_staged_skill_package(
    staged_skill_md: &str,
    skills_root: &Path,
    skill_target_rel: &str,
    staged_script_subpaths: &BTreeSet<String>,
) -> Result<()> {
    let (skill_dir_rel, _slug) = extract_skill_dir_and_slug(skill_target_rel)?;
    let virtual_skill_path = skills_root.join(skill_target_rel);
    let skill = load_skill_from_content(
        staged_skill_md,
        &virtual_skill_path,
        SkillScope::Descriptor,
        SkillContentSource::File(virtual_skill_path.clone()),
        None,
    )
    .map_err(|err| anyhow!("staged SKILL.md failed static metadata/trigger validation: {err}"))?;

    let desc = skill.metadata.description.trim();
    ensure!(
        !desc.is_empty() && !desc.to_ascii_lowercase().starts_with("todo:"),
        "staged SKILL.md must provide an actionable non-placeholder `description` trigger"
    );
    ensure!(
        desc.chars().count() <= MAX_SKILL_DESCRIPTION_CHARS,
        "staged SKILL.md `description` exceeds always-on budget ({MAX_SKILL_DESCRIPTION_CHARS} chars)"
    );

    let skill_dir_on_disk = skills_root.join(&skill_dir_rel);
    let existing_scripts_dir = skill_dir_on_disk.join("scripts");
    let has_package_scripts =
        !staged_script_subpaths.is_empty() || existing_scripts_dir.symlink_metadata().is_ok();

    let mut package_local_refs = BTreeSet::new();
    for declared in &skill.frontmatter.capabilities.disclosure.level3.scripts {
        let trimmed = declared.trim().split('#').next().unwrap_or_default().trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = trimmed
            .strip_prefix("./")
            .unwrap_or(trimmed)
            .strip_prefix("scripts/")
            .unwrap_or(trimmed);
        package_local_refs.insert(normalize_script_subpath(normalized, declared)?);
    }

    for (script_subpath, is_markdown_link) in extract_relative_script_references(&skill.content)? {
        if is_markdown_link || has_package_scripts {
            package_local_refs.insert(script_subpath);
        }
    }

    if package_local_refs.is_empty() {
        return Ok(());
    }

    let canonical_root = ensure_real_directory(skills_root)?;
    let canonical_scripts_dir = existing_scripts_dir
        .symlink_metadata()
        .ok()
        .filter(|meta| !meta.file_type().is_symlink() && meta.is_dir())
        .and_then(|_| fs::canonicalize(&existing_scripts_dir).ok())
        .filter(|dir| dir.starts_with(&canonical_root));

    for script_subpath in package_local_refs {
        if staged_script_subpaths.contains(&script_subpath) {
            continue;
        }
        let candidate = existing_scripts_dir.join(&script_subpath);
        let exists_as_confined_file = canonical_scripts_dir.as_ref().is_some_and(|scripts_dir| {
            match fs::symlink_metadata(&candidate) {
                Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                    fs::canonicalize(&candidate)
                        .map(|c| c.starts_with(scripts_dir))
                        .unwrap_or(false)
                }
                _ => false,
            }
        });
        ensure!(
            exists_as_confined_file,
            "staged SKILL.md references missing or unconfined helper `scripts/{script_subpath}`"
        );
    }

    Ok(())
}

/// Scan `SKILL.md` text for relative `scripts/<file>` references, rejecting path escapes
/// and tagging Markdown link targets (`[label](scripts/...)`) as package-local.
pub(super) fn extract_relative_script_references(
    skill_md: &str,
) -> Result<BTreeSet<(String, bool)>> {
    let mut refs = BTreeSet::new();
    for line in skill_md.lines() {
        let mut cursor = 0usize;
        while cursor < line.len() {
            let Some(offset) = line[cursor..].find(|c: char| !is_script_token_delim(c)) else {
                break;
            };
            let start = cursor + offset;
            let end = line[start..]
                .find(is_script_token_delim)
                .map_or(line.len(), |len| start + len);
            cursor = end;
            let raw_token = &line[start..end];
            let token = raw_token
                .split('#')
                .next()
                .unwrap_or(raw_token)
                .trim_end_matches(['.', ':', '?', '!'])
                .replace('\\', "/");
            if token.is_empty() || token.contains("://") {
                continue;
            }
            if token.starts_with("../scripts/") || token.contains("/../scripts/") {
                bail!("refusing path-escaping script reference `{token}` in SKILL.md");
            }
            let stripped = if let Some(rest) = token.strip_prefix("./scripts/") {
                Some(rest)
            } else {
                token.strip_prefix("scripts/")
            };
            let Some(rest) = stripped else {
                continue;
            };
            if rest.is_empty()
                || rest.ends_with('/')
                || rest.contains('*')
                || rest.contains('<')
                || rest.contains('>')
            {
                continue;
            }
            let normalized = normalize_script_subpath(rest, &token)?;
            let is_md_link = is_markdown_link_target(line, start, end);
            refs.insert((normalized, is_md_link));
        }
    }
    Ok(refs)
}

fn is_script_token_delim(c: char) -> bool {
    c.is_whitespace() || "()[]{}<>\"'`,;|&=".contains(c)
}

fn is_markdown_link_target(line: &str, token_start: usize, token_end: usize) -> bool {
    let prefix = line[..token_start].trim_end_matches([' ', '\t', '<']);
    if !prefix.ends_with("](") {
        return false;
    }
    let after_dest = line[token_end..].trim_start_matches('>');
    let trimmed = after_dest.trim_start_matches([' ', '\t']);
    if trimmed.starts_with(')') {
        return true;
    }
    if trimmed.len() == after_dest.len() {
        return false;
    }
    let close_delim = match trimmed.chars().next() {
        Some('"') => '"',
        Some('\'') => '\'',
        Some('(') => ')',
        _ => return false,
    };
    let mut chars = trimmed[1..].chars();
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == close_delim {
            return chars
                .as_str()
                .trim_start_matches([' ', '\t'])
                .starts_with(')');
        }
    }
    false
}

fn normalize_script_subpath(rest: &str, raw_token: &str) -> Result<String> {
    let mut normalized = Vec::new();
    for comp in Path::new(rest).components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_str().ok_or_else(|| {
                    anyhow!("non-UTF-8 script reference `{raw_token}` in SKILL.md")
                })?;
                ensure!(
                    !s.is_empty() && !s.starts_with('.'),
                    "refusing hidden or invalid script reference `{raw_token}` in SKILL.md"
                );
                normalized.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("refusing path-escaping script reference `{raw_token}` in SKILL.md");
            }
        }
    }
    ensure!(
        !normalized.is_empty(),
        "invalid empty script reference `{raw_token}` in SKILL.md"
    );
    Ok(normalized.join("/"))
}

/// Read-only pre-flight confinement check that verifies `root` and every existing component
/// of `rel_target` without creating directories or mutating the filesystem.
pub(super) fn preflight_confined_target(root: &Path, rel_target: &str) -> Result<(PathBuf, bool)> {
    let canonical_root = ensure_real_directory(root)?;
    let mut cursor = root.to_path_buf();
    let parts: Vec<&str> = rel_target.split('/').collect();
    let mut existed = false;

    for (idx, part) in parts.iter().enumerate() {
        cursor.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "refusing symlink in reflection target path `{rel_target}`"
                );
                if is_last {
                    ensure!(
                        meta.is_file(),
                        "reflection target `{rel_target}` exists and is not a regular file"
                    );
                    existed = true;
                } else {
                    ensure!(
                        meta.is_dir(),
                        "reflection parent `{part}` in `{rel_target}` is not a directory"
                    );
                }
                let canonical_cursor = fs::canonicalize(&cursor)?;
                ensure!(
                    canonical_cursor.starts_with(&canonical_root),
                    "reflection target `{rel_target}` escapes allowed root"
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Remaining components do not exist yet; safe to materialize later.
                for remaining in &parts[idx + 1..] {
                    cursor.push(remaining);
                }
                break;
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("inspect reflection target `{rel_target}`"));
            }
        }
    }

    Ok((cursor, existed))
}

/// Create any missing parent directories for a pre-flighted target, verifying confinement.
pub(super) fn materialize_confined_parent_dirs(root: &Path, rel_target: &str) -> Result<()> {
    let canonical_root = ensure_real_directory(root)?;
    let mut cursor = root.to_path_buf();
    let parts: Vec<&str> = rel_target.split('/').collect();

    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink() && meta.is_dir(),
                    "reflection parent `{part}` in `{rel_target}` is not a real directory"
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&cursor).with_context(|| {
                    format!("create reflection target subdirectory {}", cursor.display())
                })?;
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("inspect reflection parent `{rel_target}`"));
            }
        }
        let canonical_cursor = fs::canonicalize(&cursor)?;
        ensure!(
            canonical_cursor.starts_with(&canonical_root),
            "reflection subdirectory escapes allowed root"
        );
    }
    Ok(())
}

/// Prepared companion script ready for atomic commit after all static checks pass.
pub(super) struct StagedCompanionScript {
    pub(super) skill_root_rel: String,
    pub(super) target_path: PathBuf,
    pub(super) existed: bool,
    pub(super) prior_bytes: Option<Vec<u8>>,
    pub(super) prior_unix_mode: Option<u32>,
    pub(super) scrubbed_content: String,
}

/// Pre-flight and stage all companion scripts without mutating the filesystem.
pub(super) fn preflight_companion_scripts(
    skills_root: &Path,
    skill_target_rel: &str,
    scripts: &[ProposedSkillScript],
) -> Result<(Vec<StagedCompanionScript>, BTreeSet<String>)> {
    let mut staged = Vec::with_capacity(scripts.len());
    let mut seen_rel = BTreeSet::new();
    let mut subpaths = BTreeSet::new();

    for script in scripts {
        let (canonical_proposal_path, skill_root_rel) =
            validate_companion_script_path(&script.relative_path, skill_target_rel)?;
        ensure!(
            seen_rel.insert(skill_root_rel.clone()),
            "duplicate companion script path `{canonical_proposal_path}`"
        );
        let raw_content = script.content.trim();
        ensure!(
            !raw_content.is_empty(),
            "companion script `{canonical_proposal_path}` content must not be empty"
        );
        ensure!(
            raw_content.chars().count() <= MAX_COMPANION_SCRIPT_CHARS,
            "companion script `{canonical_proposal_path}` exceeds max length ({MAX_COMPANION_SCRIPT_CHARS} chars)"
        );
        ensure!(
            redact_secret_tokens(raw_content) == raw_content,
            "companion script `{canonical_proposal_path}` contains redacted secret-like literals"
        );
        let scrubbed_content = raw_content.to_string();

        let (target_path, existed) = preflight_confined_target(skills_root, &skill_root_rel)?;
        let prior_bytes = if existed {
            Some(
                fs::read(&target_path)
                    .with_context(|| format!("read existing script {}", target_path.display()))?,
            )
        } else {
            None
        };
        let prior_unix_mode = if existed {
            read_unix_mode(&target_path)?
        } else {
            None
        };

        if let Some((_, subpath)) = canonical_proposal_path.split_once("/scripts/") {
            subpaths.insert(subpath.to_string());
        }

        staged.push(StagedCompanionScript {
            skill_root_rel,
            target_path,
            existed,
            prior_bytes,
            prior_unix_mode,
            scrubbed_content,
        });
    }

    Ok((staged, subpaths))
}

/// Atomically commit staged companion scripts with pre-image snapshots; rolls back any
/// already-written scripts if a later script fails to persist.
pub(super) fn commit_staged_companion_scripts(
    memory_dir: &Path,
    skills_root: &Path,
    proposal_id: &str,
    staged: Vec<StagedCompanionScript>,
) -> Result<Vec<AppliedCompanionScriptOutcome>> {
    let mut applied = Vec::with_capacity(staged.len());
    for (idx, script) in staged.into_iter().enumerate() {
        let step = (|| -> Result<AppliedCompanionScriptOutcome> {
            materialize_confined_parent_dirs(skills_root, &script.skill_root_rel)?;
            let snapshot_path = if let Some(prior) = &script.prior_bytes {
                Some(record_reflection_pre_image(
                    memory_dir,
                    &format!("{proposal_id}-script-{idx}"),
                    prior,
                )?)
            } else {
                None
            };
            let mut body = script.scrubbed_content;
            if !body.ends_with('\n') {
                body.push('\n');
            }
            write_atomic_synced(&script.target_path, body.as_bytes())?;
            apply_script_unix_mode(
                &script.target_path,
                &script.skill_root_rel,
                &body,
                script.prior_unix_mode,
            )?;
            Ok(AppliedCompanionScriptOutcome {
                target_path: script.target_path,
                relative_target: script.skill_root_rel,
                snapshot_path,
                created_new_file: !script.existed,
                prior_unix_mode: script.prior_unix_mode,
            })
        })();

        match step {
            Ok(outcome) => applied.push(outcome),
            Err(err) => {
                let _ = revert_companion_scripts(&applied);
                return Err(err);
            }
        }
    }
    Ok(applied)
}

/// Atomically revert all companion scripts recorded in an `AppliedReflectionOutcome`.
pub(super) fn revert_companion_scripts(scripts: &[AppliedCompanionScriptOutcome]) -> Result<()> {
    for script in scripts.iter().rev() {
        if let Ok(meta) = fs::symlink_metadata(&script.target_path) {
            ensure!(
                !meta.file_type().is_symlink(),
                "refusing to revert companion script through symlink at {}",
                script.target_path.display()
            );
        }
        if let Some(snap_path) = &script.snapshot_path {
            let snap_meta = fs::symlink_metadata(snap_path).with_context(|| {
                format!("inspect companion script snapshot {}", snap_path.display())
            })?;
            ensure!(
                !snap_meta.file_type().is_symlink() && snap_meta.is_file(),
                "companion script snapshot must be a regular non-symlink file: {}",
                snap_path.display()
            );
            let prior_bytes = fs::read(snap_path).with_context(|| {
                format!("read companion script snapshot {}", snap_path.display())
            })?;
            write_atomic_synced(&script.target_path, &prior_bytes)?;
            restore_unix_mode(&script.target_path, script.prior_unix_mode)?;
        } else if script.created_new_file && script.target_path.exists() {
            fs::remove_file(&script.target_path).with_context(|| {
                format!(
                    "remove newly created companion script {}",
                    script.target_path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn read_unix_mode(path: &Path) -> Result<Option<u32>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
        Ok(Some(meta.permissions().mode()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

fn apply_script_unix_mode(
    path: &Path,
    relative_path: &str,
    body: &str,
    prior_mode: Option<u32>,
) -> Result<()> {
    #[cfg(unix)]
    {
        let is_exec = body.starts_with("#!")
            || [".sh", ".bash", ".zsh", ".py"]
                .iter()
                .any(|ext| relative_path.ends_with(ext));
        let target_mode = match prior_mode {
            Some(mode) if is_exec => Some(mode | 0o100),
            Some(mode) => Some(mode),
            None if is_exec => Some(0o755),
            None => None,
        };
        restore_unix_mode(path, target_mode)?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, relative_path, body, prior_mode);
    }
    Ok(())
}

fn restore_unix_mode(path: &Path, prior_mode: Option<u32>) -> Result<()> {
    #[cfg(unix)]
    if let Some(mode) = prior_mode {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .with_context(|| format!("set permissions on {}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = (path, prior_mode);
    Ok(())
}

pub(super) fn ensure_real_directory(dir: &Path) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("allowed root directory not found: {}", dir.display()))?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "allowed root directory must not be a symlink: {}",
        dir.display()
    );
    fs::canonicalize(dir).with_context(|| format!("canonicalize {}", dir.display()))
}

pub(super) fn sanitize_bounded_text(raw: &str, max_chars: usize) -> String {
    let scrubbed = redact_secret_tokens(raw.trim());
    if scrubbed.chars().count() <= max_chars {
        scrubbed
    } else {
        scrubbed.chars().take(max_chars).collect()
    }
}

pub(super) fn render_applied_content(
    prior: Option<&str>,
    proposal: &DreamReflectionProposal,
) -> String {
    let addition = extract_diff_addition(proposal);
    let mut base = prior.unwrap_or_default().to_string();
    if !base.is_empty() && !base.ends_with('\n') {
        base.push('\n');
    }
    if base.is_empty() {
        if matches!(
            proposal.target_kind,
            ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft
        ) && addition.trim_start().starts_with("---")
        {
            return format!("{addition}\n");
        }
        let heading = match proposal.target_kind {
            ReflectionTargetKind::UserPreference => "# User Preferences\n\n".to_string(),
            ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft => {
                format!("# {}\n\n", proposal.pattern_key)
            }
            ReflectionTargetKind::SystemDiagnostic => String::new(),
        };
        format!("{heading}{addition}\n")
    } else {
        format!("{base}\n{addition}\n")
    }
}

fn extract_diff_addition(proposal: &DreamReflectionProposal) -> String {
    if let Some(diff) = proposal.unified_diff.as_deref() {
        let added: Vec<&str> = diff
            .lines()
            .filter_map(|l| {
                (!l.starts_with("+++ ") && !l.starts_with("--- ") && !l.starts_with("@@ "))
                    .then(|| l.strip_prefix('+'))
                    .flatten()
            })
            .collect();
        if !added.is_empty() {
            return added.join("\n").trim().to_string();
        }
        if !diff.trim().is_empty() {
            return diff.trim().to_string();
        }
    }
    format!("- {}", proposal.summary.trim())
}

pub(super) fn validate_reflection_target_path(
    kind: ReflectionTargetKind,
    raw_path: &str,
) -> Option<String> {
    let trimmed = raw_path.trim().replace('\\', "/");
    if kind == ReflectionTargetKind::SystemDiagnostic {
        return Some(if trimmed.is_empty() {
            "system/diagnostic".to_string()
        } else {
            sanitize_bounded_text(&trimmed, 160)
        });
    }
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    let path = Path::new(&trimmed);
    let mut normalized = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_str()?;
                if s.is_empty() {
                    return None;
                }
                normalized.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if normalized.is_empty() {
        return None;
    }
    let clean = normalized.join("/");
    match kind {
        ReflectionTargetKind::UserPreference => (clean == "USER.md").then_some(clean),
        ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft => {
            (clean.ends_with("SKILL.md") && !clean.starts_with('.')).then_some(clean)
        }
        ReflectionTargetKind::SystemDiagnostic => Some(clean),
    }
}

pub(super) fn normalize_pattern_key(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

/// Deterministically extract read-only behavioral contrast signals from any
/// `ArenaContrastRecord` blocks embedded in a finished rollout's text items.
///
/// Treats all contrast text strictly as untrusted data with zero execution
/// privileges, scrubs secrets, and ignores malformed or raw-host-path records.
pub fn extract_arena_contrast_signals(
    rollout_id: &str,
    items: &[RolloutItem],
) -> Vec<DreamAnalyzedReflection> {
    let rollout_id = rollout_id.trim();
    if rollout_id.is_empty() {
        return Vec::new();
    }

    let mut signals = Vec::new();
    let mut seen_keys = BTreeSet::new();
    for item in items {
        let candidate_texts: Vec<String> = match item {
            RolloutItem::Message(record) => {
                let mut texts = Vec::new();
                if let Some(msg) = &record.message {
                    let t = msg.non_thinking_text_content();
                    if !t.trim().is_empty() {
                        texts.push(t);
                    }
                }
                if let Some(c) = &record.content
                    && !c.trim().is_empty()
                {
                    texts.push(c.clone());
                }
                texts
            }
            RolloutItem::ToolCall(record) => {
                let mut texts = Vec::new();
                if let Some(preview) = &record.result_preview
                    && !preview.trim().is_empty()
                {
                    texts.push(preview.clone());
                }
                if !record.result.is_null()
                    && let Ok(serialized) = serde_json::to_string(&record.result)
                {
                    texts.push(serialized);
                }
                texts
            }
            _ => Vec::new(),
        };

        for text in candidate_texts {
            for signal in extract_arena_contrast_signals_from_text(rollout_id, &text) {
                if seen_keys.insert(signal.pattern_key.clone()) {
                    signals.push(signal);
                }
            }
        }
    }
    signals
}

/// Read-only extraction of `DreamAnalyzedReflection` candidates from raw text
/// containing `ArenaContrastRecord` evidence blocks.
pub fn extract_arena_contrast_signals_from_text(
    rollout_id: &str,
    text: &str,
) -> Vec<DreamAnalyzedReflection> {
    let rollout_id = rollout_id.trim();
    if rollout_id.is_empty() || text.trim().is_empty() {
        return Vec::new();
    }

    let records = ArenaContrastRecord::extract_from_rollout_text(text);
    let mut out = Vec::new();
    for record in records {
        let selected = record.selected_candidate_id.as_deref().and_then(|id| {
            record
                .contenders
                .iter()
                .find(|c| c.candidate_id == id || c.selected)
        });
        let dimension = selected
            .and_then(|c| c.dimension)
            .or_else(|| record.contenders.iter().find_map(|c| c.dimension))
            .map(|dim| match dim {
                ArenaProbeDimension::Inv => ReflectionDimension::Inv,
                ArenaProbeDimension::Dom => ReflectionDimension::Dom,
            });
        let verdict_tag = match record.verdict {
            ArenaVerdictKind::SelectCandidate => "select",
            ArenaVerdictKind::KeepBase => "keep-base",
            ArenaVerdictKind::ComposeGuidance => "compose",
        };
        let dim_tag = dimension
            .map(|d| d.to_string())
            .unwrap_or_else(|| "probe".to_string());
        let cue = sanitize_bounded_text(&record.baseline_summary, MAX_EXPERIENCE_FIELD_CHARS);
        let lesson_raw = record
            .verifier_rationale
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| selected.and_then(|c| c.diff_summary.as_deref()))
            .unwrap_or("Retain baseline when no scoped contender improves checks.");
        let lesson = sanitize_bounded_text(lesson_raw, MAX_EXPERIENCE_FIELD_CHARS);
        let behavior_tag: String = normalize_pattern_key(&format!("{lesson}-{cue}"))
            .chars()
            .take(48)
            .collect();
        let pattern_key =
            normalize_pattern_key(&format!("arena-{dim_tag}-{verdict_tag}-{behavior_tag}"));
        if pattern_key.is_empty() {
            continue;
        }
        let evidence_raw = selected
            .and_then(|c| c.checks_summary.as_deref())
            .map(|checks| format!("verdict={verdict_tag}; checks={checks}"))
            .unwrap_or_else(|| format!("verdict={verdict_tag}; kept_base={}", record.kept_base));
        let evidence = sanitize_bounded_text(&evidence_raw, MAX_EXPERIENCE_FIELD_CHARS);

        let summary = sanitize_bounded_text(
            &format!("Arena contrast ({verdict_tag}, {dim_tag}): {lesson}"),
            600,
        );
        if summary.is_empty() {
            continue;
        }

        out.push(DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SystemDiagnostic,
            target_path: "system/diagnostic".to_string(),
            pattern_key,
            summary,
            evidence_rollout: rollout_id.to_string(),
            unified_diff: None,
            dimension,
            experience: sanitize_experience(&TransferableExperience {
                cue,
                lesson,
                evidence,
            }),
            companion_scripts: Vec::new(),
        });
    }
    out
}
