> **Parked.** See [scope and conditions](proposal.md) before taking up this work.

## Decisions

Use deterministic rules first. A caller can offer a bounded question, finite candidate IDs, rubric and allowed evidence through the existing `/mnt/llm/system1/decide` interface when supported. Map the rubric to the supported decision schema and keep any calibration data with its model and task. Use an authorized generation Connection for deeper System 2 work such as planning a change or synthesizing a report. Prefer an explicitly bound system2 role, allowing default only under configured policy. No implicit escalation on evaluation failure.

Expose reusable definitions and Skills through existing Quartermaster mechanisms. Resolve capability availability from the Process namespace. No new package kind, central intelligence daemon, kernel scheduling class or automatic model call for each keystroke.

## Qualification

Keep work-routing shadow evaluation effect-free and opt-in. Record redacted disagreement, abstention, stale targets, user corrections, cost and latency by task and model. Require a reviewed corpus, explicit thresholds, held-out results and a disable path before enabling suggestions. Preserve current smart approval, limited-budget and independent review contracts. Advice never authorizes execution.
