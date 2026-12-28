#!/usr/bin/env bash
# Bind a user-provided evaluator with the official CLI contract.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
case "${1:-}" in
    -h|--help) exec bash "$here/check_swebench_harness_env.sh" --help ;;
esac
result="$(bash "$here/check_swebench_harness_env.sh" --json "$@")" || {
    jq -r '.missing_requirements[] | "Missing requirement: " + .' <<<"$result" >&2
    exit 1
}
printf 'export ALAN_SWEBENCH_BIN=%q\n' "$(jq -r '.selected_swebench_bin' <<<"$result")"
