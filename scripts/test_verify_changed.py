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
        plan = MOD.classify_changed_files(["Cargo.lock"], self.pkg_dirs, self.rev_deps)
        self.assertTrue(plan["full_workspace"])

    def test_docs_only_change_skips_cargo_builds(self):
        plan = MOD.classify_changed_files(["docs/README.md"], self.pkg_dirs, self.rev_deps)
        self.assertFalse(plan["full_workspace"])
        self.assertEqual(plan["affected_crates"], [])
        self.assertFalse(plan["check_gui"])
        self.assertFalse(plan["check_ios"])


if __name__ == "__main__":
    unittest.main()
