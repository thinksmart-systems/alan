//! Host-side read-only `aP` namespace operations (`stat`, `list`, `read`, `glob`, `grep`)
//! invoked by the `codemode` broker on behalf of a confined worker subprocess.
//!
//! Every operation executes strictly over `NamespaceFs`, rejects writes and
//! `FileKind::{Stream, Clone}` fail-closed, enforces cumulative byte budgets,
//! and records every opened/listed/read/matched canonical path in `ToolContext`
//! BEFORE returning data to the worker.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use alan_agent_engine::tools::alan_ap::{ErrorCode, FileKind};
use regex::RegexBuilder;
use serde_json::{Value, json};

use crate::exploration_gitignore::{compile_glob_regex, normalize_slashes};
use crate::exploration_tools::is_binary_file;
use crate::namespace_fs::{
    MAX_NAMESPACE_WALK_DEPTH, MAX_NAMESPACE_WALK_ENTRIES, NamespaceReadBudgetExceeded,
    NamespaceReadSliceError, file_kind_label, resolve_namespace_path,
};

use super::broker::BrokerShared;
use super::limits::CodemodeErrorCode;
use super::protocol::{NsOp, ProtocolError};

const DEFAULT_GLOB_MAX_RESULTS: usize = 500;
const HARD_GLOB_MAX_RESULTS: usize = 5_000;
const DEFAULT_GREP_MAX_MATCHES: usize = 200;
const HARD_GREP_MAX_MATCHES: usize = 2_000;
const MAX_REGEX_COMPILED_BYTES: usize = 4 * 1024 * 1024;

pub(super) async fn execute_ns_op(
    shared: &BrokerShared,
    op: NsOp,
    args: Value,
) -> std::result::Result<Value, ProtocolError> {
    match op {
        NsOp::Stat => handle_stat(shared, &args).await,
        NsOp::List => handle_list(shared, &args).await,
        NsOp::Read => handle_read(shared, &args).await,
        NsOp::Glob => handle_glob(shared, &args).await,
        NsOp::Grep => handle_grep(shared, &args).await,
    }
}

fn resolve_broker_path(
    initial_cwd: &str,
    raw: Option<&str>,
) -> std::result::Result<String, ProtocolError> {
    resolve_namespace_path(Path::new(initial_cwd), raw).map_err(|err| ProtocolError {
        error_code: CodemodeErrorCode::PathDenied,
        message: err.to_string(),
    })
}

fn protocol_error_from_ap(path: &str, code: ErrorCode) -> ProtocolError {
    let label = match code {
        ErrorCode::NotFound => "NotFound",
        ErrorCode::NoAccess => "NoAccess",
        ErrorCode::SecretRedacted => "SecretRedacted",
        ErrorCode::NotDirectory => "NotDirectory",
        ErrorCode::IsDirectory => "IsDirectory",
        ErrorCode::RateLimited => "RateLimited",
        ErrorCode::BadRequest => "BadRequest",
        ErrorCode::Unsupported => "Unsupported",
        ErrorCode::Io => "Io",
    };
    ProtocolError {
        error_code: CodemodeErrorCode::PathDenied,
        message: format!("{label}: '{path}' ({code})"),
    }
}

fn protocol_error_from_special_kind(path: &str, kind: FileKind) -> ProtocolError {
    let kind_label = file_kind_label(kind);
    ProtocolError {
        error_code: CodemodeErrorCode::PathDenied,
        message: format!(
            "cannot open '{path}': {kind_label} nodes are not readable as regular files"
        ),
    }
}

fn walk_error_to_protocol(err: anyhow::Error) -> ProtocolError {
    if let Some(exceeded) = err.downcast_ref::<NamespaceReadBudgetExceeded>() {
        return ProtocolError {
            error_code: CodemodeErrorCode::ReadLimit,
            message: exceeded.to_string(),
        };
    }
    ProtocolError {
        error_code: CodemodeErrorCode::PathDenied,
        message: err.to_string(),
    }
}

fn try_charge_read_bytes(counter: &AtomicUsize, delta: usize, limit: usize) -> bool {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
            current.checked_add(delta).filter(|&next| next <= limit)
        })
        .is_ok()
}

