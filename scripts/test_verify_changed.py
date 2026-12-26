#!/usr/bin/env python3
"""Unit tests for scripts/verify-changed.py dependency closure & escalation."""

import importlib.util
from pathlib import Path
import unittest

SCRIPT = Path(__file__).resolve().with_name("verify-changed.py")
SPEC = importlib.util.spec_from_file_location("verify_changed", SCRIPT)
MOD = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MOD)


class VerifyChangedTests(unittest.TestCase):
    def setUp(self):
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
        import subprocess, tempfile

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            subprocess.run(["git", "init", "-q", str(repo)], check=True)
            subprocess.run(["git", "-C", str(repo), "config", "user.email", "t@alan.local"], check=True)
            subprocess.run(["git", "-C", str(repo), "config", "user.name", "T"], check=True)
            (repo / "README.md").write_text("hi\n")
            subprocess.run(["git", "-C", str(repo), "add", "README.md"], check=True)
            subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "init"], check=True)
            with self.assertRaisesRegex(ValueError, "does not resolve to a commit"):
                MOD.resolve_diff_base(repo, "origin/nonexistent-branch")

    def test_renamed_file_across_crates_includes_source_and_dest(self):
        import subprocess, tempfile

        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            subprocess.run(["git", "init", "-q", str(repo)], check=True)
            subprocess.run(["git", "-C", str(repo), "config", "user.email", "t@alan.local"], check=True)
            subprocess.run(["git", "-C", str(repo), "config", "user.name", "T"], check=True)
            (repo / "crates/ap/tests").mkdir(parents=True)
            (repo / "crates/alan/tests").mkdir(parents=True)
            src = repo / "crates/ap/tests/example.rs"
            src.write_text("fn main() {}\n")
            subprocess.run(["git", "-C", str(repo), "add", "."], check=True)
            subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "init"], check=True)
            base_sha = subprocess.check_output(
                ["git", "-C", str(repo), "rev-parse", "HEAD"], text=True
            ).strip()
            subprocess.run(
                ["git", "-C", str(repo), "mv", "crates/ap/tests/example.rs", "crates/alan/tests/example.rs"],
                check=True,
            )
            subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "move"], check=True)
            changed = MOD.git_changed_files(repo, base_sha)
            self.assertIn("crates/ap/tests/example.rs", changed)
            self.assertIn("crates/alan/tests/example.rs", changed)
            plan = MOD.classify_changed_files(changed, self.pkg_dirs, self.rev_deps)
            self.assertIn("alan-ap", plan["affected_crates"])
            self.assertTrue(plan["check_gui"])
            self.assertTrue(plan["check_ios"])

    def test_docs_only_change_skips_cargo_builds(self):
        plan = MOD.classify_changed_files(["docs/README.md"], self.pkg_dirs, self.rev_deps)
        self.assertFalse(plan["full_workspace"])
        self.assertEqual(plan["affected_crates"], [])
        self.assertFalse(plan["check_gui"])
        self.assertFalse(plan["check_ios"])


if __name__ == "__main__":
    unittest.main()
