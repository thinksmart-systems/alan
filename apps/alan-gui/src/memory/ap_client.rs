//! Read mounted Memory documents and ranked recall results over aP.

use std::collections::BTreeSet;
use std::time::Duration;

use alan_ap::{ErrorCode, FileKind};
use alan_shell::Shell;
use anyhow::{Result, anyhow, ensure};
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
const MAX_HISTORY_JSON_BYTES: u64 = 256 * 1024;
const MAX_FILES_WALKED: usize = 512;
const MAX_WALK_DEPTH: usize = 5;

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
        .read_range_bounded(&history_path, 0, None, MAX_HISTORY_JSON_BYTES, READ_TIMEOUT)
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
    let placeholder = match shell.ls(MEMORY_MOUNT_PATH).await {
        Ok(entries) if !entries.is_empty() => return Some(MEMORY_MOUNT_PATH.to_string()),
        Ok(_) => true,
        Err(ErrorCode::NotFound) => false,
        Err(_) => return None,
    };
    if shell
        .stat(MEMORY_FALLBACK_MOUNT_PATH)
        .await
        .is_ok_and(|s| s.qid.kind == FileKind::Dir)
    {
        return Some(MEMORY_FALLBACK_MOUNT_PATH.to_string());
    }
    placeholder.then(|| MEMORY_MOUNT_PATH.to_string())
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

/// Read exactly one query file. Empty arrays and server ordering are authoritative.
pub async fn search_memory(
    shell: &Shell,
    root: &str,
    domain: &str,
    query: &str,
) -> Result<Vec<MemorySearchHit>> {
    let query = alan_agent_protocol::memory_recall_query(query).map_err(anyhow::Error::msg)?;
    let base = if root == MEMORY_MOUNT_PATH && domain != "all" {
        ensure!(
            is_known_domain_dir(domain) && !domain.contains('/'),
            "invalid Memory domain"
        );
        join_ap(root, domain)
    } else {
        root.to_owned()
    };
    let bytes = shell
        .read_range_bounded(
            &format!("{base}/recall/{query}"),
            0,
            None,
            MemorySearchHit::MAX_BYTES,
            READ_TIMEOUT,
        )
        .await
        .map_err(|code| anyhow!("Memory Store recall unavailable: {code}"))?;
    let hits = MemorySearchHit::decode(&bytes).map_err(anyhow::Error::msg)?;
    for hit in &hits {
        ensure!(
            is_known_domain_dir(&hit.domain) && (domain == "all" || hit.domain == domain),
            "unexpected Memory domain in recall response"
        );
        if root == MEMORY_FALLBACK_MOUNT_PATH {
            ensure!(
                hits.first().is_some_and(|first| first.domain == hit.domain),
                "multiple domains returned by a single Memory Store"
            );
        }
    }
    Ok(hits)
}

/// Resolve the exact document selected in either mounted view.
pub(super) fn document_path(root: &str, domain: &str, relative_path: &str) -> String {
    if root == MEMORY_MOUNT_PATH {
        join_ap(&join_ap(root, domain), relative_path)
    } else {
        join_ap(root, relative_path)
    }
}

/// Read a single memory document over `aP`.
pub async fn read_memory_document(
    shell: &Shell,
    root: &str,
    domain: &str,
    relative_path: &str,
    explicit_ap_path: Option<&str>,
) -> Result<MemoryDocument> {
    let ap_path = explicit_ap_path
        .map(str::to_owned)
        .unwrap_or_else(|| document_path(root, domain, relative_path));
    let bytes = shell
        .read_range_bounded(&ap_path, 0, None, MAX_DOC_BYTES, READ_TIMEOUT)
        .await
        .map_err(|e| anyhow!("cannot read {domain}/{relative_path} over aP: {e}"))?;
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let wiki_links = extract_wiki_slugs(&content);
    let suffix = format!("/{}", relative_path.trim_start_matches('/'));
    let domain_root = ap_path.strip_suffix(&suffix).unwrap_or(root);
    let revisions = read_revision_count(shell, domain_root, relative_path).await;
    Ok(MemoryDocument {
        domain: domain.to_string(),
        relative_path: relative_path.to_string(),
        ap_path,
        content,
        bytes: bytes.len() as u64,
        revisions,
        wiki_links,
    })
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
            let loaded = if query.is_empty() {
                list_memory_entries(&session.shell, &root, &mount_domain)
                    .await
                    .map(|(domains, entries)| (domains, entries, Vec::new()))
            } else {
                search_memory(&session.shell, &root, &domain, &query)
                    .await
                    .map(|hits| (Vec::new(), Vec::new(), hits))
            };
            match loaded {
                Ok((domains, entries, hits)) => {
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
