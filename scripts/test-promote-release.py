#!/usr/bin/env python3
"""Offline unit and CLI tests for scripts/promote-release.py."""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
from pathlib import Path
import plistlib
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

SCRIPTS_DIR = Path(__file__).resolve().parent
PROMOTE_SCRIPT = SCRIPTS_DIR / "promote-release.py"

SPEC = importlib.util.spec_from_file_location("promote_release", PROMOTE_SCRIPT)
assert SPEC is not None and SPEC.loader is not None
promote_mod = importlib.util.module_from_spec(SPEC)
sys.modules["promote_release"] = promote_mod
SPEC.loader.exec_module(promote_mod)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_git(repo: Path, *args: str) -> str:
    proc = subprocess.run(
        ["git", "-C", str(repo), *args],
        env=promote_mod.sanitized_git_env(),
        capture_output=True,
        text=True,
        check=True,
    )
    return proc.stdout.strip()


class PromoteReleaseTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="alan-promote-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.origin_repo = self.root / "origin.git"
        self.repo_root = self.root / "repo"
        self.beta_dir = self.root / "beta-assets"
        self.output_dir = self.root / "stable-assets"
        self.beta_release_json = self.root / "beta-release.json"
        self.beta_dir.mkdir()

        self.stable_version = "0.1.15"
        self.beta_version = "0.1.15-beta.20261226.400"
        self.target_sha = self._init_git_repo(self.stable_version)
        self.commit = self.target_sha[:7]

    def _init_git_repo(self, workspace_version: str) -> str:
        subprocess.run(
            ["git", "init", "--bare", str(self.origin_repo)],
            capture_output=True,
            text=True,
            check=True,
        )
        self.repo_root.mkdir()
        run_git(self.repo_root, "init", "-b", "main")
        run_git(self.repo_root, "config", "user.name", "Alan Test")
        run_git(self.repo_root, "config", "user.email", "test@thinksmart.systems")
        (self.repo_root / "Cargo.toml").write_text(
            f'[workspace]\nmembers = []\n\n[workspace.package]\nversion = "{workspace_version}"\n',
            encoding="utf-8",
        )
        run_git(self.repo_root, "add", "Cargo.toml")
        run_git(self.repo_root, "commit", "-m", "chore: release prep")
        sha = run_git(self.repo_root, "rev-parse", "HEAD")
        run_git(self.repo_root, "remote", "add", "origin", str(self.origin_repo))
        run_git(self.repo_root, "push", "-u", "origin", "main")
        run_git(self.repo_root, "fetch", "origin", "main")
        return sha

    def _make_tarball(
        self,
        dest: Path,
        *,
        product: str,
        version: str,
        target: str,
        binary_bytes: bytes,
        mode: int = 0o755,
        manifest_override: dict | None = None,
    ) -> tuple[str, int, str]:
        bin_sha = sha256_bytes(binary_bytes)
        manifest = manifest_override if manifest_override is not None else {
            "product": product,
            "version": version,
            "channel": "beta",
            "commit": self.commit,
            "target": target,
            "binaries": ["alan"],
            "binary_sha256": bin_sha,
        }
        manifest_bytes = (json.dumps(manifest, indent=2) + "\n").encode("utf-8")
        with tarfile.open(dest, "w:gz") as tar:
            root_dir = tarfile.TarInfo("./")
            root_dir.type = tarfile.DIRTYPE
            root_dir.mode = 0o755
            tar.addfile(root_dir)

            bin_info = tarfile.TarInfo("./alan")
            bin_info.size = len(binary_bytes)
            bin_info.mode = mode
            bin_info.mtime = 1700000000
            tar.addfile(bin_info, io.BytesIO(binary_bytes))

            mf_info = tarfile.TarInfo("./manifest.json")
            mf_info.size = len(manifest_bytes)
            mf_info.mode = 0o644
            mf_info.mtime = 1700000000
            tar.addfile(mf_info, io.BytesIO(manifest_bytes))

        raw = dest.read_bytes()
        return sha256_bytes(raw), len(raw), bin_sha

    def _make_app_zip(
        self,
        dest: Path,
        *,
        short_version: str = "0.1.15",
        bundle_version: str = "400",
        app_json_version: str | None = None,
        include_code_signature: bool = True,
        include_stapled_ticket: bool = True,
        gui_bytes: bytes = b"\xcf\xfa\xed\xfeGUI_MACHO_PAYLOAD",
        cli_bytes: bytes = b"\xcf\xfa\xed\xfeCLI_MACHO_PAYLOAD",
    ) -> tuple[str, int]:
        plist_bytes = plistlib.dumps(
            {
                "CFBundleIdentifier": "systems.thinksmart.alan",
                "CFBundleExecutable": "Alan",
                "CFBundleShortVersionString": short_version,
                "CFBundleVersion": bundle_version,
            }
        )
        app_json = json.dumps(
            {
                "name": "Alan",
                "id": "systems.thinksmart.alan",
                "version": app_json_version if app_json_version is not None else short_version,
                "build": 400,
            },
            indent=2,
        ).encode("utf-8")
        with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("Alan.app/Contents/MacOS/Alan", gui_bytes)
            zf.writestr("Alan.app/Contents/Resources/bin/alan", cli_bytes)
            zf.writestr("Alan.app/Contents/Info.plist", plist_bytes)
            zf.writestr("Alan.app/Contents/Resources/AppIcon.icns", b"icns-payload")
            zf.writestr("Alan.app/Contents/Resources/nsh/app.json", app_json)
            if include_code_signature:
                zf.writestr("Alan.app/Contents/_CodeSignature/CodeResources", b"<plist>seal</plist>")
            if include_stapled_ticket:
                zf.writestr("Alan.app/Contents/CodeResources", b"stapled-notary-ticket")
        raw = dest.read_bytes()
        return sha256_bytes(raw), len(raw)

    def _write_binary_proofs(
        self,
        proof_name: str,
        notary_name: str,
        binary_sha: str,
        *,
        signed: str = "true",
        notarized: str = "true",
        notary_status: str = "Accepted",
        notary_id: str = "11111111-2222-3333-4444-555555555555",
    ) -> None:
        (self.beta_dir / proof_name).write_text(
            "\n".join(
                [
                    "binary=/tmp/stage/alan",
                    f"sha256={binary_sha}",
                    "identity=Developer ID Application: ThinkSmart Systems (TEAM123456)",
                    f"signed={signed}",
                    f"notarized={notarized}",
                    f"notary_id={notary_id}",
                    f"notary_status={notary_status}",
                    "codesign_verify:",
                    "/tmp/stage/alan: valid on disk",
                    "/tmp/stage/alan: satisfies its Designated Requirement",
                    "codesign_details:",
                    "Authority=Developer ID Application: ThinkSmart Systems (TEAM123456)",
                    "",
                ]
            ),
            encoding="utf-8",
        )
        (self.beta_dir / notary_name).write_text(
            json.dumps({"id": notary_id, "status": notary_status}, indent=2) + "\n",
            encoding="utf-8",
        )

    def _write_app_proofs(
        self,
        *,
        version: str = "0.1.15",
        signed: str = "true",
        notarized: str = "true",
        notary_status: str = "Accepted",
        include_spctl: bool = True,
        notary_id: str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
    ) -> None:
        lines = [
            "app=Alan.app",
            "bundle_id=systems.thinksmart.alan",
            f"version={version}",
            "bundle_version=400",
            "target=aarch64-apple-darwin",
            "identity=Developer ID Application: ThinkSmart Systems (TEAM123456)",
            f"signed={signed}",
            f"notarized={notarized}",
            f"notary_id={notary_id}",
            f"notary_status={notary_status}",
            "codesign_verify:",
            "Alan.app: valid on disk",
            "Alan.app: satisfies its Designated Requirement",
            "codesign_details:",
            "Authority=Developer ID Application: ThinkSmart Systems (TEAM123456)",
            "stapler_validate:",
            "The validate action worked!",
            "spctl_assess:",
        ]
        if include_spctl:
            lines.append("Alan.app: accepted")
            lines.append("source=Notarized Developer ID")
        lines.append("")
        (self.beta_dir / "signing-proof-app-aarch64-apple-darwin.txt").write_text(
            "\n".join(lines), encoding="utf-8"
        )
        (self.beta_dir / "notary-app-aarch64-apple-darwin.json").write_text(
            json.dumps({"id": notary_id, "status": notary_status}, indent=2) + "\n",
            encoding="utf-8",
        )

    def _populate_valid_beta(
        self,
        *,
        app_short_version: str | None = None,
        app_proof_version: str | None = None,
        app_bundle_version: str = "400",
        app_json_version: str | None = None,
        include_code_signature: bool = True,
        include_stapled_ticket: bool = True,
    ) -> dict[str, bytes]:
        original_binaries: dict[str, bytes] = {}
        targets_map: dict[str, dict] = {}
        hosts_map: dict[str, dict] = {}
        checksum_rows: list[tuple[str, str]] = []

        for idx, target in enumerate(promote_mod.SUPPORTED_TARGETS):
            is_macos = target.endswith("-apple-darwin")
            cli_bytes = f"CLI_BINARY_{target}_{idx}_NOTARIZED_PAYLOAD".encode("utf-8")
            cli_asset = f"alan-{self.beta_version}-{target}.tar.gz"
            cli_sha, cli_size, cli_bin_sha = self._make_tarball(
                self.beta_dir / cli_asset,
                product="alan-cli",
                version=self.beta_version,
                target=target,
                binary_bytes=cli_bytes,
                mode=0o755,
            )
            original_binaries[f"cli:{target}"] = cli_bytes
            (self.beta_dir / f"{cli_asset}.sha256").write_text(
                f"{cli_sha}  {cli_asset}\n", encoding="utf-8"
            )
            checksum_rows.append((cli_asset, cli_sha))
            targets_map[target] = {
                "asset": cli_asset,
                "url": f"https://github.com/thinksmart-systems/alan/releases/download/beta/{cli_asset}",
                "sha256": cli_sha,
                "size": cli_size,
                "signed": is_macos,
                "notarized": is_macos,
            }

            host_bytes = f"HOST_BINARY_{target}_{idx}_NOTARIZED_PAYLOAD".encode("utf-8")
            host_asset = f"alan-host-{self.beta_version}-{target}.tar.gz"
            host_sha, host_size, host_bin_sha = self._make_tarball(
                self.beta_dir / host_asset,
                product="alan-host",
                version=self.beta_version,
                target=target,
                binary_bytes=host_bytes,
                mode=0o755,
            )
            original_binaries[f"host:{target}"] = host_bytes
            (self.beta_dir / f"{host_asset}.sha256").write_text(
                f"{host_sha}  {host_asset}\n", encoding="utf-8"
            )
            checksum_rows.append((host_asset, host_sha))
            hosts_map[target] = {
                "asset": host_asset,
                "url": f"https://github.com/thinksmart-systems/alan/releases/download/beta/{host_asset}",
                "sha256": host_sha,
                "size": host_size,
                "signed": is_macos,
                "notarized": is_macos,
            }

            if is_macos:
                self._write_binary_proofs(
                    f"signing-proof-{target}.txt",
                    f"notary-{target}.json",
                    cli_bin_sha,
                    notary_id=f"cli-notary-{idx}",
                )
                self._write_binary_proofs(
                    f"signing-proof-host-{target}.txt",
                    f"notary-host-{target}.json",
                    host_bin_sha,
                    notary_id=f"host-notary-{idx}",
                )

        app_asset = f"Alan-{self.beta_version}-aarch64-apple-darwin.zip"
        app_zip_path = self.beta_dir / app_asset
        app_sha, app_size = self._make_app_zip(
            app_zip_path,
            short_version=app_short_version or self.stable_version,
            bundle_version=app_bundle_version,
            app_json_version=app_json_version,
            include_code_signature=include_code_signature,
            include_stapled_ticket=include_stapled_ticket,
        )
        original_binaries["app:aarch64-apple-darwin"] = app_zip_path.read_bytes()
        (self.beta_dir / f"{app_asset}.sha256").write_text(
            f"{app_sha}  {app_asset}\n", encoding="utf-8"
        )
        checksum_rows.append((app_asset, app_sha))
        self._write_app_proofs(version=app_proof_version or self.stable_version)

        apps_map = {
            "aarch64-apple-darwin": {
                "asset": app_asset,
                "url": f"https://github.com/thinksmart-systems/alan/releases/download/beta/{app_asset}",
                "sha256": app_sha,
                "size": app_size,
                "signed": True,
                "notarized": True,
            }
        }

        latest_doc = {
            "schema_version": 1,
            "product": "alan",
            "channel": "beta",
            "version": self.beta_version,
            "tag": "beta",
            "published_at": "2026-12-26T10:00:00Z",
            "release_url": "https://github.com/thinksmart-systems/alan/releases/tag/beta",
            "notes_url": "https://github.com/thinksmart-systems/alan/releases/tag/beta",
            "installer_url": "https://alanworks.app/install.sh",
            "commit": self.commit,
            "target_sha": self.target_sha,
            "targets": targets_map,
            "host_bundles": hosts_map,
            "apps": apps_map,
        }
        (self.beta_dir / "latest.json").write_text(
            json.dumps(latest_doc, indent=2) + "\n", encoding="utf-8"
        )
        checksum_rows.sort(key=lambda item: item[0])
        (self.beta_dir / "checksums.txt").write_text(
            "".join(f"{digest}  {name}\n" for name, digest in checksum_rows),
            encoding="utf-8",
        )
        self._refresh_beta_release_json()
        return original_binaries

    def _refresh_beta_release_json(self) -> None:
        assets = []
        for path in sorted(self.beta_dir.iterdir()):
            if path.is_file():
                assets.append(
                    {
                        "name": path.name,
                        "state": "uploaded",
                        "digest": f"sha256:{promote_mod.compute_sha256(path)}",
                    }
                )
        self.beta_release_json.write_text(
            json.dumps(
                {
                    "tag_name": "beta",
                    "target_commitish": self.target_sha,
                    "assets": assets,
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )

    def test_happy_path_cli_byte_for_byte_promotion_across_all_targets_host_and_app(self) -> None:
        originals = self._populate_valid_beta()
        summary_path = self.root / "summary.json"

        proc = subprocess.run(
            [
                sys.executable,
                str(PROMOTE_SCRIPT),
                "--beta-dir",
                str(self.beta_dir),
                "--beta-release-json",
                str(self.beta_release_json),
                "--require-release-digest",
                "--output-dir",
                str(self.output_dir),
                "--repo-root",
                str(self.repo_root),
                "--main-ref",
                "origin/main",
                "--check-remote-tags",
                "--published-at",
                "2026-12-26T12:00:00Z",
                "--summary-out",
                str(summary_path),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)

        summary = json.loads(summary_path.read_text(encoding="utf-8"))
        self.assertEqual(summary["version"], self.stable_version)
        self.assertEqual(summary["tag"], f"v{self.stable_version}")
        self.assertEqual(summary["promoted_from"], self.beta_version)
        self.assertEqual(summary["target_sha"], self.target_sha)
        self.assertEqual(summary["commit"], self.commit)

        # Verify all 8 .tar.gz archives preserve ./alan byte-for-byte + mode and update outer manifest.json.
        for variant, prefix, product in (
            ("cli", "alan", "alan-cli"),
            ("host", "alan-host", "alan-host"),
        ):
            for target in promote_mod.SUPPORTED_TARGETS:
                asset = f"{prefix}-{self.stable_version}-{target}.tar.gz"
                archive_path = self.output_dir / asset
                self.assertTrue(archive_path.is_file(), asset)
                self.assertTrue((self.output_dir / f"{asset}.sha256").is_file())
                with tarfile.open(archive_path, "r:gz") as tar:
                    alan_member = next(m for m in tar.getmembers() if m.name in ("./alan", "alan"))
                    self.assertEqual(alan_member.mode, 0o755)
                    extracted_alan = tar.extractfile(alan_member)
                    assert extracted_alan is not None
                    self.assertEqual(extracted_alan.read(), originals[f"{variant}:{target}"])

                    mf_member = next(
                        m for m in tar.getmembers() if m.name in ("./manifest.json", "manifest.json")
                    )
                    extracted_mf = tar.extractfile(mf_member)
                    assert extracted_mf is not None
                    mf_raw = extracted_mf.read().decode("utf-8")
                    self.assertIn('"binaries": ["alan"]', mf_raw)
                    mf = json.loads(mf_raw)
                    self.assertEqual(mf["product"], product)
                    self.assertEqual(mf["version"], self.stable_version)
                    self.assertEqual(mf["channel"], "stable")
                    self.assertEqual(mf["promoted_from"], self.beta_version)
                    self.assertEqual(mf["binary_sha256"], sha256_bytes(originals[f"{variant}:{target}"]))

        # Verify Alan.app zip copied byte-for-byte.
        stable_app_zip = self.output_dir / f"Alan-{self.stable_version}-aarch64-apple-darwin.zip"
        self.assertEqual(stable_app_zip.read_bytes(), originals["app:aarch64-apple-darwin"])

        # Verify regenerated latest.json & checksums.txt.
        latest = json.loads((self.output_dir / "latest.json").read_text(encoding="utf-8"))
        self.assertEqual(latest["channel"], "stable")
        self.assertEqual(latest["version"], self.stable_version)
        self.assertEqual(latest["tag"], f"v{self.stable_version}")
        self.assertEqual(latest["commit"], self.commit)
        self.assertEqual(latest["target_sha"], self.target_sha)
        self.assertEqual(latest["promoted_from"], self.beta_version)
        self.assertEqual(len(latest["targets"]), 4)
        self.assertEqual(len(latest["host_bundles"]), 4)
        self.assertEqual(list(latest["apps"].keys()), ["aarch64-apple-darwin"])
        self.assertTrue(latest["apps"]["aarch64-apple-darwin"]["notarized"])

        checksums = promote_mod.parse_checksums_file(self.output_dir / "checksums.txt")
        self.assertEqual(len(checksums), 9)
        for name, expected_sha in checksums.items():
            self.assertEqual(promote_mod.compute_sha256(self.output_dir / name), expected_sha)

    def test_tampered_sha256_fails_closed(self) -> None:
        self._populate_valid_beta()
        target_asset = f"alan-{self.beta_version}-x86_64-unknown-linux-gnu.tar.gz"
        with (self.beta_dir / target_asset).open("ab") as fh:
            fh.write(b"tampered")
        with self.assertRaisesRegex(promote_mod.PromotionError, "Size mismatch|SHA-256 mismatch"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                beta_release_json=self.beta_release_json,
                require_release_digest=True,
            )

        # Also test API digest mismatch when archive matches latest.json/checksums.txt.
        self._populate_valid_beta()
        api_doc = json.loads(self.beta_release_json.read_text(encoding="utf-8"))
        for asset in api_doc["assets"]:
            if asset["name"] == target_asset:
                asset["digest"] = "sha256:" + ("0" * 64)
        self.beta_release_json.write_text(json.dumps(api_doc), encoding="utf-8")
        with self.assertRaisesRegex(promote_mod.PromotionError, "API digest mismatch"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                beta_release_json=self.beta_release_json,
                require_release_digest=True,
            )

    def test_missing_or_rejected_notarization_and_proof_mismatch_fail_closed(self) -> None:
        self._populate_valid_beta()
        (self.beta_dir / "notary-host-x86_64-apple-darwin.json").write_text(
            json.dumps({"id": "bad", "status": "Invalid"}), encoding="utf-8"
        )
        self._refresh_beta_release_json()
        with self.assertRaisesRegex(promote_mod.PromotionError, "expected 'Accepted'"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                beta_release_json=self.beta_release_json,
                require_release_digest=True,
            )

        # Missing Gatekeeper source=Notarized Developer ID on Alan.app proof fails closed.
        self._populate_valid_beta()
        self._write_app_proofs(include_spctl=False)
        self._refresh_beta_release_json()
        with self.assertRaisesRegex(promote_mod.PromotionError, "Notarized Developer ID"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                beta_release_json=self.beta_release_json,
                require_release_digest=True,
            )

        # Binary SHA-256 mismatch between signing-proof and ./alan inside tarball fails closed.
        self._populate_valid_beta()
        self._write_binary_proofs(
            "signing-proof-aarch64-apple-darwin.txt",
            "notary-aarch64-apple-darwin.json",
            "f" * 64,
        )
        self._refresh_beta_release_json()
        with self.assertRaisesRegex(promote_mod.PromotionError, "binary sha256"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                beta_release_json=self.beta_release_json,
                require_release_digest=True,
            )

    def test_non_neutral_or_unstapled_app_bundle_rejected(self) -> None:
        # Prerelease CFBundleShortVersionString inside Alan.app fails closed even if proof claims base version.
        self._populate_valid_beta(app_short_version=self.beta_version)
        with self.assertRaisesRegex(promote_mod.PromotionError, "not channel-neutral"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )

        # Prerelease version in signing-proof-app fails closed.
        self._populate_valid_beta(app_proof_version=self.beta_version)
        with self.assertRaisesRegex(promote_mod.PromotionError, "channel-neutral"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )

        # Prerelease nsh/app.json version inside Alan.app fails closed.
        self._populate_valid_beta(app_json_version=self.beta_version)
        with self.assertRaisesRegex(promote_mod.PromotionError, "nsh/app\\.json"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )

        # Non-numeric CFBundleVersion containing -beta fails closed.
        self._populate_valid_beta(app_bundle_version=self.beta_version)
        with self.assertRaisesRegex(promote_mod.PromotionError, "non-neutral CFBundleVersion"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )

        # Missing stapled Contents/CodeResources fails closed.
        self._populate_valid_beta(include_stapled_ticket=False)
        with self.assertRaisesRegex(promote_mod.PromotionError, "Contents/CodeResources"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )

        # Missing _CodeSignature/CodeResources fails closed.
        self._populate_valid_beta(include_code_signature=False)
        with self.assertRaisesRegex(promote_mod.PromotionError, "_CodeSignature/CodeResources"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )

    def test_version_mismatch_unmerged_commit_and_existing_tag_refused(self) -> None:
        self._populate_valid_beta()

        # Requested --source-beta-version mismatch fails closed.
        with self.assertRaisesRegex(promote_mod.PromotionError, "--source-beta-version"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                source_beta_version="0.1.15-beta.20261226.399",
            )

        # Requested version mismatch vs Cargo.toml fails closed.
        with self.assertRaisesRegex(promote_mod.PromotionError, "Cargo\\.toml workspace\\.package\\.version"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                version="0.1.16",
            )

        # Unmerged branch commit not in origin/main fails closed.
        run_git(self.repo_root, "checkout", "-b", "unmerged")
        (self.repo_root / "README.md").write_text("unmerged\n", encoding="utf-8")
        run_git(self.repo_root, "add", "README.md")
        run_git(self.repo_root, "commit", "-m", "unmerged commit")
        unmerged_sha = run_git(self.repo_root, "rev-parse", "HEAD")
        run_git(self.repo_root, "checkout", "main")
        self.target_sha = unmerged_sha
        self.commit = unmerged_sha[:7]
        self._populate_valid_beta()
        with self.assertRaisesRegex(promote_mod.PromotionError, "not an ancestor"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )

        # Restore main commit and test existing local & remote tag refusal.
        self.target_sha = run_git(self.repo_root, "rev-parse", "origin/main")
        self.commit = self.target_sha[:7]
        self._populate_valid_beta()
        run_git(self.repo_root, "tag", f"v{self.stable_version}", self.target_sha)
        with self.assertRaisesRegex(promote_mod.PromotionError, "already exists locally"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
            )
        run_git(self.repo_root, "push", "origin", f"refs/tags/v{self.stable_version}")
        run_git(self.repo_root, "tag", "-d", f"v{self.stable_version}")
        with self.assertRaisesRegex(promote_mod.PromotionError, "already exists on origin"):
            promote_mod.promote_release(
                beta_dir=self.beta_dir,
                output_dir=self.output_dir,
                repo_root=self.repo_root,
                check_remote_tags=True,
            )


if __name__ == "__main__":
    unittest.main()
