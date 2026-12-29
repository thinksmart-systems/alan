//! Inspect references retained in a single Memory Store. This report is never
//! an input to Dream eligibility, recall or automatic repair.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{DREAM_STATE_FILENAME, REFLECTION_PROPOSALS_DIR, sources};
use crate::rollout::memory_store_id;
use crate::runtime::memory_promotion::split_frontmatter;
use crate::{
    MEMORY_PROPOSALS_JSON_FILE, MEMORY_PROPOSALS_MARKDOWN_FILE, MemoryDomain, redact_secret_tokens,
    resolve_domain_store_dir,
};

/// One citation in a target-local document. No source strings, absolute paths,
/// transcript contents or identifiers from other stores leave the probe.
#[derive(Debug, Serialize)]
pub struct MemorySourceFinding {
    pub relative_path: String,
    /// One-based position in the recorded list. Absent for document-level findings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_index: Option<usize>,
    pub classification: &'static str,
    pub reason: &'static str,
}

#[derive(Clone, Copy)]
enum Origin {
    Same,
    Foreign,
    Unknown(&'static str),
}

fn headers(rollouts: &Path, target: &str) -> Result<HashMap<Uuid, Origin>> {
    let mut by_id = HashMap::new();
    if !rollouts.try_exists()? {
        return Ok(by_id);
    }
    ensure!(
        rollouts.symlink_metadata()?.is_dir(),
        "unsafe rollout directory"
    );
    for entry in fs::read_dir(rollouts)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let Some(header) = sources::read_header(&path) else {
            continue;
        };
        let Ok(id) = Uuid::parse_str(&header.rollout_id) else {
            continue;
        };
        let origin = match header.memory_store_id {
            None => Origin::Unknown("unscoped_recording"),
            Some(store) if store == target => Origin::Same,
            Some(store)
                if store.len() == 64
                    && store
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) =>
            {
                Origin::Foreign
            }
            Some(_) => Origin::Unknown("invalid_store_id"),
        };
        by_id
            .entry(id)
            .and_modify(|old| *old = Origin::Unknown("ambiguous_recording"))
            .or_insert(origin);
    }
    Ok(by_id)
}

fn classify(reference: &Value, headers: &HashMap<Uuid, Origin>) -> Origin {
    let reference = reference.as_str().unwrap_or_default().trim();
    let raw = reference.strip_prefix("rollout://").unwrap_or(reference);
    let Ok(id) = Uuid::parse_str(raw) else {
        return Origin::Unknown("invalid_reference");
    };
    headers
        .get(&id)
        .copied()
        .unwrap_or(Origin::Unknown("recording_unavailable"))
}

// Match the fixed leading fields emitted by render_memory_surfaces. Goals
// and message excerpts can quote another record, including its entire header.
fn activity_reference(relative: &str, text: &str) -> Option<Value> {
    let mut lines = text.lines();
    let title = lines.next()?;
    if !lines.next()?.is_empty() {
        return None;
    }
    let (a, b, c) = (lines.next()?, lines.next()?, lines.next()?);
    let (timestamp, process, source) = match title {
        "# Latest Handoff" if relative == "handoffs/LATEST.md" => (a, b, c),
        "# Agent Process Activity" if relative.starts_with("episodic/") => (c, a, b),
        _ => return None,
    };
    let at = chrono::DateTime::parse_from_rfc3339(timestamp.strip_prefix("updated_at: ")?).ok()?;
    process
        .strip_prefix("process_path: /proc/")?
        .parse::<u64>()
        .ok()?;
    let id = source.strip_prefix("memory_record_id: ")?;
    if Uuid::parse_str(id).ok()?.to_string() != id
        || !lines.next()?.is_empty()
        || lines.next()? != "## Current Goal"
    {
        return None;
    }
    if relative.starts_with("episodic/")
        && relative
            != format!(
                "episodic/{}/process-{}.md",
                at.format("%Y/%m/%d"),
                crate::process_storage_key(id)
            )
    {
        return None;
    }
    Some(Value::String(id.into()))
}

// Read only the known reference fields. Invalid citations in a list must not
// hide an adjacent cross-store reference. Never follow a citation as a path.
fn references(path: &Path, relative: &str) -> Result<Option<Vec<Value>>> {
    const MAX_BYTES: u64 = 1 << 20;
    let mut text = String::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() <= MAX_BYTES as usize,
        "oversized memory document"
    );
    if relative.ends_with(".md") {
        if relative == "handoffs/LATEST.md" || relative.starts_with("episodic/") {
            return Ok(Some(
                activity_reference(relative, &text).into_iter().collect(),
            ));
        }
        if !text.trim_start().starts_with("---") {
            return Ok(Some(vec![]));
        }
        let normalized = text.replace("\r\n", "\n");
        let (yaml, _) = split_frontmatter(&normalized)?;
        let mut doc: Value = serde_yaml::from_str(yaml)?;
        return Ok(Some(take_array(&mut doc, "source_rollouts")?));
    }
    let mut doc: Value = serde_json::from_str(&text)?;
    match relative {
        MEMORY_PROPOSALS_JSON_FILE => Ok(Some(
            doc.as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("expected proposals"))?
                .iter_mut()
                .map(|proposal| {
                    proposal
                        .get_mut("provenance_rollout")
                        .map(Value::take)
                        .unwrap_or_default()
                })
                .collect(),
        )),
        DREAM_STATE_FILENAME => Ok(Some(take_array(&mut doc, "processed_rollout_ids")?)),
        _ if relative.starts_with(REFLECTION_PROPOSALS_DIR) => {
            Ok(Some(take_array(&mut doc, "evidence_rollouts")?))
        }
        _ if doc["deleted"] == true => Ok(None),
        _ => Ok(Some(take_array(&mut doc, "source_rollouts")?)),
    }
}

