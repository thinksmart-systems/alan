#!/usr/bin/env python3
"""Change-aware fast verification loop for Alan.

Computes the exact set of modified workspace crates plus their transitive
reverse dependencies from `git diff` + untracked files, runs the parallel
static fast-check gate, and then runs clippy + nextest/cargo-test strictly on
affected packages (failing closed to full workspace on global config changes).
"""

from __future__ import annotations

import argparse
from collections import deque
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

GLOBAL_ESCALATION_FILES = {
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "clippy.toml",
    "rustfmt.toml",
    "deny.toml",
    "justfile",
}
GLOBAL_ESCALATION_PREFIXES = (".cargo/", ".config/")


def load_workspace_graph(root: Path) -> tuple[dict[str, Path], dict[str, set[str]]]:
    """Return (pkg_name -> rel_dir, pkg_name -> direct reverse-dep pkg names)."""
    cmd = ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
    proc = subprocess.run(cmd + ["--offline"], cwd=root, capture_output=True, text=True)
    if proc.returncode != 0:
        proc = subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True)
    meta = json.loads(proc.stdout)
    ws_ids = set(meta.get("workspace_members", []))
    pkgs = {p["name"]: p for p in meta["packages"] if p["id"] in ws_ids}
    pkg_dirs: dict[str, Path] = {}
    rev_deps: dict[str, set[str]] = {name: set() for name in pkgs}
    for name, pkg in pkgs.items():
        manifest = Path(pkg["manifest_path"]).resolve()
        pkg_dirs[name] = manifest.parent.relative_to(root.resolve())
        for dep in pkg.get("dependencies", []):
            dep_name = dep.get("name")
            if dep_name in pkgs and dep_name != name:
                rev_deps[dep_name].add(name)
    return pkg_dirs, rev_deps


def classify_changed_files(
    changed_files: list[str],
    pkg_dirs: dict[str, Path],
    rev_deps: dict[str, set[str]],
) -> dict:
    full_workspace = False
    direct_crates: set[str] = set()
    check_gui = False
    check_ios = False

    # Sort directories longest-first so nested crates match before ancestors.
    ordered_dirs = sorted(
        ((name, d.as_posix().rstrip("/") + "/") for name, d in pkg_dirs.items()),
        key=lambda item: len(item[1]),
        reverse=True,
    )

    for raw in changed_files:
        path = raw.replace("\\", "/")
        while path.startswith("./"):
            path = path[2:]
        if not path:
            continue
        if path in GLOBAL_ESCALATION_FILES or path.startswith(GLOBAL_ESCALATION_PREFIXES):
            full_workspace = True
            check_gui = True
            check_ios = True
            continue
        if path.startswith("apps/alan-gui/"):
            check_gui = True
            continue
        if path.startswith("apps/alan-ios/"):
            check_ios = True
            continue
        for name, prefix in ordered_dirs:
            if path.startswith(prefix):
                direct_crates.add(name)
                break

    # Transitive reverse-dependency closure inside the workspace.
    affected = set(direct_crates)
    queue = deque(direct_crates)
    while queue:
        cur = queue.popleft()
        for dependent in rev_deps.get(cur, ()):
            if dependent not in affected:
                affected.add(dependent)
                queue.append(dependent)

    # Standalone GUI/iOS apps depend on these shared protocol/transport crates.
    if affected & {"alan-ap", "alan-shell", "alan-agent-protocol"}:
        check_gui = True
        check_ios = True

    return {
        "full_workspace": full_workspace,
        "direct_crates": sorted(direct_crates),
        "affected_crates": sorted(affected),
        "check_gui": check_gui,
        "check_ios": check_ios,
    }


GIT_REPO_ENV_VARS = (
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
)


def _clean_git_env() -> dict[str, str]:
    """Return a copy of os.environ without git-hook repository overrides."""
    return {k: v for k, v in os.environ.items() if k not in GIT_REPO_ENV_VARS}


def resolve_diff_base(root: Path, base: str | None) -> str:
    """Resolve the git commit to diff against; fail closed if an explicit base does not exist."""
    env = _clean_git_env()
    if base is not None:
        if (
            subprocess.run(
                ["git", "rev-parse", "--verify", f"{base}^{{commit}}"],
                cwd=root,
                env=env,
                capture_output=True,
            ).returncode
            != 0
        ):
            raise ValueError(f"base ref `{base}` does not resolve to a commit")
        ref = base
    else:
        ref = ""
        for candidate in ("origin/main", "main"):
            if (
                subprocess.run(
                    ["git", "rev-parse", "--verify", f"{candidate}^{{commit}}"],
                    cwd=root,
                    env=env,
                    capture_output=True,
                ).returncode
                == 0
            ):
                ref = candidate
                break
        if not ref:
            raise ValueError("could not resolve default base ref (`origin/main` or `main`); pass `--base <ref>`")
    mb = subprocess.run(
        ["git", "merge-base", ref, "HEAD"],
        cwd=root,
        env=env,
        capture_output=True,
        text=True,
    )
    if mb.returncode != 0 or not mb.stdout.strip():
        raise ValueError(f"could not determine merge-base between `{ref}` and HEAD")
    return mb.stdout.strip()