async fn handle_stat(
    shared: &BrokerShared,
    args: &Value,
) -> std::result::Result<Value, ProtocolError> {
    let path_arg = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: "stat requires a string `path`".to_string(),
        })?;
    let canonical = resolve_broker_path(&shared.initial_cwd, Some(path_arg))?;
    let stat = shared
        .ns
        .stat_code(&canonical)
        .await
        .map_err(|code| protocol_error_from_ap(&canonical, code))?;

    shared.ctx.record_observed_read_path(&canonical);
    Ok(json!({
        "path": canonical,
        "kind": file_kind_label(stat.qid.kind),
        "size": stat.length,
        "writable": stat.writable,
        "executable": stat.executable,
    }))
}

async fn handle_list(
    shared: &BrokerShared,
    args: &Value,
) -> std::result::Result<Value, ProtocolError> {
    let raw_path = match args.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => {
            return Err(ProtocolError {
                error_code: CodemodeErrorCode::InvalidArgs,
                message: "list `path` must be a string".to_string(),
            });
        }
    };
    let canonical = resolve_broker_path(&shared.initial_cwd, raw_path)?;
    let (entries, _truncated) = shared
        .ns
        .list_dir_entries_code(&canonical)
        .await
        .map_err(|code| protocol_error_from_ap(&canonical, code))?;

    shared.ctx.record_observed_read_path(&canonical);
    let items: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            json!({
                "name": entry.name,
                "kind": entry.kind,
                "size": entry.size,
            })
        })
        .collect();
    Ok(Value::Array(items))
}

async fn handle_read(
    shared: &BrokerShared,
    args: &Value,
) -> std::result::Result<Value, ProtocolError> {
    let path_arg = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: "read requires a string `path`".to_string(),
        })?;
    let opts = args.get("opts");
    let offset = parse_optional_u64(opts, "offset")?.unwrap_or(0);
    let requested_max_bytes = parse_optional_usize(opts, "maxBytes")?;
    let canonical = resolve_broker_path(&shared.initial_cwd, Some(path_arg))?;

    let used = shared.bytes_read.load(Ordering::SeqCst);
    let remaining_total = shared.limits.max_total_read_bytes.saturating_sub(used);
    if remaining_total == 0 && requested_max_bytes != Some(0) {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::ReadLimit,
            message: format!(
                "cumulative read limit ({} bytes) exceeded",
                shared.limits.max_total_read_bytes
            ),
        });
    }

    let (read_cap, reject_if_exceeds) = match requested_max_bytes {
        Some(req) => {
            let clamped = req.min(shared.limits.max_per_file_bytes);
            let cap = clamped.min(remaining_total);
            let reject = clamped > remaining_total;
            (cap, reject)
        }
        None => (shared.limits.max_per_file_bytes.min(remaining_total), true),
    };

    let bytes = shared
        .ns
        .read_file_slice(&canonical, offset, read_cap, reject_if_exceeds)
        .await
        .map_err(|err| match err {
            NamespaceReadSliceError::Protocol(code) => protocol_error_from_ap(&canonical, code),
            NamespaceReadSliceError::SpecialFile(kind) => {
                protocol_error_from_special_kind(&canonical, kind)
            }
            NamespaceReadSliceError::TooLarge { limit } => ProtocolError {
                error_code: CodemodeErrorCode::ReadLimit,
                message: format!("read of '{canonical}' exceeded {limit} byte read limit"),
            },
        })?;

    // Record taint immediately once bytes have been read from the file.
    shared.ctx.record_observed_read_path(&canonical);

    if !try_charge_read_bytes(
        &shared.bytes_read,
        bytes.len(),
        shared.limits.max_total_read_bytes,
    ) {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::ReadLimit,
            message: format!(
                "cumulative read limit ({} bytes) exceeded",
                shared.limits.max_total_read_bytes
            ),
        });
    }

    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => {
            let raw = err.into_bytes();
            if (requested_max_bytes.is_some() || offset > 0) && !raw.contains(&0) {
                String::from_utf8_lossy(&raw).into_owned()
            } else {
                return Err(ProtocolError {
                    error_code: CodemodeErrorCode::PathDenied,
                    message: format!("file '{canonical}' is not valid UTF-8"),
                });
            }
        }
    };

    Ok(Value::String(text))
}

