//! External client integration setup (`alan-external-control` skill, Codex MCP,
//! and Antigravity MCP). Pure logic + crash-safe atomic file IO with zero extra
//! dependencies.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

/// Canonical `alan-external-control` skill bundled into Alan.app at compile time.
pub const CANONICAL_SKILL_MD: &str =
    include_str!("../../../.agents/skills/alan-external-control/SKILL.md");

/// Default bundled CLI path when Alan.app is installed in `/Applications`.
pub const BUNDLED_APP_ALAN_BIN: &str = "/Applications/Alan.app/Contents/Resources/bin/alan";

const SKILL_REL_PATH: &str = ".agents/skills/alan-external-control/SKILL.md";
const CODEX_CONFIG_REL_PATH: &str = ".codex/config.toml";
const ANTIGRAVITY_CONFIG_REL_PATHS: [&str; 2] = [
    ".gemini/config/mcp_config.json",
    ".gemini/antigravity/mcp_config.json",
];

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Installation status of `~/.agents/skills/alan-external-control/SKILL.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillStatus {
    Installed,
    Outdated,
    NotInstalled,
}

impl SkillStatus {
    /// Human-readable status pill text.
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "Installed",
            Self::Outdated => "Outdated",
            Self::NotInstalled => "Not installed",
        }
    }
}

/// Configuration status of `[mcp_servers.alan]` in `~/.codex/config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexMcpStatus {
    Configured,
    Outdated { current_command: Option<String> },
    NotConfigured,
}

impl CodexMcpStatus {
    /// Human-readable status pill text.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Configured => "Configured",
            Self::Outdated { .. } => "Outdated",
            Self::NotConfigured => "Not configured",
        }
    }
}

/// Detection status of `alan` MCP server in known local Antigravity config files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AntigravityMcpStatus {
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

impl AntigravityMcpStatus {
    /// Human-readable status pill text.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Configured { .. } => "Configured",
            Self::Outdated { .. } => "Outdated",
            Self::NotConfigured { .. } => "Not configured",
        }
    }
}

/// Combined snapshot rendered by `Settings → Integrations`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationsSnapshot {
    pub alan_bin: PathBuf,
    pub alan_bin_found: bool,
    pub skill_path: Option<PathBuf>,
    pub skill_status: SkillStatus,
    pub codex_config_path: Option<PathBuf>,
    pub codex_status: CodexMcpStatus,
    pub antigravity_status: AntigravityMcpStatus,
}

/// Inspects all external client integration targets under the current user's `$HOME`.
pub fn inspect_default() -> IntegrationsSnapshot {
    let (alan_bin, alan_bin_found) = resolve_mcp_alan_bin();
    let skill_path = default_skill_path();
    let skill_status = skill_path
        .as_deref()
        .map(inspect_skill)
        .unwrap_or(SkillStatus::NotInstalled);
    let codex_config_path = default_codex_config_path();
    let codex_status = codex_config_path
        .as_deref()
        .map(|p| inspect_codex_config(p, &alan_bin))
        .unwrap_or(CodexMcpStatus::NotConfigured);
    let antigravity_candidates = default_antigravity_config_candidates();
    let antigravity_status = inspect_antigravity_configs(&antigravity_candidates, &alan_bin);

    IntegrationsSnapshot {
        alan_bin,
        alan_bin_found,
        skill_path,
        skill_status,
        codex_config_path,
        codex_status,
        antigravity_status,
    }
}

/// Resolves the `alan` binary path for external MCP configs, preferring a bundled
/// `Alan.app/Contents/Resources/bin/alan` (current bundle or `/Applications/Alan.app`),
/// then falling back to [`crate::host_runner::resolve_alan_bin`].
pub fn resolve_mcp_alan_bin() -> (PathBuf, bool) {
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
pub fn default_skill_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(SKILL_REL_PATH))
}

/// Returns `~/.codex/config.toml`.
pub fn default_codex_config_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(CODEX_CONFIG_REL_PATH))
}

