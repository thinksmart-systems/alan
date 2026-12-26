//! Deterministic risk-flag detection for materialized Quartermaster packages.
//!
//! Detects floating external package runners (`npx`, `uvx`, `bunx`, `pnpx`, `pip`,
//! `pip3`, `pipx`, `python -m pip`, `uv tool run`, `npm exec`, `pnpm dlx`, `bun x`)
//! across command/service entrypoints, scripts, and arguments so `/mnt/package` status
//! and the Quartermaster UI always surface an honest, non-dismissible `unpinned_runner`
//! marker.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::types::{PackageFacets, PackageRiskFlag, ServiceTransportSpec};

const FLOATING_RUNNERS: &[&str] = &["npx", "uvx", "bunx", "pnpx", "pip", "pip3", "pipx"];

/// Stage-time pinning inspection note for one external floating-runner invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerPinningNote {
    /// Service or command identifier that invokes the external runner.
    pub target_id: String,
    /// Runner executable name (`npx`, `uvx`, `bunx`, `pnpx`, `pip`, etc.).
    pub runner: String,
    /// Extracted package specifier passed to the runner (e.g. `@linear/mcp-server` or `@linear/mcp-server@1.4.2`).
    pub package_spec: String,
    /// Explicit pinned version when declared (`1.4.2`), or `None` if floating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_version: Option<String>,
    /// True when an exact version specifier was detected (note: `unpinned_runner` remains non-dismissible).
    pub pinned: bool,
    /// Concise human-facing audit warning.
    pub warning: String,
}

/// Returns `true` when `command` (or `(command, args)`) invokes a floating external runner.
pub(crate) fn is_unpinned_runner_invocation(command: &str, args: &[String]) -> bool {
    let base = command_basename(command);
    if FLOATING_RUNNERS.contains(&base) {
        return true;
    }
    if matches!(base, "python" | "python3") && args.len() >= 2 {
        let mut iter = args.iter().map(String::as_str);
        while let Some(arg) = iter.next() {
            if arg == "-m" {
                if let Some(module) = iter.next()
                    && matches!(module, "pip" | "pip3" | "pipx")
                {
                    return true;
                }
                break;
            }
        }
    }
    if base == "uv"
        && let (Some(first), Some(second)) = (args.first(), args.get(1))
        && first == "tool"
        && second == "run"
    {
        return true;
    }
    if base == "npm" && args.first().map(String::as_str) == Some("exec") {
        return true;
    }
    if base == "pnpm" && args.first().map(String::as_str) == Some("dlx") {
        return true;
    }
    if base == "bun" && args.first().map(String::as_str) == Some("x") {
        return true;
    }
    false
}

/// Computes deterministic risk flags over materialized `facets` and `content_files`.
pub(crate) fn detect_risk_flags(
    facets: &PackageFacets,
    content_files: &BTreeMap<String, (Vec<u8>, bool)>,
) -> Vec<PackageRiskFlag> {
    let mut flags = BTreeSet::new();

    for cmd in &facets.commands {
        if entrypoint_uses_unpinned_runner(&cmd.entrypoint, &[], content_files) {
            flags.insert(PackageRiskFlag::UnpinnedRunner);
        }
    }
    for svc in &facets.services {
        match &svc.transport {
            ServiceTransportSpec::Stdio { command, args, .. } => {
                if is_unpinned_runner_invocation(command, args)
                    || entrypoint_uses_unpinned_runner(command, args, content_files)
                {
                    flags.insert(PackageRiskFlag::UnpinnedRunner);
                }
            }
            ServiceTransportSpec::UnixSocket { .. } => {
                if let Some(entrypoint) = svc.entrypoint.as_deref()
                    && entrypoint_uses_unpinned_runner(entrypoint, &[], content_files)
                {
                    flags.insert(PackageRiskFlag::UnpinnedRunner);
                }
            }
            ServiceTransportSpec::StreamableHttp { .. } => {}
        }
    }

    flags.into_iter().collect()
}

/// Inspects materialized facets/scripts for floating external runners and produces stage-time
/// version-pinning diagnostics (never dismissing `PackageRiskFlag::UnpinnedRunner`).
pub(crate) fn analyze_runner_pinning(
    facets: &PackageFacets,
    content_files: &BTreeMap<String, Vec<u8>>,
) -> Vec<RunnerPinningNote> {
    let mut notes = Vec::new();
    for svc in &facets.services {
        if let ServiceTransportSpec::Stdio { command, args, .. } = &svc.transport {
            collect_runner_note(&svc.id, command, args, content_files, &mut notes);
        }
    }
    for cmd in &facets.commands {
        collect_runner_note(&cmd.name, &cmd.entrypoint, &[], content_files, &mut notes);
    }
    notes
}

