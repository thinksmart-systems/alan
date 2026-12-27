# alan - Development Tasks

# List available commands
default:
    @just --list

# Run tests (uses cargo-nextest when installed, falls back to cargo test)
test:
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v cargo-nextest >/dev/null 2>&1; then
        python3 scripts/build_artifacts.py run -- cargo nextest run --locked --workspace
    else
        python3 scripts/build_artifacts.py run -- cargo test --locked --workspace
    fi

# Mount-table lock discipline tests, with tokio task ids in the output
lock-discipline:
    RUSTFLAGS="--cfg tokio_unstable" cargo test -p alan-kernel --lib mountfs::lock_discipline_tests -- --nocapture

# Run the canonical non-mutating quality gate and workspace tests
check: quality test
    @echo "✅ All checks passed"

# Format code
fmt:
    cargo fmt --all
    cargo fmt --manifest-path apps/alan-gui/Cargo.toml --all
    cargo fmt --manifest-path apps/alan-ios/Cargo.toml --all

# Check formatting
fmt-check:
    cargo fmt --all -- --check
    cargo fmt --manifest-path apps/alan-gui/Cargo.toml --all -- --check
    cargo fmt --manifest-path apps/alan-ios/Cargo.toml --all -- --check

# Check Rust source-size ratchet (1,000-line target)
source-size:
    ./scripts/check-rust-source-size.sh

# Check Rust workspace and GUI crate dependency architecture
arch:
    ./scripts/check-rust-architecture.sh

# Check high-risk pub Rust exports for zero non-test production callers
dead-exports:
    python3 scripts/check-dead-exports.py

# Reject implicit Host-directory sources and ambient Host cwd in runtime metadata
guard-host-source-boundaries:
    ./scripts/check-host-source-boundaries.sh

# Check canonical specs, active changes, and OpenSpec schema instructions
guard-openspec-current-surfaces:
    bash scripts/check-openspec-current-surfaces.sh

# Fast (<3s) parallel static inner-loop gate for coding agents
fast-check:
    #!/usr/bin/env bash
    set -euo pipefail
    python3 - <<'PY'
    from concurrent.futures import ThreadPoolExecutor, as_completed
    import subprocess, sys
    checks = [
        ("ast-check", ["just", "ast-check"]),
        ("source-size", ["./scripts/check-rust-source-size.sh"]),
        ("arch", ["./scripts/check-rust-architecture.sh"]),
        ("host-boundaries", ["./scripts/check-host-source-boundaries.sh"]),
        ("dead-exports", ["python3", "scripts/check-dead-exports.py"]),
        ("openspec-surface", ["bash", "scripts/check-openspec-current-surfaces.sh"]),
    ]
    failures = []
    with ThreadPoolExecutor(max_workers=len(checks)) as pool:
        futs = {pool.submit(subprocess.run, cmd, capture_output=True, text=True): name for name, cmd in checks}
        for fut in as_completed(futs):
            name = futs[fut]
            res = fut.result()
            if res.returncode != 0:
                failures.append((name, res.returncode, res.stdout, res.stderr))
    if failures:
        for name, rc, out, err in sorted(failures):
            sys.stderr.write(f"\n=== FAILED: {name} (exit {rc}) ===\n{out}{err}")
        sys.exit(1)
    print("✅ Fast static checks passed (6 parallel gates)")
    PY

# Change-aware fast verification loop (static fast-check + affected crates clippy & nextest)
verify-fast base="":
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ -n "{{base}}" ]]; then
        python3 scripts/verify-changed.py --base "{{base}}"
    else
        python3 scripts/verify-changed.py
    fi

# Run OpenSpec guard fixtures, current-surface checks, and strict validation
openspec-check:
    bash scripts/test-openspec-current-surfaces.sh
    bash scripts/check-openspec-current-surfaces.sh
    openspec validate --all
    openspec validate --changes --strict

# Run the canonical non-mutating repository quality gate
quality:
    ./scripts/check-quality.sh

# Keep the familiar lint entry point aligned with the canonical quality gate
lint: quality

