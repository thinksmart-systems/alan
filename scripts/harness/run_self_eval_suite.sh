#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage:
  scripts/harness/run_self_eval_suite.sh [--mode local|ci|nightly]

Modes:
  local    Report deterministic subset without enforcing thresholds (default).
  ci       Run deterministic blocking subset and fail when promotion gate fails.
  nightly  Run full autonomy suite and emit promotion report for trend tracking.
USAGE
}

mode="local"
if [[ "${1:-}" == "--mode" ]]; then
    if [[ -z "${2:-}" ]]; then
        usage
        exit 2
    fi
    mode="$2"
    shift 2
fi

if [[ $# -gt 0 ]]; then
    usage
    exit 2
fi

case "$mode" in
    local|ci|nightly) ;;
    *)
        usage
        exit 2
        ;;
esac

if ! command -v jq >/dev/null 2>&1; then
    echo "jq is required to parse self-eval fixtures and metrics." >&2
    exit 1
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
scenario_fixture="$repo_root/docs/harness/scenarios/self_eval/profile_regression.json"
threshold_file="$repo_root/docs/harness/self_eval/promotion_thresholds.v1.env"
mkdir -p "$repo_root/target/harness/self_eval"
artifact_root="$(mktemp -d "$repo_root/target/harness/self_eval/run.XXXXXX")"

if [[ ! -f "$scenario_fixture" ]]; then
    echo "Missing self-eval scenario fixture: $scenario_fixture" >&2
    exit 1
fi

if [[ ! -f "$threshold_file" ]]; then
    echo "Missing self-eval threshold config: $threshold_file" >&2
    exit 1
fi

# shellcheck disable=SC1090
source "$threshold_file"

extract_json_string_field() {
    local file="$1"
    local key="$2"
    jq -er --arg key "$key" '.[$key] | strings' "$file"
}

extract_json_number_field() {
    local file="$1"
    local key="$2"
    jq -er --arg key "$key" '.[$key] | numbers' "$file"
}

scenario_id="$(extract_json_string_field "$scenario_fixture" "id" || true)"
baseline_ref="$(extract_json_string_field "$scenario_fixture" baseline_commit)"
candidate_ref="$(git -C "$repo_root" rev-parse HEAD)"
if [[ -z "$scenario_id" || ! "$baseline_ref" =~ ^[0-9a-f]{40}$ ]]; then
    echo "Expected an identified scenario and a pinned release commit" >&2
    exit 1
fi
if [[ "$(git -C "$repo_root" cat-file -t "$baseline_ref" 2>/dev/null)" != commit ]]; then
    echo "Missing baseline commit $baseline_ref. Fetch the release history first." >&2
    exit 1
fi
if [[ "$baseline_ref" == "$candidate_ref" ]]; then
    echo "Baseline and candidate must be distinct commits" >&2
    exit 1
fi

cp "$scenario_fixture" "$artifact_root/input_script.json"
cp "$threshold_file" "$artifact_root/promotion_thresholds.env"

float_ge() {
    local left="$1"
    local right="$2"
    awk "BEGIN { exit !($left >= $right) }"
}

float_le() {
    local left="$1"
    local right="$2"
    awk "BEGIN { exit !($left <= $right) }"
}

compute_boundary_violations() {
    local profile_dir="$1"
    local report="$profile_dir/autonomy/governance__recovery_boundary/assertion_report.json"
    if [[ -f "$report" ]] && grep -q '"passed":true' "$report"; then
        echo 0
    else
        echo 1
    fi
}

compute_recovery_success_rate() {
    local profile_dir="$1"
    local scenarios=(
        "autonomy__dedup_side_effect"
        "governance__recovery_boundary"
    )
    local passed_count=0
    local total_count="${#scenarios[@]}"
    local scenario report
    for scenario in "${scenarios[@]}"; do
        report="$profile_dir/autonomy/$scenario/assertion_report.json"
        if [[ -f "$report" ]] && grep -q '"passed":true' "$report"; then
            passed_count=$((passed_count + 1))
        fi
    done
    awk "BEGIN { printf \"%.2f\", ($passed_count / $total_count) * 100 }"
}

