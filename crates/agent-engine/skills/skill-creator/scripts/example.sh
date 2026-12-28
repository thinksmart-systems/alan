#!/bin/sh
set -eu
case "$1" in
    candidate) jq -nc --arg prompt "${2:-}" '{passed:true,variant:"with_skill",summary:"Candidate output uses the richer skill-aware workflow.",$prompt}' ;;
    baseline) jq -nc --arg prompt "${2:-}" '{passed:false,variant:"without_skill",summary:"Baseline output omits the package-specific workflow.",$prompt}' ;;
    grade) jq -nc '{passed:true,score:1,candidate_artifact:(env.ALAN_SKILL_EVAL_CANDIDATE_ARTIFACT//""),baseline_artifact:(env.ALAN_SKILL_EVAL_BASELINE_ARTIFACT//"")}' ;;
    analyze) jq -nc '{passed:true,notes:["The candidate path preserved the single-package model.","The baseline path omitted explicit skill-package guidance."],prompt_file:(env.ALAN_SKILL_EVAL_STAGE_PROMPT_FILE//"")}' ;;
    compare) jq -nc '{passed:true,comparison_mode:(env.ALAN_SKILL_EVAL_COMPARISON_MODE//""),delta:"candidate preserved more explicit authoring guidance than the baseline"}' ;;
    *) exit 2 ;;
esac