# Check dependency licenses, advisories, bans, and sources via cargo-deny
deny:
    cargo deny check
    cargo deny --manifest-path apps/alan-gui/Cargo.toml check
    cargo deny --manifest-path apps/alan-ios/Cargo.toml --config scripts/alan-ios-deny.toml check

# Run Quint formal specification typecheck, trace tests, and bounded invariant simulation (parallel)
formal-check:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! command -v quint >/dev/null 2>&1; then
        printf 'error: quint is not installed (install via: npm install -g @informalsystems/quint@0.35.0)\n' >&2
        exit 1
    fi
    python3 - <<'PY'
    from concurrent.futures import ThreadPoolExecutor, as_completed
    import subprocess, sys

    specs = [
        ("formal/mountfs_lifecycle.qnt", False),
        ("formal/agent_transition.qnt", True),
        ("formal/ios_pairing_lifecycle.qnt", True),
        ("formal/remote_delegation.qnt", True),
        ("formal/taint_and_takeover.qnt", True),
    ]

    def run_spec(item):
        spec, has_tests = item
        cmds = [["quint", "typecheck", spec]]
        if has_tests:
            cmds.append(["quint", "test", "--backend=typescript", spec])
        cmds.append(["quint", "run", "--backend=typescript", "--invariant=safetyInv", "--max-samples=1000", "--max-steps=50", spec])
        for cmd in cmds:
            proc = subprocess.run(cmd, capture_output=True, text=True)
            if proc.returncode != 0:
                return spec, proc.returncode, proc.stdout, proc.stderr
        return spec, 0, "", ""

    failures = []
    with ThreadPoolExecutor(max_workers=len(specs)) as pool:
        for fut in as_completed([pool.submit(run_spec, s) for s in specs]):
            spec, rc, out, err = fut.result()
            if rc != 0:
                failures.append((spec, rc, out, err))
    if failures:
        for spec, rc, out, err in sorted(failures):
            sys.stderr.write(f"\n=== FAILED: {spec} (exit {rc}) ===\n{out}{err}")
        sys.exit(1)
    print("✅ All 5 Quint specs passed in parallel")
    PY

# Symbolically check reachable lifecycle states through four transitions (Java 21).
formal-verify:
    quint verify --backend=apalache --apalache-version=0.62.4 --invariant=safetyInv --max-steps=4 formal/mountfs_lifecycle.qnt
    quint verify --backend=apalache --apalache-version=0.62.4 --invariant=safetyInv --max-steps=4 formal/agent_transition.qnt
    quint verify --backend=apalache --apalache-version=0.62.4 --invariant=safetyInv --max-steps=4 formal/ios_pairing_lifecycle.qnt
    quint verify --backend=apalache --apalache-version=0.62.4 --invariant=safetyInv --max-steps=4 formal/remote_delegation.qnt
    quint verify --backend=apalache --apalache-version=0.62.4 --invariant=safetyInv --max-steps=4 formal/taint_and_takeover.qnt

# Run structural Rust & TypeScript AST checks via ast-grep
ast-check:
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v ast-grep >/dev/null 2>&1; then
        AST_GREP=ast-grep
    elif command -v sg >/dev/null 2>&1 && sg --version 2>/dev/null | grep -qi "ast-grep"; then
        AST_GREP=sg
    else
        printf 'error: ast-grep is not installed (install via: brew install ast-grep or cargo install ast-grep)\n' >&2
        exit 1
    fi
    "$AST_GREP" test -c ast-grep/sgconfig.yml
    "$AST_GREP" scan -c ast-grep/sgconfig.yml crates apps/alan-gui/src apps/alan-ios/src services/apns-wake-bridge/src

# Check standalone fuzz targets compile
fuzz-check:
    cargo check --manifest-path fuzz/Cargo.toml

# Audit unused Rust dependencies via cargo-machete
unused-deps:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! command -v cargo-machete >/dev/null 2>&1; then
        printf 'error: cargo-machete is not installed (install via: cargo install cargo-machete)\n' >&2
        exit 1
    fi
    cargo machete
    cargo machete apps/alan-gui
    cargo machete apps/alan-ios

# Install the versioned git hooks (pre-commit and pre-push) for this checkout
install-hooks:
    git config core.hooksPath .githooks
    @echo "Installed repository hooks from .githooks"

