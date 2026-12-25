#!/usr/bin/env python3
"""Fast, deterministic dead-export reachability checker for high-risk pub Rust APIs.

Flags high-risk public entrypoints under `crates/*/src`, `apps/alan-gui/src`, and
`apps/alan-ios/src` that have zero non-test production callers anywhere in `crates/`
or `apps/`, unless test-gated (`#[cfg(test)]` / `#[cfg(any(test, feature = "test-utils"))]`)
or explicitly justified in `scripts/dead-export-allowlist.txt`.
"""

from __future__ import annotations

import argparse
import dataclasses
import os
import pathlib
import re
import sys
import time
from typing import Iterable

FN_DECL_RE = re.compile(
    r"""
    \bpub\s+
    (?:
        (?:async\s+)?(?:unsafe\s+)?fn\s+
        (?P<fn_name>(?:(?:approve|deny|confirm|release|can_resolve)_[A-Za-z0-9_]+|[A-Za-z0-9_]*_coordinator))\b
      |
        (?:unsafe\s+)?extern\s+"C"\s+fn\s+(?P<c_abi_name>[A-Za-z0-9_]+)\b
    )
    """,
    re.VERBOSE,
)

TYPE_DECL_RE = re.compile(
    r"""
    \bpub\s+
    (?:struct|enum)\s+
    (?P<type_name>(?:Memory[A-Za-z0-9_]*(?:Platform|Bridge)|[A-Za-z0-9_]*Coordinator))\b
    """,
    re.VERBOSE,
)

DECL_PREFILTER_RE = re.compile(
    r"""
    \bpub\s+(?:
        (?:async\s+)?(?:unsafe\s+)?fn\s+(?:(?:approve|deny|confirm|release|can_resolve)_|[A-Za-z0-9_]*_coordinator\b)
      | (?:unsafe\s+)?extern\s+"C"\s+fn\b
      | (?:struct|enum)\s+(?:Memory[A-Za-z0-9_]*(?:Platform|Bridge)|[A-Za-z0-9_]*Coordinator)\b
    )
    """,
    re.VERBOSE,
)

TEST_ATTR_RE = re.compile(
    r"""
    ^\s*\#\[\s*(?:
        cfg\s*\(\s*(?:test|any\s*\([^)]*\btest\b[^)]*\))\s*\)
      |
        (?:[A-Za-z_][A-Za-z0-9_]*::)*test(?:\s*\([^)]*\))?
    )\s*\]$
    """,
    re.VERBOSE | re.DOTALL,
)

INNER_TEST_CFG_RE = re.compile(
    r"#!\[\s*cfg\s*\(\s*(?:test|any\s*\([^)]*\btest\b[^)]*\))\s*\)\s*\]"
)

# C-speed Rust comment & literal matcher. Preserves `"C"` for `extern "C" fn`.
# Falls back to nested-comment scanner only if a `/*` block contains nested `/*`.
RUST_NONCODE_RE = re.compile(
    r"""
      //[^\n]*
    | /\*[\s\S]*?\*/
    | (?<![A-Za-z0-9_])[bc]?r(\#*)"[\s\S]*?"\1
    | (?<![A-Za-z0-9_])[bc]?"(?:\\.|[^"\\])*"
    | (?<![A-Za-z0-9_])b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\\n])'
    """,
    re.VERBOSE,
)

USE_STMT_RE = re.compile(
    r"(?:^|[;{}])[ \t]*(?:pub(?:\([A-Za-z0-9_:, \t]*\))?[ \t]+)?use\b",
    re.MULTILINE,
)
FN_SIG_RE = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\b")
IMPL_KW_RE = re.compile(r"\bimpl\b")


@dataclasses.dataclass(frozen=True)
class ExportDecl:
    rel_path: str
    line: int
    symbol: str
    kind: str  # "fn", "c_abi", or "type"
    span_start: int
    span_end: int
    name_start: int
    name_end: int


@dataclasses.dataclass(frozen=True)
class AllowlistEntry:
    rel_path: str
    symbol: str
    reason: str


def is_test_path(rel_posix: str) -> bool:
    """Return True if a repo-relative path belongs to tests, benches, or examples."""
    parts = pathlib.PurePosixPath(rel_posix).parts
    if any(part in ("tests", "benches", "examples") for part in parts):
        return True
    name = parts[-1]
    if (
        name == "tests.rs"
        or name.endswith(("_test.rs", "_tests.rs", "_tests_extra.rs"))
        or name.startswith(("test_", "tests_"))
    ):
        return True
    if any(part.endswith(("_tests", "_test")) for part in parts[:-1]):
        return True
    return False


