//! External client integration setup (`alan-external-control` skill, Codex MCP,
//! and Antigravity MCP). Pure logic + crash-safe atomic file IO with zero extra
//! dependencies.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

/// Raw canonical `alan-external-control` skill bundled into Alan.app at compile time.
const CANONICAL_SKILL_MD_RAW: &str =
    include_str!("../../../.agents/skills/alan-external-control/SKILL.md");

/// Companion orchestration templates referenced by `SKILL.md`.
pub(crate) const CANONICAL_ORCHESTRATION_TEMPLATES_MD: &str = include_str!(
    "../../../.agents/skills/alan-external-control/references/orchestration-templates.md"
);

/// Companion Python RPC client referenced by `SKILL.md`.
pub(crate) const CANONICAL_ALAN_RPC_CLIENT_PY: &str =
    include_str!("../../../scripts/external-control/alan_rpc_client.py");

/// Default bundled CLI path when Alan.app is installed in `/Applications`.
pub(crate) const BUNDLED_APP_ALAN_BIN: &str = "/Applications/Alan.app/Contents/Resources/bin/alan";

const SKILL_REL_PATH: &str = ".agents/skills/alan-external-control/SKILL.md";
const SKILL_TEMPLATES_SUBPATH: &str = "references/orchestration-templates.md";
const SKILL_RPC_CLIENT_SUBPATH: &str = "scripts/alan_rpc_client.py";
const REPO_RPC_CLIENT_LINK: &str = "../../../scripts/external-control/alan_rpc_client.py";
const INSTALLED_RPC_CLIENT_LINK: &str = "./scripts/alan_rpc_client.py";

const CODEX_CONFIG_REL_PATH: &str = ".codex/config.toml";
const ANTIGRAVITY_CONFIG_REL_PATHS: [&str; 2] = [
    ".gemini/config/mcp_config.json",
    ".gemini/antigravity/mcp_config.json",
];

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Installation status of `~/.agents/skills/alan-external-control/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkillStatus {
    Installed,
    Outdated,
    NotInstalled,
}

/// Configuration status of `[mcp_servers.alan]` in `~/.codex/config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CodexMcpStatus {
    Configured,
    Outdated { current_command: Option<String> },
    NotConfigured,
}

/// Detection status of `alan` MCP server in known local Antigravity config files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AntigravityMcpStatus {
    Configured {
        path: PathBuf,
        server_name: String,
    },
    Outdated {
        path: PathBuf,
        server_name: String,
        current_command: Option<String>,
    },
    NotConfigured {
        path: Option<PathBuf>,
    },
}

/// Returns the installed `SKILL.md` content with its RPC client link rewritten
/// to `./scripts/alan_rpc_client.py` so every relative link resolves inside
/// `~/.agents/skills/alan-external-control/`.
pub(crate) fn installed_skill_md() -> String {
    CANONICAL_SKILL_MD_RAW.replace(REPO_RPC_CLIENT_LINK, INSTALLED_RPC_CLIENT_LINK)
}

/// Resolves the `alan` binary path for external MCP configs, preferring a bundled
/// `Alan.app/Contents/Resources/bin/alan` (current bundle or `/Applications/Alan.app`),
/// then falling back to [`crate::host_runner::resolve_alan_bin`].
pub(crate) fn resolve_mcp_alan_bin() -> (PathBuf, bool) {
    resolve_mcp_alan_bin_with(
        Path::new(BUNDLED_APP_ALAN_BIN),
        crate::host_runner::resolve_alan_bin(),
    )
}

