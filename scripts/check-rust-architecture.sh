#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BASELINE="$ROOT/scripts/rust-dependency-baseline.txt"
BASELINE_REL="scripts/rust-dependency-baseline.txt"
export LC_ALL=C

cd "$ROOT"

exec python3 - "$ROOT" "$BASELINE" "$BASELINE_REL" "${1:-}" <<'PY'
import json
import os
import re
import subprocess
import sys

root, baseline_path, baseline_rel, mode = sys.argv[1:5]
failed = False

PKG_RE = re.compile(r"^(alan|alan-[a-z0-9-]+)$")
DEP_RE = re.compile(r"^alan-[a-z0-9-]+$")
FORBIDDEN_KERNEL_DEPS = (
    "alan-agent-engine",
    "alan-agent-protocol",
    "alan-llm",
    "alan-tools",
    "reqwest",
    "ratatui",
    "crossterm",
)
FORBIDDEN_KERNEL_SRC_RE = re.compile(
    r"alan_agent_engine|alan_agent_protocol|agent_capability|ViewModel|renderer_host"
)


def err(msg: str) -> None:
    global failed
    sys.stderr.write(msg + "\n")
    failed = True


def cargo_metadata(manifest: str | None = None) -> dict:
    base = ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
    if manifest is not None:
        base.extend(["--manifest-path", manifest])
    # Try --offline first for maximum speed; fall back if offline index is missing.
    for extra in (["--offline"], []):
        proc = subprocess.run(base + extra, cwd=root, capture_output=True, text=True)
        if proc.returncode == 0:
            return json.loads(proc.stdout)
        last_err = proc.stderr.strip()
    sys.stderr.write(f"error: cargo metadata failed: {last_err}\n")
    sys.exit(1)


def direct_normal_deps(pkg: dict) -> list[str]:
    names = {
        dep["name"]
        for dep in pkg.get("dependencies", [])
        if dep.get("kind") is None
    }
    return sorted(names)


def direct_alan_deps(pkg: dict) -> str:
    return " ".join(
        name for name in direct_normal_deps(pkg) if name == "alan" or name.startswith("alan-")
    )


def check_alan_gui_dependencies() -> None:
    gui_manifest = os.path.join(root, "apps", "alan-gui", "Cargo.toml")
    if not os.path.isfile(gui_manifest):
        return
    meta = cargo_metadata(gui_manifest)
    pkg = next((p for p in meta["packages"] if p["name"] == "alan-gui"), None)
    gui_actual = direct_alan_deps(pkg) if pkg is not None else ""
    gui_expected = "alan-agent-protocol alan-ap alan-shell"
    if gui_actual != gui_expected:
        err(
            "error: alan-gui normal Alan dependencies\n"
            f"  expected: {gui_expected or '<none>'}\n"
            f"  actual:   {gui_actual or '<none>'}"
        )


def parse_and_validate_baseline(text: str) -> list[tuple[str, list[str]]]:
    entries: list[tuple[str, list[str]]] = []
    local_failed = False
    prev_pkg = ""
    for lineno, raw in enumerate(text.splitlines(), start=1):
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        parts = raw.split("|")
        if len(parts) != 2:
            sys.stderr.write(
                f"error: dependency baseline line {lineno} must contain exactly one | separator\n"
            )
            local_failed = True
            continue
        pkg, deps_raw = parts
        if not PKG_RE.match(pkg):
            sys.stderr.write(
                f"error: dependency baseline line {lineno} has invalid package {pkg}\n"
            )
            local_failed = True
        if prev_pkg and pkg <= prev_pkg:
            sys.stderr.write(
                f"error: dependency baseline packages must be unique and sorted: {pkg}\n"
            )
            local_failed = True
        prev_pkg = pkg
        if deps_raw.startswith(" ") or deps_raw.endswith(" ") or "  " in deps_raw:
            sys.stderr.write(
                f"error: dependency baseline for {pkg} has invalid spacing\n"
            )
            local_failed = True
        deps = [d for d in deps_raw.split(" ") if d]
        prev_dep = ""
        for dep in deps:
            if dep == "alan":
                sys.stderr.write(
                    f"error: {pkg} cannot accept the root alan composition crate as a dependency\n"
                )
                local_failed = True
            elif not DEP_RE.match(dep):
                sys.stderr.write(
                    f"error: dependency baseline for {pkg} has invalid dependency {dep}\n"
                )
                local_failed = True
            if prev_dep and dep <= prev_dep:
                sys.stderr.write(
                    f"error: dependencies for {pkg} must be unique and sorted: {dep}\n"
                )
                local_failed = True
            prev_dep = dep
        entries.append((pkg, deps))
    if local_failed:
        sys.exit(1)
    return entries


