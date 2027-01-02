#!/usr/bin/env bash
set -euo pipefail

# Isolate temp git repos from inherited git hook and CI quality-gate env vars.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR ALAN_QUALITY_BASE_REF ALAN_QUALITY_GIT_DIR

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp_root="$(mktemp -d /tmp/alan-governance-tests.XXXXXX)"
trap 'rm -rf "$tmp_root"' EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

init_git_repo() {
    local dir="$1"
    git -C "$dir" init -q
    git -C "$dir" config user.email "test@alan.local"
    git -C "$dir" config user.name "Alan Test"
}

commit_all() {
    local dir="$1"
    local msg="$2"
    git -C "$dir" add -A
    git -C "$dir" commit -q -m "$msg"
}

expect_pass() {
    local label="$1"
    shift
    local output
    if ! output="$("$@" 2>&1)"; then
        fail "$label: expected pass, got failure:\n$output"
    fi
}

expect_fail() {
    local label="$1"
    local expected_substr="$2"
    shift 2
    local output
    if output="$("$@" 2>&1)"; then
        fail "$label: expected failure containing '$expected_substr', but passed"
    fi
    if [[ "$output" != *"$expected_substr"* ]]; then
        fail "$label: output did not contain '$expected_substr':\n$output"
    fi
}

# ---------------------------------------------------------------------------
# 1. check-rust-source-size.sh
# ---------------------------------------------------------------------------
make_size_case() {
    local dir="$tmp_root/size-$1"
    mkdir -p "$dir/scripts" "$dir/crates/demo/src" "$dir/apps/alan-gui/src"
    cp "$repo_root/scripts/check-rust-source-size.sh" "$dir/scripts/"
    printf '# baseline\n' > "$dir/scripts/rust-source-size-baseline.txt"
    printf 'pub fn ok() {}\n' > "$dir/crates/demo/src/lib.rs"
    init_git_repo "$dir"
    commit_all "$dir" "initial"
    printf '%s' "$dir"
}

write_lines() {
    local file="$1"
    local count="$2"
    awk -v n="$count" 'BEGIN { for (i = 1; i <= n; i++) printf "// line %d\n", i }' > "$file"
}

size_clean="$(make_size_case clean)"
expect_pass "source-size clean" bash "$size_clean/scripts/check-rust-source-size.sh"

size_new_over="$(make_size_case new-over)"
write_lines "$size_new_over/crates/demo/src/big.rs" 1005
expect_fail "source-size new file >1000 lines" "new Rust files must be <= 1000 lines" \
    bash "$size_new_over/scripts/check-rust-source-size.sh"

gui="$(make_size_case gui)"
source_path=apps/alan-gui/src/app.rs
ledger="$gui/scripts/rust-source-size-baseline.txt"
gate="$gui/scripts/check-rust-source-size.sh"
write_lines "$gui/$source_path" 1500
expect_fail "GUI oversized addition" "new Rust files" bash "$gate"
printf '%s 1500\n' "$source_path" >> "$ledger"
expect_fail "GUI new debt with ledger" "new Rust source-size debt entry" bash "$gate"
printf '# baseline\n' > "$ledger"
commit_all "$gui" "before GUI adoption"
printf '# baseline\n%s 1500\n' "$source_path" > "$ledger"
expect_pass "GUI adopts only base debt" bash "$gate"
commit_all "$gui" "existing GUI debt"
expect_pass "GUI untouched debt" bash "$gate"
printf '// edited\n' > "$gui/$source_path"
write_lines "$gui/rest" 1499
cat "$gui/rest" >> "$gui/$source_path"
expect_fail "GUI same-size edit" "must shrink" bash "$gate"
write_lines "$gui/$source_path" 1499
expect_fail "GUI stale maximum" "update the baseline" bash "$gate"
printf '# baseline\n%s 1499\n' "$source_path" > "$ledger"
expect_pass "GUI ratchet tightened" bash "$gate"
commit_all "$gui" "lower GUI maximum"
write_lines "$gui/$source_path" 1500
printf '# baseline\n%s 1500\n' "$source_path" > "$ledger"
expect_fail "GUI growth with ledger" "debt grew" bash "$gate"
rm "$gui/$source_path"
expect_fail "GUI orphaned entry" "no longer exists" bash "$gate"
printf '# baseline\n' > "$ledger"
expect_pass "GUI retired debt" bash "$gate"

