#!/usr/bin/env python3
"""Unit and CLI tests for scripts/generate-release-manifest.py."""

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
SCRIPT_PATH = SCRIPTS_DIR / "generate-release-manifest.py"

SPEC = importlib.util.spec_from_file_location("generate_release_manifest", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
manifest_mod = importlib.util.module_from_spec(SPEC)
sys.modules["generate_release_manifest"] = manifest_mod
SPEC.loader.exec_module(manifest_mod)


def make_tarball(
    dest: Path,
    *,
    version: str,
    target: str,
    binary_bytes: bytes = b"#!/bin/sh\necho alan\n",
    include_binary: bool = True,
    include_manifest: bool = True,
    manifest_override: dict | None = None,
    extra_entries: dict[str, bytes] | None = None,
) -> tuple[str, int]:
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(dest, "w:gz") as tar:
        if include_binary:
            info = tarfile.TarInfo("./alan")
            info.size = len(binary_bytes)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(binary_bytes))
        if include_manifest:
            payload = manifest_override if manifest_override is not None else {
                "product": "alan-cli",
                "version": version,
                "target": target,
                "binaries": ["alan"],
            }
            raw = (json.dumps(payload, indent=2) + "\n").encode("utf-8")
            info = tarfile.TarInfo("./manifest.json")
            info.size = len(raw)
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(raw))
        for name, data in (extra_entries or {}).items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755
            tar.addfile(info, io.BytesIO(data))

    raw_bytes = dest.read_bytes()
    return hashlib.sha256(raw_bytes).hexdigest(), len(raw_bytes)


class ReleaseManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="alan-release-manifest-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.assets_dir = self.root / "assets"
        self.assets_dir.mkdir()

    def populate_all_targets(
        self,
        version: str = "0.1.0",
        *,
        with_sidecars: bool = True,
        with_apple_proofs: bool = True,
        nested: bool = False,
    ) -> dict[str, tuple[str, int]]:
        records: dict[str, tuple[str, int]] = {}
        for idx, target in enumerate(manifest_mod.SUPPORTED_TARGETS):
            base = self.assets_dir / f"artifact-{target}" if nested else self.assets_dir
            base.mkdir(parents=True, exist_ok=True)
            asset_name = f"alan-{version}-{target}.tar.gz"
            archive_path = base / asset_name
            digest, size = make_tarball(
                archive_path,
                version=version,
                target=target,
                binary_bytes=f"binary-{target}-{idx}\n".encode("utf-8"),
            )
            records[target] = (digest, size)
            if with_sidecars:
                (base / f"{asset_name}.sha256").write_text(
                    f"{digest}  {asset_name}\n", encoding="utf-8"
                )
            if with_apple_proofs and target.endswith("-apple-darwin"):
                (base / f"signing-proof-{target}.txt").write_text(
                    "\n".join(
                        [
                            f"binary=/tmp/{target}/alan",
                            "sha256=" + ("a" * 64),
                            "identity=Developer ID Application: Example Corp (TEAM123456)",
                            "signed=true",
                            "notarized=true",
                            "notary_id=11111111-2222-3333-4444-555555555555",
                            "notary_status=Accepted",
                            "codesign_verify:",
                            "/tmp/alan: valid on disk",
                            "/tmp/alan: satisfies its Designated Requirement",
                            "codesign_details:",
                            "Authority=Developer ID Application: Example Corp (TEAM123456)",
                            "",
                        ]
                    ),
                    encoding="utf-8",
                )
                (base / f"notary-{target}.json").write_text(
                    json.dumps(
                        {
                            "id": "11111111-2222-3333-4444-555555555555",
                            "message": "Successfully uploaded file",
                            "status": "Accepted",
                        },
                        indent=2,
                    )
                    + "\n",
                    encoding="utf-8",
                )
        return records

    def test_generates_exact_latest_json_and_checksums_for_all_targets(self) -> None:
        records = self.populate_all_targets(version="0.1.0", nested=True)
        latest_path = self.root / "out" / "latest.json"
        checksums_path = self.root / "out" / "checksums.txt"

        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPT_PATH),
                "--assets-dir",
                str(self.assets_dir),
                "--version",
                "0.1.0",
                "--tag",
                "v0.1.0",
                "--published-at",
                "2026-11-20T00:00:00Z",
                "--verify-archives",
                "--require-apple-notarized",
                "--output-manifest",
                str(latest_path),
                "--output-checksums",
                str(checksums_path),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

        data = json.loads(latest_path.read_text(encoding="utf-8"))
        self.assertEqual(
            list(data.keys()),
            [
                "schema_version",
                "product",
                "channel",
                "version",
                "tag",
                "published_at",
                "release_url",
                "notes_url",
                "installer_url",
                "targets",
            ],
        )
        self.assertEqual(data["schema_version"], 1)
        self.assertEqual(data["product"], "alan")
        self.assertEqual(data["channel"], "stable")
        self.assertEqual(data["version"], "0.1.0")
        self.assertEqual(data["tag"], "v0.1.0")
        self.assertEqual(data["published_at"], "2026-11-20T00:00:00Z")
        self.assertEqual(
            data["release_url"], "https://github.com/thinksmart-systems/alan/releases/tag/v0.1.0"
        )
        self.assertEqual(
            data["notes_url"], "https://github.com/thinksmart-systems/alan/releases/tag/v0.1.0"
        )
        self.assertEqual(data["installer_url"], "https://alanworks.app/install.sh")
        self.assertEqual(list(data["targets"].keys()), list(manifest_mod.SUPPORTED_TARGETS))

        for target, (digest, size) in records.items():
            entry = data["targets"][target]
            expected_asset = f"alan-0.1.0-{target}.tar.gz"
            self.assertEqual(entry["asset"], expected_asset)
            self.assertEqual(
                entry["url"],
                f"https://github.com/thinksmart-systems/alan/releases/download/v0.1.0/{expected_asset}",
            )
            self.assertEqual(entry["sha256"], digest)
            self.assertEqual(entry["size"], size)
            is_macos = target.endswith("-apple-darwin")
            self.assertIs(entry["signed"], is_macos)
            self.assertIs(entry["notarized"], is_macos)

        expected_checksums = "".join(
            f"{records[t][0]}  alan-0.1.0-{t}.tar.gz\n"
            for t in sorted(manifest_mod.SUPPORTED_TARGETS)
        )
        self.assertEqual(checksums_path.read_text(encoding="utf-8"), expected_checksums)

    def test_deterministic_formatting_across_repeated_runs(self) -> None:
        self.populate_all_targets(version="0.2.3")
        m1, c1 = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version="0.2.3",
            published_at="2026-11-20T12:34:56Z",
        )
        m2, c2 = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version="0.2.3",
            published_at="2026-11-20T12:34:56Z",
        )
        self.assertEqual(json.dumps(m1, indent=2), json.dumps(m2, indent=2))
        self.assertEqual(c1, c2)

    def test_missing_target_fails(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        (self.assets_dir / "alan-0.1.0-aarch64-unknown-linux-gnu.tar.gz").unlink()

        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPT_PATH),
                "--assets-dir",
                str(self.assets_dir),
                "--version",
                "0.1.0",
            ],
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("aarch64-unknown-linux-gnu", result.stderr)

    def test_sha256_sidecar_mismatch_fails(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        sidecar = self.assets_dir / "alan-0.1.0-x86_64-unknown-linux-gnu.tar.gz.sha256"
        sidecar.write_text(
            f"{'0' * 64}  alan-0.1.0-x86_64-unknown-linux-gnu.tar.gz\n",
            encoding="utf-8",
        )

        with self.assertRaisesRegex(manifest_mod.ManifestError, "SHA-256 mismatch"):
            manifest_mod.build_release_manifest(assets_dir=self.assets_dir, version="0.1.0")

    def test_sha256_sidecar_wrong_filename_fails(self) -> None:
        records = self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        digest = records["x86_64-unknown-linux-gnu"][0]
        sidecar = self.assets_dir / "alan-0.1.0-x86_64-unknown-linux-gnu.tar.gz.sha256"
        sidecar.write_text(f"{digest}  wrong-asset.tar.gz\n", encoding="utf-8")

        with self.assertRaisesRegex(manifest_mod.ManifestError, "wrong-asset.tar.gz"):
            manifest_mod.build_release_manifest(assets_dir=self.assets_dir, version="0.1.0")

    def test_version_and_tag_validation(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        with self.assertRaisesRegex(manifest_mod.ManifestError, "must not start with 'v'"):
            manifest_mod.build_release_manifest(assets_dir=self.assets_dir, version="v0.1.0")
        with self.assertRaisesRegex(manifest_mod.ManifestError, "does not match version"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir, version="0.1.0", tag="v0.1.1"
            )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "published_at"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version="0.1.0",
                published_at="2026-11-20 00:00:00",
            )

    def test_signed_and_notarized_detection_variants(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        # Raw codesign proof without explicit signed=true line, plus preamble before notary JSON.
        (self.assets_dir / "signing-proof-aarch64-apple-darwin.txt").write_text(
            "/tmp/alan: valid on disk\n"
            "/tmp/alan: satisfies its Designated Requirement\n"
            "Authority=Developer ID Application: Test Org (TEAM999999)\n",
            encoding="utf-8",
        )
        (self.assets_dir / "notary-aarch64-apple-darwin.json").write_text(
            "Conducting pre-submission checks...\n"
            '{"id":"sub-1","status":"Accepted"}\n',
            encoding="utf-8",
        )
        # Ad-hoc proof for x86_64-apple-darwin -> signed=False.
        (self.assets_dir / "signing-proof-x86_64-apple-darwin.txt").write_text(
            "/tmp/alan: valid on disk\nSignature=adhoc\nsigned=false\n",
            encoding="utf-8",
        )

        manifest, _ = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir, version="0.1.0"
        )
        self.assertTrue(manifest["targets"]["aarch64-apple-darwin"]["signed"])
        self.assertTrue(manifest["targets"]["aarch64-apple-darwin"]["notarized"])
        self.assertFalse(manifest["targets"]["x86_64-apple-darwin"]["signed"])
        self.assertFalse(manifest["targets"]["x86_64-apple-darwin"]["notarized"])

        with self.assertRaisesRegex(manifest_mod.ManifestError, "must be signed and notarized"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version="0.1.0",
                require_apple_notarized=True,
            )

        # Explicit conflict with ad-hoc proof fails.
        with self.assertRaisesRegex(manifest_mod.ManifestError, "records unsigned/ad-hoc"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version="0.1.0",
                signed_targets=["x86_64-apple-darwin"],
            )

    def test_rejected_notary_status_fails(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        (self.assets_dir / "notary-aarch64-apple-darwin.json").write_text(
            json.dumps({"id": "bad-1", "status": "Invalid"}),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "expected 'Accepted'"):
            manifest_mod.build_release_manifest(assets_dir=self.assets_dir, version="0.1.0")

    def test_signed_notarized_cli_overrides_when_proofs_absent(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        manifest, _ = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version="0.1.0",
            signed_targets=["aarch64-apple-darwin", "x86_64-apple-darwin"],
            notarized_targets=["aarch64-apple-darwin", "x86_64-apple-darwin"],
            require_apple_notarized=True,
        )
        self.assertTrue(manifest["targets"]["aarch64-apple-darwin"]["signed"])
        self.assertTrue(manifest["targets"]["x86_64-apple-darwin"]["notarized"])
        self.assertFalse(manifest["targets"]["x86_64-unknown-linux-gnu"]["signed"])

    def test_verify_archives_rejects_legacy_binaries_and_path_traversal(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False)
        target = "x86_64-unknown-linux-gnu"
        bad_archive = self.assets_dir / f"alan-0.1.0-{target}.tar.gz"
        digest, _ = make_tarball(
            bad_archive,
            version="0.1.0",
            target=target,
            extra_entries={"./alan-os-host": b"legacy"},
        )
        (self.assets_dir / f"alan-0.1.0-{target}.tar.gz.sha256").write_text(
            f"{digest}  alan-0.1.0-{target}.tar.gz\n", encoding="utf-8"
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "forbidden legacy executable"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir, version="0.1.0", verify_archives=True
            )

        digest, _ = make_tarball(
            bad_archive,
            version="0.1.0",
            target=target,
            extra_entries={"../outside": b"evil"},
        )
        (self.assets_dir / f"alan-0.1.0-{target}.tar.gz.sha256").write_text(
            f"{digest}  alan-0.1.0-{target}.tar.gz\n", encoding="utf-8"
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "Unsafe archive entry path"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir, version="0.1.0", verify_archives=True
            )

        digest, _ = make_tarball(
            bad_archive,
            version="0.1.0",
            target=target,
            manifest_override={
                "product": "alan-cli",
                "version": "0.1.0",
                "target": target,
                "binaries": ["alan", "alan-dev"],
            },
        )
        (self.assets_dir / f"alan-0.1.0-{target}.tar.gz.sha256").write_text(
            f"{digest}  alan-0.1.0-{target}.tar.gz\n", encoding="utf-8"
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "binaries="):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir, version="0.1.0", verify_archives=True
            )

        digest, _ = make_tarball(
            bad_archive,
            version="0.1.0",
            target=target,
            include_binary=False,
        )
        (self.assets_dir / f"alan-0.1.0-{target}.tar.gz.sha256").write_text(
            f"{digest}  alan-0.1.0-{target}.tar.gz\n", encoding="utf-8"
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "missing ./alan"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir, version="0.1.0", verify_archives=True
            )

        digest, _ = make_tarball(
            bad_archive,
            version="0.1.0",
            target=target,
            include_manifest=False,
        )
        (self.assets_dir / f"alan-0.1.0-{target}.tar.gz.sha256").write_text(
            f"{digest}  alan-0.1.0-{target}.tar.gz\n", encoding="utf-8"
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "missing ./manifest.json"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir, version="0.1.0", verify_archives=True
            )

    def test_duplicate_nested_asset_fails(self) -> None:
        self.populate_all_targets(version="0.1.0", with_apple_proofs=False, nested=True)
        dup_dir = self.assets_dir / "duplicate"
        dup_dir.mkdir()
        make_tarball(
            dup_dir / "alan-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
            version="0.1.0",
            target="x86_64-unknown-linux-gnu",
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "Ambiguous duplicate"):
            manifest_mod.build_release_manifest(assets_dir=self.assets_dir, version="0.1.0")

    def test_generates_beta_manifest_with_commit_and_rolling_tag(self) -> None:
        beta_version = "0.1.6-beta.20261123.42"
        records = self.populate_all_targets(version=beta_version, nested=True)
        latest_path = self.root / "out" / "latest.json"
        checksums_path = self.root / "out" / "checksums.txt"

        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPT_PATH),
                "--assets-dir",
                str(self.assets_dir),
                "--version",
                beta_version,
                "--tag",
                "beta",
                "--channel",
                "beta",
                "--commit",
                "6c1dfd7",
                "--published-at",
                "2026-11-23T00:00:00Z",
                "--verify-archives",
                "--require-apple-notarized",
                "--output-manifest",
                str(latest_path),
                "--output-checksums",
                str(checksums_path),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

        data = json.loads(latest_path.read_text(encoding="utf-8"))
        self.assertEqual(data["schema_version"], 1)
        self.assertEqual(data["product"], "alan")
        self.assertEqual(data["channel"], "beta")
        self.assertEqual(data["version"], beta_version)
        self.assertEqual(data["tag"], "beta")
        self.assertEqual(data["commit"], "6c1dfd7")
        self.assertEqual(
            data["release_url"], "https://github.com/thinksmart-systems/alan/releases/tag/beta"
        )
        for target, (digest, size) in records.items():
            entry = data["targets"][target]
            expected_asset = f"alan-{beta_version}-{target}.tar.gz"
            self.assertEqual(
                entry["url"],
                f"https://github.com/thinksmart-systems/alan/releases/download/beta/{expected_asset}",
            )
            self.assertEqual(entry["sha256"], digest)
            self.assertEqual(entry["size"], size)

    def test_beta_channel_validation_rules(self) -> None:
        beta_version = "0.1.6-beta.20261123.42"
        self.populate_all_targets(version=beta_version, with_apple_proofs=False)

        # Explicit SemVer tag v<version> is also allowed on beta.
        tagged_manifest, _ = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version=beta_version,
            tag=f"v{beta_version}",
            channel="beta",
        )
        self.assertEqual(tagged_manifest["tag"], f"v{beta_version}")
        self.assertNotIn("commit", tagged_manifest)

        # Default tag for beta is "beta".
        default_beta, _ = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version=beta_version,
            channel="beta",
        )
        self.assertEqual(default_beta["tag"], "beta")

        # Unknown channel rejected.
        with self.assertRaisesRegex(manifest_mod.ManifestError, "Invalid channel"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=beta_version,
                channel="nightly",
            )

        # Mismatched beta tag rejected.
        with self.assertRaisesRegex(manifest_mod.ManifestError, "must be 'beta' or"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=beta_version,
                tag="v0.1.5",
                channel="beta",
            )

        # Beta version without '-' pre-release suffix rejected.
        self.populate_all_targets(version="0.1.6", with_apple_proofs=False)
        with self.assertRaisesRegex(manifest_mod.ManifestError, "pre-release suffix"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version="0.1.6",
                tag="beta",
                channel="beta",
            )

    def make_app_zip(
        self,
        dest: Path,
        *,
        version: str,
        bundle_id: str = "systems.thinksmart.alan",
        include_gui: bool = True,
        include_cli: bool = True,
        include_plist: bool = True,
        include_icon: bool = True,
        extra_entry: tuple[str, bytes] | None = None,
        symlink_entry: tuple[str, str] | None = None,
    ) -> tuple[str, int]:
        dest.parent.mkdir(parents=True, exist_ok=True)
        plist_bytes = plistlib.dumps(
            {
                "CFBundleIdentifier": bundle_id,
                "CFBundleShortVersionString": version,
                "CFBundleExecutable": "Alan",
            }
        )
        with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            if include_gui:
                zf.writestr("Alan.app/Contents/MacOS/Alan", b"#!/bin/sh\necho gui\n")
            if include_cli:
                zf.writestr("Alan.app/Contents/Resources/bin/alan", b"#!/bin/sh\necho cli\n")
            if include_plist:
                zf.writestr("Alan.app/Contents/Info.plist", plist_bytes)
            if include_icon:
                zf.writestr("Alan.app/Contents/Resources/AppIcon.icns", b"icns-stub\n")
            if extra_entry is not None:
                zf.writestr(extra_entry[0], extra_entry[1])
            if symlink_entry is not None:
                info = zipfile.ZipInfo(symlink_entry[0])
                info.create_system = 3
                info.external_attr = (0o120777) << 16
                zf.writestr(info, symlink_entry[1].encode("utf-8"))
        raw = dest.read_bytes()
        return hashlib.sha256(raw).hexdigest(), len(raw)

    def test_app_bundle_manifest_checksums_and_validation(self) -> None:
        version = "0.1.12-beta.20261207.74"
        self.populate_all_targets(version=version, nested=True, with_apple_proofs=True)
        app_dir = self.assets_dir / "artifact-aarch64-apple-darwin"
        app_asset = f"Alan-{version}-aarch64-apple-darwin.zip"
        app_path = app_dir / app_asset
        app_sha, app_size = self.make_app_zip(app_path, version=version)
        (app_dir / f"{app_asset}.sha256").write_text(
            f"{app_sha}  {app_asset}\n", encoding="utf-8"
        )
        (app_dir / "signing-proof-app-aarch64-apple-darwin.txt").write_text(
            "app=Alan.app\nsigned=true\nnotarized=true\nnotary_status=Accepted\n",
            encoding="utf-8",
        )
        (app_dir / "notary-app-aarch64-apple-darwin.json").write_text(
            json.dumps({"id": "app-1", "status": "Accepted"}) + "\n",
            encoding="utf-8",
        )

        manifest, checksums = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version=version,
            tag="beta",
            channel="beta",
            require_app_targets=("aarch64-apple-darwin",),
            require_apple_notarized=True,
            verify_archives=True,
        )
        arm64_app = manifest["apps"]["aarch64-apple-darwin"]
        self.assertEqual(arm64_app["asset"], app_asset)
        self.assertEqual(
            arm64_app["url"],
            f"https://github.com/thinksmart-systems/alan/releases/download/beta/{app_asset}",
        )
        self.assertEqual(arm64_app["sha256"], app_sha)
        self.assertEqual(arm64_app["size"], app_size)
        self.assertTrue(arm64_app["signed"])
        self.assertTrue(arm64_app["notarized"])
        self.assertNotIn("x86_64-apple-darwin", manifest["apps"])
        self.assertIn(f"{app_sha}  {app_asset}\n", checksums)

        # Missing notary-app / signing-proof-app fails under require_apple_notarized.
        (app_dir / "notary-app-aarch64-apple-darwin.json").unlink()
        (app_dir / "signing-proof-app-aarch64-apple-darwin.txt").unlink()
        with self.assertRaisesRegex(manifest_mod.ManifestError, "must be signed and notarized"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                require_app_targets=("aarch64-apple-darwin",),
                require_apple_notarized=True,
                verify_archives=True,
            )

        # Traversal or escaping symlinks fail verify_archives.
        (app_dir / f"{app_asset}.sha256").unlink()
        self.make_app_zip(
            app_path,
            version=version,
            extra_entry=("../escape", b"bad"),
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "Unsafe archive entry"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                verify_archives=True,
            )

        self.make_app_zip(
            app_path,
            version=version,
            symlink_entry=("Alan.app/Contents/MacOS/link", "../../../etc/passwd"),
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "escapes Alan.app/"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                verify_archives=True,
            )

        # Safe AppleDouble metadata produced by `ditto --sequesterRsrc` is accepted.
        self.make_app_zip(
            app_path,
            version=version,
            extra_entry=("__MACOSX/._Alan.app", b"appledouble"),
        )
        with zipfile.ZipFile(app_path, "a") as zf:
            zf.writestr("__MACOSX/", b"")
            zf.writestr("__MACOSX/Alan.app/Contents/._Info.plist", b"appledouble")
        manifest_meta, _ = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version=version,
            tag="beta",
            channel="beta",
            verify_archives=True,
        )
        self.assertIn("aarch64-apple-darwin", manifest_meta["apps"])

        # Foreign __MACOSX entries and symlinks under __MACOSX fail verify_archives.
        self.make_app_zip(
            app_path,
            version=version,
            extra_entry=("__MACOSX/Other.app/._foo", b"bad"),
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "outside Alan.app/"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                verify_archives=True,
            )

        self.make_app_zip(
            app_path,
            version=version,
            symlink_entry=("__MACOSX/Alan.app/._link", "Alan.app/Contents/Info.plist"),
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "symlink inside __MACOSX metadata"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                verify_archives=True,
            )

        # Missing required bundle file (including AppIcon.icns) fails verify_archives.
        self.make_app_zip(app_path, version=version, include_gui=False)
        with self.assertRaisesRegex(manifest_mod.ManifestError, "missing required entry"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                verify_archives=True,
            )

        self.make_app_zip(app_path, version=version, include_icon=False)
        with self.assertRaisesRegex(manifest_mod.ManifestError, "AppIcon\\.icns"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                verify_archives=True,
            )

        # Mismatched Info.plist version fails verify_archives.
        self.make_app_zip(app_path, version="9.9.9")
        with self.assertRaisesRegex(manifest_mod.ManifestError, "CFBundleShortVersionString"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                verify_archives=True,
            )

        # Missing required app zip fails cleanly.
        app_path.unlink()
        with self.assertRaisesRegex(manifest_mod.ManifestError, "Missing required app bundle"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                tag="beta",
                channel="beta",
                require_app_targets=("aarch64-apple-darwin",),
            )

    def test_host_bundle_archives_and_checksums(self) -> None:
        version = "0.1.11"
        self.populate_all_targets(version=version, with_apple_proofs=False)
        target = "aarch64-apple-darwin"
        host_asset = f"alan-host-{version}-{target}.tar.gz"
        host_path = self.assets_dir / host_asset
        make_tarball(host_path, version=version, target=target)
        digest = manifest_mod.compute_sha256(host_path)
        (self.assets_dir / f"{host_asset}.sha256").write_text(
            f"{digest}  {host_asset}\n",
            encoding="utf-8",
        )

        manifest, checksums = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version=version,
            require_host_targets=(target,),
            verify_archives=True,
        )
        self.assertIn("host_bundles", manifest)
        self.assertEqual(manifest["host_bundles"][target]["asset"], host_asset)
        self.assertEqual(manifest["host_bundles"][target]["sha256"], digest)
        self.assertIn(f"{digest}  {host_asset}\n", checksums)

        # Missing required host bundle target fails closed.
        host_path.unlink()
        with self.assertRaisesRegex(manifest_mod.ManifestError, "Missing required host bundle"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=version,
                require_host_targets=(target,),
            )

    def test_channel_neutral_beta_app_and_promoted_stable_metadata(self) -> None:
        beta_version = "0.1.15-beta.20261226.400"
        target_sha = "c33f4bb86" + ("0" * 31)
        self.populate_all_targets(version=beta_version, with_apple_proofs=True)
        app_asset = f"Alan-{beta_version}-aarch64-apple-darwin.zip"
        app_path = self.assets_dir / app_asset
        # Channel-neutral beta Alan.app records base SemVer 0.1.15 in Info.plist + nsh/app.json.
        app_sha, _ = self.make_app_zip(
            app_path,
            version="0.1.15",
            extra_entry=(
                "Alan.app/Contents/Resources/nsh/app.json",
                json.dumps({"name": "Alan", "version": "0.1.15", "build": 400}).encode("utf-8"),
            ),
        )
        (self.assets_dir / f"{app_asset}.sha256").write_text(
            f"{app_sha}  {app_asset}\n", encoding="utf-8"
        )
        (self.assets_dir / "signing-proof-app-aarch64-apple-darwin.txt").write_text(
            "app=Alan.app\nsigned=true\nnotarized=true\nnotary_status=Accepted\n",
            encoding="utf-8",
        )
        (self.assets_dir / "notary-app-aarch64-apple-darwin.json").write_text(
            json.dumps({"id": "app-neutral-1", "status": "Accepted"}) + "\n",
            encoding="utf-8",
        )

        beta_manifest, _ = manifest_mod.build_release_manifest(
            assets_dir=self.assets_dir,
            version=beta_version,
            tag="beta",
            channel="beta",
            commit="c33f4bb",
            target_sha=target_sha,
            require_app_targets=("aarch64-apple-darwin",),
            require_apple_notarized=True,
            verify_archives=True,
        )
        self.assertEqual(beta_manifest["commit"], "c33f4bb")
        self.assertEqual(beta_manifest["target_sha"], target_sha)
        self.assertNotIn("promoted_from", beta_manifest)

        # Mismatched target_sha vs commit prefix fails closed.
        with self.assertRaisesRegex(manifest_mod.ManifestError, "does not start with commit"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=beta_version,
                tag="beta",
                channel="beta",
                commit="abcdef0",
                target_sha=target_sha,
            )

        # promoted_from is forbidden on beta channel.
        with self.assertRaisesRegex(manifest_mod.ManifestError, "only valid for stable"):
            manifest_mod.build_release_manifest(
                assets_dir=self.assets_dir,
                version=beta_version,
                tag="beta",
                channel="beta",
                promoted_from=beta_version,
            )

        # Build promoted stable assets and validate binary_sha256 + promoted_from checks.
        stable_dir = self.root / "stable-assets"
        stable_dir.mkdir()
        for target in manifest_mod.SUPPORTED_TARGETS:
            bin_bytes = f"stable-bin-{target}\n".encode("utf-8")
            bin_sha = hashlib.sha256(bin_bytes).hexdigest()
            asset = f"alan-0.1.15-{target}.tar.gz"
            digest, _ = make_tarball(
                stable_dir / asset,
                version="0.1.15",
                target=target,
                binary_bytes=bin_bytes,
                manifest_override={
                    "product": "alan-cli",
                    "version": "0.1.15",
                    "channel": "stable",
                    "commit": "c33f4bb",
                    "target": target,
                    "binaries": ["alan"],
                    "binary_sha256": bin_sha,
                    "promoted_from": beta_version,
                },
            )
            (stable_dir / f"{asset}.sha256").write_text(
                f"{digest}  {asset}\n", encoding="utf-8"
            )
        stable_app_asset = "Alan-0.1.15-aarch64-apple-darwin.zip"
        stable_app_sha, _ = self.make_app_zip(stable_dir / stable_app_asset, version="0.1.15")
        (stable_dir / f"{stable_app_asset}.sha256").write_text(
            f"{stable_app_sha}  {stable_app_asset}\n", encoding="utf-8"
        )

        stable_manifest, _ = manifest_mod.build_release_manifest(
            assets_dir=stable_dir,
            version="0.1.15",
            tag="v0.1.15",
            channel="stable",
            commit="c33f4bb",
            target_sha=target_sha,
            promoted_from=beta_version,
            require_app_targets=("aarch64-apple-darwin",),
            verify_archives=True,
        )
        self.assertEqual(stable_manifest["target_sha"], target_sha)
        self.assertEqual(stable_manifest["promoted_from"], beta_version)

        # Tampered binary_sha256 in archive manifest.json fails verify_archives.
        bad_asset = "alan-0.1.15-x86_64-unknown-linux-gnu.tar.gz"
        bad_digest, _ = make_tarball(
            stable_dir / bad_asset,
            version="0.1.15",
            target="x86_64-unknown-linux-gnu",
            binary_bytes=b"actual-binary\n",
            manifest_override={
                "product": "alan-cli",
                "version": "0.1.15",
                "channel": "stable",
                "target": "x86_64-unknown-linux-gnu",
                "binaries": ["alan"],
                "binary_sha256": "f" * 64,
                "promoted_from": beta_version,
            },
        )
        (stable_dir / f"{bad_asset}.sha256").write_text(
            f"{bad_digest}  {bad_asset}\n", encoding="utf-8"
        )
        with self.assertRaisesRegex(manifest_mod.ManifestError, "binary_sha256"):
            manifest_mod.build_release_manifest(
                assets_dir=stable_dir,
                version="0.1.15",
                tag="v0.1.15",
                channel="stable",
                promoted_from=beta_version,
                verify_archives=True,
            )


if __name__ == "__main__":
    unittest.main()
