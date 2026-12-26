//! Shared `aP` [`alan_ap::FileServer`] helpers deduplicated across `browserfs`,
//! `desktopfs`, `githubfs`, and `gdrivefs`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use alan_ap::{ErrorCode, FileKind, Offset};

/// Append or overwrite `data` at `offset` inside a commit-on-clunk write buffer,
/// failing closed on overflow or exceeding `max_bytes`.
pub(crate) fn buffer_write(
    write_buf: &mut Vec<u8>,
    wrote: &mut bool,
    write_failed: &mut bool,
    offset: Offset,
    data: &[u8],
    max_bytes: usize,
) -> Result<u32, ErrorCode> {
    if *write_failed {
        return Err(ErrorCode::BadRequest);
    }
    let Ok(start) = usize::try_from(offset) else {
        *write_failed = true;
        return Err(ErrorCode::BadRequest);
    };
    let Some(end) = start.checked_add(data.len()).filter(|e| *e <= max_bytes) else {
        *write_failed = true;
        return Err(ErrorCode::BadRequest);
    };
    if write_buf.len() < end {
        write_buf.resize(end, 0);
    }
    write_buf[start..end].copy_from_slice(data);
    *wrote = true;
    Ok(data.len() as u32)
}

/// Parse a single-line UTF-8 control command written to a `ctl` file.
pub(crate) fn parse_single_line_ctl(bytes: &[u8]) -> Result<String, ErrorCode> {
    let text = std::str::from_utf8(bytes).map_err(|_| ErrorCode::BadRequest)?;
    if text.contains('\0') {
        return Err(ErrorCode::BadRequest);
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(ErrorCode::BadRequest);
    }
    Ok(trimmed.to_string())
}

/// Join directory or list entries with newline separators into UTF-8 bytes.
pub(crate) fn join_lines(lines: impl IntoIterator<Item = String>) -> Vec<u8> {
    lines
        .into_iter()
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}

/// Serialize `value` as pretty-printed JSON terminated by a trailing newline.
pub(crate) fn encode_pretty_json<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, ErrorCode> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| ErrorCode::Io)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Return the bounded `[offset, offset + count)` slice of `bytes` for an `aP` `read`.
pub(crate) fn slice_bytes(bytes: &[u8], offset: Offset, count: u32) -> Vec<u8> {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start.saturating_add(count as usize).min(bytes.len());
    bytes[start..end].to_vec()
}

/// Compute a deterministic `(FileKind, qid.path)` identity pair for a virtual node.
pub(crate) fn node_identity<N: Hash>(kind: FileKind, node: &N) -> (FileKind, u64) {
    let mut hasher = DefaultHasher::new();
    node.hash(&mut hasher);
    (kind, hasher.finish())
}
