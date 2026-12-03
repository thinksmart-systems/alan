use super::git::{has_unsafe_git_global_option, is_git_help_invocation, is_git_read_command};
use super::wrappers::{
    command_basename, is_builtin_query, is_command_query, raw_effective_command_word,
};

pub(super) fn is_safe_read_command(tokens: &[&str], raw_tokens: &[&str]) -> bool {
    let head = tokens[0];

    if matches!(
        head,
        "ls" | "pwd"
            | "cd"
            | "pushd"
            | "popd"
            | "dirs"
            | "cat"
            | "head"
            | "tail"
            | "wc"
            | "rg"
            | "grep"
            | "which"
            | "whereis"
            | "basename"
            | "dirname"
            | "realpath"
            | "readlink"
            | "stat"
            | "file"
            | "du"
            | "df"
            | "cut"
            | "tr"
            | "sort"
            | "uniq"
            | "nl"
            | "tree"
            | "find"
            | "echo"
            | "printf"
            | "env"
            | "printenv"
            | "id"
            | "whoami"
            | "uname"
            | "date"
            | "ps"
            | "uptime"
            | "history"
            | "true"
            | "false"
            | "test"
            | "["
    ) {
        return true;
    }

    if head == "sed" {
        return is_sed_safe_read_command(tokens);
    }

    if is_python_query_command(raw_tokens) {
        return true;
    }

    if command_basename(head) == "openspec" {
        return is_openspec_read_command(tokens, raw_tokens);
    }

    if matches!(head, "tox" | "nox") && is_tool_query_command(raw_tokens) {
        return true;
    }

    if head == "command" {
        return is_command_query(tokens);
    }

    if head == "builtin" {
        return is_builtin_query(tokens);
    }

    if head == "git" {
        return is_git_read_command(tokens) || is_git_help_invocation(raw_tokens);
    }

    if matches!(head, "nsh" | "alan") {
        return is_clap_introspection_command(raw_tokens);
    }

    if head == "cargo" {
        return is_cargo_read_command(tokens, raw_tokens);
    }

    if head == "rustc" {
        return is_rustc_read_command(tokens, raw_tokens);
    }

    if head == "rustup" {
        return is_rustup_read_command(tokens, raw_tokens);
    }

    if head == "gh" {
        return is_gh_read_query(raw_tokens);
    }

    if is_flat_tool_read_query(head, raw_tokens) {
        return true;
    }

    false
}

pub(super) fn has_unsafe_read_command_context(
    tokens: &[&str],
    raw_tokens: &[&str],
    raw_effective_tokens: &[&str],
) -> bool {
    if has_unsafe_leading_env_assignment(tokens) {
        return true;
    }
    if has_unsafe_git_global_option(raw_effective_tokens) {
        return true;
    }
    raw_effective_command_word(raw_tokens).is_some_and(is_untrusted_command_path)
}

fn is_untrusted_command_path(raw_command: &str) -> bool {
    if !raw_command.contains('/') {
        return false;
    }
    if raw_command.contains("..") {
        return true;
    }
    !matches!(
        raw_command,
        cmd if cmd.starts_with("/bin/")
            || cmd.starts_with("/usr/bin/")
            || cmd.starts_with("/usr/local/bin/")
            || cmd.starts_with("/opt/homebrew/bin/")
            || cmd.starts_with("/opt/local/bin/")
    )
}

fn has_unsafe_leading_env_assignment(tokens: &[&str]) -> bool {
    for token in tokens {
        let Some((name, _)) = token.split_once('=') else {
            break;
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
        {
            break;
        }
        if is_dangerous_env_override(name) {
            return true;
        }
    }
    false
}

fn is_dangerous_env_override(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "path"
            | "home"
            | "user"
            | "shell"
            | "tmpdir"
            | "ifs"
            | "env"
            | "bash_env"
            | "zdotdir"
            | "node_options"
            | "perl5opt"
            | "rubyopt"
            | "pythonpath"
            | "pythonstartup"
            | "rustflags"
            | "rustdocflags"
            | "rustc"
            | "rustc_wrapper"
            | "rustc_workspace_wrapper"
            | "rustdoc"
            | "rustfmt"
            | "rustup_home"
            | "rustup_toolchain"
            | "cargo_home"
            | "cargo_target_dir"
    ) {
        return true;
    }
    lower.starts_with("ld_")
        || lower.starts_with("dyld_")
        || lower.starts_with("cargo_alias_")
        || lower.starts_with("cargo_build_")
        || lower.starts_with("git_")
}