size_grew="$(make_size_case grew)"
write_lines "$size_grew/crates/demo/src/legacy.rs" 1010
printf 'crates/demo/src/legacy.rs 1010\n' >> "$size_grew/scripts/rust-source-size-baseline.txt"
commit_all "$size_grew" "with legacy debt"
expect_pass "source-size existing debt exact match" bash "$size_grew/scripts/check-rust-source-size.sh"

write_lines "$size_grew/crates/demo/src/legacy.rs" 1020
printf '# baseline\ncrates/demo/src/legacy.rs 1020\n' > "$size_grew/scripts/rust-source-size-baseline.txt"
expect_fail "source-size debt grew" "source-size debt grew from 1010 to 1020 lines" \
    bash "$size_grew/scripts/check-rust-source-size.sh"

size_stale="$(make_size_case stale)"
write_lines "$size_stale/crates/demo/src/legacy.rs" 1010
printf 'crates/demo/src/legacy.rs 1010\n' >> "$size_stale/scripts/rust-source-size-baseline.txt"
commit_all "$size_stale" "with legacy debt"
write_lines "$size_stale/crates/demo/src/legacy.rs" 500
expect_fail "source-size stale debt" "remove its debt entry now that it is <= 1000" \
    bash "$size_stale/scripts/check-rust-source-size.sh"

# ---------------------------------------------------------------------------
# 2. check-rust-architecture.sh
# ---------------------------------------------------------------------------
make_arch_case() {
    local dir="$tmp_root/arch-$1"
    mkdir -p "$dir/scripts" "$dir/crates/ap/src" "$dir/crates/kernel/src" "$dir/crates/llm/src"
    cp "$repo_root/scripts/check-rust-architecture.sh" "$dir/scripts/"
    cat > "$dir/Cargo.toml" <<'EOF'
[workspace]
members = ["crates/ap", "crates/kernel", "crates/llm"]
resolver = "2"
EOF
    cat > "$dir/crates/ap/Cargo.toml" <<'EOF'
[package]
name = "alan-ap"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn ap_ok() {}\n' > "$dir/crates/ap/src/lib.rs"
    cat > "$dir/crates/kernel/Cargo.toml" <<'EOF'
[package]
name = "alan-kernel"
version = "0.1.0"
edition = "2024"

[dependencies]
alan-ap = { path = "../ap" }
EOF
    printf 'pub fn kernel_ok() {}\n' > "$dir/crates/kernel/src/lib.rs"
    cat > "$dir/crates/llm/Cargo.toml" <<'EOF'
[package]
name = "alan-llm"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn llm_ok() {}\n' > "$dir/crates/llm/src/lib.rs"
    (cd "$dir" && cargo generate-lockfile --offline >/dev/null 2>&1)
    cat > "$dir/scripts/rust-dependency-baseline.txt" <<'EOF'
# baseline
alan-ap|
alan-kernel|alan-ap
alan-llm|
EOF
    init_git_repo "$dir"
    commit_all "$dir" "initial"
    printf '%s' "$dir"
}

arch_clean="$(make_arch_case clean)"
expect_pass "architecture clean" bash "$arch_clean/scripts/check-rust-architecture.sh"

arch_forbidden_src="$(make_arch_case forbidden-src)"
printf 'use alan_agent_engine::Foo;\n' > "$arch_forbidden_src/crates/kernel/src/lib.rs"
expect_fail "architecture forbidden kernel source" "forbidden runtime or renderer concept" \
    bash "$arch_forbidden_src/scripts/check-rust-architecture.sh"

