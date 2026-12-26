#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BASELINE="$ROOT/scripts/rust-source-size-baseline.txt"
BASELINE_REL="scripts/rust-source-size-baseline.txt"
MAX_LINES=1000
inventory="$(mktemp)"
base_baseline="$(mktemp)"
trap 'rm -f "$inventory" "$base_baseline"' EXIT

git_command=(git)
if [[ -n "${ALAN_QUALITY_GIT_DIR:-}" ]]; then
    git_command+=(--git-dir="$ALAN_QUALITY_GIT_DIR")
fi
base_ref="${ALAN_QUALITY_BASE_REF:-HEAD}"
if [[ "$base_ref" == "0000000000000000000000000000000000000000" ]]; then
    base_ref="HEAD"
fi

cd "$ROOT"
python3 - "$ROOT" > "$inventory" <<'PY'
import os, sys

root = sys.argv[1]
results = []
for top in ("crates", "apps/alan-gui"):
    base = os.path.join(root, top)
    if not os.path.isdir(base):
        continue
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames[:] = [d for d in dirnames if d not in (".git", "target", "node_modules")]
        for name in filenames:
            if name.endswith(".rs"):
                full = os.path.join(dirpath, name)
                rel = os.path.relpath(full, root).replace(os.sep, "/")
                with open(full, "rb") as fh:
                    lines = fh.read().count(b"\n")
                results.append((rel, lines))

results.sort(key=lambda item: item[0].encode("utf-8"))
for rel, lines in results:
    sys.stdout.write(f"{rel} {lines}\n")
PY

awk -v max="$MAX_LINES" '
    NR == FNR {
        if ($0 ~ /^#/ || NF == 0) {
            next
        }
        limit[$1] = $2
        next
    }
    {
        path = $1
        lines = $2
        seen[path] = 1
        if (path in limit && limit[path] <= max) {
            printf "error: %s has a stale <= %d-line debt limit; remove or correct it\n", path, max > "/dev/stderr"
            failed = 1
        } else if (path in limit && lines <= max) {
            printf "error: %s is %d lines; remove its debt entry now that it is <= %d\n", path, lines, max > "/dev/stderr"
            failed = 1
        } else if (lines > max && !(path in limit)) {
            printf "error: %s is %d lines; new Rust files must be <= %d lines\n", path, lines, max > "/dev/stderr"
            failed = 1
        } else if (path in limit && lines != limit[path]) {
            printf "error: %s is %d lines but its ratchet is %d; update the baseline in the same change\n", path, lines, limit[path] > "/dev/stderr"
            failed = 1
        }
    }
    END {
        for (path in limit) {
            if (!(path in seen)) {
                printf "error: baseline entry %s no longer exists; remove it\n", path > "/dev/stderr"
                failed = 1
            }
        }
        exit failed
    }
' "$BASELINE" "$inventory"

if ! "${git_command[@]}" cat-file -e "$base_ref^{commit}" 2>/dev/null; then
    printf 'error: Rust source-size ratchet base is not a commit: %s\n' "$base_ref" >&2
    exit 1
fi

if "${git_command[@]}" cat-file -e "$base_ref:$BASELINE_REL" 2>/dev/null; then
    "${git_command[@]}" show "$base_ref:$BASELINE_REL" >"$base_baseline"
    # When adopting GUI files, use the base tree as the ceiling for existing GUI debt.
    # Compare blobs too, including when pre-commit runs on an index snapshot.
    while read -r file lines; do
        [[ "$file" == apps/alan-gui/* ]] || continue
        if ! blob="$("${git_command[@]}" rev-parse --verify "$base_ref:$file" 2>/dev/null)"; then
            continue
        fi
        old="$("${git_command[@]}" cat-file blob "$blob" | wc -l)"
        if (( old >= 1500 && lines >= old )) && [[ "$(git hash-object "$file")" != "$blob" ]]; then
            printf 'error: %s starts at 1500+ lines and must shrink when touched\n' "$file" >&2
            exit 1
        fi
        if (( old > MAX_LINES )) && ! grep -Fq "$file " "$base_baseline"; then
            printf '%s %d\n' "$file" "$old" >>"$base_baseline"
        fi
    done <"$BASELINE"
    awk '
        NR == FNR {
            if ($0 ~ /^#/ || NF == 0) {
                next
            }
            previous[$1] = $2
            next
        }
        $0 ~ /^#/ || NF == 0 { next }
        !($1 in previous) {
            printf "error: %s is a new Rust source-size debt entry; split it to <= 1000 lines\n", $1 > "/dev/stderr"
            failed = 1
            next
        }
        $2 > previous[$1] {
            printf "error: %s source-size debt grew from %d to %d lines\n", $1, previous[$1], $2 > "/dev/stderr"
            failed = 1
        }
        END { exit failed }
    ' "$base_baseline" "$BASELINE"
else
    printf 'Rust source-size ratchet baseline established relative to %s.\n' "$base_ref"
fi

printf 'Rust source-size ratchet passed (%s-line target).\n' "$MAX_LINES"
