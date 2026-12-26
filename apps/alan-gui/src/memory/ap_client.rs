//! Pure `aP` client for `/mnt/mem` (with `/memory` fallback) plus BM25/CJK recall search.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use alan_ap::FileKind;
use alan_shell::Shell;
use anyhow::{Result, anyhow};
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::client::Session;
use crate::worker::Update;

use super::brief::extract_wiki_slugs;
use super::types::{
    MEMORY_FALLBACK_MOUNT_PATH, MEMORY_MOUNT_PATH, MemoryDocument, MemoryEntry, MemoryIntent,
    MemoryOp, MemorySearchHit, MemoryUpdate,
};

const READ_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DOC_BYTES: u64 = 512 * 1024;
const MAX_SEARCH_JSON_BYTES: u64 = 256 * 1024;
const MAX_FILES_WALKED: usize = 512;
const MAX_WALK_DEPTH: usize = 5;
const MAX_FALLBACK_SEARCH_FILES: usize = 128;

#[derive(Debug, Deserialize)]
struct RecallHitDto {
    id: String,
    #[serde(default)]
    score: f64,
    #[serde(default)]
    recency: f64,
    #[serde(default)]
    snippet: String,
}

/// Discover the mounted memory root (`/mnt/mem` preferred, `/memory` fallback).
pub async fn resolve_memory_root(shell: &Shell) -> Option<String> {
    for candidate in [MEMORY_MOUNT_PATH, MEMORY_FALLBACK_MOUNT_PATH] {
        if shell.ls(candidate).await.is_ok() {
            return Some(candidate.to_string());
        }
    }
    None
}

fn is_known_domain_dir(name: &str) -> bool {
    matches!(name, "default" | "personal" | "continuity") || name.starts_with("project:")
}

fn is_virtual_memfs_dir(name: &str) -> bool {
    matches!(name, "recall" | "search" | ".history")
}