arch_ratchet="$(make_arch_case ratchet)"
cat > "$arch_ratchet/scripts/rust-dependency-baseline.txt" <<'EOF'
# baseline
alan-ap|
alan-kernel|alan-ap alan-llm
alan-llm|
EOF
expect_fail "architecture dependency ratchet expansion" "Rust dependency allowance expanded: alan-kernel -> alan-llm" \
    bash "$arch_ratchet/scripts/check-rust-architecture.sh"

arch_guest="$(make_arch_case guest)"
printf 'alan-ap|\nalan-guest-mount|alan-ap alan-kernel\nalan-kernel|alan-ap\nalan-llm|\n' > "$arch_guest/scripts/rust-dependency-baseline.txt"
expect_fail "guest helper may only depend on aP" "Rust dependency allowance expanded: alan-guest-mount -> alan-kernel" \
    bash "$arch_guest/scripts/check-rust-architecture.sh"

arch_mismatch="$(make_arch_case mismatch)"
cat >> "$arch_mismatch/crates/kernel/Cargo.toml" <<'EOF'
alan-llm = { path = "../llm" }
EOF
(cd "$arch_mismatch" && cargo generate-lockfile --offline >/dev/null 2>&1)
expect_fail "architecture forbidden kernel dep" "alan-kernel must not depend on alan-llm" \
    bash "$arch_mismatch/scripts/check-rust-architecture.sh"

make_gui_arch_case() {
    local dir="$tmp_root/arch-gui-$1"
    mkdir -p "$dir/scripts" "$dir/crates/ap/src" "$dir/crates/shell/src" \
        "$dir/crates/agent-protocol/src" "$dir/crates/sysfs/src" "$dir/crates/llm/src" "$dir/apps/alan-gui/src"
    cp "$repo_root/scripts/check-rust-architecture.sh" "$dir/scripts/"
    cat > "$dir/crates/ap/Cargo.toml" <<'EOF'
[package]
name = "alan-ap"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn ap_ok() {}\n' > "$dir/crates/ap/src/lib.rs"
    cat > "$dir/crates/shell/Cargo.toml" <<'EOF'
[package]
name = "alan-shell"
version = "0.1.0"
edition = "2024"

[dependencies]
alan-ap = { path = "../ap" }
EOF
    printf 'pub fn shell_ok() {}\n' > "$dir/crates/shell/src/lib.rs"
    cat > "$dir/crates/agent-protocol/Cargo.toml" <<'EOF'
[package]
name = "alan-agent-protocol"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn proto_ok() {}\n' > "$dir/crates/agent-protocol/src/lib.rs"
    cat > "$dir/crates/sysfs/Cargo.toml" <<'EOF'
[package]
name = "alan-sysfs"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn sysfs_ok() {}\n' > "$dir/crates/sysfs/src/lib.rs"
    cat > "$dir/crates/llm/Cargo.toml" <<'EOF'
[package]
name = "alan-llm"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn llm_ok() {}\n' > "$dir/crates/llm/src/lib.rs"
    cat > "$dir/apps/alan-gui/Cargo.toml" <<'EOF'
[package]
name = "alan-gui"
version = "0.1.0"
edition = "2024"

[workspace]
resolver = "2"

[dependencies]
alan-ap = { path = "../../crates/ap" }
alan-shell = { path = "../../crates/shell" }
alan-agent-protocol = { path = "../../crates/agent-protocol" }
alan-sysfs = { path = "../../crates/sysfs" }
EOF
    printf 'pub fn gui_ok() {}\n' > "$dir/apps/alan-gui/src/lib.rs"
    (cd "$dir/apps/alan-gui" && cargo generate-lockfile --offline >/dev/null 2>&1)
    printf '%s' "$dir"
}