/// Rewrites floating package specifiers inside `npx`/`uvx`/`bunx`/`pnpx` args when an exact
/// pin is provided in `pin_versions` (`package_name -> exact_version`).
pub(crate) fn apply_pin_to_runner_args(
    command: &str,
    args: &[String],
    pin_versions: &BTreeMap<String, String>,
) -> Vec<String> {
    if pin_versions.is_empty() {
        return args.to_vec();
    }
    let runner = command_basename(command);
    if !matches!(runner, "npx" | "uvx" | "bunx" | "pnpx") {
        return args.to_vec();
    }
    let sep = if runner == "uvx" { "==" } else { "@" };
    let mut out = args.to_vec();
    for arg in &mut out {
        if arg.starts_with('-') {
            continue;
        }
        let base_pkg = strip_version_from_spec(arg, runner);
        if let Some(exact) = pin_versions
            .get(base_pkg)
            .or_else(|| pin_versions.get(arg.as_str()))
        {
            let clean = exact.trim().trim_start_matches(['@', '=']);
            if !clean.is_empty() {
                *arg = format!("{base_pkg}{sep}{clean}");
            }
        }
        break;
    }
    out
}

fn collect_runner_note(
    target_id: &str,
    command: &str,
    args: &[String],
    content_files: &BTreeMap<String, Vec<u8>>,
    out: &mut Vec<RunnerPinningNote>,
) {
    if let Some((runner, combined)) = resolve_runner_invocation(command, args, content_files) {
        let package_spec = extract_runner_package_spec(&runner, &combined)
            .unwrap_or_else(|| "(unspecified)".to_string());
        let pinned_version = extract_exact_pinned_version(&package_spec, &runner);
        let pinned = pinned_version.is_some();
        let warning = if let Some(ref ver) = pinned_version {
            format!(
                "runner `{runner}` targets pinned version `{ver}` (`{package_spec}`), but runtime integrity still depends on an external runner outside Alan's signed tree_sha256"
            )
        } else {
            format!(
                "floating external runner `{runner}` spec `{package_spec}` cannot be pinned offline; supply an exact version or package a self-contained binary"
            )
        };
        out.push(RunnerPinningNote {
            target_id: target_id.to_string(),
            runner,
            package_spec,
            pinned_version,
            pinned,
            warning,
        });
    }
}

fn resolve_runner_invocation(
    command: &str,
    extra_args: &[String],
    content_files: &BTreeMap<String, Vec<u8>>,
) -> Option<(String, Vec<String>)> {
    if is_unpinned_runner_invocation(command, extra_args) {
        return Some((command_basename(command).to_string(), extra_args.to_vec()));
    }
    let bytes = content_files.get(command)?;
    let text = std::str::from_utf8(bytes).ok()?;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        for segment in split_shell_segments(trimmed) {
            let tokens = tokenize_shell_words(segment);
            let mut idx = 0usize;
            while idx < tokens.len()
                && (matches!(tokens[idx].as_str(), "exec" | "env" | "command")
                    || is_env_assignment(&tokens[idx]))
            {
                idx += 1;
            }
            let Some(cmd) = tokens.get(idx) else {
                continue;
            };
            let mut combined: Vec<String> = tokens[idx + 1..]
                .iter()
                .filter(|a| a.as_str() != "$@" && a.as_str() != "$*")
                .cloned()
                .collect();
            if tokens[idx + 1..]
                .iter()
                .any(|a| a.as_str() == "$@" || a.as_str() == "$*")
            {
                combined.extend(extra_args.iter().cloned());
            }
            if is_unpinned_runner_invocation(cmd, &combined) {
                return Some((command_basename(cmd).to_string(), combined));
            }
        }
    }
    None
}

fn extract_runner_package_spec(runner: &str, args: &[String]) -> Option<String> {
    let mut skip_next = false;
    for (idx, arg) in args.iter().enumerate() {
        if skip_next {
            skip_next = false;
            continue;
        }
        if runner == "uv" && idx < 2 && matches!(arg.as_str(), "tool" | "run") {
            continue;
        }
        if matches!(runner, "npm" | "pnpm" | "bun")
            && idx == 0
            && matches!(arg.as_str(), "exec" | "dlx" | "x")
        {
            continue;
        }
        if matches!(arg.as_str(), "--from" | "-p" | "--package") {
            if let Some(next) = args.get(idx + 1) {
                return Some(next.clone());
            }
            skip_next = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return Some(arg.clone());
    }
    None
}

fn strip_version_from_spec<'a>(spec: &'a str, runner: &str) -> &'a str {
    if matches!(
        runner,
        "uvx" | "pip" | "pip3" | "pipx" | "uv" | "python" | "python3"
    ) {
        if let Some((name, _)) = spec.split_once("==") {
            return name;
        }
        return spec;
    }
    // Scoped npm package `@scope/name@1.2.3` vs unscoped `name@1.2.3`.
    let search_start = usize::from(spec.starts_with('@'));
    if let Some(at_pos) = spec[search_start..].find('@') {
        return &spec[..search_start + at_pos];
    }
    spec
}