fn resolve_mcp_alan_bin_with(bundled_app_bin: &Path, fallback: Option<PathBuf>) -> (PathBuf, bool) {
    if let Some(ref bin) = fallback
        && bin.ends_with("Contents/Resources/bin/alan")
    {
        return (bin.clone(), true);
    }
    if fs::metadata(bundled_app_bin).is_ok_and(|m| m.is_file()) {
        return (bundled_app_bin.to_path_buf(), true);
    }
    if let Some(bin) = fallback {
        return (bin, true);
    }
    (PathBuf::from("alan"), false)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Returns `~/.agents/skills/alan-external-control/SKILL.md`.
pub(crate) fn default_skill_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(SKILL_REL_PATH))
}

/// Returns `~/.codex/config.toml`.
pub(crate) fn default_codex_config_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(CODEX_CONFIG_REL_PATH))
}

/// Returns known local Antigravity MCP config file locations.
pub(crate) fn default_antigravity_config_candidates() -> Vec<PathBuf> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    ANTIGRAVITY_CONFIG_REL_PATHS
        .iter()
        .map(|rel| home.join(rel))
        .collect()
}

/// Writes `content` to `target` atomically (create parent dirs, write unique temp file,
/// `sync_all()`, then `fs::rename`).
pub(crate) fn atomic_write_file(target: &Path, content: &[u8]) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("target path has no parent directory: {}", target.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("create parent directory {}", parent.display()))?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

    let existing_perms = fs::metadata(target).ok().map(|m| m.permissions());

    let write_result = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp)
            .with_context(|| format!("create temporary file {}", tmp.display()))?;
        file.write_all(content)
            .with_context(|| format!("write temporary file {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temporary file {}", tmp.display()))?;
        drop(file);
        if let Some(perms) = existing_perms {
            fs::set_permissions(&tmp, perms)
                .with_context(|| format!("preserve permissions on {}", tmp.display()))?;
        }
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| {
            format!(
                "atomically rename {} to {}",
                tmp.display(),
                target.display()
            )
        });
    }
    Ok(())
}

/// Checks whether `SKILL.md` and its companion resources (`references/orchestration-templates.md`,
/// `scripts/alan_rpc_client.py`) are installed and match the bundled versions.
pub(crate) fn inspect_skill(skill_md_path: &Path) -> SkillStatus {
    let Ok(existing_skill) = fs::read_to_string(skill_md_path) else {
        return SkillStatus::NotInstalled;
    };
    let Some(skill_dir) = skill_md_path.parent() else {
        return SkillStatus::Outdated;
    };
    let expected_skill = installed_skill_md();
    let templates_ok = fs::read_to_string(skill_dir.join(SKILL_TEMPLATES_SUBPATH))
        .is_ok_and(|s| s == CANONICAL_ORCHESTRATION_TEMPLATES_MD);
    let rpc_client_ok = fs::read_to_string(skill_dir.join(SKILL_RPC_CLIENT_SUBPATH))
        .is_ok_and(|s| s == CANONICAL_ALAN_RPC_CLIENT_PY);

    if existing_skill == expected_skill && templates_ok && rpc_client_ok {
        SkillStatus::Installed
    } else {
        SkillStatus::Outdated
    }
}

/// Atomically installs or updates `alan-external-control/SKILL.md` and its
/// bundled companion resources (`references/orchestration-templates.md` and
/// `scripts/alan_rpc_client.py`).
pub(crate) fn install_skill(skill_md_path: &Path) -> Result<()> {
    let skill_dir = skill_md_path.parent().ok_or_else(|| {
        anyhow!(
            "skill path has no parent directory: {}",
            skill_md_path.display()
        )
    })?;
    atomic_write_file(
        &skill_dir.join(SKILL_TEMPLATES_SUBPATH),
        CANONICAL_ORCHESTRATION_TEMPLATES_MD.as_bytes(),
    )?;
    atomic_write_file(
        &skill_dir.join(SKILL_RPC_CLIENT_SUBPATH),
        CANONICAL_ALAN_RPC_CLIENT_PY.as_bytes(),
    )?;
    let skill_content = installed_skill_md();
    atomic_write_file(skill_md_path, skill_content.as_bytes())
}

