#!/usr/bin/env bash
set -euo pipefail

repo_root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"

exec python3 - "$repo_root" <<'PY'
from concurrent.futures import ThreadPoolExecutor
import os
import re
import shutil
import subprocess
import sys

repo_root = os.path.abspath(sys.argv[1])
config_file = os.path.join(repo_root, "openspec", "config.yaml")
spec_root = os.path.join(repo_root, "openspec", "specs")
changes_root = os.path.join(repo_root, "openspec", "changes")
allowlist_file = os.path.join(repo_root, "scripts", "openspec-current-surface-allowlist.txt")

PURPOSE_RE = re.compile(
    r"^TBD\s*-\s*created\s+by\s+archiving\s+change.*Update\s+Purpose\s+after\s+archive\.?$",
    re.IGNORECASE,
)
DELETED_SRC_RE = re.compile(
    r"(^|[^A-Za-z0-9_])(clients/apple/alan-macos/)?(Views/Console|Controllers/Console|Models/Console|Services/Daemon)(/|[^A-Za-z0-9_]|$)"
    r"|crates/alan/src/(cli/daemon\.rs|daemon(/|[^A-Za-z0-9_]|$))"
    r"|crates/tui/src/daemon_client\.rs",
    re.IGNORECASE,
)
BRIDGE_ID_RE = re.compile(
    r"ShellContentInstance|GrooveMasterHostCompatibilityBridge|UPDFPreviewHostCompatibilityBridge|AlanVoiceHostCompatibilityBridge",
    re.IGNORECASE,
)
NAMESPACE_BOOTSTRAP_RE = re.compile(
    r"namespace[- ]bootstrap[\s-]+compatibility[\s-]+projection",
    re.IGNORECASE,
)
AUTH_VERBS = (
    "add|adds|added|adding|introduce|introduces|introduced|introducing|"
    "implement|implements|implemented|implementing|create|creates|created|creating|"
    "use|uses|used|using|provide|provides|provided|providing|permit|permits|permitted|permitting|"
    "allow|allows|allowed|allowing|authorize|authorizes|authorized|authorizing|"
    "land|lands|landed|landing|schedule|schedules|scheduled|scheduling|"
    "retain|retains|retained|retaining|keep|keeps|kept|keeping"
)
AUTHORIZED_RE = re.compile(
    rf"(^|[^A-Za-z0-9_])({AUTH_VERBS})([^A-Za-z0-9_]|$)[^.;]*"
    r"(callback|dto|contentinstance|host[- ]action|host[- ]compatibility|compatibility|event[- ]broadcast)"
    r"[^.;]*(bridge|facade|façade|projection|translation layer)",
    re.IGNORECASE,
)
NORMATIVE_RE = re.compile(
    r"(^|[^A-Za-z0-9_])(shall|must|may|will)([^A-Za-z0-9_]|$)[^.;]*"
    r"(callback|dto|contentinstance|host[- ]action|host[- ]compatibility|compatibility)"
    r"[^.;]*(bridge|facade|façade|projection|translation layer)",
    re.IGNORECASE,
)
CANDIDATE_RE = re.compile(
    r"Views/Console|Controllers/Console|Models/Console|Services/Daemon|"
    r"crates/alan/src/daemon|crates/alan/src/cli/daemon\.rs|daemon_client\.rs|"
    r"ShellContentInstance|HostCompatibilityBridge|namespace[- ]bootstrap|"
    r"callback|(^|[^A-Za-z0-9_])dtos?([^A-Za-z0-9_]|$)|ContentInstance|"
    r"host[- ]action|compatibility|event[- ]broadcast",
    re.IGNORECASE,
)
BLOCK_START_RE = re.compile(r"^(#{1,6}\s|[-*]\s|[0-9]+\.\s)")
RULE_KEY_RE = re.compile(r"^\s+([A-Za-z0-9_-]+):\s*$")
SUPPORTED_RULES = {"proposal", "design", "specs", "tasks"}
SCHEMA_WARN_RE = re.compile(r"^warning:|unknown[\s-]+artifact|not\s+recognized", re.IGNORECASE | re.MULTILINE)

allowlist: dict[tuple[str, str], list[str]] = {}
if os.path.isfile(allowlist_file):
    with open(allowlist_file, encoding="utf-8") as fh:
        for raw in fh:
            line = raw.rstrip("\r\n")
            if not line or line.startswith("#"):
                continue
            parts = line.split("|", 3)
            if len(parts) < 3:
                continue
            a_rule, a_file, a_lit = parts[0], parts[1], parts[2]
            if a_rule and a_lit:
                allowlist.setdefault((a_rule.lower(), a_file.lower()), []).append(a_lit.lower())

violations: list[str] = []


def is_allowlisted(rule: str, rel: str, text: str) -> bool:
    lits = allowlist.get((rule.lower(), rel.lower()))
    if not lits:
        return False
    lowered = text.lower()
    return any(lit in lowered for lit in lits)


def record_violation(rule: str, path: str, line_number: int, text: str) -> None:
    rel = os.path.relpath(path, repo_root).replace(os.sep, "/")
    if is_allowlisted(rule, rel, text):
        return
    violations.append(f"{rel}:{line_number}: [{rule}] {text}")


def is_bridge_authorization(text: str) -> bool:
    return bool(
        NAMESPACE_BOOTSTRAP_RE.search(text)
        or AUTHORIZED_RE.search(text)
        or NORMATIVE_RE.search(text)
    )