async fn handle_glob(
    shared: &BrokerShared,
    args: &Value,
) -> std::result::Result<Value, ProtocolError> {
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: "glob requires a non-empty string `pattern`".to_string(),
        })?;
    if Path::new(pattern).is_absolute() {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: "glob `pattern` must be relative to the base directory".to_string(),
        });
    }
    let glob_re = compile_glob_regex(pattern).map_err(|err| ProtocolError {
        error_code: CodemodeErrorCode::InvalidArgs,
        message: err.to_string(),
    })?;

    let opts = args.get("opts");
    let raw_path = parse_optional_str(opts, "path")?;
    let include_hidden = parse_optional_bool(opts, "includeHidden")?
        .unwrap_or_else(|| pattern.starts_with('.') || pattern.contains("/."));
    let max_results = parse_optional_usize(opts, "maxResults")?
        .unwrap_or(DEFAULT_GLOB_MAX_RESULTS)
        .clamp(1, HARD_GLOB_MAX_RESULTS);

    let base_path = resolve_broker_path(&shared.initial_cwd, raw_path)?;
    let stat = shared
        .ns
        .stat_code(&base_path)
        .await
        .map_err(|code| protocol_error_from_ap(&base_path, code))?;
    if matches!(stat.qid.kind, FileKind::Stream | FileKind::Clone) {
        return Err(protocol_error_from_special_kind(&base_path, stat.qid.kind));
    }

    shared.ctx.record_observed_read_path(&base_path);

    let mut found = Vec::new();
    if stat.qid.kind == FileKind::Dir {
        let (files, _truncated) = shared
            .ns
            .walk_files(
                &base_path,
                include_hidden,
                true,
                &[],
                MAX_NAMESPACE_WALK_DEPTH,
                MAX_NAMESPACE_WALK_ENTRIES,
            )
            .await
            .map_err(walk_error_to_protocol)?;
        let base = Path::new(&base_path);
        for file in files {
            let rel = Path::new(&file.path)
                .strip_prefix(base)
                .unwrap_or(Path::new(&file.path));
            if glob_re.is_match(&normalize_slashes(rel)) {
                found.push(file.path);
            }
        }
    }

    found.sort();
    found.truncate(max_results);
    for matched_path in &found {
        shared.ctx.record_observed_read_path(matched_path);
    }

    Ok(Value::Array(found.into_iter().map(Value::String).collect()))
}

async fn handle_grep(
    shared: &BrokerShared,
    args: &Value,
) -> std::result::Result<Value, ProtocolError> {
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: "grep requires a non-empty string `pattern`".to_string(),
        })?;
    let regex = RegexBuilder::new(pattern)
        .size_limit(MAX_REGEX_COMPILED_BYTES)
        .build()
        .map_err(|err| ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: format!("invalid regex pattern: {err}"),
        })?;

    let opts = args.get("opts");
    let raw_path = parse_optional_str(opts, "path")?;
    let glob_filter = match parse_optional_str(opts, "glob")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some((
            compile_glob_regex(raw).map_err(|err| ProtocolError {
                error_code: CodemodeErrorCode::InvalidArgs,
                message: err.to_string(),
            })?,
            raw.contains('/'),
        )),
        None => None,
    };
    let max_matches = parse_optional_usize(opts, "maxMatches")?
        .unwrap_or(DEFAULT_GREP_MAX_MATCHES)
        .clamp(1, HARD_GREP_MAX_MATCHES);

    let root = resolve_broker_path(&shared.initial_cwd, raw_path)?;
    let stat = shared
        .ns
        .stat_code(&root)
        .await
        .map_err(|code| protocol_error_from_ap(&root, code))?;
    if matches!(stat.qid.kind, FileKind::Stream | FileKind::Clone) {
        return Err(protocol_error_from_special_kind(&root, stat.qid.kind));
    }

    shared.ctx.record_observed_read_path(&root);

    let mut matches = Vec::new();
    let root_path = Path::new(&root);

    match stat.qid.kind {
        FileKind::File => {
            if grep_file_matches_glob(root_path, root_path, glob_filter.as_ref()) {
                grep_single_file(shared, &root, &regex, max_matches, &mut matches).await?;
            }
        }
        FileKind::Dir => {
            let (files, _truncated) = shared
                .ns
                .walk_files(
                    &root,
                    false,
                    true,
                    &["/agent"],
                    MAX_NAMESPACE_WALK_DEPTH,
                    MAX_NAMESPACE_WALK_ENTRIES,
                )
                .await
                .map_err(walk_error_to_protocol)?;

            for file in files {
                if matches.len() >= max_matches {
                    break;
                }
                let file_path = Path::new(&file.path);
                if is_binary_file(file_path)
                    || file.size > shared.limits.max_per_file_bytes as u64
                    || !grep_file_matches_glob(root_path, file_path, glob_filter.as_ref())
                {
                    continue;
                }
                grep_single_file(shared, &file.path, &regex, max_matches, &mut matches).await?;
            }
        }
        FileKind::Stream | FileKind::Clone => {}
    }

    Ok(Value::Array(matches))
}

