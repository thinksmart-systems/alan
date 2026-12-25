//! Crash-safe line-preserving Codex `config.toml` inspection and `[mcp_servers.alan]`
//! upsert with multiline string and multiline array awareness.

use std::fs;
use std::ops::ControlFlow;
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

    let (mut command, mut args, mut idx) = (None, None, start + 1);
    while idx < end {
        if !in_multiline[idx]
            && let Some((key, value)) = parse_toml_kv(lines[idx])
        {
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
        let mut out: Vec<String> = lines[..=start].iter().map(|l| (*l).to_string()).collect();
        let (mut saw_command, mut saw_args, mut idx) = (false, false, start + 1);
        let mut section_body = Vec::with_capacity(end - start);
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
                    if !value.trim_start().starts_with('[') {
                        bail!("unsupported non-array TOML value for `args` in [mcp_servers.alan]");
                    }
                    let (end_idx, _) = scan_toml_array_span(&lines, idx, end, value)?;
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
        let missing: Vec<String> = [(!saw_command, command_line), (!saw_args, args_line)]
            .into_iter()
            .filter_map(|(need, line)| need.then_some(line))
            .collect();
        section_body.splice(insert_at..insert_at, missing);

        out.extend(section_body);
        out.extend(lines[end..].iter().map(|l| (*l).to_string()));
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

/// Walks every unquoted character `(byte_idx, ch)` of `raw`, skipping single-quoted
/// literals and backslash-escaped double-quoted basic strings. Returns `Err(())` if
/// `raw` ends inside an unterminated quote.
fn walk_unquoted<T>(
    raw: &str,
    mut visit: impl FnMut(usize, char) -> ControlFlow<T>,
) -> std::result::Result<Option<T>, ()> {
    let (mut in_double, mut in_single, mut escaped) = (false, false, false);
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
            _ => {
                if let ControlFlow::Break(val) = visit(idx, ch) {
                    return Ok(Some(val));
                }
            }
        }
    }
    if in_double || in_single {
        return Err(());
    }
    Ok(None)
}

fn split_unquoted(raw: &str, sep: char) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut start = 0;
    walk_unquoted(raw, |idx, ch| {
        if ch == sep {
            parts.push(&raw[start..idx]);
            start = idx + ch.len_utf8();
        }
        ControlFlow::<()>::Continue(())
    })
    .ok()?;
    parts.push(&raw[start..]);
    Some(parts)
}

/// Returns a per-line boolean indicating whether `lines[idx]` starts inside an
/// open `"""` or `'''` multiline string. Fails closed if still open at EOF.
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
                    } else if let Some(n) = closing_triple_len(&bytes[i..], b'"') {
                        i += n;
                        state = MultilineState::None;
                    } else {
                        i += 1;
                    }
                }
                MultilineState::Literal => {
                    if let Some(n) = closing_triple_len(&bytes[i..], b'\'') {
                        i += n;
                        state = MultilineState::None;
                    } else {
                        i += 1;
                    }
                }
                MultilineState::None => match bytes[i] {
                    b'#' => break,
                    b'"' if bytes[i..].starts_with(b"\"\"\"") => {
                        i += 3;
                        state = MultilineState::Basic;
                    }
                    b'\'' if bytes[i..].starts_with(b"'''") => {
                        i += 3;
                        state = MultilineState::Literal;
                    }
                    b'"' => {
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == b'\\' {
                                i = (i + 2).min(bytes.len());
                            } else {
                                let done = bytes[i] == b'"';
                                i += 1;
                                if done {
                                    break;
                                }
                            }
                        }
                    }
                    b'\'' => {
                        i += 1;
                        while i < bytes.len() {
                            let done = bytes[i] == b'\'';
                            i += 1;
                            if done {
                                break;
                            }
                        }
                    }
                    _ => i += 1,
                },
            }
        }
    }

    if state != MultilineState::None {
        bail!("unclosed multiline TOML string in config.toml");
    }
    Ok(starts_inside)
}

fn closing_triple_len(slice: &[u8], quote: u8) -> Option<usize> {
    let run = slice.iter().take(5).take_while(|&&b| b == quote).count();
    (run >= 3).then_some(run)
}