fn is_bare_subcommand_word(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn is_unambiguous_help_invocation(raw_tokens: &[&str], max_subcommands: usize) -> bool {
    let args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    let Some((last, prefix)) = args.split_last() else {
        return false;
    };
    matches!(*last, "-h" | "--help")
        && prefix.len() <= max_subcommands
        && prefix.iter().all(|token| is_bare_subcommand_word(token))
}

fn is_clap_introspection_command(raw_tokens: &[&str]) -> bool {
    if is_unambiguous_help_invocation(raw_tokens, 2) {
        return true;
    }
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    match raw_args.as_slice() {
        ["--version" | "-V"] => true,
        ["help", rest @ ..] => {
            rest.len() <= 2 && rest.iter().all(|token| is_bare_subcommand_word(token))
        }
        _ => false,
    }
}

const CARGO_INTERNAL_SUBCOMMANDS: &[&str] = &[
    "add",
    "bench",
    "build",
    "check",
    "clean",
    "doc",
    "fetch",
    "fix",
    "generate-lockfile",
    "help",
    "info",
    "init",
    "install",
    "locate-project",
    "login",
    "logout",
    "metadata",
    "new",
    "owner",
    "package",
    "pkgid",
    "publish",
    "read-manifest",
    "remove",
    "report",
    "run",
    "rustc",
    "rustdoc",
    "search",
    "test",
    "tree",
    "uninstall",
    "update",
    "vendor",
    "verify-project",
    "version",
    "yank",
];

fn has_unsafe_cargo_flag(raw_args: &[&str]) -> bool {
    raw_args.iter().copied().any(|token| {
        matches!(token, "--config" | "-Z")
            || token.starts_with("--config=")
            || token.starts_with("-Z")
    })
}

fn is_cargo_read_command(tokens: &[&str], raw_tokens: &[&str]) -> bool {
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    if has_unsafe_cargo_flag(&raw_args) {
        return false;
    }
    match raw_args.as_slice() {
        ["-h" | "--help" | "--version" | "-V" | "--list"] => true,
        ["version"] | ["version", "-v" | "--verbose" | "-h" | "--help"] => true,
        ["help"] => true,
        ["help", target] => CARGO_INTERNAL_SUBCOMMANDS.contains(target),
        ["locate-project" | "read-manifest" | "verify-project", ..] => true,
        ["metadata", "-h" | "--help"] => true,
        ["metadata", ..] => tokens
            .iter()
            .skip(2)
            .copied()
            .take_while(|token| *token != "--")
            .any(|token| token == "--no-deps"),
        [sub, "-h" | "--help"] => {
            CARGO_INTERNAL_SUBCOMMANDS.contains(sub) || matches!(*sub, "clippy" | "fmt")
        }
        _ => false,
    }
}

fn is_rustc_read_command(tokens: &[&str], raw_tokens: &[&str]) -> bool {
    if is_unambiguous_help_invocation(raw_tokens, 0) {
        return true;
    }
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    if matches!(raw_args.as_slice(), ["--version" | "-V" | "-vV"]) {
        return true;
    }
    // Pure read-only `rustc --print <query>` without source files or output flags.
    let mut saw_print = false;
    let mut idx = 1;
    while let Some(token) = tokens.get(idx).copied() {
        if token == "--print" {
            let Some(kind) = tokens.get(idx + 1).copied() else {
                return false;
            };
            if !is_safe_rustc_print_kind(kind) {
                return false;
            }
            saw_print = true;
            idx += 2;
            continue;
        }
        if let Some(kind) = token.strip_prefix("--print=") {
            if !is_safe_rustc_print_kind(kind) {
                return false;
            }
            saw_print = true;
            idx += 1;
            continue;
        }
        if token == "--target" {
            if tokens.get(idx + 1).is_none() {
                return false;
            }
            idx += 2;
            continue;
        }
        if token.starts_with("--target=") || matches!(token, "-v" | "--verbose") {
            idx += 1;
            continue;
        }
        return false;
    }
    saw_print
}

fn is_safe_rustc_print_kind(kind: &str) -> bool {
    matches!(
        kind,
        "sysroot"
            | "target-list"
            | "host-tuple"
            | "cfg"
            | "relocation-models"
            | "code-models"
            | "target-cpus"
            | "target-features"
            | "calling-conventions"
            | "tls-models"
            | "native-static-libs"
            | "deployment-target"
    )
}

fn is_rustup_introspection_command(raw_tokens: &[&str]) -> bool {
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    match raw_args.as_slice() {
        ["--version" | "-V" | "-h" | "--help" | "help"] => true,
        [sub, "-h" | "--help"] => matches!(
            *sub,
            "show"
                | "update"
                | "check"
                | "default"
                | "toolchain"
                | "target"
                | "component"
                | "override"
                | "run"
                | "which"
                | "doc"
                | "man"
                | "self"
                | "set"
                | "completions"
                | "help"
        ),
        ["help", rest @ ..] => {
            rest.len() <= 2 && rest.iter().all(|token| is_bare_subcommand_word(token))
        }
        [
            "toolchain" | "target" | "component" | "override" | "default" | "self" | "show",
            subcmd,
            "-h" | "--help",
        ] if is_bare_subcommand_word(subcmd) => true,
        _ => false,
    }
}

fn is_rustup_read_command(tokens: &[&str], raw_tokens: &[&str]) -> bool {
    if is_rustup_introspection_command(raw_tokens) {
        return true;
    }
    let args: Vec<&str> = tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|t| !t.is_empty())
        .collect();
    match args.as_slice() {
        ["show", ..] | ["which", _] => true,
        ["toolchain", "list", ..] => true,
        ["target" | "component", "list", rest @ ..] => rest.contains(&"--installed"),
        _ => false,
    }
}