arch_gui_clean="$(make_gui_arch_case clean)"
expect_pass "architecture alan-gui clean" \
    bash "$arch_gui_clean/scripts/check-rust-architecture.sh" --gui-only

arch_gui_forbidden="$(make_gui_arch_case forbidden)"
cat >> "$arch_gui_forbidden/apps/alan-gui/Cargo.toml" <<'EOF'
alan-llm = { path = "../../crates/llm" }
EOF
(cd "$arch_gui_forbidden/apps/alan-gui" && cargo generate-lockfile --offline >/dev/null 2>&1)
expect_fail "architecture alan-gui forbidden dep" "alan-gui normal Alan dependencies" \
    bash "$arch_gui_forbidden/scripts/check-rust-architecture.sh" --gui-only

make_comp_arch_case() {
    local dir="$tmp_root/arch-comp-$1"
    mkdir -p "$dir/scripts" "$dir/crates/ap/src" "$dir/crates/sysfs/src" \
        "$dir/crates/llm/src" "$dir/apps/alan-comp/src"
    cp "$repo_root/scripts/check-rust-architecture.sh" "$dir/scripts/"
    cat > "$dir/crates/ap/Cargo.toml" <<'EOF'
[package]
name = "alan-ap"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn ap_ok() {}\n' > "$dir/crates/ap/src/lib.rs"
    cat > "$dir/crates/sysfs/Cargo.toml" <<'EOF'
[package]
name = "alan-sysfs"
version = "0.1.0"
edition = "2024"

[dependencies]
alan-ap = { path = "../ap" }
EOF
    printf 'pub fn sysfs_ok() {}\n' > "$dir/crates/sysfs/src/lib.rs"
    cat > "$dir/crates/llm/Cargo.toml" <<'EOF'
[package]
name = "alan-llm"
version = "0.1.0"
edition = "2024"
EOF
    printf 'pub fn llm_ok() {}\n' > "$dir/crates/llm/src/lib.rs"
    cat > "$dir/apps/alan-comp/Cargo.toml" <<'EOF'
[package]
name = "alan-comp"
version = "0.1.0"
edition = "2024"

[workspace]
resolver = "3"

[dependencies]
alan-ap = { path = "../../crates/ap" }
alan-sysfs = { path = "../../crates/sysfs" }
EOF
    printf 'pub fn comp_ok() {}\n' > "$dir/apps/alan-comp/src/lib.rs"
    (cd "$dir/apps/alan-comp" && cargo generate-lockfile --offline >/dev/null 2>&1)
    printf '%s' "$dir"
}

arch_comp_clean="$(make_comp_arch_case clean)"
expect_pass "architecture alan-comp clean" \
    bash "$arch_comp_clean/scripts/check-rust-architecture.sh" --comp-only

arch_comp_forbidden="$(make_comp_arch_case forbidden)"
cat >> "$arch_comp_forbidden/apps/alan-comp/Cargo.toml" <<'EOF'
alan-llm = { path = "../../crates/llm" }
EOF
(cd "$arch_comp_forbidden/apps/alan-comp" && cargo generate-lockfile --offline >/dev/null 2>&1)
expect_fail "architecture alan-comp forbidden dep" "alan-comp normal Alan dependencies" \
    bash "$arch_comp_forbidden/scripts/check-rust-architecture.sh" --comp-only

# ---------------------------------------------------------------------------
# 3. check-host-source-boundaries.sh
# ---------------------------------------------------------------------------
make_boundary_case() {
    local dir="$tmp_root/boundary-$1"
    mkdir -p "$dir/scripts" "$dir/packaging" "$dir/crates/agent-engine/src" "$dir/crates/demo/src"
    cp "$repo_root/scripts/check-host-source-boundaries.sh" "$dir/scripts/"
    printf 'pub fn rollout_ok() {}\n' > "$dir/crates/agent-engine/src/rollout.rs"
    printf 'pub fn demo_ok() {}\n' > "$dir/crates/demo/src/lib.rs"
    printf '#!/usr/bin/env bash\necho ok\n' > "$dir/packaging/ok.sh"
    printf '%s' "$dir"
}