/// Scans a single-line or multiline TOML array starting at `lines[start_idx]`
/// up to `section_end`, returning `(end_idx, combined)`.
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
        let closed = walk_unquoted(segment, |byte_idx, ch| match ch {
            '[' => {
                depth += 1;
                ControlFlow::Continue(())
            }
            ']' => {
                depth -= 1;
                if depth <= 0 {
                    ControlFlow::Break(if depth == 0 {
                        Ok(byte_idx + ch.len_utf8())
                    } else {
                        Err("malformed TOML array for `args` in [mcp_servers.alan]")
                    })
                } else {
                    ControlFlow::Continue(())
                }
            }
            _ => ControlFlow::Continue(()),
        })
        .map_err(|()| {
            anyhow::anyhow!("unterminated string inside `args` array in [mcp_servers.alan]")
        })?;

        if let Some(res) = closed {
            let end_byte = res.map_err(anyhow::Error::msg)?;
            if !segment[end_byte..].trim().is_empty() {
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
        let conflicts = match current_table.as_deref() {
            None => {
                segments.first().map(String::as_str) == Some("mcp_servers")
                    && (segments.len() == 1 || segments.get(1).map(String::as_str) == Some("alan"))
            }
            Some([table]) => {
                table == "mcp_servers" && segments.first().map(String::as_str) == Some("alan")
            }
            _ => false,
        };
        if conflicts {
            return Ok(true);
        }
    }
    Ok(false)
}

fn split_toml_key_path(raw: &str) -> Option<Vec<String>> {
    if raw.is_empty() {
        return None;
    }
    split_unquoted(raw, '.')?
        .into_iter()
        .map(|seg| parse_toml_key_segment(seg.trim()))
        .collect()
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
    let inner = without_comment
        .strip_prefix("[[")
        .and_then(|s| s.strip_suffix("]]"))
        .or_else(|| {
            without_comment
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
        })
        .with_context(|| format!("malformed TOML table header in config.toml: {trimmed}"))?;
    let segments = split_toml_key_path(inner.trim())
        .with_context(|| format!("unsupported TOML table header in config.toml: {trimmed}"))?;
    Ok(Some(segments))
}

fn parse_toml_kv(line: &str) -> Option<(String, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let eq_idx = find_toml_kv_separator(trimmed)?;
    let key = parse_toml_key_segment(trimmed[..eq_idx].trim())?;
    Some((
        key,
        strip_toml_inline_comment(&trimmed[eq_idx + 1..]).trim(),
    ))
}

fn find_toml_kv_separator(trimmed: &str) -> Option<usize> {
    walk_unquoted(trimmed, |idx, ch| match ch {
        '=' => ControlFlow::Break(Some(idx)),
        '#' => ControlFlow::Break(None),
        _ => ControlFlow::Continue(()),
    })
    .ok()
    .flatten()
    .flatten()
}

fn strip_toml_inline_comment(raw: &str) -> &str {
    match walk_unquoted(raw, |idx, ch| {
        if ch == '#' {
            ControlFlow::Break(idx)
        } else {
            ControlFlow::Continue(())
        }
    }) {
        Ok(Some(idx)) => &raw[..idx],
        _ => raw,
    }
}

fn parse_toml_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        return Some(inner.to_string());
    }
    let inner = trimmed.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            out.push(match chars.next()? {
                '\\' => '\\',
                '"' => '"',
                'b' => '\u{0008}',
                'f' => '\u{000C}',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => parse_toml_unicode_escape(&mut chars, 4)?,
                'U' => parse_toml_unicode_escape(&mut chars, 8)?,
                _ => return None,
            });
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

fn parse_toml_unicode_escape(chars: &mut std::str::Chars<'_>, digits: usize) -> Option<char> {
    let hex: String = chars.take(digits).collect();
    if hex.len() != digits || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    char::from_u32(u32::from_str_radix(&hex, 16).ok()?)
}

fn parse_toml_string_array(raw: &str) -> Option<Vec<String>> {
    let inner = raw.trim().strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    split_unquoted(inner, ',')?
        .into_iter()
        .map(str::trim)
        .filter(|tok| !tok.is_empty())
        .map(parse_toml_string)
        .collect()
}