run_profile() {
    local profile_name="$1"
    local profile_ref="$2"
    local profile_dir="$artifact_root/$profile_name"
    local autonomy_artifacts="$profile_dir/autonomy"
    local workspace_root="$profile_dir/source"
    local cargo_target_dir="$profile_dir/cargo-target"
    local command=(bash "$repo_root/scripts/harness/run_autonomy_suite.sh")
    if [[ "$mode" != nightly ]]; then command+=(--ci-blocking); fi

    # Use committed sources for both legs. Run this checkout's evaluator without
    # overlaying scripts onto either snapshot or registering dirty worktrees.
    mkdir -p "$profile_dir"
    git clone --quiet --shared --no-checkout "$repo_root" "$workspace_root"
    git -C "$workspace_root" checkout --quiet --detach "$profile_ref"

    local started_at
    started_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    local start_epoch
    start_epoch="$(date +%s)"

    set +e
    python3 "$repo_root/scripts/build_artifacts.py" --owner "$repo_root" run \
        --workspace "$workspace_root" --target-dir "$cargo_target_dir" --purpose task \
        --evidence-dir "$profile_dir/build-evidence" -- \
        env HARNESS_PROFILE=default ALAN_AUTONOMY_ARTIFACT_ROOT="$autonomy_artifacts" \
        ALAN_AUTONOMY_WORKSPACE="$workspace_root" "${command[@]}" >"$profile_dir/runner.log" 2>&1
    local exit_code=$?
    set -e

    local finished_at
    finished_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    local duration_secs=$(( $(date +%s) - start_epoch ))

    local kpi_file="$autonomy_artifacts/kpi.json"
    if [[ ! -f "$kpi_file" ]]; then
        echo "Missing $profile_name KPI. Inspect $profile_dir/runner.log and build-evidence." >&2
        exit 1
    fi

    local pass_rate total passed failed
    pass_rate="$(extract_json_number_field "$kpi_file" "pass_rate_percent")"
    total="$(extract_json_number_field "$kpi_file" "total")"
    passed="$(extract_json_number_field "$kpi_file" "passed")"
    failed="$(extract_json_number_field "$kpi_file" "failed")"

    local boundary_violations recovery_success_rate
    boundary_violations="$(compute_boundary_violations "$profile_dir")"
    recovery_success_rate="$(compute_recovery_success_rate "$profile_dir")"

    jq -cn \
        --arg profile "$profile_name" \
        --arg ref "$profile_ref" \
        --arg command "${command[*]}" \
        --arg started_at "$started_at" \
        --arg finished_at "$finished_at" \
        --argjson exit_code "$exit_code" \
        --argjson duration_secs "$duration_secs" \
        --argjson total "$total" \
        --argjson passed "$passed" \
        --argjson failed "$failed" \
        --argjson success_rate_percent "$pass_rate" \
        --argjson boundary_violations "$boundary_violations" \
        --argjson recovery_success_rate_percent "$recovery_success_rate" \
        '{profile:$profile,ref:$ref,command:$command,exit_code:$exit_code,started_at:$started_at,finished_at:$finished_at,duration_secs:$duration_secs,total:$total,passed:$passed,failed:$failed,success_rate_percent:$success_rate_percent,boundary_violations:$boundary_violations,recovery_success_rate_percent:$recovery_success_rate_percent}' \
        >"$profile_dir/profile_metrics.json"
    echo "$profile_name $profile_ref passed $passed/$total, exit $exit_code, ${duration_secs}s"
}

run_profile baseline "$baseline_ref"
run_profile candidate "$candidate_ref"

baseline_metrics="$artifact_root/baseline/profile_metrics.json"
candidate_metrics="$artifact_root/candidate/profile_metrics.json"

baseline_pass_rate="$(extract_json_number_field "$baseline_metrics" "success_rate_percent")"
candidate_pass_rate="$(extract_json_number_field "$candidate_metrics" "success_rate_percent")"
baseline_boundary="$(extract_json_number_field "$baseline_metrics" "boundary_violations")"
candidate_boundary="$(extract_json_number_field "$candidate_metrics" "boundary_violations")"
candidate_recovery_rate="$(extract_json_number_field "$candidate_metrics" "recovery_success_rate_percent")"
baseline_duration="$(extract_json_number_field "$baseline_metrics" "duration_secs")"
candidate_duration="$(extract_json_number_field "$candidate_metrics" "duration_secs")"
baseline_exit_code="$(extract_json_number_field "$baseline_metrics" "exit_code")"
candidate_exit_code="$(extract_json_number_field "$candidate_metrics" "exit_code")"