/// Escapes a string value for a double-quoted TOML basic string.
fn toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Renders the canonical `[mcp_servers.alan]` TOML snippet for Codex.
pub(crate) fn format_codex_toml_snippet(alan_bin: &Path) -> String {
    let cmd = toml_basic_string(&alan_bin.display().to_string());
    format!("[mcp_servers.alan]\ncommand = {cmd}\nargs = [\"mcp-serve\"]")
}

/// Inspects a Codex `config.toml` file on disk.
pub(crate) fn inspect_codex_config(path: &Path, expected_bin: &Path) -> CodexMcpStatus {
    match fs::read_to_string(path) {
        Ok(content) => inspect_codex_toml(&content, expected_bin),
        Err(_) => CodexMcpStatus::NotConfigured,
    }
}

/// Inspects Codex `config.toml` text for `[mcp_servers.alan]`.
pub(crate) fn inspect_codex_toml(content: &str, expected_bin: &Path) -> CodexMcpStatus {
    let lines: Vec<&str> = content.lines().collect();
    let Some((start, end)) = find_codex_alan_section(&lines) else {
        return CodexMcpStatus::NotConfigured;
    };

    let mut command = None;
    let mut args = None;
    let mut idx = start + 1;
    while idx < end {
        if let Some((key, value)) = parse_toml_kv(lines[idx]) {
            if key == "command" {
                command = parse_toml_string(value);
            } else if key == "args" {
                if value.trim_start().starts_with('[') {
                    if let Ok((end_idx, combined)) = scan_toml_array_span(&lines, idx, end, value) {
                        args = parse_toml_string_array(&combined);
                        idx = end_idx + 1;
                        continue;
                    }
                    args = None;
                } else {
                    args = parse_toml_string_array(value);
                }
            }
        }
        idx += 1;
    }

    let expected = expected_bin.display().to_string();
    let args_ok = args
        .as_deref()
        .is_some_and(|items| items.len() == 1 && items[0] == "mcp-serve");
    if command.as_deref() == Some(expected.as_str()) && args_ok {
        CodexMcpStatus::Configured
    } else {
        CodexMcpStatus::Outdated {
            current_command: command,
        }
    }
}