/// Returns known local Antigravity MCP config file locations.
pub fn default_antigravity_config_candidates() -> Vec<PathBuf> {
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
pub fn atomic_write_file(target: &Path, content: &[u8]) -> Result<()> {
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

    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .with_context(|| format!("create temporary file {}", tmp.display()))?;
        file.write_all(content)
            .with_context(|| format!("write temporary file {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temporary file {}", tmp.display()))?;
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

/// Checks whether `path` exists and matches [`CANONICAL_SKILL_MD`].
pub fn inspect_skill(path: &Path) -> SkillStatus {
    match fs::read_to_string(path) {
        Ok(existing) if existing == CANONICAL_SKILL_MD => SkillStatus::Installed,
        Ok(_) => SkillStatus::Outdated,
        Err(_) => SkillStatus::NotInstalled,
    }
}

/// Atomically installs or updates `alan-external-control/SKILL.md` at `path`.
pub fn install_skill(path: &Path) -> Result<()> {
    atomic_write_file(path, CANONICAL_SKILL_MD.as_bytes())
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
pub fn format_codex_toml_snippet(alan_bin: &Path) -> String {
    let cmd = toml_basic_string(&alan_bin.display().to_string());
    format!("[mcp_servers.alan]\ncommand = {cmd}\nargs = [\"mcp-serve\"]")
}

/// Inspects a Codex `config.toml` file on disk.
pub fn inspect_codex_config(path: &Path, expected_bin: &Path) -> CodexMcpStatus {
    match fs::read_to_string(path) {
        Ok(content) => inspect_codex_toml(&content, expected_bin),
        Err(_) => CodexMcpStatus::NotConfigured,
    }
}

/// Inspects Codex `config.toml` text for `[mcp_servers.alan]`.
pub fn inspect_codex_toml(content: &str, expected_bin: &Path) -> CodexMcpStatus {
    let lines: Vec<&str> = content.lines().collect();
    let Some((start, end)) = find_codex_alan_section(&lines) else {
        return CodexMcpStatus::NotConfigured;
    };

    let mut command = None;
    let mut args = None;
    for line in &lines[start + 1..end] {
        if let Some((key, value)) = parse_toml_kv(line) {
            if key == "command" {
                command = parse_toml_string(value);
            } else if key == "args" {
                args = parse_toml_string_array(value);
            }
        }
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
pub fn upsert_codex_toml(existing: &str, alan_bin: &Path) -> String {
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
        for line in &lines[start + 1..end] {
            if let Some((key, _)) = parse_toml_kv(line) {
                if key == "command" {
                    if !saw_command {
                        section_body.push(command_line.clone());
                        saw_command = true;
                    }
                    continue;
                }
                if key == "args" {
                    if !saw_args {
                        section_body.push(args_line.clone());
                        saw_args = true;
                    }
                    continue;
                }
            }
            section_body.push((*line).to_string());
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
        return rendered;
    }

    let snippet = format_codex_toml_snippet(alan_bin);
    if existing.is_empty() {
        return format!("{snippet}\n");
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
    rendered
}

/// Atomically configures `[mcp_servers.alan]` in `~/.codex/config.toml`.
pub fn configure_codex_mcp(path: &Path, alan_bin: &Path) -> Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("read existing Codex config {}", path.display()));
        }
    };
    let updated = upsert_codex_toml(&existing, alan_bin);
    atomic_write_file(path, updated.as_bytes())
}

/// Renders the canonical Antigravity `mcpServers.alan` JSON snippet.
pub fn format_antigravity_mcp_json(alan_bin: &Path) -> String {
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
pub fn inspect_antigravity_configs(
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

        // Check `mcpServers.alan` first, then any entry serving `alan mcp-serve`.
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

fn parse_toml_kv(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let (key, rest) = trimmed.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    Some((key, strip_toml_inline_comment(rest).trim()))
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
mod tests {
    use super::*;

    fn unique_test_dir(label: &str) -> PathBuf {
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "alan-gui-integrations-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn skill_lifecycle_detects_missing_installed_and_outdated() {
        let dir = unique_test_dir("skill");
        let skill_path = dir.join(".agents/skills/alan-external-control/SKILL.md");

        assert_eq!(inspect_skill(&skill_path), SkillStatus::NotInstalled);

        install_skill(&skill_path).expect("install skill");
        assert_eq!(inspect_skill(&skill_path), SkillStatus::Installed);
        assert_eq!(
            fs::read_to_string(&skill_path).expect("read installed skill"),
            CANONICAL_SKILL_MD
        );

        // No leftover temp files next to SKILL.md.
        let entries: Vec<_> = fs::read_dir(skill_path.parent().expect("parent"))
            .expect("read skill dir")
            .collect::<std::io::Result<Vec<_>>>()
            .expect("dir entries");
        assert_eq!(entries.len(), 1);

        // Drift -> Outdated -> Update restores Installed.
        fs::write(&skill_path, "# stale skill\n").expect("write stale skill");
        assert_eq!(inspect_skill(&skill_path), SkillStatus::Outdated);

        install_skill(&skill_path).expect("update skill");
        assert_eq!(inspect_skill(&skill_path), SkillStatus::Installed);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_creates_parents_and_replaces_existing_file() {
        let dir = unique_test_dir("atomic");
        let target = dir.join("nested/deep/config.txt");

        atomic_write_file(&target, b"first version\n").expect("initial atomic write");
        assert_eq!(
            fs::read_to_string(&target).expect("read"),
            "first version\n"
        );

        atomic_write_file(&target, b"second version\n").expect("overwrite atomic write");
        assert_eq!(
            fs::read_to_string(&target).expect("read overwritten"),
            "second version\n"
        );

        let entries: Vec<_> = fs::read_dir(target.parent().expect("parent"))
            .expect("read dir")
            .collect::<std::io::Result<Vec<_>>>()
            .expect("entries");
        assert_eq!(entries.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_toml_inserts_into_empty_and_preserves_existing_sections_and_comments() {
        let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

        let from_empty = upsert_codex_toml("", bin);
        assert_eq!(
            inspect_codex_toml(&from_empty, bin),
            CodexMcpStatus::Configured
        );

        let existing = "\
# Top-level comment
model = \"gpt-5\"

[mcp_servers.other]
# Keep this comment
command = \"npx\"
args = [\"-y\", \"other-mcp\"]
";
        let inserted = upsert_codex_toml(existing, bin);
        assert!(inserted.contains("# Top-level comment\nmodel = \"gpt-5\""));
        assert!(inserted.contains("[mcp_servers.other]\n# Keep this comment\ncommand = \"npx\"\nargs = [\"-y\", \"other-mcp\"]"));
        assert_eq!(
            inspect_codex_toml(&inserted, bin),
            CodexMcpStatus::Configured
        );
    }

    #[test]
    fn codex_toml_updates_existing_alan_section_without_clobbering_extra_keys_or_subtables() {
        let old_bin = Path::new("/usr/local/bin/alan");
        let new_bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

        let existing = "\
model = \"gpt-5\"

[mcp_servers.alan]
# User note on Alan MCP
command = \"/usr/local/bin/alan\"
args = [\"mcp-serve\"]
startup_timeout_sec = 30

[mcp_servers.alan.env]
RUST_LOG = \"info\"

[mcp_servers.second]
command = \"uvx\"
args = [\"foo\"]
";
        assert_eq!(
            inspect_codex_toml(existing, old_bin),
            CodexMcpStatus::Configured
        );
        assert_eq!(
            inspect_codex_toml(existing, new_bin),
            CodexMcpStatus::Outdated {
                current_command: Some("/usr/local/bin/alan".to_string()),
            }
        );

        let updated = upsert_codex_toml(existing, new_bin);
        assert_eq!(
            inspect_codex_toml(&updated, new_bin),
            CodexMcpStatus::Configured
        );
        assert!(updated.contains("# User note on Alan MCP"));
        assert!(updated.contains("startup_timeout_sec = 30"));
        assert!(updated.contains("[mcp_servers.alan.env]\nRUST_LOG = \"info\""));
        assert!(updated.contains("[mcp_servers.second]\ncommand = \"uvx\"\nargs = [\"foo\"]"));
    }

    #[test]
    fn configure_codex_mcp_round_trips_on_disk() {
        let dir = unique_test_dir("codex");
        let config_path = dir.join(".codex/config.toml");
        let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

        assert_eq!(
            inspect_codex_config(&config_path, bin),
            CodexMcpStatus::NotConfigured
        );

        configure_codex_mcp(&config_path, bin).expect("configure codex mcp");
        assert_eq!(
            inspect_codex_config(&config_path, bin),
            CodexMcpStatus::Configured
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn antigravity_json_format_and_detection_handles_configured_outdated_and_missing() {
        let dir = unique_test_dir("antigravity");
        let cfg = dir.join(".gemini/config/mcp_config.json");
        let bin = Path::new("/Applications/Alan.app/Contents/Resources/bin/alan");

        assert_eq!(
            inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
            AntigravityMcpStatus::NotConfigured { path: None }
        );

        let snippet = format_antigravity_mcp_json(bin);
        let parsed: Value = serde_json::from_str(&snippet).expect("valid json");
        assert_eq!(
            parsed["mcpServers"]["alan"]["command"].as_str(),
            Some(BUNDLED_APP_ALAN_BIN)
        );
        assert_eq!(parsed["mcpServers"]["alan"]["args"], json!(["mcp-serve"]));

        atomic_write_file(&cfg, snippet.as_bytes()).expect("write antigravity config");
        assert_eq!(
            inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
            AntigravityMcpStatus::Configured {
                path: cfg.clone(),
                server_name: "alan".to_string(),
            }
        );

        let stale = json!({
            "mcpServers": {
                "other": { "command": "npx", "args": ["-y", "foo"] },
                "alan": { "command": "/old/alan", "args": ["mcp-serve"] }
            }
        });
        atomic_write_file(&cfg, stale.to_string().as_bytes()).expect("write stale config");
        assert_eq!(
            inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
            AntigravityMcpStatus::Outdated {
                path: cfg.clone(),
                server_name: "alan".to_string(),
                current_command: Some("/old/alan".to_string()),
            }
        );

        let unrelated = json!({ "mcpServers": { "other": { "command": "npx", "args": [] } } });
        atomic_write_file(&cfg, unrelated.to_string().as_bytes()).expect("write unrelated config");
        assert_eq!(
            inspect_antigravity_configs(std::slice::from_ref(&cfg), bin),
            AntigravityMcpStatus::NotConfigured {
                path: Some(cfg.clone()),
            }
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_mcp_alan_bin_prefers_bundled_app_path() {
        let dir = unique_test_dir("bin");
        let bundled = dir.join("Alan.app/Contents/Resources/bin/alan");
        atomic_write_file(&bundled, b"#!/bin/sh\n").expect("create fake bundled alan");

        let (resolved, found) =
            resolve_mcp_alan_bin_with(&bundled, Some(PathBuf::from("/usr/local/bin/alan")));
        assert!(found);
        assert_eq!(resolved, bundled);

        let running_bundle = PathBuf::from("/Custom/Alan.app/Contents/Resources/bin/alan");
        let (resolved_current, found_current) =
            resolve_mcp_alan_bin_with(&bundled, Some(running_bundle.clone()));
        assert!(found_current);
        assert_eq!(resolved_current, running_bundle);

        let missing_bundle = dir.join("Missing.app/Contents/Resources/bin/alan");
        let (fallback, found_fallback) =
            resolve_mcp_alan_bin_with(&missing_bundle, Some(PathBuf::from("/opt/bin/alan")));
        assert!(found_fallback);
        assert_eq!(fallback, PathBuf::from("/opt/bin/alan"));

        let (default_bin, found_none) = resolve_mcp_alan_bin_with(&missing_bundle, None);
        assert!(!found_none);
        assert_eq!(default_bin, PathBuf::from("alan"));

        let _ = fs::remove_dir_all(&dir);
    }
}
