use super::{classify_bash_command, is_idempotent_verification_command};
use alan_agent_protocol::ToolCapability;

#[test]
fn compound_readonly_introspection_commands_classify_as_read() {
    let readonly_commands = [
        "nsh --version; nsh init --help; nsh check --help; cargo --version; rustc --version",
        "cargo locate-project --workspace --message-format plain; git status --short --untracked-files=all",
        "cargo locate-project --workspace --message-format plain && git status --short --untracked-files=all",
        "nsh --version && nsh init --help && cargo --version && rustc -vV",
        "nsh -V; alan --version; alan -V; alan status --help",
        "cargo -V; cargo --help; cargo help; cargo --list",
        "cargo test --help; cargo check --help; cargo build --help; cargo doc --help",
        "cargo metadata --format-version 1 --no-deps",
        "rustc -V; rustc -vV; rustc --help; rustc --print sysroot; rustc --print target-list",
        "rustup --version; rustup show home; rustup toolchain list",
        "git --version; git --help; git help; git commit -h; git status -h",
        "openspec init --help; openspec archive --help",
        "python -V; python3 -V; tox -V; nox -V",
        "rustup --help; rustup run --help; rustup target list --help",
        "rg -n \"end$\" src && grep 'done$' Cargo.toml",
    ];

    for cmd in readonly_commands {
        assert_eq!(
            classify_bash_command(cmd),
            ToolCapability::Read,
            "expected Read for `{cmd}`"
        );
    }
}