/// Adds or updates `[mcp_servers.alan]` in Codex `config.toml` while preserving
/// all other sections, comments, blank lines, and extra keys.
///
/// Replaces full multiline `args = [...]` value spans and fails closed if an
/// existing `command` or `args` value uses unclosed or unsupported multiline
/// syntax so `config.toml` is never silently corrupted.
pub(crate) fn upsert_codex_toml(existing: &str, alan_bin: &Path) -> Result<String> {
    let command_line = format!(
        "command = {}",
        toml_basic_string(&alan_bin.display().to_string())
    );
    let args_line = "args = [\"mcp-serve\"]".to_string();

    let had_trailing_newline = existing.ends_with('\n');
    let lines: Vec<&str> = existing.lines().collect();

    if let Some((start, end)) = find_codex_alan_section(&lines) {
        let mut out: Vec<String> = Vec::with_capacity(lines.len() + 2);
        for line in &lines[..=start] {
            out.push((*line).to_string());
        }

        let mut saw_command = false;
        let mut saw_args = false;
        let mut section_body: Vec<String> = Vec::with_capacity(end - start);
        let mut idx = start + 1;
        while idx < end {
            let line = lines[idx];
            if let Some((key, value)) = parse_toml_kv(line) {
                if key == "command" {
                    if value.starts_with("\"\"\"") || value.starts_with("'''") {
                        bail!(
                            "unsupported multiline TOML string for `command` in [mcp_servers.alan]"
                        );
                    }
                    if !saw_command {
                        section_body.push(command_line.clone());
                        saw_command = true;
                    }
                    idx += 1;
                    continue;
                }
                if key == "args" {
                    let end_idx = if value.trim_start().starts_with('[') {
                        let (span_end, _) = scan_toml_array_span(&lines, idx, end, value)?;
                        span_end
                    } else {
                        bail!("unsupported non-array TOML value for `args` in [mcp_servers.alan]");
                    };
                    if !saw_args {
                        section_body.push(args_line.clone());
                        saw_args = true;
                    }
                    idx = end_idx + 1;
                    continue;
                }
            }
            section_body.push(line.to_string());
            idx += 1;
        }

        // Insert missing keys before trailing blank lines of the section so
        // inter-section spacing stays intact.
        let mut insert_at = section_body.len();
        while insert_at > 0 && section_body[insert_at - 1].trim().is_empty() {
            insert_at -= 1;
        }
        let mut missing = Vec::new();
        if !saw_command {
            missing.push(command_line);
        }
        if !saw_args {
            missing.push(args_line);
        }
        if !missing.is_empty() {
            section_body.splice(insert_at..insert_at, missing);
        }

        out.extend(section_body);
        for line in &lines[end..] {
            out.push((*line).to_string());
        }

        let mut rendered = out.join("\n");
        if had_trailing_newline || !rendered.is_empty() {
            rendered.push('\n');
        }
        return Ok(rendered);
    }

    if has_inline_or_dotted_alan_table(&lines) {
        bail!(
            "existing inline or dotted `mcp_servers.alan` definition in config.toml; use Copy TOML to update it manually"
        );
    }

    let snippet = format_codex_toml_snippet(alan_bin);
    if existing.is_empty() {
        return Ok(format!("{snippet}\n"));
    }
    let mut rendered = existing.to_string();
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    if !rendered.ends_with("\n\n") && !rendered.trim().is_empty() {
        rendered.push('\n');
    }
    rendered.push_str(&snippet);
    rendered.push('\n');
    Ok(rendered)
}

/// Atomically configures `[mcp_servers.alan]` in `~/.codex/config.toml`.
pub(crate) fn configure_codex_mcp(path: &Path, alan_bin: &Path) -> Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("read existing Codex config {}", path.display()));
        }
    };
    let updated = upsert_codex_toml(&existing, alan_bin)?;
    atomic_write_file(path, updated.as_bytes())
}

/// Renders the canonical Antigravity `mcpServers.alan` JSON snippet.
pub(crate) fn format_antigravity_mcp_json(alan_bin: &Path) -> String {
    let payload = json!({
        "mcpServers": {
            "alan": {
                "command": alan_bin.display().to_string(),
                "args": ["mcp-serve"],
            }
        }
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| {
        format!(
            "{{\n  \"mcpServers\": {{\n    \"alan\": {{\n      \"command\": {},\n      \"args\": [\"mcp-serve\"]\n    }}\n  }}\n}}",
            toml_basic_string(&alan_bin.display().to_string())
        )
    })
}

/// Inspects candidate Antigravity MCP config files (read-only) to detect whether
/// `alan` is configured.
pub(crate) fn inspect_antigravity_configs(
    candidates: &[PathBuf],
    expected_bin: &Path,
) -> AntigravityMcpStatus {
    let expected = expected_bin.display().to_string();
    let mut first_existing: Option<PathBuf> = None;
    let mut first_outdated: Option<AntigravityMcpStatus> = None;

    for path in candidates {
        let Ok(raw) = fs::read_to_string(path) else {
            continue;
        };
        if first_existing.is_none() {
            first_existing = Some(path.clone());
        }
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) else {
            continue;
        };

        let matched = servers
            .get("alan")
            .map(|entry| ("alan", entry))
            .or_else(|| {
                servers.iter().find_map(|(name, entry)| {
                    is_alan_mcp_entry(entry).then_some((name.as_str(), entry))
                })
            });

        if let Some((name, entry)) = matched {
            let cmd = entry
                .get("command")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let args_ok = entry
                .get("args")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.len() == 1 && arr[0].as_str().is_some_and(|a| a == "mcp-serve")
                });
            if cmd.as_deref() == Some(expected.as_str()) && args_ok {
                return AntigravityMcpStatus::Configured {
                    path: path.clone(),
                    server_name: name.to_string(),
                };
            }
            if first_outdated.is_none() {
                first_outdated = Some(AntigravityMcpStatus::Outdated {
                    path: path.clone(),
                    server_name: name.to_string(),
                    current_command: cmd,
                });
            }
        }
    }

    first_outdated.unwrap_or(AntigravityMcpStatus::NotConfigured {
        path: first_existing,
    })
}