fn is_gh_read_query(raw_tokens: &[&str]) -> bool {
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    match raw_args.as_slice() {
        ["--version" | "-v" | "version" | "-h" | "--help" | "help"] => true,
        ["help", target] => matches!(
            *target,
            "alias"
                | "api"
                | "attestation"
                | "auth"
                | "browse"
                | "cache"
                | "codespace"
                | "completion"
                | "config"
                | "extension"
                | "gist"
                | "gpg-key"
                | "issue"
                | "label"
                | "org"
                | "pr"
                | "project"
                | "release"
                | "repo"
                | "ruleset"
                | "run"
                | "search"
                | "secret"
                | "ssh-key"
                | "status"
                | "variable"
                | "workflow"
        ),
        _ => false,
    }
}

fn is_uv_help_query(raw_tokens: &[&str]) -> bool {
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    match raw_args.as_slice() {
        ["-h" | "--help" | "help"] => true,
        [sub, "-h" | "--help"] => matches!(
            *sub,
            "run"
                | "init"
                | "add"
                | "remove"
                | "version"
                | "sync"
                | "lock"
                | "export"
                | "tree"
                | "tool"
                | "python"
                | "pip"
                | "venv"
                | "build"
                | "publish"
                | "cache"
                | "self"
                | "auth"
                | "workspace"
                | "help"
        ),
        ["help", rest @ ..] => {
            rest.len() <= 2 && rest.iter().all(|token| is_bare_subcommand_word(token))
        }
        [
            "pip" | "python" | "cache" | "self" | "auth" | "workspace",
            subcmd,
            "-h" | "--help",
        ] if is_bare_subcommand_word(subcmd) => true,
        _ => false,
    }
}

fn is_flat_tool_read_query(head: &str, raw_tokens: &[&str]) -> bool {
    if is_tool_query_command(raw_tokens)
        && matches!(
            head,
            "just"
                | "make"
                | "go"
                | "uv"
                | "ruff"
                | "pip"
                | "pip3"
                | "pytest"
                | "py.test"
                | "docker"
                | "podman"
                | "kubectl"
        )
    {
        return true;
    }
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    match head {
        "npm" | "pnpm" | "yarn" | "bun" | "node" => {
            matches!(raw_args.as_slice(), ["-h" | "--help" | "--version" | "-v"])
        }
        "go" => match raw_args.as_slice() {
            ["version"] => true,
            ["help", rest @ ..] => {
                rest.len() <= 3 && rest.iter().all(|token| is_bare_subcommand_word(token))
            }
            _ => false,
        },
        "uv" => is_uv_help_query(raw_tokens),
        "ruff" => is_unambiguous_help_invocation(raw_tokens, 1),
        _ => false,
    }
}