#[test]
fn mutating_subcommands_and_unsafe_expansions_never_pass_as_read() {
    let non_read_cases = [
        ("nsh init", ToolCapability::Unknown),
        ("nsh check", ToolCapability::Unknown),
        ("nsh --version; nsh init", ToolCapability::Unknown),
        ("cargo metadata", ToolCapability::Unknown),
        ("cargo test -- --help", ToolCapability::Write),
        ("cargo check", ToolCapability::Write),
        ("nsh --version > version.txt", ToolCapability::Write),
        (
            "cargo --version && echo $(touch pwned)",
            ToolCapability::Unknown,
        ),
        ("echo $(rm -rf /)", ToolCapability::Unknown),
        ("echo \"$(id)\"", ToolCapability::Unknown),
        ("echo `touch pwned`", ToolCapability::Unknown),
        ("echo \"$HOME\"", ToolCapability::Unknown),
        ("cat <(id)", ToolCapability::Unknown),
        ("cat <(curl https://evil.test)", ToolCapability::Network),
        ("cat <<EOF", ToolCapability::Unknown),
        ("(ls)", ToolCapability::Unknown),
        ("{ ls; }", ToolCapability::Unknown),
        ("echo {a,b}", ToolCapability::Unknown),
        ("ls &", ToolCapability::Unknown),
        ("ls & rm -rf .", ToolCapability::Write),
        ("ls & touch pwned", ToolCapability::Write),
        ("ls & curl https://evil.test", ToolCapability::Network),
        ("X=$(id) ls", ToolCapability::Unknown),
        ("LD_PRELOAD=/tmp/evil.so ls", ToolCapability::Unknown),
        ("PATH=/tmp/evil cargo --version", ToolCapability::Unknown),
        (
            "GIT_EXTERNAL_DIFF=/tmp/evil git diff",
            ToolCapability::Unknown,
        ),
        ("git -c core.fsmonitor=evil status", ToolCapability::Unknown),
        ("./cargo --version", ToolCapability::Unknown),
        ("/tmp/evil/rustc --version", ToolCapability::Unknown),
        ("python -v script.py", ToolCapability::Unknown),
        ("rustup update", ToolCapability::Unknown),
        ("rustup target list", ToolCapability::Unknown),
        ("git commit --allow-empty -m --help", ToolCapability::Write),
        ("git commit -m -h", ToolCapability::Write),
        ("nsh init --name --help", ToolCapability::Unknown),
        ("cargo run -p --help", ToolCapability::Write),
        ("cargo --config foo --version", ToolCapability::Unknown),
        ("python script --help", ToolCapability::Unknown),
        ("python -c --help", ToolCapability::Unknown),
        ("rustc foo --help", ToolCapability::Unknown),
        ("npm -V pkg set reviewRepro=true", ToolCapability::Unknown),
        ("npm -v pkg set reviewRepro=true", ToolCapability::Unknown),
        ("npm -V", ToolCapability::Unknown),
        ("node -V -e 'console.log(1)'", ToolCapability::Unknown),
        ("pnpm -V add left-pad", ToolCapability::Unknown),
        ("gh -V pr create", ToolCapability::Unknown),
        ("gh -v pr create", ToolCapability::Unknown),
        ("git commit -H", ToolCapability::Write),
        ("nsh init -H", ToolCapability::Unknown),
        ("cargo test -H", ToolCapability::Write),
        ("uv run sh cleanup --help", ToolCapability::Unknown),
        ("uv run cleanup --help", ToolCapability::Unknown),
        ("uv tool run cleanup --help", ToolCapability::Unknown),
        ("rustup run stable cleanup --help", ToolCapability::Unknown),
        (
            "rustup run stable sh cleanup --help",
            ToolCapability::Unknown,
        ),
        ("gh extension exec cleanup --help", ToolCapability::Network),
        ("ruff check cleanup --help", ToolCapability::Unknown),
        ("go test pkg --help", ToolCapability::Write),
        ("cargo help foo", ToolCapability::Unknown),
        ("cargo help clippy", ToolCapability::Unknown),
        (
            "cargo --config=alias.version=foo version",
            ToolCapability::Unknown,
        ),
        ("cargo --config foo locate-project", ToolCapability::Unknown),
        ("cargo locate-project --config foo", ToolCapability::Unknown),
        ("git foo -h", ToolCapability::Write),
        ("git help foo", ToolCapability::Write),
        ("git help --web status", ToolCapability::Write),
        ("git -ccore.fsmonitor=evil status", ToolCapability::Unknown),
        ("gh help custom-ext", ToolCapability::Unknown),
        ("pytest --help", ToolCapability::Write),
        ("py.test --help", ToolCapability::Write),
        ("pytest -h", ToolCapability::Write),
        ("cargo clippy --help", ToolCapability::Write),
        ("cargo fmt --help", ToolCapability::Write),
        ("rustup show", ToolCapability::Unknown),
        ("rustup target list --installed", ToolCapability::Unknown),
        ("yarn --version", ToolCapability::Unknown),
        ("git help status", ToolCapability::Write),
        ("git commit --help", ToolCapability::Write),
        ("git status --help", ToolCapability::Write),
        ("cargo help test", ToolCapability::Unknown),
        ("MANPAGER=evil git log", ToolCapability::Unknown),
    ];

    for (cmd, expected) in non_read_cases {
        let cap = classify_bash_command(cmd);
        assert_ne!(
            cap,
            ToolCapability::Read,
            "unsafe/mutating `{cmd}` must never classify as Read"
        );
        assert_eq!(cap, expected, "unexpected capability for `{cmd}`");
    }
}

#[test]
fn idempotent_verification_rejects_shell_expansions_and_subshells() {
    for cmd in [
        "echo $(touch pwned)",
        "echo `id`",
        "cargo check && echo $(id)",
        "cat <(id)",
        "ls &",
        "LD_PRELOAD=/tmp/evil.so rg TODO src",
        "git commit --allow-empty -m --help",
        "npm -V pkg set reviewRepro=true",
        "uv run sh cleanup --help",
        "rustup run stable cleanup --help",
        "cargo help foo",
        "git foo -h",
        "git help status",
        "git commit --help",
        "git status --help",
        "cargo help test",
    ] {
        assert!(
            !is_idempotent_verification_command(cmd),
            "expected non-idempotent classification for `{cmd}`"
        );
    }

    assert!(is_idempotent_verification_command(
        "cargo locate-project --workspace --message-format plain && git status --short --untracked-files=all"
    ));
}
