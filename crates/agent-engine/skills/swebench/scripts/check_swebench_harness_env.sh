#!/usr/bin/env bash
set -euo pipefail
cli="${ALAN_SWEBENCH_BIN:-swebench}"
json=0
while (($#)); do
    case "$1" in
        --json) json=1; shift ;;
        --swebench-bin) cli="${2:?expected executable path}"; shift 2 ;;
        -h|--help) echo "Usage: $0 [--json] [--swebench-bin <path>]"; exit ;;
        *) echo "Unsupported argument: $1" >&2; exit 2 ;;
    esac
done
missing=()
resolved="$(command -v "$cli" || true)"
if [[ -z "$resolved" ]] || ! "$resolved" eval --help >/dev/null 2>&1; then
    missing+=(swebench_eval_cli)
elif [[ "$resolved" != /* ]]; then
    resolved="$PWD/$resolved"
fi
if ! command -v docker >/dev/null; then
    missing+=(docker_cli)
elif ! docker info >/dev/null 2>&1; then
    missing+=(docker_daemon)
fi
if ((json)); then
    jq -n --arg bin "$resolved" --args '{ready:($ARGS.positional|length==0),selected_swebench_bin:$bin,missing_requirements:$ARGS.positional}' ${missing[@]+"${missing[@]}"}
elif ((${#missing[@]})); then
    printf 'Missing requirement: %s\n' "${missing[@]}" >&2
else
    echo "Ready: $resolved eval"
fi
((${#missing[@]} == 0))
