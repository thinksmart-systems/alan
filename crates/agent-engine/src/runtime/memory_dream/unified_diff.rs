//! Strict fail-closed unified diff parser and applier for behavioral reflection patches.

use anyhow::{Context, Result, bail, ensure};

use super::{DreamReflectionProposal, ReflectionTargetKind};

pub(super) fn render_applied_content(
    prior: Option<&str>,
    proposal: &DreamReflectionProposal,
) -> Result<String> {
    if let Some(diff) = proposal.unified_diff.as_deref()
        && is_structured_unified_diff(diff)
    {
        return apply_unified_diff(prior.unwrap_or_default(), diff);
    }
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
            return Ok(format!("{addition}\n"));
        }
        let heading = match proposal.target_kind {
            ReflectionTargetKind::UserPreference => "# User Preferences\n\n".to_string(),
            ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft => {
                format!("# {}\n\n", proposal.pattern_key)
            }
            ReflectionTargetKind::SystemDiagnostic => String::new(),
        };
        Ok(format!("{heading}{addition}\n"))
    } else {
        Ok(format!("{base}\n{addition}\n"))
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum HunkOp<'a> {
    Context(&'a str),
    Delete(&'a str),
    Add(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UnifiedHunk<'a> {
    old_start: usize,
    old_count: usize,
    new_count: usize,
    ops: Vec<HunkOp<'a>>,
}

/// Returns `true` when `diff` carries unified-diff structure (`@@` hunk headers, `--- `/`+++ `
/// file headers, or mixed `+` with `-`/context lines) and therefore must be applied strictly as
/// unified diff hunks rather than appended to EOF.
pub(super) fn is_structured_unified_diff(diff: &str) -> bool {
    let mut has_hunk_header = false;
    let mut has_file_header = false;
    let mut has_plus = false;
    let mut has_minus = false;
    let mut has_space_context = false;
    for line in diff.lines() {
        if line.starts_with("@@ ") || line == "@@" {
            has_hunk_header = true;
        } else if line.starts_with("--- ") || line.starts_with("+++ ") {
            has_file_header = true;
        } else if line.starts_with('+') {
            has_plus = true;
        } else if line.starts_with('-') {
            has_minus = true;
        } else if line.starts_with(' ') {
            has_space_context = true;
        }
    }
    has_hunk_header || has_file_header || (has_plus && (has_minus || has_space_context))
}

/// Parse and apply standard unified diff hunks to `prior`, failing closed on malformed headers,
/// line-count mismatches, overlapping hunks, or context/deletion line mismatches.
pub(super) fn apply_unified_diff(prior: &str, diff: &str) -> Result<String> {
    let hunks = parse_unified_hunks(diff)?;
    ensure!(!hunks.is_empty(), "unified diff contains no valid @@ hunks");

    let orig_lines: Vec<&str> = if prior.is_empty() {
        Vec::new()
    } else {
        prior.lines().collect()
    };

    let mut out: Vec<&str> = Vec::with_capacity(orig_lines.len());
    let mut cursor = 0usize;

    for (hunk_idx, hunk) in hunks.iter().enumerate() {
        let start_idx = if hunk.old_count == 0 {
            if hunk.old_start == 0 {
                0
            } else {
                hunk.old_start
            }
        } else {
            ensure!(
                hunk.old_start > 0,
                "unified diff hunk {} has invalid 0-based start for non-empty old range",
                hunk_idx + 1
            );
            hunk.old_start - 1
        };

        ensure!(
            start_idx >= cursor,
            "unified diff hunk {} overlaps previous hunk (start line {} < cursor {})",
            hunk_idx + 1,
            start_idx + 1,
            cursor + 1
        );
        ensure!(
            start_idx <= orig_lines.len(),
            "unified diff hunk {} starts past EOF (line {} > {})",
            hunk_idx + 1,
            start_idx + 1,
            orig_lines.len()
        );

        out.extend_from_slice(&orig_lines[cursor..start_idx]);
        let mut orig_pos = start_idx;

        for op in &hunk.ops {
            match *op {
                HunkOp::Context(expected) => {
                    let actual = orig_lines.get(orig_pos).copied().ok_or_else(|| {
                        anyhow::anyhow!(
                            "unified diff context mismatch at line {}: unexpected EOF",
                            orig_pos + 1
                        )
                    })?;
                    ensure!(
                        actual == expected,
                        "unified diff context mismatch at line {}",
                        orig_pos + 1
                    );
                    out.push(actual);
                    orig_pos += 1;
                }
                HunkOp::Delete(expected) => {
                    let actual = orig_lines.get(orig_pos).copied().ok_or_else(|| {
                        anyhow::anyhow!(
                            "unified diff deletion mismatch at line {}: unexpected EOF",
                            orig_pos + 1
                        )
                    })?;
                    ensure!(
                        actual == expected,
                        "unified diff deletion mismatch at line {}",
                        orig_pos + 1
                    );
                    orig_pos += 1;
                }
                HunkOp::Add(added) => {
                    out.push(added);
                }
            }
        }
        cursor = orig_pos;
    }

    out.extend_from_slice(&orig_lines[cursor..]);
    if out.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!("{}\n", out.join("\n")))
    }
}

fn parse_unified_hunks(diff: &str) -> Result<Vec<UnifiedHunk<'_>>> {
    let lines: Vec<&str> = diff.lines().collect();
    let mut idx = 0usize;
    let mut hunks = Vec::new();

    // Skip optional file preamble (`diff --git ...`, `index ...`, `--- ...`, `+++ ...`).
    while idx < lines.len() && !lines[idx].starts_with("@@ ") {
        let line = lines[idx];
        if line.is_empty()
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("diff ")
            || line.starts_with("index ")
        {
            idx += 1;
            continue;
        }
        bail!("unexpected line before first @@ hunk header: `{line}`");
    }

    while idx < lines.len() {
        let header = lines[idx];
        let (old_start, old_count, new_count) = parse_hunk_header(header)?;
        idx += 1;

        let mut ops = Vec::new();
        let mut seen_old = 0usize;
        let mut seen_new = 0usize;

        while idx < lines.len() {
            let line = lines[idx];
            if line.starts_with("@@ ") {
                break;
            }
            if line.starts_with("\\ No newline at end of file") {
                idx += 1;
                continue;
            }
            if seen_old == old_count && seen_new == new_count {
                if line.is_empty() {
                    idx += 1;
                    continue;
                }
                bail!("unified diff hunk has unexpected trailing line `{line}`");
            }
            if let Some(rest) = line.strip_prefix(' ') {
                ops.push(HunkOp::Context(rest));
                seen_old += 1;
                seen_new += 1;
            } else if let Some(rest) = line.strip_prefix('-') {
                ops.push(HunkOp::Delete(rest));
                seen_old += 1;
            } else if let Some(rest) = line.strip_prefix('+') {
                ops.push(HunkOp::Add(rest));
                seen_new += 1;
            } else if line.is_empty() {
                // Tolerate stripped space on empty context lines only while counts remain open.
                ops.push(HunkOp::Context(""));
                seen_old += 1;
                seen_new += 1;
            } else {
                bail!("malformed unified diff hunk line `{line}`");
            }
            idx += 1;
        }

        ensure!(
            seen_old == old_count && seen_new == new_count,
            "unified diff hunk line count mismatch: expected -{old_count}/+{new_count}, got -{seen_old}/+{seen_new}"
        );

        hunks.push(UnifiedHunk {
            old_start,
            old_count,
            new_count,
            ops,
        });
    }

    Ok(hunks)
}

