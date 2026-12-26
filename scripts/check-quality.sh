#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

for command in cargo git openspec python3 rg rustc; do
    if ! command -v "$command" >/dev/null 2>&1; then
        printf 'error: repository quality gate requires %s on PATH\n' "$command" >&2
        exit 1
    fi
done

host_target="$(rustc -vV | awk '/^host: / { print $2 }')"
if [[ -z "$host_target" ]]; then
    printf 'error: could not resolve the host Rust target\n' >&2
    exit 1
fi
quality_target_dir="${ALAN_QUALITY_TARGET_DIR:-$ROOT/target/quality-gate}"
# Keep intermediate output within the same quality isolation boundary.
export CARGO_BUILD_BUILD_DIR="$quality_target_dir"
# Quality-gate builds are verification outputs (not iterative dev loops);
# disabling incremental artifacts matches CI/task builds, maximizes sccache
# reuse across worktrees, and keeps per-worktree target/quality-gate compact.
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
# shellcheck source=scripts/cargo-cli-output.sh
source "$ROOT/scripts/cargo-cli-output.sh"
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    alan_cli_build_lease "$ROOT" "$quality_target_dir" quality "$ROOT/scripts/check-quality.sh"
fi
alan_binary="$quality_target_dir/$host_target/debug/alan"
export CARGO_BUILD_TARGET="$host_target"
export CARGO_TARGET_DIR="$quality_target_dir"

# Phase 1: Run all independent static, governance, OpenSpec, and Python script
# checks in parallel so they finish in a few seconds instead of serially.
python3 - "$ROOT" <<'PY'
from concurrent.futures import ThreadPoolExecutor, as_completed
import os
import subprocess
import sys

root = sys.argv[1]
checks = [
    ("check-rust-source-size", [f"{root}/scripts/check-rust-source-size.sh"]),
    ("check-rust-architecture", [f"{root}/scripts/check-rust-architecture.sh"]),
    ("test-governance-scripts", [f"{root}/scripts/test-governance-scripts.sh"]),
    ("check-dead-exports", ["python3", f"{root}/scripts/check-dead-exports.py"]),
    ("test_cargo_cli_output", ["python3", f"{root}/scripts/test_cargo_cli_output.py"]),
    ("test_build_artifacts", ["python3", f"{root}/scripts/test_build_artifacts.py"]),
    ("test_service_scratch", ["python3", f"{root}/scripts/test_service_scratch.py"]),
    ("test_verify_changed", ["python3", f"{root}/scripts/test_verify_changed.py"]),
    ("test_release_manifest", ["python3", f"{root}/scripts/test_release_manifest.py"]),
    ("test-promote-release", ["python3", f"{root}/scripts/test-promote-release.py"]),
    (
        "test_repeated_development_fixtures",
        ["python3", "-m", "unittest", "discover", "-s", f"{root}/scripts/harness", "-p", "test_repeated_development_fixtures.py"],
    ),
    (
        "test_joint_recovery",
        ["python3", "-m", "unittest", "discover", "-s", f"{root}/scripts/harness", "-p", "test_joint_recovery.py"],
    ),
    (
        "test_delivery_support",
        ["python3", "-m", "unittest", "discover", "-s", f"{root}/scripts/harness", "-p", "test_delivery_support.py"],
    ),
    ("check-host-source-boundaries", [f"{root}/scripts/check-host-source-boundaries.sh"]),
    ("check-openspec-current-surfaces", ["bash", f"{root}/scripts/check-openspec-current-surfaces.sh"]),
]

def run_one(item):
    name, cmd = item
    proc = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
    return name, proc.returncode, proc.stdout, proc.stderr

failures = []
max_workers = min(len(checks), max(4, (os.cpu_count() or 4)))
with ThreadPoolExecutor(max_workers=max_workers) as pool:
    futures = [pool.submit(run_one, item) for item in checks]
    for fut in as_completed(futures):
        name, rc, out, err = fut.result()
        if rc != 0:
            failures.append((name, rc, out, err))

if failures:
    for name, rc, out, err in sorted(failures):
        sys.stderr.write(f"\n=== FAILED: {name} (exit {rc}) ===\n")
        if out:
            sys.stderr.write(out)
        if err:
            sys.stderr.write(err)
    sys.exit(1)
print(f"Parallel static & script checks passed ({len(checks)} suites).")
PY

# Phase 2: Cargo quality & standalone CLI packaging checks.
"$ROOT/scripts/check-rust-quality.sh"
cargo build --locked -p alan --bin alan
"$ROOT/scripts/check-standalone-cli.sh" "$alan_binary"
# Exercise packaging without rebuilding an optimized binary in the PR gate.
ALAN_STANDALONE_TARGET_DIR="$quality_target_dir" \
ALAN_CLI_SOURCE="$alan_binary" \
ALAN_RELEASE_BINARY="$alan_binary" \
ALAN_BUILD_PROFILE=debug \
ALAN_SKIP_BUILD=1 \
    "$ROOT/scripts/test-standalone-cli-distribution.sh"

printf 'Repository quality gate passed.\n'