def git_changed_files(root: Path, base: str | None) -> list[str]:
    files: set[str] = set()
    env = _clean_git_env()
    diff_base = resolve_diff_base(root, base)
    for args in (
        ["git", "diff", "--name-only", "--no-renames", diff_base],
        ["git", "ls-files", "--others", "--exclude-standard"],
    ):
        proc = subprocess.run(args, cwd=root, env=env, capture_output=True, text=True, check=True)
        for line in proc.stdout.splitlines():
            line = line.strip()
            if line:
                files.add(line)
    return sorted(files)


def run_step(label: str, cmd: list[str], cwd: Path) -> None:
    t0 = time.perf_counter()
    print(f"==> {label}: {' '.join(cmd)}", flush=True)
    proc = subprocess.run(cmd, cwd=cwd)
    dt = time.perf_counter() - t0
    if proc.returncode != 0:
        sys.exit(proc.returncode)
    print(f"    ok ({dt:.2f}s)", flush=True)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--base",
        default=None,
        help="Git ref to diff against (default: auto-resolve `origin/main` then `main`; fails closed if unresolved)",
    )
    parser.add_argument("--skip-static", action="store_true", help="Skip parallel static fast-check")
    parser.add_argument("--dry-run", action="store_true", help="Print resolved verification plan as JSON and exit")
    args = parser.parse_args(argv)

    root = Path(__file__).resolve().parent.parent
    pkg_dirs, rev_deps = load_workspace_graph(root)
    try:
        changed = git_changed_files(root, args.base)
    except ValueError as exc:
        sys.stderr.write(f"error: {exc}\n")
        return 2
    plan = classify_changed_files(changed, pkg_dirs, rev_deps)
    plan["changed_count"] = len(changed)

    if args.dry_run:
        print(json.dumps(plan, indent=2, sort_keys=True))
        return 0

    t_start = time.perf_counter()
    has_nextest = shutil.which("cargo-nextest") is not None

    if not args.skip_static:
        run_step("fast-check", ["just", "fast-check"], root)

    if plan["full_workspace"]:
        run_step(
            "clippy (full workspace)",
            ["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--", "-D", "warnings"],
            root,
        )
        test_cmd = (
            ["cargo", "nextest", "run", "--locked", "--workspace"]
            if has_nextest
            else ["cargo", "test", "--locked", "--workspace"]
        )
        run_step("tests (full workspace)", test_cmd, root)
    elif plan["affected_crates"]:
        pkg_flags: list[str] = []
        for pkg in plan["affected_crates"]:
            pkg_flags.extend(["-p", pkg])
        run_step(
            f"clippy ({len(plan['affected_crates'])} affected crates)",
            ["cargo", "clippy", "--locked", *pkg_flags, "--all-targets", "--", "-D", "warnings"],
            root,
        )
        test_cmd = (
            ["cargo", "nextest", "run", "--locked", *pkg_flags]
            if has_nextest
            else ["cargo", "test", "--locked", *pkg_flags]
        )
        run_step(f"tests ({len(plan['affected_crates'])} affected crates)", test_cmd, root)
    else:
        print("==> No root workspace Rust crates changed; skipping workspace cargo checks.")

    if plan["check_gui"] and (root / "apps" / "alan-gui" / "Cargo.toml").is_file():
        gui_manifest = str(root / "apps" / "alan-gui" / "Cargo.toml")
        run_step(
            "clippy (alan-gui)",
            ["cargo", "clippy", "--manifest-path", gui_manifest, "--locked", "--all-targets", "--", "-D", "warnings"],
            root,
        )
        gui_test = (
            ["cargo", "nextest", "run", "--manifest-path", gui_manifest, "--locked"]
            if has_nextest
            else ["cargo", "test", "--manifest-path", gui_manifest, "--locked"]
        )
        run_step("tests (alan-gui)", gui_test, root)

    if plan["check_ios"] and (root / "apps" / "alan-ios" / "Cargo.toml").is_file():
        ios_manifest = str(root / "apps" / "alan-ios" / "Cargo.toml")
        run_step(
            "clippy (alan-ios)",
            ["cargo", "clippy", "--manifest-path", ios_manifest, "--locked", "--all-targets", "--", "-D", "warnings"],
            root,
        )
        ios_test = (
            ["cargo", "nextest", "run", "--manifest-path", ios_manifest, "--locked"]
            if has_nextest
            else ["cargo", "test", "--manifest-path", ios_manifest, "--locked"]
        )
        run_step("tests (alan-ios)", ios_test, root)

    print(f"✅ Fast change-aware verify passed in {time.perf_counter() - t_start:.2f}s")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