fn parse_hunk_header(header: &str) -> Result<(usize, usize, usize)> {
    let rest = header
        .strip_prefix("@@ ")
        .context("hunk header missing `@@ ` prefix")?;
    let (ranges, _) = rest
        .split_once(" @@")
        .context("hunk header missing closing ` @@`")?;
    let mut parts = ranges.split_whitespace();
    let old_range = parts.next().context("hunk header missing old range")?;
    let new_range = parts.next().context("hunk header missing new range")?;
    ensure!(parts.next().is_none(), "hunk header has extra range tokens");

    let (old_start, old_count) = parse_range(old_range, '-')?;
    let (_new_start, new_count) = parse_range(new_range, '+')?;
    Ok((old_start, old_count, new_count))
}

fn parse_range(token: &str, prefix: char) -> Result<(usize, usize)> {
    let body = token
        .strip_prefix(prefix)
        .with_context(|| format!("hunk range `{token}` missing `{prefix}`"))?;
    if let Some((start_raw, count_raw)) = body.split_once(',') {
        let start = start_raw
            .parse::<usize>()
            .with_context(|| format!("invalid hunk start `{start_raw}`"))?;
        let count = count_raw
            .parse::<usize>()
            .with_context(|| format!("invalid hunk count `{count_raw}`"))?;
        Ok((start, count))
    } else {
        let start = body
            .parse::<usize>()
            .with_context(|| format!("invalid hunk start `{body}`"))?;
        Ok((start, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_multi_hunk_replace_and_delete_in_place() {
        let prior = "---\nname: tm\ndescription: Old description.\n---\n\n# Steps\n- Old step\n- Keep step\n";
        let diff = "\
--- a/tm/SKILL.md
+++ b/tm/SKILL.md
@@ -1,4 +1,4 @@
 ---
 name: tm
-description: Old description.
+description: Updated deterministic description.
 ---
@@ -6,3 +6,4 @@
 # Steps
-- Old step
+- Run cargo fmt --check
+- Run cargo clippy
 - Keep step
";
        let updated = apply_unified_diff(prior, diff).expect("apply valid diff");
        assert_eq!(
            updated,
            "---\nname: tm\ndescription: Updated deterministic description.\n---\n\n# Steps\n- Run cargo fmt --check\n- Run cargo clippy\n- Keep step\n"
        );
    }

    #[test]
    fn fails_closed_on_context_or_deletion_or_line_mismatch() {
        let prior = "# Skill\n- Step A\n- Step B\n";

        let wrong_context = "@@ -1,2 +1,2 @@\n # Wrong Header\n-- Step A\n+- Step C\n";
        assert!(apply_unified_diff(prior, wrong_context).is_err());

        let wrong_delete = "@@ -1,2 +1,2 @@\n # Skill\n-- Step Z\n+- Step C\n";
        assert!(apply_unified_diff(prior, wrong_delete).is_err());

        let past_eof = "@@ -10,1 +10,2 @@\n - Step A\n+- Step C\n";
        assert!(apply_unified_diff(prior, past_eof).is_err());

        let bad_count = "@@ -1,3 +1,3 @@\n # Skill\n-- Step A\n+- Step C\n";
        assert!(apply_unified_diff(prior, bad_count).is_err());

        let missing_hunk = "--- a/SKILL.md\n+++ b/SKILL.md\n-- Step A\n+- Step C\n";
        assert!(is_structured_unified_diff(missing_hunk));
        assert!(apply_unified_diff(prior, missing_hunk).is_err());
    }
}
