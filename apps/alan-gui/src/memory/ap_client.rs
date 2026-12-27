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

#[derive(Debug, Deserialize)]
struct RevisionHistoryDto {
    #[serde(default)]
    entries: Vec<serde_json::Value>,
}

/// Computes the 24-hex-char revision directory key (`SHA-256(rel_path)[..12]`), matching
/// `crates/alan/src/cli/memory/revisions.rs::revision_target_key` byte-for-byte.
pub fn revision_target_key(rel_path: &str) -> String {
    let digest = sha256_bytes(rel_path.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in digest.iter().take(12) {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Read `<domain_root>/.revisions/<key>/history.json` over `aP` to obtain real revision count.
pub async fn read_revision_count(shell: &Shell, domain_root: &str, relative_path: &str) -> usize {
    let rel = relative_path.trim_start_matches('/');
    if rel.is_empty() {
        return 0;
    }
    let history_path = format!(
        "{}/.revisions/{}/history.json",
        domain_root.trim_end_matches('/'),
        revision_target_key(rel)
    );
    let Ok(bytes) = shell
        .read_range_bounded(&history_path, 0, None, MAX_SEARCH_JSON_BYTES, READ_TIMEOUT)
        .await
    else {
        return 0;
    };
    serde_json::from_slice::<RevisionHistoryDto>(&bytes)
        .map(|dto| dto.entries.len())
        .unwrap_or(0)
}

/// Discover the mounted memory root (`/mnt/mem` multi-domain projection preferred when populated;
/// falls back to single-domain `/memory` when `/mnt/mem` is absent or an empty placeholder).
pub async fn resolve_memory_root(shell: &Shell) -> Option<String> {
    let mut empty_mnt_mem = false;
    if let Ok(entries) = shell.ls(MEMORY_MOUNT_PATH).await {
        if entries.iter().any(|e| !e.trim().is_empty()) {
            return Some(MEMORY_MOUNT_PATH.to_string());
        }
        empty_mnt_mem = true;
    }
    if shell.ls(MEMORY_FALLBACK_MOUNT_PATH).await.is_ok() {
        return Some(MEMORY_FALLBACK_MOUNT_PATH.to_string());
    }
    empty_mnt_mem.then(|| MEMORY_MOUNT_PATH.to_string())
}

fn is_known_domain_dir(name: &str) -> bool {
    matches!(name, "default" | "personal" | "continuity")
        || name.starts_with("project:")
        || name.starts_with("app:")
}

fn is_virtual_memfs_dir(name: &str) -> bool {
    matches!(name, "recall" | "search" | ".history")
}

/// Walk memory files over `aP`, grouping domain subdirectories when present and assigning
/// `mount_domain` (e.g. `project:<key>` or `"default"`) to single-domain flat mounts (`/memory`).
pub async fn list_memory_entries(
    shell: &Shell,
    root: &str,
    mount_domain: &str,
) -> Result<(Vec<String>, Vec<MemoryEntry>)> {
    let flat_domain = {
        let trimmed = mount_domain.trim();
        if trimmed.is_empty() || trimmed == "all" {
            "default"
        } else {
            trimmed
        }
    };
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
                domains.insert(flat_domain.to_string());
                stack.push((flat_domain.to_string(), name, child_ap, 1));
            }
        } else {
            domains.insert(flat_domain.to_string());
            entries.push(MemoryEntry {
                domain: flat_domain.to_string(),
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
    mount_domain: &str,
    query: &str,
    entries: &[MemoryEntry],
) -> Vec<MemorySearchHit> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let sanitized_segment = trimmed.replace('/', " ");

    // 1. Try domain-scoped and root `alan-memfs` `/recall/<query>` endpoints over `aP`.
    let mut probe_roots: Vec<(Option<String>, String)> = Vec::new();
    let multi_domain_all = domain == "all";
    if multi_domain_all {
        let mut seen_domains = BTreeSet::new();
        for entry in entries {
            if seen_domains.insert(entry.domain.clone()) {
                probe_roots.push((
                    Some(entry.domain.clone()),
                    format!(
                        "{}/{}/recall/{sanitized_segment}",
                        root.trim_end_matches('/'),
                        entry.domain
                    ),
                ));
            }
        }
    } else {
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
            let (hit_domain, rel_path, ap_path) = resolve_hit_target(
                root,
                forced_domain.as_deref(),
                mount_domain,
                &hit.id,
                entries,
            );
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
        if !multi_domain_all && !by_key.is_empty() {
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
                let suffix = format!("/{}", relative_path.trim_start_matches('/'));
                let domain_root = ap_path.strip_suffix(&suffix).unwrap_or(root);
                let revisions = read_revision_count(shell, domain_root, relative_path).await;
                return Ok(MemoryDocument {
                    domain: domain.to_string(),
                    relative_path: relative_path.to_string(),
                    ap_path,
                    content,
                    bytes: len,
                    revisions,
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

/// Convert a withheld [`MemoryIntent`] into a matching failure update so UI loading flags unblock.
pub(crate) fn reject_intent(cmd: MemoryIntent, message: String) -> MemoryUpdate {
    match cmd.op {
        MemoryOp::Refresh { request_seq, .. } => MemoryUpdate::LoadFailed {
            key: cmd.key,
            request_seq,
            message,
        },
        MemoryOp::ReadDocument { request_seq, .. } => MemoryUpdate::DocumentFailed {
            key: cmd.key,
            request_seq,
            message,
        },
    }
}

/// Worker entrypoint handling `Intent::Memory` over a live `aP` session.
pub async fn handle_intent(
    session: &Session,
    cmd: MemoryIntent,
    updates: &mpsc::UnboundedSender<Update>,
) {
    if cmd.key != session.boot_id {
        let _ = updates.send(Update::Memory(reject_intent(
            cmd,
            "Attached Alan Host changed before Memory operation.".into(),
        )));
        return;
    }
    let key = cmd.key;
    match cmd.op {
        MemoryOp::Refresh {
            request_seq,
            domain,
            mount_domain,
            query,
        } => {
            let Some(root) = resolve_memory_root(&session.shell).await else {
                let _ = updates.send(Update::Memory(MemoryUpdate::LoadFailed {
                    key,
                    request_seq,
                    message: "No /mnt/mem or /memory mount found in this Host namespace.".into(),
                }));
                return;
            };
            match list_memory_entries(&session.shell, &root, &mount_domain).await {
                Ok((domains, entries)) => {
                    let hits = search_memory(
                        &session.shell,
                        &root,
                        &domain,
                        &mount_domain,
                        &query,
                        &entries,
                    )
                    .await;
                    let _ = updates.send(Update::Memory(MemoryUpdate::Loaded {
                        key,
                        request_seq,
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
                        request_seq,
                        message: format!("{err:#}"),
                    }));
                }
            }
        }
        MemoryOp::ReadDocument {
            request_seq,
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
                        request_seq,
                        document,
                    }));
                }
                Err(err) => {
                    let _ = updates.send(Update::Memory(MemoryUpdate::DocumentFailed {
                        key,
                        request_seq,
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
    mount_domain: &str,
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
    let fallback_domain = {
        let trimmed = mount_domain.trim();
        if trimmed.is_empty() || trimmed == "all" {
            "default"
        } else {
            trimmed
        }
    };
    (
        fallback_domain.to_string(),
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