def _spaces_preserving_newlines(text: str) -> str:
    if "\n" not in text:
        return " " * len(text)
    return "".join("\n" if ch == "\n" else " " for ch in text)


def _strip_comments_and_strings_nested(src: str) -> str:
    """Fallback scanner that handles nested Rust `/* /* ... */ */` block comments."""
    n = len(src)
    out = list(src)
    i = 0

    def blank(start: int, end: int) -> None:
        for k in range(start, end):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        ch = src[i]
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            start = i
            nl = src.find("\n", i + 2)
            i = n if nl == -1 else nl
            blank(start, i)
            continue
        if ch == "/" and i + 1 < n and src[i + 1] == "*":
            start = i
            i += 2
            depth = 1
            while i < n and depth > 0:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            blank(start, i)
            continue
        if ch in ("r", "b", "c"):
            j = i + 1 if (ch in ("b", "c") and i + 1 < n and src[i + 1] == "r") else i
            if src[j] == "r" and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
                k = j + 1
                hashes = 0
                while k < n and src[k] == "#":
                    hashes += 1
                    k += 1
                if k < n and src[k] == '"':
                    start = i
                    end_seq = '"' + ("#" * hashes)
                    end_idx = src.find(end_seq, k + 1)
                    i = n if end_idx == -1 else end_idx + len(end_seq)
                    blank(start, i)
                    continue
        if ch in ("b", "c") and i + 1 < n and src[i + 1] == '"':
            if i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_"):
                start = i
                i += 2
                while i < n:
                    if src[i] == "\\":
                        i += 2
                    elif src[i] == '"':
                        i += 1
                        break
                    else:
                        i += 1
                blank(start, i)
                continue
        if ch == '"':
            if src[i : i + 3] == '"C"':
                i += 3
                continue
            start = i
            i += 1
            while i < n:
                if src[i] == "\\":
                    i += 2
                elif src[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            blank(start, i)
            continue
        if ch == "'" or (ch == "b" and i + 1 < n and src[i + 1] == "'"):
            is_byte = ch == "b"
            if is_byte and i > 0 and (src[i - 1].isalnum() or src[i - 1] == "_"):
                i += 1
                continue
            q = i + 1 if is_byte else i
            if q + 2 < n and src[q + 1] == "\\":
                end_q = q + 2
                while end_q < n and src[end_q] != "'" and src[end_q] != "\n":
                    end_q += 2 if src[end_q] == "\\" else 1
                if end_q < n and src[end_q] == "'":
                    blank(i, end_q + 1)
                    i = end_q + 1
                    continue
            elif q + 2 < n and src[q + 1] not in ("'", "\n") and src[q + 2] == "'":
                blank(i, q + 3)
                i = q + 3
                continue
        i += 1
    return "".join(out)


def strip_comments_and_strings(src: str) -> str:
    """Replace Rust comments and string/char literals with spaces, preserving newlines & offsets."""
    has_nested_block_comment = False

    def repl(match: re.Match[str]) -> str:
        nonlocal has_nested_block_comment
        token = match.group(0)
        if token == '"C"':
            return token
        if token.startswith("/*") and "/*" in token[2:]:
            has_nested_block_comment = True
        return _spaces_preserving_newlines(token)

    result = RUST_NONCODE_RE.sub(repl, src)
    if has_nested_block_comment:
        return _strip_comments_and_strings_nested(src)
    return result


def _find_matching_delim(text: str, open_pos: int, open_ch: str, close_ch: str) -> int:
    """Return index immediately after matching close_ch, or len(text) if unclosed."""
    depth = 0
    n = len(text)
    i = open_pos
    while i < n:
        ch = text[i]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return n


def _skip_ws(text: str, pos: int) -> int:
    n = len(text)
    while pos < n and text[pos].isspace():
        pos += 1
    return pos


def _scan_item_end(text: str, pos: int) -> int:
    """Scan from the start of a Rust item (after attributes) to the end of its body or `;`."""
    n = len(text)
    i = pos
    paren_depth = 0
    bracket_depth = 0
    while i < n:
        ch = text[i]
        if ch == "(":
            paren_depth += 1
        elif ch == ")" and paren_depth > 0:
            paren_depth -= 1
        elif ch == "[":
            bracket_depth += 1
        elif ch == "]" and bracket_depth > 0:
            bracket_depth -= 1
        elif paren_depth == 0 and bracket_depth == 0:
            if ch == "{":
                return _find_matching_delim(text, i, "{", "}")
            if ch == ";":
                return i + 1
        i += 1
    return n


def _blank_span(buf: list[str], start: int, end: int) -> None:
    for k in range(start, min(end, len(buf))):
        if buf[k] != "\n":
            buf[k] = " "


def strip_test_gated_items(code: str) -> str:
    """Remove inner `#![cfg(test)]` files and any item guarded by a test/test-utils attribute."""
    if INNER_TEST_CFG_RE.search(code):
        return _spaces_preserving_newlines(code)

    pos = code.find("#[")
    if pos == -1:
        return code

    n = len(code)
    buf = list(code)
    i = pos
    while i != -1 and i < n:
        attr_start = i
        j = i
        saw_test_attr = False
        while j < n and code[j] == "#" and j + 1 < n and code[j + 1] == "[":
            attr_end = _find_matching_delim(code, j + 1, "[", "]")
            if TEST_ATTR_RE.match(code[j:attr_end]):
                saw_test_attr = True
            j = _skip_ws(code, attr_end)
        if saw_test_attr:
            item_end = _scan_item_end(code, j)
            _blank_span(buf, attr_start, item_end)
            i = code.find("#[", item_end)
        else:
            i = code.find("#[", j)
    return "".join(buf)


def strip_use_statements(code: str) -> str:
    """Blank out `use ...;` and `pub(...) use ...;` statements while preserving line offsets."""
    matches = list(USE_STMT_RE.finditer(code))
    if not matches:
        return code
    buf = list(code)
    n = len(code)
    for m in matches:
        start = m.start()
        if code[start] in ";{}\n":
            start += 1
        i = m.end()
        brace_depth = 0
        while i < n:
            ch = code[i]
            if ch == "{":
                brace_depth += 1
            elif ch == "}" and brace_depth > 0:
                brace_depth -= 1
            elif ch == ";" and brace_depth == 0:
                _blank_span(buf, start, i + 1)
                break
            i += 1
    return "".join(buf)


def find_high_risk_decls(rel_path: str, prod_code: str) -> list[ExportDecl]:
    """Extract high-risk `pub` declarations from already-stripped production code."""
    decls: list[ExportDecl] = []

    def line_of(offset: int) -> int:
        return prod_code.count("\n", 0, offset) + 1

    for m in FN_DECL_RE.finditer(prod_code):
        if m.group("fn_name"):
            sym = m.group("fn_name")
            name_start, name_end = m.span("fn_name")
            kind = "fn"
        else:
            sym = m.group("c_abi_name")
            name_start, name_end = m.span("c_abi_name")
            kind = "c_abi"
        item_end = _scan_item_end(prod_code, m.start())
        decls.append(
            ExportDecl(
                rel_path=rel_path,
                line=line_of(m.start()),
                symbol=sym,
                kind=kind,
                span_start=m.start(),
                span_end=item_end,
                name_start=name_start,
                name_end=name_end,
            )
        )

    for m in TYPE_DECL_RE.finditer(prod_code):
        sym = m.group("type_name")
        name_start, name_end = m.span("type_name")
        item_end = _scan_item_end(prod_code, m.start())
        decls.append(
            ExportDecl(
                rel_path=rel_path,
                line=line_of(m.start()),
                symbol=sym,
                kind="type",
                span_start=m.start(),
                span_end=item_end,
                name_start=name_start,
                name_end=name_end,
            )
        )

    return decls


def find_impl_spans_for_type(prod_code: str, type_name: str) -> list[tuple[int, int]]:
    """Find `impl ... TypeName { ... }` spans in a file so self-impls don't count as callers."""
    spans: list[tuple[int, int]] = []
    word_re = re.compile(rf"\b{re.escape(type_name)}\b")
    n = len(prod_code)
    for m in IMPL_KW_RE.finditer(prod_code):
        i = m.end()
        paren = 0
        brace_pos = -1
        while i < n:
            ch = prod_code[i]
            if ch == "(":
                paren += 1
            elif ch == ")" and paren > 0:
                paren -= 1
            elif ch == "{" and paren == 0:
                brace_pos = i
                break
            elif ch == ";" and paren == 0:
                break
            i += 1
        if brace_pos != -1 and word_re.search(prod_code[m.start() : brace_pos]):
            end_pos = _find_matching_delim(prod_code, brace_pos, "{", "}")
            spans.append((m.start(), end_pos))
    return spans


def load_allowlist(allowlist_path: pathlib.Path) -> dict[tuple[str, str], AllowlistEntry]:
    """Load `<rel_path>|<symbol>|<reason>` entries from allowlist file."""
    entries: dict[tuple[str, str], AllowlistEntry] = {}
    if not allowlist_path.exists():
        return entries
    for lineno, raw in enumerate(
        allowlist_path.read_text(encoding="utf-8").splitlines(), 1
    ):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = [p.strip() for p in line.split("|", 2)]
        if len(parts) != 3 or not all(parts):
            raise ValueError(
                f"{allowlist_path}:{lineno}: expected `<rel_path>|<symbol>|<reason>`"
            )
        rel_path, symbol, reason = parts
        key = (rel_path, symbol)
        if key in entries:
            raise ValueError(
                f"{allowlist_path}:{lineno}: duplicate allowlist entry for {rel_path}|{symbol}"
            )
        entries[key] = AllowlistEntry(rel_path=rel_path, symbol=symbol, reason=reason)
    return entries


def collect_rust_files(root: pathlib.Path) -> tuple[list[pathlib.Path], list[pathlib.Path]]:
    """Return (decl_scan_files, ref_scan_files) across crates/ and apps/."""
    decl_roots: list[pathlib.Path] = []
    crates_dir = root / "crates"
    if crates_dir.is_dir():
        for crate_dir in sorted(crates_dir.iterdir()):
            src_dir = crate_dir / "src"
            if src_dir.is_dir():
                decl_roots.append(src_dir)
    for app_src in (root / "apps/alan-gui/src", root / "apps/alan-ios/src"):
        if app_src.is_dir():
            decl_roots.append(app_src)

    ref_roots = [d for d in (root / "crates", root / "apps") if d.is_dir()]

    def walk_rs(roots: Iterable[pathlib.Path]) -> list[pathlib.Path]:
        seen: set[pathlib.Path] = set()
        found: list[pathlib.Path] = []
        skip_dirs = {"target", ".git", "node_modules", "tests", "benches", "examples"}
        for base in roots:
            for dirpath, dirnames, filenames in os.walk(base):
                dirnames[:] = sorted(
                    d
                    for d in dirnames
                    if d not in skip_dirs and not d.endswith(("_tests", "_test"))
                )
                for fname in sorted(filenames):
                    if not fname.endswith(".rs"):
                        continue
                    p = pathlib.Path(dirpath) / fname
                    rel = p.relative_to(root).as_posix()
                    if is_test_path(rel):
                        continue
                    if p not in seen:
                        seen.add(p)
                        found.append(p)
        return found

    return walk_rs(decl_roots), walk_rs(ref_roots)


def analyze_workspace(
    root: pathlib.Path,
    allowlist_path: pathlib.Path | None = None,
) -> tuple[list[ExportDecl], list[ExportDecl], dict[tuple[str, str], AllowlistEntry]]:
    """Analyze a workspace and return (violations, allowlisted_hits, allowlist)."""
    allowlist = load_allowlist(allowlist_path) if allowlist_path else {}
    decl_files, ref_files = collect_rust_files(root)

    raw_by_file: dict[str, str] = {}
    for p in ref_files:
        rel = p.relative_to(root).as_posix()
        raw_by_file[rel] = p.read_text(encoding="utf-8", errors="ignore")

    prod_cache: dict[str, str] = {}
    no_use_cache: dict[str, str] = {}

    def get_prod(rel: str) -> str:
        cached = prod_cache.get(rel)
        if cached is None:
            cached = strip_test_gated_items(strip_comments_and_strings(raw_by_file[rel]))
            prod_cache[rel] = cached
        return cached

    def get_no_use(rel: str) -> str:
        cached = no_use_cache.get(rel)
        if cached is None:
            cached = strip_use_statements(get_prod(rel))
            no_use_cache[rel] = cached
        return cached

    # Step 1: discover high-risk declarations (pre-filtered on raw text for speed).
    decl_rel_set = {p.relative_to(root).as_posix() for p in decl_files}
    all_decls: list[ExportDecl] = []
    for rel in sorted(decl_rel_set):
        raw = raw_by_file[rel]
        if DECL_PREFILTER_RE.search(raw):
            all_decls.extend(find_high_risk_decls(rel, get_prod(rel)))

    if not all_decls:
        return [], [], allowlist

    # Step 2: evaluate high-risk functions & C-ABI symbols.
    fn_decls = [d for d in all_decls if d.kind in ("fn", "c_abi")]
    dead_fn_decls: list[ExportDecl] = []
    dead_fn_spans_by_file: dict[str, list[tuple[int, int]]] = {}
    if fn_decls:
        fn_names = sorted({d.symbol for d in fn_decls})
        fn_any_re = re.compile(r"\b(?:" + "|".join(re.escape(s) for s in fn_names) + r")\b")
        fn_call_counts: dict[str, int] = {name: 0 for name in fn_names}

        for rel, raw in raw_by_file.items():
            if not fn_any_re.search(raw):
                continue
            code = get_no_use(rel)
            if not fn_any_re.search(code):
                continue
            buf = list(code)
            for m in FN_SIG_RE.finditer(code):
                _blank_span(buf, m.start(1), m.end(1))
            cleaned = "".join(buf)
            for m in fn_any_re.finditer(cleaned):
                sym = m.group(0)
                fn_call_counts[sym] += 1

        for d in fn_decls:
            if fn_call_counts.get(d.symbol, 0) == 0:
                dead_fn_decls.append(d)
                dead_fn_spans_by_file.setdefault(d.rel_path, []).append(
                    (d.span_start, d.span_end)
                )

    # Step 3: evaluate high-risk types (`Memory*Platform`, `Memory*Bridge`, `*Coordinator`).
    # Exclude `use ...;`, the struct/enum decl itself, `impl ... TypeName { ... }` blocks,
    # and bodies of dead high-risk functions from Step 2 (e.g. dead `*_coordinator` factories).
    type_decls = [d for d in all_decls if d.kind == "type"]
    dead_type_decls: list[ExportDecl] = []
    if type_decls:
        type_names = sorted({d.symbol for d in type_decls})
        type_any_re = re.compile(
            r"\b(?:" + "|".join(re.escape(s) for s in type_names) + r")\b"
        )
        type_use_counts: dict[str, int] = {name: 0 for name in type_names}

        for rel, raw in raw_by_file.items():
            if not type_any_re.search(raw):
                continue
            code = get_no_use(rel)
            present = sorted({m.group(0) for m in type_any_re.finditer(code)})
            if not present:
                continue

            base_buf = list(code)
            for start, end in dead_fn_spans_by_file.get(rel, ()):
                _blank_span(base_buf, start, end)
            base_text = "".join(base_buf)

            for name in present:
                buf = list(base_text)
                for d in type_decls:
                    if d.rel_path == rel and d.symbol == name:
                        _blank_span(buf, d.span_start, d.span_end)
                for start, end in find_impl_spans_for_type(base_text, name):
                    _blank_span(buf, start, end)
                cleaned = "".join(buf)
                if re.search(rf"\b{re.escape(name)}\b", cleaned):
                    type_use_counts[name] += 1

        for d in type_decls:
            if type_use_counts.get(d.symbol, 0) == 0:
                dead_type_decls.append(d)

    all_dead = sorted(
        dead_fn_decls + dead_type_decls,
        key=lambda d: (d.rel_path, d.line, d.symbol),
    )

    violations: list[ExportDecl] = []
    allowlisted_hits: list[ExportDecl] = []
    for d in all_dead:
        if (d.rel_path, d.symbol) in allowlist:
            allowlisted_hits.append(d)
        else:
            violations.append(d)

    return violations, allowlisted_hits, allowlist


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Check high-risk pub Rust exports for zero non-test production callers."
    )
    parser.add_argument(
        "--root",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parent.parent,
        help="Repository root directory (defaults to parent of scripts/).",
    )
    parser.add_argument(
        "--allowlist",
        type=pathlib.Path,
        default=None,
        help="Path to allowlist file (defaults to <root>/scripts/dead-export-allowlist.txt).",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="Print allowlisted items and timing summary.",
    )
    args = parser.parse_args(argv)

    root = args.root.resolve()
    allowlist_path = (
        args.allowlist.resolve()
        if args.allowlist is not None
        else root / "scripts/dead-export-allowlist.txt"
    )

    t0 = time.monotonic()
    try:
        violations, allowlisted_hits, _ = analyze_workspace(root, allowlist_path)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    elapsed = time.monotonic() - t0

    if args.verbose and allowlisted_hits:
        for d in allowlisted_hits:
            print(f"allowlisted: {d.rel_path}:{d.line}: {d.symbol} ({d.kind})")

    if violations:
        print(
            "error: found high-risk `pub` export(s) with zero non-test production callers:",
            file=sys.stderr,
        )
        for d in violations:
            print(
                f"  - {d.rel_path}:{d.line}: `{d.symbol}` ({d.kind})",
                file=sys.stderr,
            )
        print(
            "hint: wire a production caller, gate behind `#[cfg(any(test, feature = \"test-utils\"))]`, "
            "or justify explicitly in `scripts/dead-export-allowlist.txt`.",
            file=sys.stderr,
        )
        return 1

    print(
        f"Dead-export reachability check passed "
        f"({len(allowlisted_hits)} allowlisted, {elapsed:.2f}s)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