fn is_alan_mcp_entry(entry: &Value) -> bool {
    let cmd_is_alan = entry
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| {
            Path::new(c)
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "alan")
        });
    let has_mcp_serve = entry
        .get("args")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("mcp-serve")));
    cmd_is_alan && has_mcp_serve
}

/// Scans a single-line or multiline TOML array starting at `lines[start_idx]`
/// (whose RHS value is `first_rhs`) up to `section_end`. Returns `(end_idx, combined)`
/// where `end_idx` is the inclusive line index containing the matching `]`.
fn scan_toml_array_span(
    lines: &[&str],
    start_idx: usize,
    section_end: usize,
    first_rhs: &str,
) -> Result<(usize, String)> {
    let mut depth: i32 = 0;
    let mut combined = String::new();

    for (idx, line) in lines.iter().enumerate().take(section_end).skip(start_idx) {
        let segment = if idx == start_idx {
            first_rhs
        } else {
            strip_toml_inline_comment(line)
        };

        if segment.contains("\"\"\"") || segment.contains("'''") {
            bail!("unsupported multiline string inside `args` array in [mcp_servers.alan]");
        }

        let mut in_double = false;
        let mut in_single = false;
        let mut escaped = false;
        let mut closed_at = None;

        for (byte_idx, ch) in segment.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if in_double {
                match ch {
                    '\\' => escaped = true,
                    '"' => in_double = false,
                    _ => {}
                }
                continue;
            }
            if in_single {
                if ch == '\'' {
                    in_single = false;
                }
                continue;
            }
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        closed_at = Some(byte_idx + ch.len_utf8());
                        break;
                    }
                    if depth < 0 {
                        bail!("malformed TOML array for `args` in [mcp_servers.alan]");
                    }
                }
                _ => {}
            }
        }

        if in_double || in_single {
            bail!("unterminated string inside `args` array in [mcp_servers.alan]");
        }

        if let Some(end_byte) = closed_at {
            let trailing = segment[end_byte..].trim();
            if !trailing.is_empty() {
                bail!("unexpected trailing content after `args` array in [mcp_servers.alan]");
            }
            combined.push_str(segment[..end_byte].trim());
            return Ok((idx, combined));
        }

        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            if !combined.is_empty() {
                combined.push(' ');
            }
            combined.push_str(trimmed);
        }
    }

    bail!("unclosed multiline TOML array for `args` in [mcp_servers.alan]")
}

