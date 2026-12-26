#!/usr/bin/env python3
"""Unit tests for scripts/verify-changed.py dependency closure & escalation."""

import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().with_name("verify-changed.py")
SPEC = importlib.util.spec_from_file_location("verify_changed", SCRIPT)
MOD = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MOD)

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
    """Return os.environ stripped of git-hook repository override variables."""
    return {k: v for k, v in os.environ.items() if k not in GIT_REPO_ENV_VARS}


def _git(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True, env=_clean_git_env())


def _git_output(repo: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", "-C", str(repo), *args], text=True, env=_clean_git_env()
    ).strip()


def _init_temp_repo(repo: Path, *, email: str = "t@alan.local", name: str = "T") -> None:
    subprocess.run(["git", "init", "-q", str(repo)], check=True, env=_clean_git_env())
    _git(repo, "config", "user.email", email)
    _git(repo, "config", "user.name", name)


class VerifyChangedTests(unittest.TestCase):
    def setUp(self):
        # Isolate temp-repo tests from inherited git-hook env vars (`GIT_DIR`, etc.).
        env_patch = patch.dict(os.environ, _clean_git_env(), clear=True)
        env_patch.start()
        self.addCleanup(env_patch.stop)
        self.pkg_dirs = {
            "alan-ap": Path("crates/ap"),
            "alan-kernel": Path("crates/kernel"),
            "alan-shell": Path("crates/shell"),
            "alan-os-host": Path("crates/os-host"),
            "alan": Path("crates/alan"),
        }
        self.rev_deps = {
            "alan-ap": {"alan-kernel", "alan-shell"},
            "alan-kernel": {"alan-os-host"},
            "alan-shell": {"alan-os-host", "alan"},
            "alan-os-host": {"alan"},
            "alan": set(),
        }

    def test_leaf_crate_change_checks_only_leaf(self):
        plan = MOD.classify_changed_files(["crates/alan/src/main.rs"], self.pkg_dirs, self.rev_deps)
        self.assertFalse(plan["full_workspace"])
        self.assertEqual(plan["affected_crates"], ["alan"])
        self.assertFalse(plan["check_gui"])
        self.assertFalse(plan["check_ios"])

    def test_shared_protocol_crate_propagates_to_reverse_deps_and_apps(self):
        plan = MOD.classify_changed_files(["crates/ap/src/lib.rs"], self.pkg_dirs, self.rev_deps)
        self.assertFalse(plan["full_workspace"])
        self.assertEqual(
            plan["affected_crates"],
            ["alan", "alan-ap", "alan-kernel", "alan-os-host", "alan-shell"],
        )
        self.assertTrue(plan["check_gui"])
        self.assertTrue(plan["check_ios"])

    def test_standalone_gui_change_skips_root_workspace(self):
        plan = MOD.classify_changed_files(["apps/alan-gui/src/remote.rs"], self.pkg_dirs, self.rev_deps)
        self.assertFalse(plan["full_workspace"])
        self.assertEqual(plan["affected_crates"], [])
        self.assertTrue(plan["check_gui"])
        self.assertFalse(plan["check_ios"])

    def test_global_cargo_file_escalates_fail_closed(self):
        for path in ("Cargo.lock", "Cargo.toml", "rust-toolchain.toml"):
            plan = MOD.classify_changed_files([path], self.pkg_dirs, self.rev_deps)
            self.assertTrue(plan["full_workspace"], path)
            self.assertTrue(plan["check_gui"], path)
            self.assertTrue(plan["check_ios"], path)

    def test_hidden_dot_config_dirs_preserve_leading_dot_and_escalate(self):
        for path in (".cargo/config.toml", "./.cargo/config.toml", ".config/nextest.toml"):
            plan = MOD.classify_changed_files([path], self.pkg_dirs, self.rev_deps)
            self.assertTrue(plan["full_workspace"], path)
            self.assertTrue(plan["check_gui"], path)
            self.assertTrue(plan["check_ios"], path)

    def test_unresolved_explicit_base_ref_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            _init_temp_repo(repo)
            (repo / "README.md").write_text("hi\n")
            _git(repo, "add", "README.md")
            _git(repo, "commit", "-q", "-m", "init")
            with self.assertRaisesRegex(ValueError, "does not resolve to a commit"):
                MOD.resolve_diff_base(repo, "origin/nonexistent-branch")

    def test_renamed_file_across_crates_includes_source_and_dest(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            _init_temp_repo(repo)
            (repo / "crates/ap/tests").mkdir(parents=True)
            (repo / "crates/alan/tests").mkdir(parents=True)
            src = repo / "crates/ap/tests/example.rs"
            src.write_text("fn main() {}\n")
            _git(repo, "add", ".")
            _git(repo, "commit", "-q", "-m", "init")
            base_sha = _git_output(repo, "rev-parse", "HEAD")
            _git(repo, "mv", "crates/ap/tests/example.rs", "crates/alan/tests/example.rs")
            _git(repo, "commit", "-q", "-m", "move")
            changed = MOD.git_changed_files(repo, base_sha)
            self.assertIn("crates/ap/tests/example.rs", changed)
            self.assertIn("crates/alan/tests/example.rs", changed)
            plan = MOD.classify_changed_files(changed, self.pkg_dirs, self.rev_deps)
            self.assertIn("alan-ap", plan["affected_crates"])
            self.assertTrue(plan["check_gui"])
            self.assertTrue(plan["check_ios"])

    def test_git_dir_in_parent_env_does_not_corrupt_external_repo_or_fail_tests(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sentinel = root / "sentinel"
            _init_temp_repo(sentinel, email="sentinel@example.invalid", name="Sentinel")
            (sentinel / "README.md").write_text("sentinel\n")
            _git(sentinel, "add", "README.md")
            _git(sentinel, "commit", "-q", "-m", "sentinel init")

            sentinel_git_dir = sentinel / ".git"
            sentinel_config_path = sentinel_git_dir / "config"
            config_before = sentinel_config_path.read_text()

            poisoned_env = _clean_git_env()
            poisoned_env.update(
                {
                    "GIT_DIR": str(sentinel_git_dir),
                    "GIT_WORK_TREE": str(sentinel),
                    "GIT_INDEX_FILE": str(sentinel_git_dir / "index"),
                    "GIT_COMMON_DIR": str(sentinel_git_dir),
                    "GIT_OBJECT_DIRECTORY": str(sentinel_git_dir / "objects"),
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES": str(sentinel_git_dir / "objects"),
                    "GIT_PREFIX": "nested/",
                }
            )

            # 1. Running the temp-repo tests in a child process with poisoned git-hook
            #    env vars must pass and leave the external repo's .git/config untouched.
            proc = subprocess.run(
                [
                    sys.executable,
                    str(Path(__file__).resolve()),
                    "VerifyChangedTests.test_unresolved_explicit_base_ref_fails_closed",
                    "VerifyChangedTests.test_renamed_file_across_crates_includes_source_and_dest",
                ],
                env=poisoned_env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"test_verify_changed failed under poisoned GIT_DIR:\n{proc.stdout}\n{proc.stderr}",
            )
            config_after = sentinel_config_path.read_text()
            self.assertEqual(config_after, config_before)
            self.assertNotIn("t@alan.local", config_after)
            self.assertEqual(_git_output(sentinel, "config", "--get", "core.bare"), "false")

            # 2. verify-changed.py functions themselves must resolve against their explicit
            #    `root` argument even when GIT_DIR points elsewhere in os.environ.
            target = root / "target"
            _init_temp_repo(target)
            (target / "a.txt").write_text("v1\n")
            _git(target, "add", "a.txt")
            _git(target, "commit", "-q", "-m", "target init")
            base_sha = _git_output(target, "rev-parse", "HEAD")
            (target / "b.txt").write_text("v2\n")
            with patch.dict(os.environ, poisoned_env, clear=True):
                self.assertEqual(MOD.resolve_diff_base(target, base_sha), base_sha)
                self.assertEqual(MOD.git_changed_files(target, base_sha), ["b.txt"])

    def test_docs_only_change_skips_cargo_builds(self):
        plan = MOD.classify_changed_files(["docs/README.md"], self.pkg_dirs, self.rev_deps)
        self.assertFalse(plan["full_workspace"])
        self.assertEqual(plan["affected_crates"], [])
        self.assertFalse(plan["check_gui"])
        self.assertFalse(plan["check_ios"])


if __name__ == "__main__":
    unittest.main()
