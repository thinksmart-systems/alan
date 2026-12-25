#!/usr/bin/env python3
"""Unit tests for scripts/check-dead-exports.py."""

from __future__ import annotations

import importlib.util
import pathlib
import subprocess
import sys
import tempfile
import unittest

SCRIPT_PATH = pathlib.Path(__file__).resolve().parent / "check-dead-exports.py"


def _load_checker():
    spec = importlib.util.spec_from_file_location("check_dead_exports", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


CHECKER = _load_checker()


class DeadExportCheckerTests(unittest.TestCase):
    def _write_file(self, root: pathlib.Path, rel: str, content: str) -> None:
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    def test_flags_unwired_pub_async_confirm_fn(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            self._write_file(
                root,
                "crates/demo/src/lib.rs",
                """
                pub struct Service;
                impl Service {
                    pub async fn confirm_foo(&self, id: &str) -> bool {
                        !id.is_empty()
                    }
                }
                #[cfg(test)]
                mod tests {
                    use super::*;
                    async fn only_called_in_test(s: &Service) {
                        let _ = s.confirm_foo("req-1").await;
                    }
                }
                """,
            )
            violations, allowlisted, _ = CHECKER.analyze_workspace(root)
            self.assertEqual(allowlisted, [])
            self.assertEqual(
                [(v.rel_path, v.symbol, v.kind) for v in violations],
                [("crates/demo/src/lib.rs", "confirm_foo", "fn")],
            )

    def test_passes_when_called_from_non_test_code(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            self._write_file(
                root,
                "crates/demo/src/lib.rs",
                """
                pub struct Service;
                impl Service {
                    pub async fn confirm_foo(&self, id: &str) -> bool {
                        !id.is_empty()
                    }
                }
                """,
            )
            self._write_file(
                root,
                "crates/cli/src/main.rs",
                """
                async fn run(svc: &demo::Service) {
                    let _ = svc.confirm_foo("req-1").await;
                }
                """,
            )
            violations, _, _ = CHECKER.analyze_workspace(root)
            self.assertEqual(violations, [])

    def test_passes_when_gated_by_cfg_test_or_test_utils(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            self._write_file(
                root,
                "crates/demo/src/lib.rs",
                """
                #[cfg(test)]
                pub async fn confirm_foo() {}

                #[cfg(any(test, feature = "test-utils"))]
                #[derive(Debug, Default)]
                pub struct MemoryFakePlatform;

                #[cfg(test)]
                mod test_only {
                    pub async fn approve_secret() {}
                }
                """,
            )
            violations, _, _ = CHECKER.analyze_workspace(root)
            self.assertEqual(violations, [])

    def test_ignores_doc_comments_strings_reexports_and_self_impls(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            self._write_file(
                root,
                "crates/demo/src/platform.rs",
                """
                /// In-memory fake [`MemoryDemoPlatform`].
                pub struct MemoryDemoPlatform;

                impl Default for MemoryDemoPlatform {
                    fn default() -> Self {
                        MemoryDemoPlatform::new()
                    }
                }

                impl MemoryDemoPlatform {
                    pub fn new() -> Self { Self }
                }

                pub fn mention_in_string() -> &'static str {
                    "MemoryDemoPlatform confirm_bar"
                }

                pub async fn confirm_bar() {}
                """,
            )
            self._write_file(
                root,
                "crates/demo/src/lib.rs",
                """
                pub mod platform;
                pub use platform::{MemoryDemoPlatform, confirm_bar};
                """,
            )
            violations, _, _ = CHECKER.analyze_workspace(root)
            self.assertEqual(
                [(v.rel_path, v.symbol) for v in violations],
                [
                    ("crates/demo/src/platform.rs", "MemoryDemoPlatform"),
                    ("crates/demo/src/platform.rs", "confirm_bar"),
                ],
            )

    def test_flags_c_abi_and_allows_explicit_allowlist_entry(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            self._write_file(
                root,
                "apps/alan-ios/src/lib.rs",
                """
                #[unsafe(no_mangle)]
                pub unsafe extern "C" fn alan_ios_on_demo(ptr: *const u8) {
                    let _ = ptr;
                }
                """,
            )
            # Without allowlist -> flagged
            violations, _, _ = CHECKER.analyze_workspace(root)
            self.assertEqual(
                [(v.rel_path, v.symbol, v.kind) for v in violations],
                [("apps/alan-ios/src/lib.rs", "alan_ios_on_demo", "c_abi")],
            )

            # With allowlist -> passes cleanly
            allowlist = root / "scripts/dead-export-allowlist.txt"
            self._write_file(
                root,
                "scripts/dead-export-allowlist.txt",
                "apps/alan-ios/src/lib.rs|alan_ios_on_demo|Invoked by iOS host delegate\n",
            )
            violations, allowlisted, _ = CHECKER.analyze_workspace(root, allowlist)
            self.assertEqual(violations, [])
            self.assertEqual(len(allowlisted), 1)

    def test_dead_coordinator_factory_does_not_mask_dead_coordinator_type(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            self._write_file(
                root,
                "crates/engine/src/lib.rs",
                """
                pub struct DemoCoordinator;
                impl DemoCoordinator {
                    pub fn new() -> Self { Self }
                }
                """,
            )
            self._write_file(
                root,
                "crates/host/src/lib.rs",
                """
                use engine::DemoCoordinator;
                pub fn demo_coordinator() -> DemoCoordinator {
                    DemoCoordinator::new()
                }
                """,
            )
            violations, _, _ = CHECKER.analyze_workspace(root)
            self.assertEqual(
                [(v.rel_path, v.symbol) for v in violations],
                [
                    ("crates/engine/src/lib.rs", "DemoCoordinator"),
                    ("crates/host/src/lib.rs", "demo_coordinator"),
                ],
            )

    def test_cli_exit_codes_and_malformed_allowlist(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            self._write_file(
                root,
                "crates/demo/src/lib.rs",
                "pub async fn confirm_foo() {}\n",
            )
            fail_run = subprocess.run(
                [sys.executable, str(SCRIPT_PATH), "--root", str(root)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(fail_run.returncode, 1)
            self.assertIn("confirm_foo", fail_run.stderr)

            bad_allowlist = root / "bad.txt"
            bad_allowlist.write_text("missing-pipes-line\n", encoding="utf-8")
            bad_run = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "--root",
                    str(root),
                    "--allowlist",
                    str(bad_allowlist),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(bad_run.returncode, 1)
            self.assertIn("expected `<rel_path>|<symbol>|<reason>`", bad_run.stderr)


if __name__ == "__main__":
    unittest.main()