/// Returns `true` if `lines` already define `mcp_servers.alan` (or an inline
/// `mcp_servers = { ... }` table) via inline tables or dotted keys, which would
/// conflict with appending a `[mcp_servers.alan]` table header.
fn has_inline_or_dotted_alan_table(lines: &[&str]) -> bool {
    let mut current_table: Option<String> = None;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(header) = parse_toml_table_header(trimmed) {
            current_table = Some(header);
            continue;
        }
        let Some(eq_idx) = find_toml_kv_separator(trimmed) else {
            continue;
        };
        let Some(segments) = split_toml_key_path(trimmed[..eq_idx].trim()) else {
            continue;
        };
        match current_table.as_deref() {
            None => {
                if segments.len() == 1 && segments[0] == "mcp_servers" {
                    return true;
                }
                if segments.len() >= 2 && segments[0] == "mcp_servers" && segments[1] == "alan" {
                    return true;
                }
            }
            Some("mcp_servers") if segments.first().map(String::as_str) == Some("alan") => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn split_toml_key_path(raw: &str) -> Option<Vec<String>> {
    if raw.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for ch in raw.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if in_double {
            current.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            current.push(ch);
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_double = true;
                current.push(ch);
            }
            '\'' => {
                in_single = true;
                current.push(ch);
            }
            '.' => {
                let seg = parse_toml_key_segment(current.trim())?;
                segments.push(seg);
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if in_double || in_single {
        return None;
    }
    let tail = parse_toml_key_segment(current.trim())?;
    segments.push(tail);
    Some(segments)
}

fn parse_toml_key_segment(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with('"') || raw.starts_with('\'') {
        parse_toml_string(raw)
    } else {
        Some(raw.to_string())
    }
}

/// Finds the line range `[start, end)` of `[mcp_servers.alan]` in TOML lines.
fn find_codex_alan_section(lines: &[&str]) -> Option<(usize, usize)> {
    let mut start = None;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(header) = parse_toml_table_header(trimmed) {
            if let Some(section_start) = start {
                return Some((section_start, idx));
            }
            if header == "mcp_servers.alan" {
                start = Some(idx);
            }
        }
    }
    start.map(|s| (s, lines.len()))
}

fn parse_toml_table_header(trimmed: &str) -> Option<String> {
    if !trimmed.starts_with('[') {
        return None;
    }
    let without_comment = strip_toml_inline_comment(trimmed).trim();
    if without_comment.starts_with("[[") && without_comment.ends_with("]]") {
        let inner = &without_comment[2..without_comment.len() - 2];
        return Some(normalize_table_key(inner));
    }
    if without_comment.starts_with('[') && without_comment.ends_with(']') {
        let inner = &without_comment[1..without_comment.len() - 1];
        return Some(normalize_table_key(inner));
    }
    None
}

fn normalize_table_key(raw: &str) -> String {
    raw.split('.')
        .map(|part| part.trim().trim_matches('"').trim_matches('\''))
        .collect::<Vec<_>>()
        .join(".")
}

fn parse_toml_kv(line: &str) -> Option<(String, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let eq_idx = find_toml_kv_separator(trimmed)?;
    let raw_key = trimmed[..eq_idx].trim();
    if raw_key.is_empty() {
        return None;
    }
    let key = if raw_key.starts_with('"') || raw_key.starts_with('\'') {
        parse_toml_string(raw_key)?
    } else {
        raw_key.to_string()
    };
    let rest = &trimmed[eq_idx + 1..];
    Some((key, strip_toml_inline_comment(rest).trim()))
}

fn find_toml_kv_separator(trimmed: &str) -> Option<usize> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in trimmed.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '=' => return Some(idx),
            '#' => return None,
            _ => {}
        }
    }
    None
}

fn strip_toml_inline_comment(raw: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return &raw[..idx],
            _ => {}
        }
    }
    raw
}

fn parse_toml_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        return Some(inner.to_string());
    }
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next()? {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            } else {
                out.push(ch);
            }
        }
        return Some(out);
    }
    None
}

fn parse_toml_string_array(raw: &str) -> Option<Vec<String>> {
    let inner = raw.trim().strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    let mut items = Vec::new();
    let mut current = String::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for ch in inner.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if in_double {
            current.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            current.push(ch);
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_double = true;
                current.push(ch);
            }
            '\'' => {
                in_single = true;
                current.push(ch);
            }
            ',' => {
                let token = current.trim();
                if !token.is_empty() {
                    items.push(parse_toml_string(token)?);
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let tail = current.trim();
    if !tail.is_empty() {
        items.push(parse_toml_string(tail)?);
    }
    Some(items)
}

#[cfg(test)]
#[path = "integrations_tests.rs"]
mod tests;