if mode == "--gui-only":
    check_alan_gui_dependencies()
    if failed:
        sys.exit(1)
    print("Rust architecture dependency gate passed (alan-gui).")
    sys.exit(0)

with open(baseline_path, encoding="utf-8") as fh:
    current_entries = parse_and_validate_baseline(fh.read())

git_cmd = ["git"]
git_dir = os.environ.get("ALAN_QUALITY_GIT_DIR", "")
if git_dir:
    git_cmd.append(f"--git-dir={git_dir}")
base_ref = os.environ.get("ALAN_QUALITY_BASE_REF", "") or "HEAD"
if base_ref == "0000000000000000000000000000000000000000":
    base_ref = "HEAD"

if subprocess.run(git_cmd + ["cat-file", "-e", f"{base_ref}^{{commit}}"], cwd=root, capture_output=True).returncode != 0:
    sys.stderr.write(f"error: Rust dependency ratchet base is not a commit: {base_ref}\n")
    sys.exit(1)

if subprocess.run(git_cmd + ["cat-file", "-e", f"{base_ref}:{baseline_rel}"], cwd=root, capture_output=True).returncode == 0:
    base_text = subprocess.check_output(git_cmd + ["show", f"{base_ref}:{baseline_rel}"], cwd=root, text=True)
    prev_entries = parse_and_validate_baseline(base_text)
    previous = {(pkg, dep) for pkg, deps in prev_entries for dep in deps}
    ratchet_failed = False
    for pkg, deps in current_entries:
        for dep in deps:
            allowed_exception = (
                (pkg == "alan" and dep == "alan-terminal-ui")
                or (pkg == "alan-os-host" and dep in ("alan-tools", "alan-agent-protocol", "alan-branchfs"))
                or (pkg in ("alan-app-sdk", "alan-guest-mount") and dep == "alan-ap")
            )
            if not allowed_exception and (pkg, dep) not in previous:
                sys.stderr.write(f"error: Rust dependency allowance expanded: {pkg} -> {dep}\n")
                ratchet_failed = True
    if ratchet_failed:
        sys.exit(1)
else:
    print(f"Rust dependency ratchet baseline established relative to {base_ref}.")

meta = cargo_metadata()
workspace_ids = set(meta.get("workspace_members", []))
ws_packages = {
    pkg["name"]: pkg
    for pkg in meta["packages"]
    if pkg["id"] in workspace_ids
}

expected_packages = sorted({pkg for pkg, _ in current_entries})
actual_packages = sorted(ws_packages.keys())
if actual_packages != expected_packages:
    err(
        "error: Rust architecture inventory does not cover the complete workspace\n"
        "  expected inventory:\n" + "\n".join(expected_packages) + "\n"
        "  actual workspace:\n" + "\n".join(actual_packages)
    )

for pkg_name, expected_deps in current_entries:
    expected_str = " ".join(expected_deps)
    pkg = ws_packages.get(pkg_name)
    actual_str = direct_alan_deps(pkg) if pkg is not None else ""
    if actual_str != expected_str:
        err(
            f"error: {pkg_name} normal Alan dependencies\n"
            f"  expected: {expected_str or '<none>'}\n"
            f"  actual:   {actual_str or '<none>'}"
        )

kernel_pkg = ws_packages.get("alan-kernel")
if kernel_pkg is not None:
    kernel_deps = set(direct_normal_deps(kernel_pkg))
    for forbidden in FORBIDDEN_KERNEL_DEPS:
        if forbidden in kernel_deps:
            err(f"error: alan-kernel must not depend on {forbidden}")

kernel_src = os.path.join(root, "crates", "kernel", "src")
if os.path.isdir(kernel_src):
    hits = []
    for dirpath, _, filenames in os.walk(kernel_src):
        for fname in sorted(filenames):
            fpath = os.path.join(dirpath, fname)
            rel = os.path.relpath(fpath, root).replace(os.sep, "/")
            try:
                with open(fpath, encoding="utf-8", errors="ignore") as fh:
                    for lineno, line in enumerate(fh, start=1):
                        if FORBIDDEN_KERNEL_SRC_RE.search(line):
                            hits.append(f"{rel}:{lineno}:{line.rstrip()}")
            except OSError:
                continue
    if hits:
        sys.stderr.write("\n".join(hits) + "\n")
        err("error: alan-kernel source references a forbidden runtime or renderer concept")

check_alan_gui_dependencies()

if failed:
    sys.exit(1)

print("Rust architecture dependency gate passed.")
PY