# Show coverage summary in terminal
coverage:
    CARGO_LLVM_COV_TARGET_DIR=target/llvm-cov-target python3 scripts/build_artifacts.py run --target-dir target/llvm-cov-target -- cargo llvm-cov --workspace --summary-only

# Show detailed coverage with uncovered lines
coverage-detail:
    CARGO_LLVM_COV_TARGET_DIR=target/llvm-cov-target python3 scripts/build_artifacts.py run --target-dir target/llvm-cov-target -- cargo llvm-cov --workspace

# Generate HTML coverage report (target/coverage/html)
coverage-html:
    CARGO_LLVM_COV_TARGET_DIR=target/llvm-cov-target python3 scripts/build_artifacts.py run --target-dir target/llvm-cov-target -- cargo llvm-cov --workspace --html --output-dir target/coverage

# Build release
build:
    python3 scripts/build_artifacts.py run -- cargo build --release

# Install the standalone foreground CLI locally
install:
    ./scripts/install-cli.sh

# Validate the standalone CLI installer and archive contract
standalone-distribution-test:
    ./scripts/test-standalone-cli-distribution.sh

# Run offline zero-rebuild beta-to-stable promotion tests
promote-test:
    python3 scripts/test_release_manifest.py
    python3 scripts/test-promote-release.py

# Check standalone release inputs without assembling an app bundle
release-check:
    python3 scripts/build_artifacts.py run -- cargo check --locked -p alan --bin alan

# Build and archive the standalone CLI release
release:
    ./scripts/assemble-cli-release.sh

# Uninstall the owned standalone CLI without removing stores
uninstall:
    ./scripts/uninstall-cli.sh

# Report exact build output roots and ownership without changing them
cache-status *args:
    python3 scripts/build_artifacts.py status {{args}}

# Preview cleanup; use `just cache-clean --apply` to remove eligible idle output
cache-clean *args:
    python3 scripts/build_artifacts.py clean {{args}}

# Keep the familiar clean entry point non-destructive by default
clean: cache-clean

# Mock smoke tests (CI safe, no LLM needed)
smoke:
    python3 scripts/build_artifacts.py run -- cargo test -p alan --test smoke_test -- --nocapture

# Live provider protocol harness (ignored tests + explicit opt-in env)
live-providers:
    bash scripts/live-provider-harness.sh

# Live runtime smoke (ignored tests + explicit opt-in env)
live-runtime-smoke:
    bash scripts/live-runtime-smoke.sh

# Run autonomy harness scenarios (all)
harness-autonomy:
    bash scripts/harness/run_autonomy_suite.sh

# Run only CI-blocking autonomy harness scenarios
harness-autonomy-ci:
    bash scripts/harness/run_autonomy_suite.sh --ci-blocking

# Offline product E2E and behavior checks using a fresh native GUI and Host (macOS)
product-gate:
    python3 -B scripts/harness/product_gate.py

# Run self-eval profile regression in local mode
self-eval:
    bash scripts/harness/run_self_eval_suite.sh --mode local

# Run self-eval profile regression in CI gate mode
self-eval-ci:
    bash scripts/harness/run_self_eval_suite.sh --mode ci

# Run self-eval profile regression in nightly mode
self-eval-nightly:
    bash scripts/harness/run_self_eval_suite.sh --mode nightly

# Run repo-worker smoke loop
repo-worker-smoke:
    bash scripts/repo-worker/run_smoke.sh --mode local

# Run repo-worker harness scenarios (all)
harness-repo-worker:
    bash scripts/harness/run_repo_worker_suite.sh

# Run only CI-blocking repo-worker harness scenarios
harness-repo-worker-ci:
    bash scripts/harness/run_repo_worker_suite.sh --ci-blocking

# Run compaction harness scenarios (all)
harness-compaction:
    bash scripts/harness/run_compaction_suite.sh

# Run only CI-blocking compaction harness scenarios
harness-compaction-ci:
    bash scripts/harness/run_compaction_suite.sh --ci-blocking

# Coding agent verification loop (run after code changes; smoke_test runs inside `just test`)
verify: quality test
    @echo "✅ Core flows verified"

# Full local verification
verify-full: verify
    @echo "✅ Full verification passed"
