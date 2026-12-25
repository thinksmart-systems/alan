//! Quote-aware shell fragment splitting, command-substitution extraction,
//! and shell-wrapper (`sh -c`/`bash -c`/`eval`) unwrapping for context-taint analysis.

const MAX_SHELL_UNWRAP_DEPTH: usize = 8;

/// Split a shell command into executable fragments, recursively extracting
/// command substitutions (`$(...)` and backticks outside single quotes) and
/// unwrapping inline shell wrappers (`sh -c`, `bash -c`, `zsh -c`, `eval`, etc.).
pub(super) fn split_command_fragments(command: &str) -> Vec<String> {
    let mut fragments = Vec::new();
    split_command_fragments_inner(command, 0, &mut fragments);
    fragments
}

fn split_command_fragments_inner(command: &str, depth: usize, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut substitutions: Vec<String> = Vec::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let chars: Vec<char> = command.chars().collect();
    let mut idx = 0;

    while idx < chars.len() {
        let ch = chars[idx];
        if escaped {
            current.push(ch);
            escaped = false;
            idx += 1;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            current.push(ch);
            idx += 1;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
                current.push(ch);
                idx += 1;
                continue;
            }
            if ch == '"' {
                in_double = false;
                current.push(ch);
                idx += 1;
                continue;
            }
            if ch == '$' && chars.get(idx + 1).copied() == Some('(') {
                let (inner, next_idx) = extract_dollar_paren(&chars, idx);
                current.extend(&chars[idx..next_idx]);
                if !inner.trim().is_empty() {
                    substitutions.push(inner);
                }
                idx = next_idx;
                continue;
            }
            if ch == '`' {
                let (inner, next_idx) = extract_backtick(&chars, idx, true);
                current.extend(&chars[idx..next_idx]);
                if !inner.trim().is_empty() {
                    substitutions.push(inner);
                }
                idx = next_idx;
                continue;
            }
            current.push(ch);
            idx += 1;
            continue;
        }

        match ch {
            '\\' => {
                escaped = true;
                current.push(ch);
                idx += 1;
            }
            '\'' => {
                in_single = true;
                current.push(ch);
                idx += 1;
            }
            '"' => {
                in_double = true;
                current.push(ch);
                idx += 1;
            }
            '$' if chars.get(idx + 1).copied() == Some('(') => {
                let (inner, next_idx) = extract_dollar_paren(&chars, idx);
                current.extend(&chars[idx..next_idx]);
                if !inner.trim().is_empty() {
                    substitutions.push(inner);
                }
                idx = next_idx;
            }
            '`' => {
                let (inner, next_idx) = extract_backtick(&chars, idx, false);
                current.extend(&chars[idx..next_idx]);
                if !inner.trim().is_empty() {
                    substitutions.push(inner);
                }
                idx = next_idx;
            }
            ';' | '|' | '&' | '\n' => {
                if matches!(ch, '|' | '&') && chars.get(idx + 1).copied() == Some(ch) {
                    idx += 1;
                }
                flush_fragment(&mut current, &mut substitutions, depth, out);
                idx += 1;
            }
            _ => {
                current.push(ch);
                idx += 1;
            }
        }
    }

    flush_fragment(&mut current, &mut substitutions, depth, out);
}

fn flush_fragment(
    current: &mut String,
    substitutions: &mut Vec<String>,
    depth: usize,
    out: &mut Vec<String>,
) {
    let subs = std::mem::take(substitutions);
    if !current.trim().is_empty() {
        let fragment = std::mem::take(current);
        let unwrapped = if depth < MAX_SHELL_UNWRAP_DEPTH {
            extract_shell_wrapper_script(&fragment)
        } else {
            None
        };
        out.push(fragment);
        if depth < MAX_SHELL_UNWRAP_DEPTH {
            for sub in subs {
                split_command_fragments_inner(&sub, depth + 1, out);
            }
            if let Some(inner_script) = unwrapped {
                split_command_fragments_inner(&inner_script, depth + 1, out);
            }
        }
    } else {
        current.clear();
        if depth < MAX_SHELL_UNWRAP_DEPTH {
            for sub in subs {
                split_command_fragments_inner(&sub, depth + 1, out);
            }
        }
    }
}

/// Extract the body of `$(...)` starting at `chars[start] == '$'`, returning
/// `(inner_body, index_after_closing_paren)`.
fn extract_dollar_paren(chars: &[char], start: usize) -> (String, usize) {
    let mut idx = start + 2;
    let mut inner = String::new();
    let mut paren_depth = 1usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut escaped = false;

    while idx < chars.len() {
        let ch = chars[idx];
        if escaped {
            inner.push(ch);
            escaped = false;
            idx += 1;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            inner.push(ch);
            idx += 1;
            continue;
        }
        if in_backtick {
            if ch == '\\' {
                escaped = true;
            } else if ch == '`' {
                in_backtick = false;
            }
            inner.push(ch);
            idx += 1;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else if ch == '`' {
                in_backtick = true;
            }
            inner.push(ch);
            idx += 1;
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                inner.push(ch);
            }
            '\'' => {
                in_single = true;
                inner.push(ch);
            }
            '"' => {
                in_double = true;
                inner.push(ch);
            }
            '`' => {
                in_backtick = true;
                inner.push(ch);
            }
            '(' => {
                paren_depth += 1;
                inner.push(ch);
            }
            ')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    return (inner, idx + 1);
                }
                inner.push(ch);
            }
            _ => inner.push(ch),
        }
        idx += 1;
    }

    (inner, idx)
}

