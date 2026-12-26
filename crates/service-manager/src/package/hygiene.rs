//! Manual text hygiene (Trojan Source / control-char defense) and readable unified text diffs
//! for `/man` upgrades (ADR-0074 Phase 2).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

const DIFF_CONTEXT_LINES: usize = 3;
const MAX_DIFF_CHARS: usize = 32 * 1024;
const MAX_LCS_CELLS: usize = 250_000;

/// Readable unified diff for one manual file across a package upgrade.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManualFileDiff {
    /// Manual-relative path (`<manual_id>/<file>`, matching `/installed/<pkg>/man/<path>`).
    pub path: String,
    /// Change classification: `"added"`, `"modified"`, or `"removed"`.
    pub status: String,
    /// Bounded unified text diff (`--- a/...` / `+++ b/...` hunks).
    pub unified_diff: String,
    /// Number of lines added.
    pub added_lines: usize,
    /// Number of lines removed.
    pub removed_lines: usize,
}

/// Validates a UTF-8 `/man` file against Trojan Source Unicode bidirectional override
/// sequences, invisible Unicode tag steganography, and disallowed non-printing control chars.
pub fn validate_manual_text_hygiene(path: &str, text: &str) -> Result<()> {
    let mut line = 1usize;
    let mut col = 1usize;
    for ch in text.chars() {
        let code = ch as u32;
        if is_trojan_bidi_char(code) {
            bail!(
                "manual `{path}` fails text hygiene at {line}:{col}: disallowed Unicode bidirectional control character U+{code:04X} (Trojan Source defense)"
            );
        }
        if (0xE0000..=0xE007F).contains(&code) {
            bail!(
                "manual `{path}` fails text hygiene at {line}:{col}: disallowed Unicode Tag character U+{code:04X}"
            );
        }
        if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            bail!(
                "manual `{path}` fails text hygiene at {line}:{col}: disallowed control character U+{code:04X}"
            );
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    Ok(())
}

const fn is_trojan_bidi_char(code: u32) -> bool {
    matches!(
        code,
        0x202A..=0x202E // LRE, RLE, PDF, LRO, RLO
        | 0x2066..=0x2069 // LRI, RLI, FSI, PDI
        | 0x200E // LRM
        | 0x200F // RLM
        | 0x061C // ALM
    )
}

/// Computes deterministic unified diffs across all added, modified, and removed manual files.
pub fn diff_manual_trees(
    old_files: &BTreeMap<String, String>,
    new_files: &BTreeMap<String, String>,
) -> Vec<ManualFileDiff> {
    let mut all_paths = BTreeSet::new();
    all_paths.extend(old_files.keys().cloned());
    all_paths.extend(new_files.keys().cloned());

    let mut diffs = Vec::new();
    for path in all_paths {
        match (old_files.get(&path), new_files.get(&path)) {
            (Some(old_text), Some(new_text)) if old_text == new_text => {}
            (None, Some(new_text)) => {
                let (unified, added, removed) = build_unified_diff(&path, "", new_text, "added");
                diffs.push(ManualFileDiff {
                    path,
                    status: "added".to_string(),
                    unified_diff: unified,
                    added_lines: added,
                    removed_lines: removed,
                });
            }
            (Some(old_text), None) => {
                let (unified, added, removed) = build_unified_diff(&path, old_text, "", "removed");
                diffs.push(ManualFileDiff {
                    path,
                    status: "removed".to_string(),
                    unified_diff: unified,
                    added_lines: added,
                    removed_lines: removed,
                });
            }
            (Some(old_text), Some(new_text)) => {
                let (unified, added, removed) =
                    build_unified_diff(&path, old_text, new_text, "modified");
                diffs.push(ManualFileDiff {
                    path,
                    status: "modified".to_string(),
                    unified_diff: unified,
                    added_lines: added,
                    removed_lines: removed,
                });
            }
            (None, None) => {}
        }
    }
    diffs
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditOp<'a> {
    Keep(&'a str),
    Remove(&'a str),
    Insert(&'a str),
}

fn build_unified_diff(path: &str, old: &str, new: &str, status: &str) -> (String, usize, usize) {
    let old_lines: Vec<&str> = if old.is_empty() {
        Vec::new()
    } else {
        old.lines().collect()
    };
    let new_lines: Vec<&str> = if new.is_empty() {
        Vec::new()
    } else {
        new.lines().collect()
    };

    let ops = compute_line_ops(&old_lines, &new_lines);
    let added = ops
        .iter()
        .filter(|op| matches!(op, EditOp::Insert(_)))
        .count();
    let removed = ops
        .iter()
        .filter(|op| matches!(op, EditOp::Remove(_)))
        .count();

    let mut out = String::new();
    let old_hdr = if status == "added" {
        "/dev/null".to_string()
    } else {
        format!("a/{path}")
    };
    let new_hdr = if status == "removed" {
        "/dev/null".to_string()
    } else {
        format!("b/{path}")
    };
    out.push_str(&format!("--- {old_hdr}\n+++ {new_hdr}\n"));

    // Group non-Keep indices into hunks with DIFF_CONTEXT_LINES of surrounding context.
    let changed_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, EditOp::Keep(_))).then_some(idx))
        .collect();
    if changed_indices.is_empty() {
        return (out, 0, 0);
    }

    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for idx in changed_indices {
        let start = idx.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (idx + DIFF_CONTEXT_LINES + 1).min(ops.len());
        if let Some(last) = hunks.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            hunks.push((start, end));
        }
    }

    // Track 1-based old/new line positions before each op.
    let mut old_pos = Vec::with_capacity(ops.len() + 1);
    let mut new_pos = Vec::with_capacity(ops.len() + 1);
    let (mut o, mut n) = (1usize, 1usize);
    for op in &ops {
        old_pos.push(o);
        new_pos.push(n);
        match op {
            EditOp::Keep(_) => {
                o += 1;
                n += 1;
            }
            EditOp::Remove(_) => o += 1,
            EditOp::Insert(_) => n += 1,
        }
    }

    for (start, end) in hunks {
        let slice = &ops[start..end];
        let old_count = slice
            .iter()
            .filter(|op| matches!(op, EditOp::Keep(_) | EditOp::Remove(_)))
            .count();
        let new_count = slice
            .iter()
            .filter(|op| matches!(op, EditOp::Keep(_) | EditOp::Insert(_)))
            .count();
        let old_start = if old_count == 0 { 0 } else { old_pos[start] };
        let new_start = if new_count == 0 { 0 } else { new_pos[start] };
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for op in slice {
            match op {
                EditOp::Keep(line) => {
                    out.push(' ');
                    out.push_str(line);
                    out.push('\n');
                }
                EditOp::Remove(line) => {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
                EditOp::Insert(line) => {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                }
            }
            if out.len() >= MAX_DIFF_CHARS {
                out.truncate(floor_char_boundary(&out, MAX_DIFF_CHARS));
                out.push_str("\n… (diff truncated)\n");
                return (out, added, removed);
            }
        }
    }

    (out, added, removed)
}

fn compute_line_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<EditOp<'a>> {
    // Strip common prefix and suffix first to keep DP tiny on large files.
    let mut prefix = 0usize;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix + prefix < old.len()
        && suffix + prefix < new.len()
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];

    let mut ops = Vec::with_capacity(old.len() + new.len());
    for line in &old[..prefix] {
        ops.push(EditOp::Keep(line));
    }

    if old_mid.is_empty() {
        for line in new_mid {
            ops.push(EditOp::Insert(line));
        }
    } else if new_mid.is_empty() {
        for line in old_mid {
            ops.push(EditOp::Remove(line));
        }
    } else if old_mid.len().saturating_mul(new_mid.len()) > MAX_LCS_CELLS {
        // Bounded fallback for very large diverging files so CPU/RAM stay strictly O(N).
        for line in old_mid {
            ops.push(EditOp::Remove(line));
        }
        for line in new_mid {
            ops.push(EditOp::Insert(line));
        }
    } else {
        let rows = old_mid.len() + 1;
        let cols = new_mid.len() + 1;
        let mut dp = vec![0u32; rows * cols];
        for i in (0..old_mid.len()).rev() {
            for j in (0..new_mid.len()).rev() {
                dp[i * cols + j] = if old_mid[i] == new_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < old_mid.len() && j < new_mid.len() {
            if old_mid[i] == new_mid[j] {
                ops.push(EditOp::Keep(old_mid[i]));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(EditOp::Remove(old_mid[i]));
                i += 1;
            } else {
                ops.push(EditOp::Insert(new_mid[j]));
                j += 1;
            }
        }
        while i < old_mid.len() {
            ops.push(EditOp::Remove(old_mid[i]));
            i += 1;
        }
        while j < new_mid.len() {
            ops.push(EditOp::Insert(new_mid[j]));
            j += 1;
        }
    }

    for line in &old[old.len() - suffix..] {
        ops.push(EditOp::Keep(line));
    }
    ops
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}
