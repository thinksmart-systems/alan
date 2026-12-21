//! Crash-safe line-preserving Codex `config.toml` inspection and `[mcp_servers.alan]`
//! upsert with multiline string and multiline array awareness.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::atomic_write_file;

/// Configuration status of `[mcp_servers.alan]` in `~/.codex/config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CodexMcpStatus {
    Configured,
    Outdated { current_command: Option<String> },
    NotConfigured,
}

/// Escapes a string value for a double-quoted TOML basic string.
pub(crate) fn toml_basic_string(raw: &str) -> String {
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
    let Ok(in_multiline) = scan_multiline_string_lines(&lines) else {
        return CodexMcpStatus::Outdated {
            current_command: None,
        };
    };
    let Ok(Some((start, end))) = find_codex_alan_section(&lines, &in_multiline) else {
        return CodexMcpStatus::NotConfigured;
    };

    let mut command = None;
    let mut args = None;
    let mut idx = start + 1;
    while idx < end {
        if in_multiline[idx] {
            idx += 1;
            continue;
        }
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
/// Replaces full multiline `args = [...]` value spans and fails closed on
/// unclosed multiline strings/arrays or conflicting inline/dotted `mcp_servers.alan`
/// definitions so `config.toml` is never silently corrupted.
pub(crate) fn upsert_codex_toml(existing: &str, alan_bin: &Path) -> Result<String> {
    let command_line = format!(
        "command = {}",
        toml_basic_string(&alan_bin.display().to_string())
    );
    let args_line = "args = [\"mcp-serve\"]".to_string();

    let had_trailing_newline = existing.ends_with('\n');
    let lines: Vec<&str> = existing.lines().collect();
    let in_multiline = scan_multiline_string_lines(&lines)?;

    if let Some((start, end)) = find_codex_alan_section(&lines, &in_multiline)? {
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
            if !in_multiline[idx]
                && let Some((key, value)) = parse_toml_kv(line)
            {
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

    if has_inline_or_dotted_alan_table(&lines, &in_multiline)? {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum MultilineState {
    None,
    Basic,
    Literal,
}

/// Returns a per-line boolean indicating whether `lines[idx]` starts inside an
/// open `"""` or `'''` multiline string. Fails closed if a multiline string is
/// still open at EOF.
fn scan_multiline_string_lines(lines: &[&str]) -> Result<Vec<bool>> {
    let mut starts_inside = Vec::with_capacity(lines.len());
    let mut state = MultilineState::None;

    for line in lines {
        starts_inside.push(state != MultilineState::None);
        let bytes = line.as_bytes();
        let mut i = 0;

        while i < bytes.len() {
            match state {
                MultilineState::Basic => {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i..].starts_with(b"\"\"\"\"\"") {
                        i += 5;
                        state = MultilineState::None;
                    } else if bytes[i..].starts_with(b"\"\"\"\"") {
                        i += 4;
                        state = MultilineState::None;
                    } else if bytes[i..].starts_with(b"\"\"\"") {
                        i += 3;
                        state = MultilineState::None;
                    } else {
                        i += 1;
                    }
                }
                MultilineState::Literal => {
                    if bytes[i..].starts_with(b"'''''") {
                        i += 5;
                        state = MultilineState::None;
                    } else if bytes[i..].starts_with(b"''''") {
                        i += 4;
                        state = MultilineState::None;
                    } else if bytes[i..].starts_with(b"'''") {
                        i += 3;
                        state = MultilineState::None;
                    } else {
                        i += 1;
                    }
                }
                MultilineState::None => {
                    if bytes[i] == b'#' {
                        break;
                    } else if bytes[i..].starts_with(b"\"\"\"") {
                        i += 3;
                        state = MultilineState::Basic;
                    } else if bytes[i..].starts_with(b"'''") {
                        i += 3;
                        state = MultilineState::Literal;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == b'\\' {
                                i = (i + 2).min(bytes.len());
                            } else if bytes[i] == b'"' {
                                i += 1;
                                break;
                            } else {
                                i += 1;
                            }
                        }
                    } else if bytes[i] == b'\'' {
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == b'\'' {
                                i += 1;
                                break;
                            }
                            i += 1;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
        }
    }

    if state != MultilineState::None {
        bail!("unclosed multiline TOML string in config.toml");
    }
    Ok(starts_inside)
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
fn has_inline_or_dotted_alan_table(lines: &[&str], in_multiline: &[bool]) -> Result<bool> {
    let mut current_table: Option<Vec<String>> = None;
    for (idx, line) in lines.iter().enumerate() {
        if in_multiline[idx] {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(header) = parse_toml_table_header(trimmed)? {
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
                    return Ok(true);
                }
                if segments.len() >= 2 && segments[0] == "mcp_servers" && segments[1] == "alan" {
                    return Ok(true);
                }
            }
            Some([table])
                if table == "mcp_servers"
                    && segments.first().map(String::as_str) == Some("alan") =>
            {
                return Ok(true);
            }
            _ => {}
        }
    }
    Ok(false)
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

/// Finds the line range `[start, end)` of `[mcp_servers.alan]` in TOML lines,
/// ignoring lines that start inside a multiline string literal.
fn find_codex_alan_section(
    lines: &[&str],
    in_multiline: &[bool],
) -> Result<Option<(usize, usize)>> {
    let mut start = None;
    for (idx, line) in lines.iter().enumerate() {
        if in_multiline[idx] {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(header) = parse_toml_table_header(trimmed)? {
            if let Some(section_start) = start {
                return Ok(Some((section_start, idx)));
            }
            if header.len() == 2 && header[0] == "mcp_servers" && header[1] == "alan" {
                start = Some(idx);
            }
        }
    }
    Ok(start.map(|s| (s, lines.len())))
}

fn parse_toml_table_header(trimmed: &str) -> Result<Option<Vec<String>>> {
    if !trimmed.starts_with('[') {
        return Ok(None);
    }
    let without_comment = strip_toml_inline_comment(trimmed).trim();
    let inner = if without_comment.starts_with("[[") && without_comment.ends_with("]]") {
        &without_comment[2..without_comment.len() - 2]
    } else if without_comment.starts_with('[') && without_comment.ends_with(']') {
        &without_comment[1..without_comment.len() - 1]
    } else {
        bail!("malformed TOML table header in config.toml: {trimmed}");
    };
    let Some(segments) = split_toml_key_path(inner.trim()) else {
        bail!("unsupported TOML table header in config.toml: {trimmed}");
    };
    Ok(Some(segments))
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
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => out.push(parse_toml_unicode_escape(&mut chars, 4)?),
                    'U' => out.push(parse_toml_unicode_escape(&mut chars, 8)?),
                    _ => return None,
                }
            } else {
                out.push(ch);
            }
        }
        return Some(out);
    }
    None
}

fn parse_toml_unicode_escape(chars: &mut std::str::Chars<'_>, digits: usize) -> Option<char> {
    let mut hex = String::with_capacity(digits);
    for _ in 0..digits {
        let c = chars.next()?;
        if !c.is_ascii_hexdigit() {
            return None;
        }
        hex.push(c);
    }
    let code = u32::from_str_radix(&hex, 16).ok()?;
    char::from_u32(code)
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