fn take_array(doc: &mut Value, key: &str) -> Result<Vec<Value>> {
    ensure!(doc.is_object(), "expected memory document");
    match doc.get_mut(key).map(Value::take) {
        Some(Value::Array(values)) => Ok(values),
        None => Ok(vec![]),
        _ => anyhow::bail!("invalid citation list"),
    }
}

// Only current durable files. Never follow revisions, transient working files
// or a link into another Memory Store. Prefer source JSON over its projection.
fn documents(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let canonical = dir.canonicalize()?;
    let mut pending = vec![dir.to_owned()];
    while let Some(root) = pending.pop() {
        ensure!(
            root.symlink_metadata()?.is_dir() && root.canonicalize()?.starts_with(&canonical),
            "unsafe memory subdirectory"
        );
        let subdir = root
            .strip_prefix(dir)?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') && !(subdir.is_empty() && name == DREAM_STATE_FILENAME) {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() && !matches!(name, "inbox" | "working") {
                pending.push(path);
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let regular = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_file());
            let include = match (subdir.as_str(), name) {
                ("", MEMORY_PROPOSALS_JSON_FILE | DREAM_STATE_FILENAME) => true,
                ("", MEMORY_PROPOSALS_MARKDOWN_FILE) => {
                    !regular(&dir.join(MEMORY_PROPOSALS_JSON_FILE))
                }
                ("topics", _) if name.starts_with("project-summary-") => {
                    name.ends_with(".json")
                        || (name.ends_with(".md") && !regular(&path.with_extension("json")))
                }
                (REFLECTION_PROPOSALS_DIR, _) => name.ends_with(".json"),
                _ => name.ends_with(".md"),
            };
            if include {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Full-domain counts for one evidence category.
#[derive(Debug, Default, Serialize)]
pub struct SourceCounts {
    pub same_store: usize,
    pub foreign_store: usize,
    pub unknown: usize,
}

/// The selected page of findings, with total counts independent of page size.
#[derive(Debug, Default, Serialize)]
pub struct MemorySourceAudit {
    pub domain: String,
    pub store_exists: bool,
    pub citations: SourceCounts,
    pub dream_history: SourceCounts,
    pub offset: usize,
    pub total: usize,
    pub findings: Vec<MemorySourceFinding>,
}

/// Compare current citations and the separate Dream watermark with original
/// recorder headers. Absence is distinct from a store that has no citations.
pub fn audit_memory_sources(
    stores: &Path,
    domain: &MemoryDomain,
    rollouts: &Path,
    offset: usize,
    limit: usize,
) -> Result<MemorySourceAudit> {
    let dir = resolve_domain_store_dir(stores, domain)?;
    let mut result = MemorySourceAudit {
        domain: domain.label(),
        store_exists: dir.try_exists()?,
        offset,
        ..Default::default()
    };
    if !result.store_exists {
        return Ok(result);
    }
    let headers = headers(rollouts, &memory_store_id(&dir))?;
    for path in documents(&dir)? {
        let relative = path
            .strip_prefix(&dir)?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        let counts = if relative == DREAM_STATE_FILENAME {
            &mut result.dream_history
        } else {
            &mut result.citations
        };
        let mut add = |source_index, origin| {
            let (classification, reason, counter) = match origin {
                Origin::Same => ("same_store", "matching_store_id", &mut counts.same_store),
                Origin::Foreign => (
                    "foreign_store",
                    "different_store_id",
                    &mut counts.foreign_store,
                ),
                Origin::Unknown(reason) => ("unknown", reason, &mut counts.unknown),
            };
            *counter += 1;
            if result.total >= offset && result.findings.len() < limit {
                result.findings.push(MemorySourceFinding {
                    relative_path: redact_secret_tokens(&relative).replace(char::is_control, "?"),
                    source_index,
                    classification,
                    reason,
                });
            }
            result.total += 1;
        };
        // Daily entries are appended without escaping user text. An apparent
        // record boundary within the body is indistinguishable from a new turn.
        if relative
            .strip_prefix("daily/")
            .and_then(|s| s.strip_suffix(".md"))
            .is_some_and(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok())
        {
            add(None, Origin::Unknown("daily_log"));
            continue;
        }
        match references(&path, &relative) {
            Err(_) => add(None, Origin::Unknown("unreadable_document")),
            Ok(None) => continue,
            Ok(Some(ids)) => {
                if ids.is_empty()
                    && !matches!(
                        relative.as_str(),
                        DREAM_STATE_FILENAME | MEMORY_PROPOSALS_JSON_FILE
                    )
                {
                    add(None, Origin::Unknown("no_citation"));
                }
                for (index, reference) in ids.iter().enumerate() {
                    add(Some(index + 1), classify(reference, &headers));
                }
            }
        }
    }
    Ok(result)
}