boundary_clean="$(make_boundary_case clean)"
expect_pass "host-source-boundaries clean" bash "$boundary_clean/scripts/check-host-source-boundaries.sh"

boundary_implicit="$(make_boundary_case implicit-path)"
printf 'const P: &str = ".%s/runtime";\n' "alan" > "$boundary_implicit/crates/demo/src/lib.rs"
expect_fail "host-source-boundaries implicit path" "implicit Host-directory source or runtime path found" \
    bash "$boundary_implicit/scripts/check-host-source-boundaries.sh"

boundary_cwd="$(make_boundary_case rollout-cwd)"
printf 'pub fn bad() { let _ = std::env::current_dir(); }\n' > "$boundary_cwd/crates/agent-engine/src/rollout.rs"
expect_fail "host-source-boundaries rollout current_dir" "rollout metadata must use Alan OS cwd" \
    bash "$boundary_cwd/scripts/check-host-source-boundaries.sh"

boundary_scope="$(make_boundary_case skill-scope)"
printf 'const S: &str = "SkillScope::Repo";\n' > "$boundary_scope/crates/agent-engine/src/skills.rs"
expect_fail "host-source-boundaries skill scope" "implicit Skill source scope found" \
    bash "$boundary_scope/scripts/check-host-source-boundaries.sh"

boundary_legacy_home="$(make_boundary_case legacy-home)"
printf '#!/usr/bin/env bash\necho "%s/.%s"\n' '$HOME' 'alan' > "$boundary_legacy_home/packaging/bad.sh"
expect_fail "host-source-boundaries legacy home" "legacy Alan home is still used" \
    bash "$boundary_legacy_home/scripts/check-host-source-boundaries.sh"

expect_pass "source-size all-zero base ref fallback" \
    env ALAN_QUALITY_BASE_REF="0000000000000000000000000000000000000000" \
    bash "$repo_root/scripts/check-rust-source-size.sh"

# ---------------------------------------------------------------------------
# 4. check-dead-exports.mjs
# ---------------------------------------------------------------------------
expect_pass "dead-exports unit tests" \
    node "$repo_root/scripts/test_dead_exports.mjs"

# ---------------------------------------------------------------------------
# 5. pre-push must let quality checks create independent Git repositories.
# ---------------------------------------------------------------------------
(
    export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
    outer="$tmp_root/outer"
    linked="$tmp_root/linked"
    remote="$tmp_root/remote.git"
    export fixture="$tmp_root/inner"
    mkdir -p "$outer/.githooks" "$outer/scripts"
    init_git_repo "$outer"
    git -C "$outer" config core.hooksPath .githooks
    cp "$repo_root/.githooks/pre-push" "$outer/.githooks/"
    cat >"$outer/scripts/check-quality.sh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
git init -q "$fixture"
git -C "$fixture" config user.name "Fixture"
if [[ "$(git -C "$fixture" config user.name)" != Fixture ]]; then
    echo "fixture inherited the push command's identity" >&2
    exit 1
fi
SH
    chmod +x "$outer/scripts/check-quality.sh"
    commit_all "$outer" initial
    git -C "$outer" worktree add -q --detach "$linked"
    git init -q --bare "$remote"
    cp "$outer/.git/config" "$tmp_root/before"

    expect_pass "pre-push from linked worktree" \
        git -C "$linked" -c user.name=PushCaller push -q "$remote" HEAD:refs/heads/topic
    cmp -s "$tmp_root/before" "$outer/.git/config" || fail "pre-push changed shared Git config"
    [[ "$(git -C "$fixture" config --local user.name)" == Fixture ]] || fail "missing fixture identity"
)

printf 'Governance script self-tests passed.\n'