fn is_python_query_command(raw_tokens: &[&str]) -> bool {
    let head = command_basename(raw_tokens.first().copied().unwrap_or_default());
    if !matches!(head, "python" | "python3") {
        return false;
    }

    is_tool_query_command(raw_tokens)
}

pub(super) fn is_tool_query_command(raw_tokens: &[&str]) -> bool {
    let args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    matches!(
        args.as_slice(),
        ["-h" | "--help" | "--version" | "-V" | "-VV"]
    )
}

/// Read-only `openspec` subcommands. Everything else (`archive`, `init`,
/// `update`, `install`, `new`, `config`, `store`, `change`, ...) mutates
/// project or user state and stays outside `Read`.
const OPENSPEC_READ_SUBCOMMANDS: [&str; 11] = [
    "validate",
    "list",
    "show",
    "status",
    "doctor",
    "version",
    "view",
    "context",
    "schemas",
    "templates",
    "help",
];

fn is_openspec_read_command(tokens: &[&str], raw_tokens: &[&str]) -> bool {
    if is_unambiguous_help_invocation(raw_tokens, 2) {
        return true;
    }
    let raw_args: Vec<&str> = raw_tokens
        .iter()
        .skip(1)
        .copied()
        .filter(|token| !token.is_empty())
        .collect();
    if matches!(raw_args.as_slice(), ["--version" | "-V"]) {
        return true;
    }
    let mut index = 1;
    while let Some(token) = tokens.get(index).copied() {
        if token.is_empty() {
            index += 1;
            continue;
        }
        // An unknown leading flag could switch to a mutating mode; do not guess.
        if token.starts_with('-') {
            return false;
        }
        return OPENSPEC_READ_SUBCOMMANDS.contains(&token);
    }

    false
}

fn is_sed_safe_read_command(tokens: &[&str]) -> bool {
    let mut saw_script = false;
    let mut index = 1;
    while let Some(token) = tokens.get(index).copied() {
        if token == "--" {
            break;
        }
        if matches!(token, "-n" | "--quiet" | "--silent") {
            index += 1;
            continue;
        }
        if token == "-e" {
            let Some(script) = tokens.get(index + 1).copied() else {
                return false;
            };
            if !is_sed_safe_script(script) {
                return false;
            }
            saw_script = true;
            index += 2;
            continue;
        }
        if token.starts_with('-') {
            return false;
        }
        if !saw_script {
            if !is_sed_safe_script(token) {
                return false;
            }
            saw_script = true;
            index += 1;
            continue;
        }
        break;
    }

    saw_script
}

fn is_sed_safe_script(token: &str) -> bool {
    is_sed_line_range_print_script(token) || is_sed_substitute_script(token)
}

fn is_sed_line_range_print_script(token: &str) -> bool {
    let script = token.trim_matches(|ch| ch == '\'' || ch == '"');
    let Some(address) = script.strip_suffix('p') else {
        return false;
    };
    !address.is_empty()
        && address
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, ',' | '$'))
        && address.chars().any(|ch| ch.is_ascii_digit() || ch == '$')
}

fn is_sed_substitute_script(token: &str) -> bool {
    let script = token.trim_matches(|ch| ch == '\'' || ch == '"');
    let mut chars = script.chars();
    if chars.next() != Some('s') {
        return false;
    }

    let delimiter = match chars.next() {
        Some(ch) if !ch.is_ascii_alphanumeric() && !ch.is_ascii_whitespace() => ch,
        _ => return false,
    };
    let body: String = chars.collect();
    let mut delimiter_count = 0;
    let mut escaped = false;
    let mut tail_start = None;

    for (idx, ch) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == delimiter {
            delimiter_count += 1;
            if delimiter_count == 2 {
                tail_start = Some(idx + ch.len_utf8());
                break;
            }
        }
    }

    let Some(tail_index) = tail_start else {
        return false;
    };
    let tail = body[tail_index..].trim();
    !tail.contains('w') && !tail.contains('e')
}