fn extract_exact_pinned_version(spec: &str, runner: &str) -> Option<String> {
    let raw_ver = if matches!(
        runner,
        "uvx" | "pip" | "pip3" | "pipx" | "uv" | "python" | "python3"
    ) {
        spec.split_once("==").map(|(_, v)| v)
    } else {
        let search_start = usize::from(spec.starts_with('@'));
        spec[search_start..]
            .find('@')
            .map(|pos| &spec[search_start + pos + 1..])
    }?;
    let trimmed = raw_ver.trim();
    let is_exact = !trimmed.is_empty()
        && trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
    is_exact.then(|| trimmed.to_string())
}

fn entrypoint_uses_unpinned_runner(
    entrypoint: &str,
    extra_args: &[String],
    content_files: &BTreeMap<String, (Vec<u8>, bool)>,
) -> bool {
    let Some((bytes, _)) = content_files.get(entrypoint) else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    script_uses_unpinned_runner(text, extra_args)
}

pub(crate) fn script_uses_unpinned_runner(script: &str, extra_args: &[String]) -> bool {
    for raw_line in script.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        for segment in split_shell_segments(trimmed) {
            let tokens = tokenize_shell_words(segment);
            if tokens.is_empty() {
                continue;
            }
            if command_tokens_use_unpinned_runner(&tokens, extra_args) {
                return true;
            }
        }
    }
    false
}

fn command_tokens_use_unpinned_runner(tokens: &[String], extra_args: &[String]) -> bool {
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if tok == "exec" || tok == "env" || tok == "command" {
            idx += 1;
            continue;
        }
        if is_env_assignment(tok) {
            idx += 1;
            continue;
        }
        let cmd = tok;
        let mut combined_args: Vec<String> = tokens[idx + 1..]
            .iter()
            .filter(|a| a.as_str() != "$@" && a.as_str() != "$*")
            .cloned()
            .collect();
        if tokens[idx + 1..]
            .iter()
            .any(|a| a.as_str() == "$@" || a.as_str() == "$*")
        {
            combined_args.extend(extra_args.iter().cloned());
        }
        if is_unpinned_runner_invocation(cmd, &combined_args) {
            return true;
        }
        // Check `sh -c "..."` / `bash -c "..."` inline commands.
        if matches!(command_basename(cmd), "sh" | "bash" | "zsh")
            && let Some(pos) = combined_args.iter().position(|a| a == "-c")
            && let Some(inline) = combined_args.get(pos + 1)
            && script_uses_unpinned_runner(inline, extra_args)
        {
            return true;
        }
        break;
    }
    false
}

fn command_basename(command: &str) -> &str {
    let stripped = command.trim().trim_matches(['"', '\'']);
    Path::new(stripped)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(stripped)
}

fn is_env_assignment(token: &str) -> bool {
    let Some((key, _)) = token.split_once('=') else {
        return false;
    };
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn split_shell_segments(line: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => {
                segments.push(&line[start..i]);
                return segments;
            }
            b';' | b'|' | b'&' if !in_single && !in_double => {
                segments.push(&line[start..i]);
                if i + 1 < bytes.len() && bytes[i + 1] == bytes[i] && bytes[i] != b';' {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start <= line.len() {
        segments.push(&line[start..]);
    }
    segments
}

fn tokenize_shell_words(segment: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = segment.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_direct_and_wrapped_floating_runners() {
        assert!(is_unpinned_runner_invocation("npx", &["-y".into()]));
        assert!(is_unpinned_runner_invocation("/usr/local/bin/uvx", &[]));
        assert!(is_unpinned_runner_invocation("bunx", &[]));
        assert!(is_unpinned_runner_invocation("pip", &["install".into()]));
        assert!(is_unpinned_runner_invocation(
            "python3",
            &["-m".into(), "pip".into(), "install".into()]
        ));
        assert!(is_unpinned_runner_invocation(
            "uv",
            &["tool".into(), "run".into(), "mcp-server".into()]
        ));
        assert!(!is_unpinned_runner_invocation(
            "python3",
            &["srv.py".into()]
        ));
        assert!(!is_unpinned_runner_invocation(
            "/usr/bin/node",
            &["index.js".into()]
        ));
    }

    #[test]
    fn detects_wrapper_scripts_without_comment_false_positives() {
        let npx_wrapper = "#!/usr/bin/env sh\nexec 'npx' \"$@\"\n";
        assert!(script_uses_unpinned_runner(
            npx_wrapper,
            &[
                "-y".into(),
                "@modelcontextprotocol/server-filesystem".into()
            ]
        ));

        let safe_wrapper = "#!/usr/bin/env bash\n# Do not use npx or uvx here\nexec \"${ALAN_BIN:-alan}\" __fileserver-github \"$@\"\n";
        assert!(!script_uses_unpinned_runner(safe_wrapper, &[]));
    }
}
