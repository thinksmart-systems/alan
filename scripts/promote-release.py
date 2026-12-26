#!/usr/bin/env python3
"""Promote an already-built, signed, and notarized Alan beta release to Stable without rebuilding."""

from __future__ import annotations

import argparse
import copy
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import plistlib
import posixpath
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tomllib
import zipfile

SUPPORTED_TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
)
DEFAULT_APP_TARGETS = ("aarch64-apple-darwin",)
DEFAULT_REPO = "thinksmart-systems/alan"
EXPECTED_BUNDLE_ID = "systems.thinksmart.alan"
FORBIDDEN_ARCHIVE_NAMES = {"alan-dev", "alan-os-host", "alan-os-host-dev"}

STRICT_SEMVER_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
PRERELEASE_SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-([0-9A-Za-z.-]+)$"
)
SHA256_LINE_RE = re.compile(r"^([0-9a-fA-F]{64})[ \t]+\*?(.+)$")
SIDECAR_LINE_RE = re.compile(r"^([0-9a-fA-F]{64})(?:[ \t]+\*?(.+))?$")
HEX_SHORT_OR_FULL_RE = re.compile(r"^[0-9a-f]{7,40}$")
HEX40_RE = re.compile(r"^[0-9a-f]{40}$")
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
DIGEST_SHA256_RE = re.compile(r"^sha256:([0-9a-f]{64})$")
CF_BUNDLE_VERSION_RE = re.compile(r"^\d+(?:\.\d+){0,2}$")


class PromotionError(ValueError):
    """Raised when any fail-closed promotion precondition or verification fails."""


def require_regular_file(path: Path, label: str) -> None:
    if not path.exists() or path.is_symlink() or not path.is_file():
        raise PromotionError(f"Missing or non-regular {label}: {path}")