def current_markdown_files() -> list[str]:
    files: list[str] = []
    if os.path.isdir(spec_root):
        for dirpath, dirnames, filenames in os.walk(spec_root):
            dirnames.sort()
            for fname in sorted(filenames):
                if fname.endswith(".md"):
                    files.append(os.path.join(dirpath, fname))
    if os.path.isdir(changes_root):
        for dirpath, dirnames, filenames in os.walk(changes_root):
            dirnames[:] = sorted(d for d in dirnames if not (dirpath == changes_root and d == "archive"))
            for fname in sorted(filenames):
                if fname.endswith(".md"):
                    files.append(os.path.join(dirpath, fname))
    return files


# 1. Rule keys in openspec/config.yaml
if not os.path.isfile(config_file):
    violations.append("openspec/config.yaml:0: [missing-config] OpenSpec config is missing")
else:
    in_rules = False
    with open(config_file, encoding="utf-8") as fh:
        for lineno, raw in enumerate(fh, start=1):
            line = raw.rstrip("\r\n")
            if re.match(r"^rules:\s*$", line, re.IGNORECASE):
                in_rules = True
                continue
            if not in_rules:
                continue
            if line and line[0] not in (" ", "\t", "#"):
                in_rules = False
                continue
            m = RULE_KEY_RE.match(line)
            if m and m.group(1).lower() not in SUPPORTED_RULES:
                record_violation("unsupported-rule-key", config_file, lineno, line)


# 2. Purpose placeholders & current markdown document scan in ONE file read pass
for path in current_markdown_files():
    with open(path, encoding="utf-8", errors="replace") as fh:
        content = fh.read()

    in_spec_md = path.startswith(spec_root + os.sep) and os.path.basename(path) == "spec.md"
    has_candidate = bool(CANDIDATE_RE.search(content))
    if not in_spec_md and not has_candidate:
        continue

    lines = content.splitlines()
    if in_spec_md:
        for lineno, line in enumerate(lines, start=1):
            if PURPOSE_RE.match(line):
                record_violation("purpose-placeholder", path, lineno, line)

    if not has_candidate:
        continue

    paragraph = ""
    paragraph_start = 0
    for lineno, line in enumerate(lines, start=1):
        if not line:
            if paragraph and not BRIDGE_ID_RE.search(paragraph) and is_bridge_authorization(paragraph):
                record_violation("bridge-authorization", path, paragraph_start, paragraph)
            paragraph = ""
            paragraph_start = 0
            continue
        if paragraph and BLOCK_START_RE.match(line):
            if not BRIDGE_ID_RE.search(paragraph) and is_bridge_authorization(paragraph):
                record_violation("bridge-authorization", path, paragraph_start, paragraph)
            paragraph = ""
            paragraph_start = 0
        normalized = line.lstrip()
        if not paragraph:
            paragraph_start = lineno
            paragraph = normalized
        else:
            paragraph = f"{paragraph} {normalized}"
        if DELETED_SRC_RE.search(line):
            record_violation("deleted-source-reference", path, lineno, line)
        if BRIDGE_ID_RE.search(line):
            record_violation("bridge-identifier", path, lineno, line)

    if paragraph and not BRIDGE_ID_RE.search(paragraph) and is_bridge_authorization(paragraph):
        record_violation("bridge-authorization", path, paragraph_start, paragraph)


# 3. OpenSpec CLI instruction lookup (4 artifacts in parallel!)
if os.environ.get("OPEN_SPEC_CURRENT_SURFACE_SKIP_INSTRUCTIONS", "0") != "1":
    change = os.environ.get("OPEN_SPEC_CURRENT_SURFACE_CHANGE", "clean-canonical-spec-debt")
    if not os.path.isdir(os.path.join(changes_root, change)):
        if os.path.isdir(changes_root):
            candidates = sorted(
                d for d in os.listdir(changes_root)
                if d != "archive" and os.path.isdir(os.path.join(changes_root, d))
            )
            change = candidates[0] if candidates else ""
        else:
            change = ""

    if change:
        if shutil.which("openspec") is None:
            violations.append("openspec/config.yaml:0: [instruction-check] openspec CLI is required")
        else:
            def probe(artifact: str) -> str | None:
                proc = subprocess.run(
                    ["openspec", "instructions", artifact, "--change", change, "--json"],
                    cwd=repo_root,
                    capture_output=True,
                    text=True,
                )
                output = (proc.stdout + proc.stderr).strip()
                if proc.returncode != 0:
                    return f"openspec/config.yaml:0: [instruction-check] {artifact} instructions failed: {output}"
                if SCHEMA_WARN_RE.search(output):
                    return f"openspec/config.yaml:0: [instruction-check] {artifact} instructions emitted a schema warning: {output}"
                return None

            with ThreadPoolExecutor(max_workers=4) as pool:
                for res in pool.map(probe, ("proposal", "design", "specs", "tasks")):
                    if res is not None:
                        violations.append(res)


if violations:
    sys.stderr.write("OpenSpec current-surface violations:\n")
    for item in violations:
        sys.stderr.write(f"{item}\n")
    sys.stderr.write(
        "\nArchived changes are intentionally excluded. Remove current debt or add an exact, reasoned allowlist entry.\n"
    )
    sys.exit(1)

print("OpenSpec current-surface guard passed")
PY