async fn grep_single_file(
    shared: &BrokerShared,
    path: &str,
    regex: &regex::Regex,
    max_matches: usize,
    matches: &mut Vec<Value>,
) -> std::result::Result<(), ProtocolError> {
    let used = shared.bytes_read.load(Ordering::SeqCst);
    let remaining_total = shared.limits.max_total_read_bytes.saturating_sub(used);
    if remaining_total == 0 {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::ReadLimit,
            message: format!(
                "cumulative read limit ({} bytes) exceeded",
                shared.limits.max_total_read_bytes
            ),
        });
    }
    let cap = shared.limits.max_per_file_bytes.min(remaining_total);
    let bytes = match shared.ns.read_file_slice(path, 0, cap, true).await {
        Ok(bytes) => bytes,
        Err(NamespaceReadSliceError::TooLarge { limit }) => {
            return Err(ProtocolError {
                error_code: CodemodeErrorCode::ReadLimit,
                message: format!("grep read of '{path}' exceeded {limit} byte read limit"),
            });
        }
        Err(NamespaceReadSliceError::Protocol(_) | NamespaceReadSliceError::SpecialFile(_)) => {
            return Ok(());
        }
    };

    shared.ctx.record_observed_read_path(path);
    if !try_charge_read_bytes(
        &shared.bytes_read,
        bytes.len(),
        shared.limits.max_total_read_bytes,
    ) {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::ReadLimit,
            message: format!(
                "cumulative read limit ({} bytes) exceeded",
                shared.limits.max_total_read_bytes
            ),
        });
    }

    if bytes.contains(&0) {
        return Ok(());
    }
    let Ok(content) = String::from_utf8(bytes) else {
        return Ok(());
    };

    for (idx, line) in content.lines().enumerate() {
        if matches.len() >= max_matches {
            break;
        }
        if regex.is_match(line) {
            matches.push(json!({
                "path": path,
                "line": idx + 1,
                "text": line,
            }));
        }
    }
    Ok(())
}

fn grep_file_matches_glob(
    root: &Path,
    path: &Path,
    glob_filter: Option<&(regex::Regex, bool)>,
) -> bool {
    let Some((glob_re, match_full_rel)) = glob_filter else {
        return true;
    };
    let candidate = if *match_full_rel {
        let rel = path.strip_prefix(root).unwrap_or(path);
        normalize_slashes(rel)
    } else {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string()
    };
    glob_re.is_match(&candidate)
}

fn parse_optional_str<'a>(
    opts: Option<&'a Value>,
    key: &str,
) -> std::result::Result<Option<&'a str>, ProtocolError> {
    match opts.and_then(|o| o.get(key)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: format!("option `{key}` must be a string"),
        }),
    }
}

fn parse_optional_bool(
    opts: Option<&Value>,
    key: &str,
) -> std::result::Result<Option<bool>, ProtocolError> {
    match opts.and_then(|o| o.get(key)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: format!("option `{key}` must be a boolean"),
        }),
    }
}

fn parse_optional_u64(
    opts: Option<&Value>,
    key: &str,
) -> std::result::Result<Option<u64>, ProtocolError> {
    match opts.and_then(|o| o.get(key)) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: format!("option `{key}` must be a non-negative integer"),
        }),
    }
}

fn parse_optional_usize(
    opts: Option<&Value>,
    key: &str,
) -> std::result::Result<Option<usize>, ProtocolError> {
    parse_optional_u64(opts, key)?
        .map(|n| {
            usize::try_from(n).map_err(|_| ProtocolError {
                error_code: CodemodeErrorCode::InvalidArgs,
                message: format!("option `{key}` exceeds platform integer range"),
            })
        })
        .transpose()
}