def compute_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while True:
            chunk = handle.read(65536)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def compute_bytes_sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def atomic_write_text(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = path.with_name(f".{path.name}.tmp")
    tmp_path.write_text(content, encoding="utf-8")
    tmp_path.replace(path)


GIT_OVERRIDE_ENV_VARS = (
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
)


def sanitized_git_env() -> dict[str, str]:
    return {k: v for k, v in os.environ.items() if k not in GIT_OVERRIDE_ENV_VARS}


def run_git(
    repo_root: Path,
    args: list[str],
    *,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        ["git", "-C", str(repo_root), *args],
        env=sanitized_git_env(),
        capture_output=True,
        text=True,
    )
    if check and proc.returncode != 0:
        detail = proc.stderr.strip() or proc.stdout.strip() or f"exit {proc.returncode}"
        raise PromotionError(f"git {' '.join(args)} failed: {detail}")
    return proc


def parse_csv_targets(raw: str | None, default: tuple[str, ...], flag_name: str) -> list[str]:
    if raw is None:
        return list(default)
    items: list[str] = []
    seen: set[str] = set()
    for part in raw.split(","):
        item = part.strip()
        if not item:
            continue
        if item not in SUPPORTED_TARGETS:
            raise PromotionError(f"Unknown target {item!r} in {flag_name}")
        if item in seen:
            raise PromotionError(f"Duplicate target {item!r} in {flag_name}")
        seen.add(item)
        items.append(item)
    return items


def parse_checksums_file(path: Path) -> dict[str, str]:
    require_regular_file(path, "checksums.txt")
    entries: dict[str, str] = {}
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line:
            continue
        match = SHA256_LINE_RE.match(line)
        if not match:
            raise PromotionError(f"Malformed checksum line in {path}: {line!r}")
        digest = match.group(1).lower()
        name = Path(match.group(2).strip()).name
        if name in entries:
            raise PromotionError(f"Duplicate checksum entry for {name!r} in {path}")
        entries[name] = digest
    if not entries:
        raise PromotionError(f"Empty checksums file: {path}")
    return entries


def verify_sidecar_sha256(sidecar: Path, asset_name: str, expected_digest: str) -> None:
    require_regular_file(sidecar, f"SHA-256 sidecar for {asset_name}")
    lines = [line.strip() for line in sidecar.read_text(encoding="utf-8").splitlines() if line.strip()]
    if len(lines) != 1:
        raise PromotionError(f"Expected 1 checksum line in {sidecar}, got {len(lines)}")
    match = SIDECAR_LINE_RE.match(lines[0])
    if not match:
        raise PromotionError(f"Malformed SHA-256 sidecar {sidecar}: {lines[0]!r}")
    recorded_digest = match.group(1).lower()
    recorded_name = match.group(2)
    if recorded_name is not None and Path(recorded_name.strip()).name != asset_name:
        raise PromotionError(
            f"Sidecar {sidecar} references {recorded_name!r}, expected {asset_name!r}"
        )
    if recorded_digest != expected_digest:
        raise PromotionError(
            f"SHA-256 sidecar mismatch for {asset_name}: {recorded_digest} != {expected_digest}"
        )


def load_beta_release_assets(
    beta_release_json: Path | None,
) -> tuple[dict[str, dict] | None, str | None]:
    if beta_release_json is None:
        return None, None
    require_regular_file(beta_release_json, "beta release API JSON")
    try:
        doc = json.loads(beta_release_json.read_text(encoding="utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise PromotionError(f"Invalid beta release API JSON {beta_release_json}: {exc}") from exc
    if not isinstance(doc, dict):
        raise PromotionError(f"Beta release API JSON {beta_release_json} must be an object")
    raw_assets = doc.get("assets")
    if not isinstance(raw_assets, list):
        raise PromotionError(f"Beta release API JSON {beta_release_json} missing 'assets' list")
    assets: dict[str, dict] = {}
    for item in raw_assets:
        if not isinstance(item, dict) or not isinstance(item.get("name"), str):
            raise PromotionError(f"Malformed asset entry in {beta_release_json}: {item!r}")
        name = item["name"]
        if name in assets:
            raise PromotionError(f"Duplicate asset {name!r} in {beta_release_json}")
        assets[name] = item
    commitish = doc.get("target_commitish") or doc.get("targetCommitish")
    commitish_str = commitish.strip().lower() if isinstance(commitish, str) and commitish.strip() else None
    return assets, commitish_str


def verify_api_asset_digest(
    api_assets: dict[str, dict] | None,
    asset_name: str,
    actual_sha256: str,
    *,
    require_digest: bool,
) -> None:
    if api_assets is None:
        if require_digest:
            raise PromotionError(
                f"--require-release-digest requires --beta-release-json (checking {asset_name})"
            )
        return
    remote = api_assets.get(asset_name)
    if remote is None:
        raise PromotionError(f"Beta GitHub release is missing expected asset {asset_name!r}")
    state = remote.get("state")
    if state is not None and state != "uploaded":
        raise PromotionError(
            f"Beta GitHub release asset {asset_name!r} has state {state!r}, expected 'uploaded'"
        )
    raw_digest = remote.get("digest")
    if raw_digest is None or raw_digest == "":
        if require_digest:
            raise PromotionError(
                f"Beta GitHub release asset {asset_name!r} is missing API SHA-256 digest"
            )
        return
    if not isinstance(raw_digest, str):
        raise PromotionError(
            f"Beta GitHub release asset {asset_name!r} has invalid digest field: {raw_digest!r}"
        )
    match = DIGEST_SHA256_RE.match(raw_digest.strip().lower())
    if not match:
        raise PromotionError(
            f"Beta GitHub release asset {asset_name!r} has non-sha256 digest {raw_digest!r}"
        )
    if match.group(1) != actual_sha256:
        raise PromotionError(
            f"GitHub Release API digest mismatch for {asset_name}: "
            f"{match.group(1)} != actual {actual_sha256}"
        )


def verify_beta_archive_integrity(
    *,
    beta_dir: Path,
    asset_name: str,
    manifest_entry: dict,
    checksums: dict[str, str],
    api_assets: dict[str, dict] | None,
    require_release_digest: bool,
) -> tuple[Path, str, int]:
    if not isinstance(manifest_entry, dict):
        raise PromotionError(f"Beta manifest entry for {asset_name} must be an object")
    recorded_asset = manifest_entry.get("asset")
    if recorded_asset != asset_name:
        raise PromotionError(
            f"Beta manifest asset {recorded_asset!r} does not match expected {asset_name!r}"
        )
    recorded_sha = manifest_entry.get("sha256")
    if not isinstance(recorded_sha, str) or not HEX64_RE.match(recorded_sha.lower()):
        raise PromotionError(f"Invalid sha256 in beta latest.json for {asset_name}: {recorded_sha!r}")
    recorded_sha = recorded_sha.lower()

    recorded_size = manifest_entry.get("size")
    if not isinstance(recorded_size, int) or recorded_size <= 0:
        raise PromotionError(f"Invalid size in beta latest.json for {asset_name}: {recorded_size!r}")

    asset_path = beta_dir / asset_name
    require_regular_file(asset_path, f"beta archive {asset_name}")
    actual_size = asset_path.stat().st_size
    if actual_size <= 0 or actual_size != recorded_size:
        raise PromotionError(
            f"Size mismatch for {asset_name}: actual {actual_size} != latest.json {recorded_size}"
        )
    actual_sha = compute_sha256(asset_path)
    if actual_sha != recorded_sha:
        raise PromotionError(
            f"SHA-256 mismatch for {asset_name}: actual {actual_sha} != latest.json {recorded_sha}"
        )
    checksum_digest = checksums.get(asset_name)
    if checksum_digest is None:
        raise PromotionError(f"Asset {asset_name!r} missing from beta checksums.txt")
    if checksum_digest != actual_sha:
        raise PromotionError(
            f"SHA-256 mismatch for {asset_name}: checksums.txt {checksum_digest} != actual {actual_sha}"
        )
    verify_sidecar_sha256(beta_dir / f"{asset_name}.sha256", asset_name, actual_sha)
    verify_api_asset_digest(
        api_assets,
        asset_name,
        actual_sha,
        require_digest=require_release_digest,
    )
    return asset_path, actual_sha, actual_size


def parse_notary_json(path: Path) -> tuple[str, str]:
    require_regular_file(path, "notary JSON")
    raw = path.read_text(encoding="utf-8", errors="replace")
    start = raw.find("{")
    if start < 0:
        raise PromotionError(f"Notary file {path} does not contain JSON")
    try:
        data = json.loads(raw[start:])
    except json.JSONDecodeError as exc:
        raise PromotionError(f"Malformed notary JSON {path}: {exc}") from exc
    if not isinstance(data, dict):
        raise PromotionError(f"Notary JSON {path} must be an object")
    status = data.get("status")
    notary_id = data.get("id")
    if status != "Accepted":
        raise PromotionError(f"Notarization status in {path} is {status!r}, expected 'Accepted'")
    if not isinstance(notary_id, str) or not notary_id.strip():
        raise PromotionError(f"Notary JSON {path} is missing a non-empty submission id")
    return notary_id.strip(), status


def parse_proof_kv(text: str) -> dict[str, str]:
    kv: dict[str, str] = {}
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.endswith(":"):
            continue
        if "=" in line:
            key, value = line.split("=", 1)
            key = key.strip()
            if key in (
                "app",
                "bundle_id",
                "version",
                "bundle_version",
                "target",
                "binary",
                "sha256",
                "identity",
                "signed",
                "notarized",
                "notary_id",
                "notary_status",
            ) and key not in kv:
                kv[key] = value.strip()
    return kv


def verify_macos_binary_proofs(
    *,
    beta_dir: Path,
    proof_name: str,
    notary_name: str,
    expected_binary_sha256: str,
    api_assets: dict[str, dict] | None,
    require_release_digest: bool,
) -> tuple[Path, Path]:
    proof_path = beta_dir / proof_name
    notary_path = beta_dir / notary_name
    require_regular_file(proof_path, f"signing proof {proof_name}")
    require_regular_file(notary_path, f"notary receipt {notary_name}")
    verify_api_asset_digest(
        api_assets,
        proof_name,
        compute_sha256(proof_path),
        require_digest=require_release_digest,
    )
    verify_api_asset_digest(
        api_assets,
        notary_name,
        compute_sha256(notary_path),
        require_digest=require_release_digest,
    )

    notary_id, _ = parse_notary_json(notary_path)
    text = proof_path.read_text(encoding="utf-8", errors="replace")
    if "Signature=adhoc" in text:
        raise PromotionError(f"Signing proof {proof_path} records ad-hoc signature")
    kv = parse_proof_kv(text)
    if kv.get("signed") != "true":
        raise PromotionError(f"Signing proof {proof_path} does not record signed=true")
    if kv.get("notarized") != "true":
        raise PromotionError(f"Signing proof {proof_path} does not record notarized=true")
    if kv.get("notary_status") != "Accepted":
        raise PromotionError(f"Signing proof {proof_path} does not record notary_status=Accepted")
    if kv.get("notary_id") and kv["notary_id"] != notary_id:
        raise PromotionError(
            f"Signing proof {proof_path} notary_id {kv['notary_id']!r} != {notary_path} id {notary_id!r}"
        )
    if "Authority=Developer ID Application:" not in text:
        raise PromotionError(f"Signing proof {proof_path} lacks Developer ID Application authority")
    if "satisfies its Designated Requirement" not in text:
        raise PromotionError(f"Signing proof {proof_path} lacks Designated Requirement verification")

    proof_sha = kv.get("sha256", "").lower()
    if not HEX64_RE.match(proof_sha):
        raise PromotionError(f"Signing proof {proof_path} missing valid binary sha256")
    if proof_sha != expected_binary_sha256:
        raise PromotionError(
            f"Signing proof {proof_path} binary sha256 {proof_sha} != archive ./alan {expected_binary_sha256}"
        )
    return proof_path, notary_path


def verify_macos_app_proofs(
    *,
    beta_dir: Path,
    proof_name: str,
    notary_name: str,
    expected_base_version: str,
    target: str,
    api_assets: dict[str, dict] | None,
    require_release_digest: bool,
) -> tuple[Path, Path]:
    proof_path = beta_dir / proof_name
    notary_path = beta_dir / notary_name
    require_regular_file(proof_path, f"app signing proof {proof_name}")
    require_regular_file(notary_path, f"app notary receipt {notary_name}")
    verify_api_asset_digest(
        api_assets,
        proof_name,
        compute_sha256(proof_path),
        require_digest=require_release_digest,
    )
    verify_api_asset_digest(
        api_assets,
        notary_name,
        compute_sha256(notary_path),
        require_digest=require_release_digest,
    )

    notary_id, _ = parse_notary_json(notary_path)
    text = proof_path.read_text(encoding="utf-8", errors="replace")
    if "Signature=adhoc" in text:
        raise PromotionError(f"App signing proof {proof_path} records ad-hoc signature")
    kv = parse_proof_kv(text)
    if kv.get("app") != "Alan.app":
        raise PromotionError(f"App signing proof {proof_path} missing app=Alan.app")
    if kv.get("bundle_id") != EXPECTED_BUNDLE_ID:
        raise PromotionError(
            f"App signing proof {proof_path} bundle_id {kv.get('bundle_id')!r} != {EXPECTED_BUNDLE_ID!r}"
        )
    if kv.get("target") and kv["target"] != target:
        raise PromotionError(
            f"App signing proof {proof_path} target {kv['target']!r} != {target!r}"
        )
    if kv.get("version") and kv["version"] != expected_base_version:
        raise PromotionError(
            f"App signing proof {proof_path} version {kv['version']!r} != channel-neutral {expected_base_version!r}"
        )
    if kv.get("signed") != "true":
        raise PromotionError(f"App signing proof {proof_path} does not record signed=true")
    if kv.get("notarized") != "true":
        raise PromotionError(f"App signing proof {proof_path} does not record notarized=true")
    if kv.get("notary_status") != "Accepted":
        raise PromotionError(f"App signing proof {proof_path} does not record notary_status=Accepted")
    if kv.get("notary_id") and kv["notary_id"] != notary_id:
        raise PromotionError(
            f"App signing proof {proof_path} notary_id {kv['notary_id']!r} != {notary_path} id {notary_id!r}"
        )
    if "source=Notarized Developer ID" not in text:
        raise PromotionError(f"App signing proof {proof_path} missing Gatekeeper 'source=Notarized Developer ID'")
    if "Authority=Developer ID Application:" not in text:
        raise PromotionError(f"App signing proof {proof_path} lacks Developer ID Application authority")
    if "satisfies its Designated Requirement" not in text:
        raise PromotionError(f"App signing proof {proof_path} lacks Designated Requirement verification")
    if "The validate action worked!" not in text:
        raise PromotionError(f"App signing proof {proof_path} lacks stapler validation confirmation")
    return proof_path, notary_path


def format_archive_manifest(
    *,
    product: str,
    version: str,
    channel: str,
    commit: str,
    target: str,
    binary_sha256: str,
    promoted_from: str,
) -> bytes:
    # Keep "binaries": ["alan"] on a single line for compatibility with distribution tests.
    lines = [
        "{",
        f'  "product": {json.dumps(product)},',
        f'  "version": {json.dumps(version)},',
        f'  "channel": {json.dumps(channel)},',
        f'  "commit": {json.dumps(commit)},',
        f'  "target": {json.dumps(target)},',
        '  "binaries": ["alan"],',
        f'  "binary_sha256": {json.dumps(binary_sha256)},',
        f'  "promoted_from": {json.dumps(promoted_from)}',
        "}",
    ]
    return ("\n".join(lines) + "\n").encode("utf-8")


def inspect_and_repack_tarball(
    *,
    beta_archive: Path,
    stable_archive: Path,
    beta_version: str,
    stable_version: str,
    expected_product: str,
    target: str,
    commit: str,
    target_sha: str,
) -> tuple[str, int, str]:
    """Verify beta tarball contents, stream ./alan byte-for-byte into stable tarball, and read back."""
    preserved_entries: list[tuple[tarfile.TarInfo, bytes | None]] = []
    alan_bytes: bytes | None = None
    alan_mode: int | None = None
    manifest_bytes: bytes | None = None
    manifest_member_name = "./manifest.json"
    manifest_mtime = 0

    try:
        with tarfile.open(beta_archive, "r:gz") as src:
            for member in src.getmembers():
                raw_name = member.name
                if raw_name in ("", "."):
                    if member.isdir():
                        preserved_entries.append((copy.deepcopy(member), None))
                    continue
                if raw_name.startswith("/") or ".." in Path(raw_name).parts:
                    raise PromotionError(f"Unsafe archive entry path in {beta_archive}: {raw_name!r}")
                normalized = raw_name[2:] if raw_name.startswith("./") else raw_name
                if normalized in ("", "."):
                    if member.isdir():
                        preserved_entries.append((copy.deepcopy(member), None))
                    continue
                basename = Path(normalized).name
                if basename in FORBIDDEN_ARCHIVE_NAMES:
                    raise PromotionError(
                        f"Archive {beta_archive} contains forbidden legacy executable {raw_name!r}"
                    )
                if member.issym() or member.islnk() or not (member.isreg() or member.isdir()):
                    raise PromotionError(
                        f"Archive {beta_archive} contains unsupported non-regular entry {raw_name!r}"
                    )
                if normalized == "alan":
                    if not member.isreg() or member.size <= 0:
                        raise PromotionError(
                            f"Archive {beta_archive} entry {raw_name!r} must be a non-empty regular file"
                        )
                    if alan_bytes is not None:
                        raise PromotionError(f"Archive {beta_archive} contains duplicate ./alan entries")
                    extracted = src.extractfile(member)
                    if extracted is None:
                        raise PromotionError(f"Unable to read {raw_name!r} from {beta_archive}")
                    alan_bytes = extracted.read()
                    alan_mode = member.mode
                    preserved_entries.append((copy.deepcopy(member), alan_bytes))
                elif normalized == "manifest.json":
                    if not member.isreg():
                        raise PromotionError(
                            f"Archive {beta_archive} entry {raw_name!r} must be a regular file"
                        )
                    if manifest_bytes is not None:
                        raise PromotionError(
                            f"Archive {beta_archive} contains duplicate ./manifest.json entries"
                        )
                    extracted = src.extractfile(member)
                    if extracted is None:
                        raise PromotionError(f"Unable to read {raw_name!r} from {beta_archive}")
                    manifest_bytes = extracted.read()
                    manifest_member_name = raw_name
                    manifest_mtime = member.mtime
                else:
                    raise PromotionError(
                        f"Archive {beta_archive} contains unexpected entry {raw_name!r}"
                    )
    except (tarfile.TarError, OSError) as exc:
        raise PromotionError(f"Failed to read beta archive {beta_archive}: {exc}") from exc

    if alan_bytes is None or alan_mode is None:
        raise PromotionError(f"Beta archive {beta_archive} is missing ./alan")
    if manifest_bytes is None:
        raise PromotionError(f"Beta archive {beta_archive} is missing ./manifest.json")

    try:
        beta_manifest = json.loads(manifest_bytes.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise PromotionError(f"Invalid manifest.json in {beta_archive}: {exc}") from exc
    if not isinstance(beta_manifest, dict):
        raise PromotionError(f"manifest.json in {beta_archive} must be an object")

    if beta_manifest.get("product") != expected_product:
        raise PromotionError(
            f"Archive {beta_archive} manifest product {beta_manifest.get('product')!r} != {expected_product!r}"
        )
    if beta_manifest.get("version") != beta_version:
        raise PromotionError(
            f"Archive {beta_archive} manifest version {beta_manifest.get('version')!r} != {beta_version!r}"
        )
    if beta_manifest.get("target") != target:
        raise PromotionError(
            f"Archive {beta_archive} manifest target {beta_manifest.get('target')!r} != {target!r}"
        )
    if beta_manifest.get("binaries") != ["alan"]:
        raise PromotionError(
            f"Archive {beta_archive} manifest binaries {beta_manifest.get('binaries')!r} != ['alan']"
        )
    recorded_channel = beta_manifest.get("channel")
    if recorded_channel is not None and recorded_channel != "beta":
        raise PromotionError(
            f"Archive {beta_archive} manifest channel {recorded_channel!r} != 'beta'"
        )
    recorded_commit = beta_manifest.get("commit")
    if recorded_commit is not None:
        if not isinstance(recorded_commit, str) or not target_sha.startswith(recorded_commit.strip().lower()):
            raise PromotionError(
                f"Archive {beta_archive} manifest commit {recorded_commit!r} does not match target_sha {target_sha!r}"
            )
    alan_sha256 = compute_bytes_sha256(alan_bytes)
    recorded_bin_sha = beta_manifest.get("binary_sha256")
    if recorded_bin_sha is not None:
        if not isinstance(recorded_bin_sha, str) or recorded_bin_sha.lower() != alan_sha256:
            raise PromotionError(
                f"Archive {beta_archive} manifest binary_sha256 {recorded_bin_sha!r} != actual {alan_sha256}"
            )

    new_manifest_bytes = format_archive_manifest(
        product=expected_product,
        version=stable_version,
        channel="stable",
        commit=commit,
        target=target,
        binary_sha256=alan_sha256,
        promoted_from=beta_version,
    )

    stable_archive.parent.mkdir(parents=True, exist_ok=True)
    tmp_archive = stable_archive.with_name(f".{stable_archive.name}.tmp")
    try:
        with tmp_archive.open("wb") as raw_out:
            with gzip.GzipFile(filename="", mode="wb", fileobj=raw_out, mtime=0) as gz_out:
                with tarfile.open(fileobj=gz_out, mode="w") as dst:
                    for info, payload in preserved_entries:
                        if payload is None:
                            dst.addfile(info)
                        else:
                            info.size = len(payload)
                            dst.addfile(info, io.BytesIO(payload))
                    manifest_info = tarfile.TarInfo(manifest_member_name)
                    manifest_info.mode = 0o644
                    manifest_info.mtime = manifest_mtime
                    manifest_info.size = len(new_manifest_bytes)
                    dst.addfile(manifest_info, io.BytesIO(new_manifest_bytes))
        tmp_archive.replace(stable_archive)
    except Exception:
        tmp_archive.unlink(missing_ok=True)
        raise

    # Read back promoted tarball and prove byte-for-byte + permission preservation of ./alan.
    readback_alan: bytes | None = None
    readback_mode: int | None = None
    readback_manifest: dict | None = None
    with tarfile.open(stable_archive, "r:gz") as verify_tar:
        for member in verify_tar.getmembers():
            norm = member.name[2:] if member.name.startswith("./") else member.name
            if norm == "alan":
                fh = verify_tar.extractfile(member)
                assert fh is not None
                readback_alan = fh.read()
                readback_mode = member.mode
            elif norm == "manifest.json":
                fh = verify_tar.extractfile(member)
                assert fh is not None
                readback_manifest = json.loads(fh.read().decode("utf-8"))

    if readback_alan != alan_bytes or readback_mode != alan_mode:
        raise PromotionError(
            f"Byte-for-byte read-back verification failed for ./alan in {stable_archive}"
        )
    if (
        not isinstance(readback_manifest, dict)
        or readback_manifest.get("version") != stable_version
        or readback_manifest.get("channel") != "stable"
        or readback_manifest.get("promoted_from") != beta_version
        or readback_manifest.get("binary_sha256") != alan_sha256
    ):
        raise PromotionError(f"Read-back manifest verification failed in {stable_archive}")

    stable_sha256 = compute_sha256(stable_archive)
    stable_size = stable_archive.stat().st_size
    atomic_write_text(
        stable_archive.with_name(f"{stable_archive.name}.sha256"),
        f"{stable_sha256}  {stable_archive.name}\n",
    )
    return stable_sha256, stable_size, alan_sha256


def is_allowed_macosx_metadata(norm: str) -> bool:
    return (
        norm in ("__MACOSX", "__MACOSX/._Alan.app", "__MACOSX/Alan.app")
        or norm.startswith("__MACOSX/Alan.app/")
    )


def verify_and_copy_channel_neutral_app_zip(
    *,
    beta_zip: Path,
    stable_zip: Path,
    stable_version: str,
) -> tuple[str, int, str, str]:
    """Verify Alan.app zip is channel-neutral, signed, and stapled, then copy byte-for-byte."""
    required_files = {
        "Alan.app/Contents/MacOS/Alan": False,
        "Alan.app/Contents/Resources/bin/alan": False,
        "Alan.app/Contents/Info.plist": False,
        "Alan.app/Contents/Resources/AppIcon.icns": False,
        "Alan.app/Contents/_CodeSignature/CodeResources": False,
        "Alan.app/Contents/CodeResources": False,
        "Alan.app/Contents/Resources/nsh/app.json": False,
    }
    plist_bytes: bytes | None = None
    app_json_bytes: bytes | None = None
    gui_bin_sha256: str | None = None
    bundled_cli_sha256: str | None = None
    entry_count = 0

    try:
        with zipfile.ZipFile(beta_zip, "r") as zf:
            for info in zf.infolist():
                raw_name = info.filename
                if not raw_name or raw_name == ".":
                    continue
                entry_count += 1
                if any(ord(ch) < 32 or ord(ch) == 127 for ch in raw_name):
                    raise PromotionError(
                        f"App archive {beta_zip} entry contains control characters: {raw_name!r}"
                    )
                if raw_name.startswith(("/", "\\")) or (
                    len(raw_name) >= 2 and raw_name[0].isalpha() and raw_name[1] == ":"
                ):
                    raise PromotionError(f"Unsafe archive entry path in {beta_zip}: {raw_name!r}")
                norm = raw_name[2:] if raw_name.startswith("./") else raw_name
                norm = norm.rstrip("/")
                if not norm:
                    continue
                if ".." in Path(norm).parts or "\\" in norm:
                    raise PromotionError(f"Unsafe archive entry path in {beta_zip}: {raw_name!r}")
                if (
                    norm != "Alan.app"
                    and not norm.startswith("Alan.app/")
                    and not is_allowed_macosx_metadata(norm)
                ):
                    raise PromotionError(
                        f"App archive {beta_zip} contains entry outside Alan.app/: {raw_name!r}"
                    )
                if info.is_dir():
                    continue
                mode = info.external_attr >> 16
                if stat.S_ISLNK(mode):
                    if is_allowed_macosx_metadata(norm):
                        raise PromotionError(
                            f"App archive {beta_zip} contains symlink inside __MACOSX metadata: {raw_name!r}"
                        )
                    link_target = zf.read(info).decode("utf-8", errors="replace").strip()
                    if (
                        not link_target
                        or link_target.startswith(("/", "\\"))
                        or "\\" in link_target
                        or (len(link_target) >= 2 and link_target[0].isalpha() and link_target[1] == ":")
                    ):
                        raise PromotionError(
                            f"App archive {beta_zip} symlink {raw_name!r} has unsafe target {link_target!r}"
                        )
                    resolved = posixpath.normpath(
                        posixpath.join(posixpath.dirname(norm), link_target)
                    )
                    if resolved != "Alan.app" and not resolved.startswith("Alan.app/"):
                        raise PromotionError(
                            f"App archive {beta_zip} symlink {raw_name!r} escapes Alan.app/: {link_target!r}"
                        )
                    continue
                if norm in required_files:
                    if info.file_size <= 0:
                        raise PromotionError(
                            f"App archive {beta_zip} entry {raw_name!r} must be non-empty"
                        )
                    required_files[norm] = True
                    if norm == "Alan.app/Contents/Info.plist":
                        plist_bytes = zf.read(info)
                    elif norm == "Alan.app/Contents/Resources/nsh/app.json":
                        app_json_bytes = zf.read(info)
                    elif norm == "Alan.app/Contents/MacOS/Alan":
                        gui_bin_sha256 = compute_bytes_sha256(zf.read(info))
                    elif norm == "Alan.app/Contents/Resources/bin/alan":
                        bundled_cli_sha256 = compute_bytes_sha256(zf.read(info))
    except (zipfile.BadZipFile, OSError) as exc:
        raise PromotionError(f"Invalid app archive {beta_zip}: {exc}") from exc

    if entry_count == 0:
        raise PromotionError(f"App archive {beta_zip} is empty")
    missing = [path for path, ok in required_files.items() if not ok]
    if missing:
        raise PromotionError(
            f"App archive {beta_zip} missing required sealed/stapled bundle entries: {', '.join(missing)}"
        )
    assert plist_bytes is not None and app_json_bytes is not None
    assert gui_bin_sha256 is not None and bundled_cli_sha256 is not None

    try:
        plist_data = plistlib.loads(plist_bytes)
    except Exception as exc:
        raise PromotionError(f"Invalid Info.plist in {beta_zip}: {exc}") from exc
    if not isinstance(plist_data, dict):
        raise PromotionError(f"Info.plist in {beta_zip} must be a dictionary")
    if plist_data.get("CFBundleIdentifier") != EXPECTED_BUNDLE_ID:
        raise PromotionError(
            f"App archive {beta_zip} CFBundleIdentifier={plist_data.get('CFBundleIdentifier')!r} != {EXPECTED_BUNDLE_ID!r}"
        )
    short_version = plist_data.get("CFBundleShortVersionString")
    if short_version != stable_version:
        raise PromotionError(
            f"App archive {beta_zip} is not channel-neutral: "
            f"CFBundleShortVersionString={short_version!r} != {stable_version!r}"
        )
    bundle_version = plist_data.get("CFBundleVersion")
    if not isinstance(bundle_version, str) or not CF_BUNDLE_VERSION_RE.match(bundle_version):
        raise PromotionError(
            f"App archive {beta_zip} has non-neutral CFBundleVersion={bundle_version!r} (expected numeric X[.Y[.Z]])"
        )

    try:
        app_json = json.loads(app_json_bytes.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise PromotionError(f"Invalid nsh/app.json in {beta_zip}: {exc}") from exc
    if not isinstance(app_json, dict) or app_json.get("version") != stable_version:
        raise PromotionError(
            f"App archive {beta_zip} nsh/app.json version={app_json.get('version') if isinstance(app_json, dict) else app_json!r} != {stable_version!r}"
        )

    beta_sha = compute_sha256(beta_zip)
    stable_zip.parent.mkdir(parents=True, exist_ok=True)
    tmp_zip = stable_zip.with_name(f".{stable_zip.name}.tmp")
    try:
        shutil.copyfile(beta_zip, tmp_zip)
        tmp_zip.replace(stable_zip)
    except Exception:
        tmp_zip.unlink(missing_ok=True)
        raise

    copied_sha = compute_sha256(stable_zip)
    if copied_sha != beta_sha:
        raise PromotionError(
            f"Byte-for-byte copy verification failed for {stable_zip}: {copied_sha} != {beta_sha}"
        )
    atomic_write_text(
        stable_zip.with_name(f"{stable_zip.name}.sha256"),
        f"{copied_sha}  {stable_zip.name}\n",
    )
    return copied_sha, stable_zip.stat().st_size, gui_bin_sha256, bundled_cli_sha256


def copy_verified_file(src: Path, dst: Path) -> str:
    expected_sha = compute_sha256(src)
    dst.parent.mkdir(parents=True, exist_ok=True)
    tmp = dst.with_name(f".{dst.name}.tmp")
    try:
        shutil.copyfile(src, tmp)
        tmp.replace(dst)
    except Exception:
        tmp.unlink(missing_ok=True)
        raise
    actual_sha = compute_sha256(dst)
    if actual_sha != expected_sha:
        raise PromotionError(f"Copy integrity check failed for {dst}: {actual_sha} != {expected_sha}")
    return actual_sha


def promote_release(
    *,
    beta_dir: Path,
    output_dir: Path,
    repo_root: Path,
    version: str | None = None,
    source_beta_version: str | None = None,
    main_ref: str = "origin/main",
    check_remote_tags: bool = False,
    beta_release_json: Path | None = None,
    require_release_digest: bool = False,
    repo: str = DEFAULT_REPO,
    targets: list[str] | None = None,
    host_targets: list[str] | None = None,
    app_targets: list[str] | None = None,
    published_at: str | None = None,
    manifest_script: Path | None = None,
) -> dict:
    if not beta_dir.is_dir():
        raise PromotionError(f"Beta assets directory does not exist: {beta_dir}")
    if not repo_root.is_dir():
        raise PromotionError(f"Repository root does not exist: {repo_root}")

    target_list = list(SUPPORTED_TARGETS) if targets is None else list(targets)
    if not target_list:
        raise PromotionError("At least one CLI target must be specified")
    host_target_list = list(target_list) if host_targets is None else list(host_targets)
    app_target_list = list(DEFAULT_APP_TARGETS) if app_targets is None else list(app_targets)

    api_assets, api_commitish = load_beta_release_assets(beta_release_json)

    latest_path = beta_dir / "latest.json"
    checksums_path = beta_dir / "checksums.txt"
    require_regular_file(latest_path, "beta latest.json")
    verify_api_asset_digest(
        api_assets,
        "latest.json",
        compute_sha256(latest_path),
        require_digest=require_release_digest,
    )
    checksums = parse_checksums_file(checksums_path)
    verify_api_asset_digest(
        api_assets,
        "checksums.txt",
        compute_sha256(checksums_path),
        require_digest=require_release_digest,
    )

    try:
        beta_manifest = json.loads(latest_path.read_text(encoding="utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise PromotionError(f"Invalid beta latest.json: {exc}") from exc
    if not isinstance(beta_manifest, dict):
        raise PromotionError("beta latest.json must be a JSON object")

    if beta_manifest.get("schema_version") != 1:
        raise PromotionError(f"Unsupported beta schema_version: {beta_manifest.get('schema_version')!r}")
    if beta_manifest.get("product") != "alan":
        raise PromotionError(f"Unexpected beta product: {beta_manifest.get('product')!r}")
    if beta_manifest.get("channel") != "beta":
        raise PromotionError(f"Expected beta channel in latest.json, got {beta_manifest.get('channel')!r}")

    beta_version = beta_manifest.get("version")
    if not isinstance(beta_version, str) or not PRERELEASE_SEMVER_RE.match(beta_version):
        raise PromotionError(f"Invalid prerelease version in beta latest.json: {beta_version!r}")
    if source_beta_version is not None and source_beta_version.strip():
        if beta_version != source_beta_version.strip():
            raise PromotionError(
                f"Beta latest.json version {beta_version!r} != requested --source-beta-version {source_beta_version.strip()!r}"
            )

    beta_tag = beta_manifest.get("tag")
    if beta_tag not in ("beta", f"v{beta_version}"):
        raise PromotionError(f"Unexpected beta tag {beta_tag!r} for version {beta_version!r}")

    raw_target_sha = beta_manifest.get("target_sha")
    if not isinstance(raw_target_sha, str) or not HEX40_RE.match(raw_target_sha.strip().lower()):
        raise PromotionError(
            f"Beta latest.json is missing a valid 40-char target_sha: {raw_target_sha!r}"
        )
    target_sha = raw_target_sha.strip().lower()

    raw_commit = beta_manifest.get("commit")
    if raw_commit is not None:
        if not isinstance(raw_commit, str) or not HEX_SHORT_OR_FULL_RE.match(raw_commit.strip().lower()):
            raise PromotionError(f"Invalid commit in beta latest.json: {raw_commit!r}")
        commit = raw_commit.strip().lower()
        if not target_sha.startswith(commit):
            raise PromotionError(
                f"Beta latest.json target_sha {target_sha!r} does not start with commit {commit!r}"
            )
    else:
        commit = target_sha[:7]

    if api_commitish is not None and HEX40_RE.match(api_commitish) and api_commitish != target_sha:
        raise PromotionError(
            f"Beta GitHub release targetCommitish {api_commitish!r} != latest.json target_sha {target_sha!r}"
        )

    # Verify target_sha exists and is an ancestor of main_ref.
    run_git(repo_root, ["cat-file", "-e", f"{target_sha}^{{commit}}"])
    ancestry = run_git(repo_root, ["merge-base", "--is-ancestor", target_sha, main_ref], check=False)
    if ancestry.returncode != 0:
        raise PromotionError(
            f"Beta commit {target_sha} is not an ancestor of {main_ref}; refusing to promote unmerged commit"
        )

    # Verify root Cargo.toml workspace.package.version at target_sha matches base SemVer and requested version.
    cargo_raw = run_git(repo_root, ["show", f"{target_sha}:Cargo.toml"]).stdout
    try:
        cargo_doc = tomllib.loads(cargo_raw)
        cargo_version = cargo_doc["workspace"]["package"]["version"].strip()
    except Exception as exc:
        raise PromotionError(f"Failed to read workspace.package.version at {target_sha}: {exc}") from exc
    if not STRICT_SEMVER_RE.match(cargo_version):
        raise PromotionError(
            f"Cargo.toml workspace.package.version at {target_sha} is not strict X.Y.Z: {cargo_version!r}"
        )

    stable_version = cargo_version if not (version and version.strip()) else version.strip()
    if not STRICT_SEMVER_RE.match(stable_version):
        raise PromotionError(
            f"Target stable version must be strict SemVer X.Y.Z without 'v': {stable_version!r}"
        )
    if stable_version != cargo_version:
        raise PromotionError(
            f"Requested stable version {stable_version!r} != Cargo.toml workspace.package.version {cargo_version!r} at {target_sha}"
        )
    beta_base_version = beta_version.split("-", 1)[0]
    if beta_base_version != stable_version:
        raise PromotionError(
            f"Beta version {beta_version!r} base SemVer {beta_base_version!r} != target stable version {stable_version!r}"
        )

    stable_tag = f"v{stable_version}"
    local_tag = run_git(repo_root, ["rev-parse", "-q", "--verify", f"refs/tags/{stable_tag}"], check=False)
    if local_tag.returncode == 0:
        raise PromotionError(
            f"Tag {stable_tag!r} already exists locally ({local_tag.stdout.strip()}); refusing to overwrite"
        )
    if check_remote_tags:
        remote_tag = run_git(repo_root, ["ls-remote", "--tags", "origin", f"refs/tags/{stable_tag}"])
        if remote_tag.stdout.strip():
            raise PromotionError(
                f"Tag {stable_tag!r} already exists on origin ({remote_tag.stdout.strip()}); refusing to overwrite"
            )

    beta_targets = beta_manifest.get("targets")
    if not isinstance(beta_targets, dict):
        raise PromotionError("Beta latest.json is missing 'targets' object")
    beta_host_bundles = beta_manifest.get("host_bundles")
    if host_target_list and not isinstance(beta_host_bundles, dict):
        raise PromotionError("Beta latest.json is missing 'host_bundles' object")
    beta_apps = beta_manifest.get("apps")
    if app_target_list and not isinstance(beta_apps, dict):
        raise PromotionError("Beta latest.json is missing 'apps' object")

    output_dir.mkdir(parents=True, exist_ok=True)
    summary_targets: dict[str, dict] = {}
    summary_hosts: dict[str, dict] = {}
    summary_apps: dict[str, dict] = {}

    # 1. Verify and repack CLI and Host tarballs across all required targets.
    for variant, archive_prefix, product_name, proof_prefix, notary_prefix, req_targets, source_map, out_map in (
        ("cli", "alan", "alan-cli", "signing-proof", "notary", target_list, beta_targets, summary_targets),
        (
            "host",
            "alan-host",
            "alan-host",
            "signing-proof-host",
            "notary-host",
            host_target_list,
            beta_host_bundles or {},
            summary_hosts,
        ),
    ):
        for target in req_targets:
            entry = source_map.get(target)
            if not isinstance(entry, dict):
                raise PromotionError(f"Beta latest.json missing {variant} target {target!r}")
            if target.endswith("-apple-darwin"):
                if entry.get("signed") is not True or entry.get("notarized") is not True:
                    raise PromotionError(
                        f"macOS {variant} target {target} is not marked signed+notarized in beta latest.json"
                    )
            beta_asset = f"{archive_prefix}-{beta_version}-{target}.tar.gz"
            beta_archive, _, _ = verify_beta_archive_integrity(
                beta_dir=beta_dir,
                asset_name=beta_asset,
                manifest_entry=entry,
                checksums=checksums,
                api_assets=api_assets,
                require_release_digest=require_release_digest,
            )
            stable_asset = f"{archive_prefix}-{stable_version}-{target}.tar.gz"
            stable_archive = output_dir / stable_asset
            stable_sha, stable_size, binary_sha = inspect_and_repack_tarball(
                beta_archive=beta_archive,
                stable_archive=stable_archive,
                beta_version=beta_version,
                stable_version=stable_version,
                expected_product=product_name,
                target=target,
                commit=commit,
                target_sha=target_sha,
            )
            if target.endswith("-apple-darwin"):
                proof_name = f"{proof_prefix}-{target}.txt"
                notary_name = f"{notary_prefix}-{target}.json"
                proof_path, notary_path = verify_macos_binary_proofs(
                    beta_dir=beta_dir,
                    proof_name=proof_name,
                    notary_name=notary_name,
                    expected_binary_sha256=binary_sha,
                    api_assets=api_assets,
                    require_release_digest=require_release_digest,
                )
                copy_verified_file(proof_path, output_dir / proof_name)
                copy_verified_file(notary_path, output_dir / notary_name)

            out_map[target] = {
                "archive": stable_asset,
                "archive_sha256": stable_sha,
                "archive_size": stable_size,
                "binary_sha256": binary_sha,
                "source_archive": beta_asset,
            }

    # 2. Verify channel-neutrality, notarization, and stapling of Alan.app and copy byte-for-byte.
    for target in app_target_list:
        app_entry = (beta_apps or {}).get(target)
        if not isinstance(app_entry, dict):
            raise PromotionError(f"Beta latest.json missing app target {target!r}")
        if app_entry.get("signed") is not True or app_entry.get("notarized") is not True:
            raise PromotionError(
                f"macOS app target {target} is not marked signed+notarized in beta latest.json"
            )
        beta_app_asset = f"Alan-{beta_version}-{target}.zip"
        beta_zip, _, _ = verify_beta_archive_integrity(
            beta_dir=beta_dir,
            asset_name=beta_app_asset,
            manifest_entry=app_entry,
            checksums=checksums,
            api_assets=api_assets,
            require_release_digest=require_release_digest,
        )
        proof_name = f"signing-proof-app-{target}.txt"
        notary_name = f"notary-app-{target}.json"
        proof_path, notary_path = verify_macos_app_proofs(
            beta_dir=beta_dir,
            proof_name=proof_name,
            notary_name=notary_name,
            expected_base_version=stable_version,
            target=target,
            api_assets=api_assets,
            require_release_digest=require_release_digest,
        )
        copy_verified_file(proof_path, output_dir / proof_name)
        copy_verified_file(notary_path, output_dir / notary_name)

        stable_app_asset = f"Alan-{stable_version}-{target}.zip"
        stable_zip = output_dir / stable_app_asset
        app_sha, app_size, gui_sha, bundled_cli_sha = verify_and_copy_channel_neutral_app_zip(
            beta_zip=beta_zip,
            stable_zip=stable_zip,
            stable_version=stable_version,
        )
        summary_apps[target] = {
            "archive": stable_app_asset,
            "archive_sha256": app_sha,
            "archive_size": app_size,
            "gui_binary_sha256": gui_sha,
            "bundled_cli_sha256": bundled_cli_sha,
            "source_archive": beta_app_asset,
        }

    # 3. Regenerate latest.json and checksums.txt via generate-release-manifest.py with full archive + notary checks.
    gen_script = manifest_script or (Path(__file__).resolve().parent / "generate-release-manifest.py")
    require_regular_file(gen_script, "generate-release-manifest.py")
    gen_cmd = [
        sys.executable,
        str(gen_script),
        "--assets-dir",
        str(output_dir),
        "--version",
        stable_version,
        "--tag",
        stable_tag,
        "--channel",
        "stable",
        "--commit",
        commit,
        "--target-sha",
        target_sha,
        "--promoted-from",
        beta_version,
        "--repo",
        repo,
        "--targets",
        ",".join(target_list),
        "--verify-archives",
        "--require-apple-notarized",
    ]
    if host_target_list:
        gen_cmd.extend(["--require-host-targets", ",".join(host_target_list)])
    if app_target_list:
        gen_cmd.extend(["--require-app-targets", ",".join(app_target_list)])
    if published_at:
        gen_cmd.extend(["--published-at", published_at])

    gen_proc = subprocess.run(gen_cmd, capture_output=True, text=True)
    if gen_proc.returncode != 0:
        detail = gen_proc.stderr.strip() or gen_proc.stdout.strip() or f"exit {gen_proc.returncode}"
        raise PromotionError(f"generate-release-manifest.py failed: {detail}")

    out_latest = output_dir / "latest.json"
    out_checksums = output_dir / "checksums.txt"
    require_regular_file(out_latest, "generated stable latest.json")
    require_regular_file(out_checksums, "generated stable checksums.txt")
    generated_manifest = json.loads(out_latest.read_text(encoding="utf-8"))
    if (
        generated_manifest.get("channel") != "stable"
        or generated_manifest.get("version") != stable_version
        or generated_manifest.get("tag") != stable_tag
        or generated_manifest.get("target_sha") != target_sha
        or generated_manifest.get("promoted_from") != beta_version
    ):
        raise PromotionError("Generated stable latest.json failed post-generation consistency check")

    return {
        "schema_version": 1,
        "product": "alan",
        "channel": "stable",
        "version": stable_version,
        "tag": stable_tag,
        "promoted_from": beta_version,
        "target_sha": target_sha,
        "commit": commit,
        "targets": summary_targets,
        "host_bundles": summary_hosts,
        "apps": summary_apps,
    }


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--beta-dir", type=Path, required=True, help="Directory with downloaded beta release assets")
    parser.add_argument("--output-dir", type=Path, required=True, help="Directory for promoted Stable release assets")
    parser.add_argument("--repo-root", type=Path, default=Path("."), help="Local Git checkout root (default: .)")
    parser.add_argument("--version", help="Target Stable SemVer X.Y.Z without 'v' (default: Cargo.toml at target_sha)")
    parser.add_argument("--source-beta-version", help="Pin expected source beta version from beta latest.json")
    parser.add_argument("--main-ref", default="origin/main", help="Git ref target_sha must descend into (default: origin/main)")
    parser.add_argument(
        "--check-remote-tags",
        action="store_true",
        help="Verify refs/tags/v<version> does not exist on origin via git ls-remote",
    )
    parser.add_argument(
        "--beta-release-json",
        type=Path,
        help="Optional GitHub Release API JSON for beta asset digest and targetCommitish verification",
    )
    parser.add_argument(
        "--require-release-digest",
        action="store_true",
        help="Fail unless every verified beta asset has a matching sha256 digest in --beta-release-json",
    )
    parser.add_argument("--repo", default=DEFAULT_REPO, help=f"GitHub owner/repo (default: {DEFAULT_REPO})")
    parser.add_argument("--targets", help=f"Comma-separated CLI targets (default: {','.join(SUPPORTED_TARGETS)})")
    parser.add_argument("--host-targets", help="Comma-separated host bundle targets (default: same as --targets)")
    parser.add_argument(
        "--app-targets",
        help=f"Comma-separated Alan.app targets (default: {','.join(DEFAULT_APP_TARGETS)})",
    )
    parser.add_argument("--published-at", help="Optional RFC3339 UTC timestamp for generated latest.json")
    parser.add_argument("--summary-out", type=Path, help="Optional JSON path for structured promotion summary")
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    targets = parse_csv_targets(args.targets, SUPPORTED_TARGETS, "--targets")
    host_targets = (
        list(targets)
        if args.host_targets is None
        else parse_csv_targets(args.host_targets, (), "--host-targets")
    )
    app_targets = parse_csv_targets(args.app_targets, DEFAULT_APP_TARGETS, "--app-targets")

    summary = promote_release(
        beta_dir=args.beta_dir,
        output_dir=args.output_dir,
        repo_root=args.repo_root,
        version=args.version,
        source_beta_version=args.source_beta_version,
        main_ref=args.main_ref,
        check_remote_tags=args.check_remote_tags,
        beta_release_json=args.beta_release_json,
        require_release_digest=args.require_release_digest,
        repo=args.repo,
        targets=targets,
        host_targets=host_targets,
        app_targets=app_targets,
        published_at=args.published_at,
    )
    if args.summary_out is not None:
        atomic_write_text(args.summary_out, json.dumps(summary, indent=2) + "\n")
    print(
        f"Promoted {summary['promoted_from']} -> {summary['tag']} ({summary['commit']}, "
        f"{len(summary['targets'])} CLI, {len(summary['host_bundles'])} host, {len(summary['apps'])} app)"
    )
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except PromotionError as exc:
        print(f"error: {exc}", file=sys.stderr)
        sys.exit(1)