/// Extract the body of a backtick substitution starting at `` chars[start] == '`' ``,
/// returning `(unescaped_inner_body, index_after_closing_backtick)`.
fn extract_backtick(chars: &[char], start: usize, inside_double_quotes: bool) -> (String, usize) {
    let mut idx = start + 1;
    let mut inner = String::new();
    while idx < chars.len() {
        let ch = chars[idx];
        if ch == '\\'
            && let Some(&next) = chars.get(idx + 1)
        {
            if matches!(next, '$' | '`' | '\\') || (inside_double_quotes && next == '"') {
                inner.push(next);
            } else {
                inner.push(ch);
                inner.push(next);
            }
            idx += 2;
            continue;
        }
        if ch == '`' {
            return (inner, idx + 1);
        }
        inner.push(ch);
        idx += 1;
    }
    (inner, idx)
}

fn extract_shell_wrapper_script(fragment: &str) -> Option<String> {
    let words = split_shell_words(fragment);
    let tokens = strip_wrapper_prefixes(&words);
    let head = command_basename(tokens.first()?);

    if head == "eval" {
        let mut rest = &tokens[1..];
        if rest.first().map(String::as_str) == Some("--") {
            rest = &rest[1..];
        }
        if rest.is_empty() {
            return None;
        }
        return Some(rest.join(" "));
    }

    if !matches!(
        head,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "mksh"
    ) {
        return None;
    }

    let mut idx = 1usize;
    while let Some(arg) = tokens.get(idx) {
        if arg == "--" {
            return None;
        }
        if matches!(arg.as_str(), "-o" | "+o" | "--rcfile" | "--init-file") {
            idx += 2;
            continue;
        }
        if arg.starts_with("--") || arg.starts_with('+') {
            idx += 1;
            continue;
        }
        if let Some(flags) = arg.strip_prefix('-')
            && !flags.is_empty()
        {
            if flags.contains('c') {
                let script_idx = if flags.contains('o') {
                    idx + 2
                } else {
                    idx + 1
                };
                return tokens
                    .get(script_idx)
                    .filter(|script| !script.trim().is_empty())
                    .cloned();
            }
            idx += 1;
            continue;
        }
        return None;
    }
    None
}

fn split_shell_words(fragment: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in fragment.chars() {
        if escaped {
            current.push(ch);
            has_token = true;
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            has_token = true;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => current.push(ch),
            }
            has_token = true;
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                has_token = true;
            }
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            c if c.is_whitespace() => {
                if has_token {
                    words.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            _ => {
                current.push(ch);
                has_token = true;
            }
        }
    }
    if has_token {
        words.push(current);
    }
    words
}

fn strip_wrapper_prefixes(tokens: &[String]) -> Vec<String> {
    let mut idx = 0;
    while let Some(tok) = tokens.get(idx) {
        if is_env_assignment(tok) {
            idx += 1;
            continue;
        }
        match command_basename(tok) {
            "env" => {
                idx += 1;
                while let Some(arg) = tokens.get(idx) {
                    if is_env_assignment(arg) {
                        idx += 1;
                    } else if arg == "--" {
                        idx += 1;
                        break;
                    } else if matches!(
                        arg.as_str(),
                        "-u" | "--unset" | "-C" | "--chdir" | "-S" | "--split-string"
                    ) {
                        idx += 2;
                    } else if arg == "-" || arg.starts_with('-') {
                        idx += 1;
                    } else {
                        break;
                    }
                }
            }
            "command" => {
                idx += 1;
                while let Some(arg) = tokens.get(idx) {
                    if arg == "--" {
                        idx += 1;
                        break;
                    } else if matches!(arg.as_str(), "-p" | "-v" | "-V") {
                        idx += 1;
                    } else {
                        break;
                    }
                }
            }
            "builtin" | "nohup" => {
                idx += 1;
            }
            _ => break,
        }
    }
    if idx >= tokens.len() {
        Vec::new()
    } else {
        tokens[idx..].to_vec()
    }
}

pub(super) fn effective_tokens(fragment: &str) -> Vec<String> {
    let tokens: Vec<String> = fragment
        .split_whitespace()
        .map(|tok| tok.trim_matches(['\'', '"']).to_string())
        .filter(|tok| !tok.is_empty())
        .collect();
    strip_wrapper_prefixes(&tokens)
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub(super) fn command_basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}