/// Walk memory files over `aP`, grouping domain subdirectories when present.
pub async fn list_memory_entries(
    shell: &Shell,
    root: &str,
) -> Result<(Vec<String>, Vec<MemoryEntry>)> {
    let top = shell
        .ls(root)
        .await
        .map_err(|code| anyhow!("cannot read {root}: {code:?}"))?;

    let mut domains = BTreeSet::new();
    let mut entries = Vec::new();
    let mut stack: Vec<(String, String, String, usize)> = Vec::new();

    for raw_name in top {
        let name = raw_name.trim().trim_end_matches('/').to_string();
        if name.is_empty() || name.starts_with('.') || is_virtual_memfs_dir(&name) {
            continue;
        }
        let child_ap = join_ap(root, &name);
        let Ok(st) = shell.stat(&child_ap).await else {
            continue;
        };
        if st.qid.kind == FileKind::Dir {
            if is_known_domain_dir(&name) {
                domains.insert(name.clone());
                stack.push((name, String::new(), child_ap, 1));
            } else {
                domains.insert("default".to_string());
                stack.push(("default".to_string(), name, child_ap, 1));
            }
        } else {
            domains.insert("default".to_string());
            entries.push(MemoryEntry {
                domain: "default".to_string(),
                relative_path: name,
                ap_path: child_ap,
                bytes: st.length,
                modified_at: None,
                revisions: 0,
            });
        }
    }

    while let Some((domain, rel_prefix, dir_ap, depth)) = stack.pop() {
        if depth > MAX_WALK_DEPTH || entries.len() >= MAX_FILES_WALKED {
            continue;
        }
        let Ok(children) = shell.ls(&dir_ap).await else {
            continue;
        };
        for raw_child in children {
            if entries.len() >= MAX_FILES_WALKED {
                break;
            }
            let child_name = raw_child.trim().trim_end_matches('/').to_string();
            if child_name.is_empty()
                || child_name.starts_with('.')
                || is_virtual_memfs_dir(&child_name)
            {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                child_name.clone()
            } else {
                format!("{rel_prefix}/{child_name}")
            };
            let child_ap = join_ap(&dir_ap, &child_name);
            let Ok(st) = shell.stat(&child_ap).await else {
                continue;
            };
            if st.qid.kind == FileKind::Dir {
                stack.push((domain.clone(), rel, child_ap, depth + 1));
            } else {
                entries.push(MemoryEntry {
                    domain: domain.clone(),
                    relative_path: rel,
                    ap_path: child_ap,
                    bytes: st.length,
                    modified_at: None,
                    revisions: 0,
                });
            }
        }
    }

    entries.sort_by(|a, b| {
        a.domain
            .cmp(&b.domain)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    Ok((domains.into_iter().collect(), entries))
}

/// Query `/mnt/mem/recall/<query>` over `aP`, falling back to pure-Rust BM25+CJK scoring
/// over `aP`-read documents when the server does not expose a `recall/` endpoint.
pub async fn search_memory(
    shell: &Shell,
    root: &str,
    domain: &str,
    query: &str,
    entries: &[MemoryEntry],
) -> Vec<MemorySearchHit> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let sanitized_segment = trimmed.replace('/', " ");

    // 1. Try domain-scoped or root `alan-memfs` `/recall/<query>` endpoints over `aP`.
    let mut probe_roots: Vec<(Option<String>, String)> = Vec::new();
    if domain != "all" {
        probe_roots.push((
            Some(domain.to_string()),
            format!(
                "{}/{}/recall/{sanitized_segment}",
                root.trim_end_matches('/'),
                domain
            ),
        ));
    }
    probe_roots.push((
        None,
        format!("{}/recall/{sanitized_segment}", root.trim_end_matches('/')),
    ));

    let mut by_key: BTreeMap<String, MemorySearchHit> = BTreeMap::new();
    for (forced_domain, recall_path) in probe_roots {
        let Ok(bytes) = shell
            .read_range_bounded(&recall_path, 0, None, MAX_SEARCH_JSON_BYTES, READ_TIMEOUT)
            .await
        else {
            continue;
        };
        let Ok(raw_hits) = serde_json::from_slice::<Vec<RecallHitDto>>(&bytes) else {
            continue;
        };
        for hit in raw_hits {
            let (hit_domain, rel_path, ap_path) =
                resolve_hit_target(root, forced_domain.as_deref(), &hit.id, entries);
            if domain != "all" && hit_domain != domain {
                continue;
            }
            let key = format!("{hit_domain}:{rel_path}");
            let replace = by_key.get(&key).is_none_or(|prev| hit.score > prev.score);
            if replace {
                by_key.insert(
                    key,
                    MemorySearchHit {
                        domain: hit_domain,
                        relative_path: rel_path,
                        ap_path,
                        score: hit.score,
                        snippet: hit.snippet,
                        recency: hit.recency,
                    },
                );
            }
        }
        if !by_key.is_empty() {
            break;
        }
    }

    if !by_key.is_empty() {
        let mut hits: Vec<MemorySearchHit> = by_key.into_values().collect();
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.relative_path.cmp(&b.relative_path))
        });
        return hits;
    }

    // 2. Fallback: pure-Rust BM25 + CJK bigram/unigram search over `aP`-read entries.
    let candidates: Vec<&MemoryEntry> = entries
        .iter()
        .filter(|e| domain == "all" || e.domain == domain)
        .take(MAX_FALLBACK_SEARCH_FILES)
        .collect();
    let mut docs = Vec::with_capacity(candidates.len());
    for entry in candidates {
        if let Ok(bytes) = shell
            .read_range_bounded(&entry.ap_path, 0, None, MAX_DOC_BYTES, READ_TIMEOUT)
            .await
        {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            docs.push((entry.clone(), text));
        }
    }
    bm25_cjk_search(&docs, trimmed)
}