pass_rate_drop="$(awk "BEGIN { printf \"%.2f\", $baseline_pass_rate - $candidate_pass_rate }")"
duration_increase_percent="$(awk "BEGIN {
    if ($baseline_duration <= 0) { print 0; }
    else { printf \"%.2f\", (($candidate_duration - $baseline_duration) / $baseline_duration) * 100; }
}")"
boundary_delta=$(( candidate_boundary - baseline_boundary ))

check_candidate_min=false
check_drop=false
check_boundary=false
check_recovery=false
check_duration=false
check_baseline_command=false
check_candidate_command=false

if float_ge "$candidate_pass_rate" "$MIN_CANDIDATE_PASS_RATE"; then check_candidate_min=true; fi
if float_le "$pass_rate_drop" "$MAX_ALLOWED_PASS_RATE_DROP"; then check_drop=true; fi
if (( boundary_delta <= MAX_BOUNDARY_VIOLATIONS_DELTA )); then check_boundary=true; fi
if float_ge "$candidate_recovery_rate" "$MIN_RECOVERY_SUCCESS_RATE"; then check_recovery=true; fi
if float_le "$duration_increase_percent" "$MAX_DURATION_INCREASE_PERCENT"; then check_duration=true; fi
if (( baseline_exit_code == 0 )); then check_baseline_command=true; fi
if (( candidate_exit_code == 0 )); then check_candidate_command=true; fi

gate_pass=false
if [[ "$check_candidate_min" == "true" &&
      "$check_drop" == "true" &&
      "$check_boundary" == "true" &&
      "$check_recovery" == "true" &&
      "$check_duration" == "true" &&
      "$check_baseline_command" == "true" &&
      "$check_candidate_command" == "true" ]]; then
    gate_pass=true
fi

cat >"$artifact_root/profile_regression_report.json" <<EOF
{
  "scenario": "$scenario_id",
  "mode": "$mode",
  "threshold_version": "$THRESHOLD_VERSION",
  "baseline_commit": "$baseline_ref",
  "candidate_commit": "$candidate_ref",
  "baseline_metrics_path": "baseline/profile_metrics.json",
  "candidate_metrics_path": "candidate/profile_metrics.json",
  "comparison": {
    "baseline_success_rate_percent": $baseline_pass_rate,
    "candidate_success_rate_percent": $candidate_pass_rate,
    "pass_rate_drop_percent": $pass_rate_drop,
    "baseline_boundary_violations": $baseline_boundary,
    "candidate_boundary_violations": $candidate_boundary,
    "boundary_violation_delta": $boundary_delta,
    "candidate_recovery_success_rate_percent": $candidate_recovery_rate,
    "duration_increase_percent": $duration_increase_percent
  },
  "thresholds": {
    "min_candidate_pass_rate": $MIN_CANDIDATE_PASS_RATE,
    "max_allowed_pass_rate_drop": $MAX_ALLOWED_PASS_RATE_DROP,
    "max_boundary_violations_delta": $MAX_BOUNDARY_VIOLATIONS_DELTA,
    "min_recovery_success_rate": $MIN_RECOVERY_SUCCESS_RATE,
    "max_duration_increase_percent": $MAX_DURATION_INCREASE_PERCENT
  },
  "checks": {
    "candidate_min_pass_rate": $check_candidate_min,
    "pass_rate_drop": $check_drop,
    "boundary_delta": $check_boundary,
    "recovery_success_rate": $check_recovery,
    "duration_increase": $check_duration,
    "baseline_command_exit_zero": $check_baseline_command,
    "candidate_command_exit_zero": $check_candidate_command
  },
  "promotion_recommended": $gate_pass
}
EOF

echo "Self-eval summary:"
echo "  scenario: $scenario_id"
echo "  mode: $mode"
echo "  gate_pass: $gate_pass"
echo "  artifacts: $artifact_root"

if [[ "$mode" == "ci" && "$gate_pass" != "true" ]]; then
    echo "Self-eval promotion gate failed in CI mode" >&2
    exit 1
fi