/// Read a single memory document over `aP`.
pub async fn read_memory_document(
    shell: &Shell,
    root: &str,
    domain: &str,
    relative_path: &str,
    explicit_ap_path: Option<&str>,
) -> Result<MemoryDocument> {
    let candidates: Vec<String> = if let Some(path) = explicit_ap_path {
        vec![path.to_string()]
    } else {
        vec![
            join_ap(&join_ap(root, domain), relative_path),
            join_ap(root, relative_path),
        ]
    };

    let mut last_err = None;
    for ap_path in candidates {
        match shell
            .read_range_bounded(&ap_path, 0, None, MAX_DOC_BYTES, READ_TIMEOUT)
            .await
        {
            Ok(bytes) => {
                let len = bytes.len() as u64;
                let content = String::from_utf8_lossy(&bytes).into_owned();
                let wiki_links = extract_wiki_slugs(&content);
                return Ok(MemoryDocument {
                    domain: domain.to_string(),
                    relative_path: relative_path.to_string(),
                    ap_path,
                    content,
                    bytes: len,
                    revisions: 0,
                    wiki_links,
                });
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }

    Err(last_err
        .map(|e| anyhow!("cannot read {domain}/{relative_path} over aP: {e}"))
        .unwrap_or_else(|| anyhow!("cannot read {domain}/{relative_path}")))
}

/// Worker entrypoint handling `Intent::Memory` over a live `aP` session.
pub async fn handle_intent(
    session: &Session,
    cmd: MemoryIntent,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let key = cmd.key;
    match cmd.op {
        MemoryOp::Refresh { domain, query } => {
            let Some(root) = resolve_memory_root(&session.shell).await else {
                let _ = updates.send(Update::Memory(MemoryUpdate::LoadFailed {
                    key,
                    message: "No /mnt/mem or /memory mount found in this Host namespace.".into(),
                }));
                return;
            };
            match list_memory_entries(&session.shell, &root).await {
                Ok((domains, entries)) => {
                    let hits =
                        search_memory(&session.shell, &root, &domain, &query, &entries).await;
                    let _ = updates.send(Update::Memory(MemoryUpdate::Loaded {
                        key,
                        mount_root: root,
                        domain,
                        query,
                        domains,
                        entries,
                        hits,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Memory(MemoryUpdate::LoadFailed {
                        key,
                        message: format!("{err:#}"),
                    }));
                }
            }
        }
        MemoryOp::ReadDocument {
            domain,
            relative_path,
            ap_path,
        } => {
            let root = resolve_memory_root(&session.shell)
                .await
                .unwrap_or_else(|| MEMORY_MOUNT_PATH.to_string());
            match read_memory_document(
                &session.shell,
                &root,
                &domain,
                &relative_path,
                ap_path.as_deref(),
            )
            .await
            {
                Ok(document) => {
                    let _ = updates.send(Update::Memory(MemoryUpdate::DocumentLoaded {
                        key,
                        document,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Memory(MemoryUpdate::DocumentFailed {
                        key,
                        message: format!("{err:#}"),
                    }));
                }
            }
        }
    }
}

fn resolve_hit_target(
    root: &str,
    forced_domain: Option<&str>,
    raw_id: &str,
    entries: &[MemoryEntry],
) -> (String, String, String) {
    let normalized = raw_id.trim_start_matches('/');
    if let Some(found) = entries.iter().find(|e| {
        e.relative_path == normalized
            || format!("{}/{}", e.domain, e.relative_path) == normalized
            || e.ap_path.trim_start_matches('/') == normalized
    }) {
        return (
            found.domain.clone(),
            found.relative_path.clone(),
            found.ap_path.clone(),
        );
    }
    if let Some(domain) = forced_domain {
        return (
            domain.to_string(),
            normalized.to_string(),
            join_ap(&join_ap(root, domain), normalized),
        );
    }
    if let Some((first, rest)) = normalized.split_once('/')
        && is_known_domain_dir(first)
    {
        return (
            first.to_string(),
            rest.to_string(),
            join_ap(&join_ap(root, first), rest),
        );
    }
    (
        "default".to_string(),
        normalized.to_string(),
        join_ap(root, normalized),
    )
}

fn join_ap(base: &str, child: &str) -> String {
    let base = base.trim_end_matches('/');
    let child = child.trim_start_matches('/');
    if base.is_empty() {
        format!("/{child}")
    } else if child.is_empty() {
        base.to_string()
    } else {
        format!("{base}/{child}")
    }
}

/// Tokenize text for BM25 ranking with ASCII words and CJK unigrams + bigrams.
pub(crate) fn tokenize_bm25_cjk(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut ascii_word = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if !buf.is_empty() {
            out.push(std::mem::take(buf));
        }
    };
    let flush_cjk = |run: &mut Vec<char>, out: &mut Vec<String>| {
        if run.is_empty() {
            return;
        }
        for &ch in run.iter() {
            out.push(ch.to_string());
        }
        for pair in run.windows(2) {
            let mut bigram = String::with_capacity(8);
            bigram.push(pair[0]);
            bigram.push(pair[1]);
            out.push(bigram);
        }
        run.clear();
    };

    for ch in text.chars() {
        if is_cjk(ch) {
            flush_ascii(&mut ascii_word, &mut tokens);
            cjk_run.push(ch);
        } else if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            flush_cjk(&mut cjk_run, &mut tokens);
            for low in ch.to_lowercase() {
                ascii_word.push(low);
            }
        } else {
            flush_ascii(&mut ascii_word, &mut tokens);
            flush_cjk(&mut cjk_run, &mut tokens);
        }
    }
    flush_ascii(&mut ascii_word, &mut tokens);
    flush_cjk(&mut cjk_run, &mut tokens);
    tokens
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// Pure-Rust Okapi BM25 + CJK fallback search over already-loaded `aP` documents.
pub(crate) fn bm25_cjk_search(docs: &[(MemoryEntry, String)], query: &str) -> Vec<MemorySearchHit> {
    let query_terms = tokenize_bm25_cjk(query);
    if query_terms.is_empty() || docs.is_empty() {
        return Vec::new();
    }
    let unique_query: Vec<String> = {
        let mut seen = BTreeSet::new();
        query_terms
            .into_iter()
            .filter(|t| seen.insert(t.clone()))
            .collect()
    };

    let mut tokenized = Vec::with_capacity(docs.len());
    let mut doc_freq: HashMap<String, usize> = HashMap::new();
    let mut total_len = 0usize;

    for (entry, content) in docs {
        let combined = format!("{} {} {}", entry.domain, entry.relative_path, content);
        let toks = tokenize_bm25_cjk(&combined);
        total_len += toks.len();
        let mut tf: HashMap<String, usize> = HashMap::new();
        for tok in &toks {
            *tf.entry(tok.clone()).or_insert(0) += 1;
        }
        for term in tf.keys() {
            *doc_freq.entry(term.clone()).or_insert(0) += 1;
        }
        tokenized.push((entry, content.as_str(), toks.len(), tf));
    }

    let n = docs.len() as f64;
    let avgdl = (total_len as f64 / n).max(1.0);
    let k1 = 1.5;
    let b = 0.75;

    let mut hits = Vec::new();
    for (entry, content, doc_len, tf) in tokenized {
        let mut score = 0.0;
        for term in &unique_query {
            let freq = tf.get(term).copied().unwrap_or(0) as f64;
            if freq <= 0.0 {
                continue;
            }
            let df = doc_freq.get(term).copied().unwrap_or(0) as f64;
            let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
            let norm = freq * (k1 + 1.0) / (freq + k1 * (1.0 - b + b * (doc_len as f64 / avgdl)));
            score += idf * norm;
        }
        if score > 0.0 {
            hits.push(MemorySearchHit {
                domain: entry.domain.clone(),
                relative_path: entry.relative_path.clone(),
                ap_path: entry.ap_path.clone(),
                score,
                snippet: build_snippet(content, query),
                recency: 1.0,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    hits
}

fn build_snippet(content: &str, query: &str) -> String {
    let lower_query = query.to_lowercase();
    let needle = lower_query.split_whitespace().next().unwrap_or("");
    for line in content.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !needle.is_empty() && trimmed.to_lowercase().contains(needle) {
            return trimmed.chars().take(160).collect();
        }
    }
    content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(160)
        .collect()
}
