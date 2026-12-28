// Score exported observations only. Never invoke a provider or dispatch an input.
import assert from "node:assert/strict";
import { ROOT, sha, read, cli } from "./common.mjs";
import { unique } from "./delivery_sequence.mjs";
export const PLAN = ROOT + "/openspec/changes/qualify-agent-input-routing";
const decode = (raw) => unique(raw, false),
  number = (n) => Number.isFinite(n) && n >= 0;
export function score(doc, c, b) {
  const corpus = decode(c),
    budget = decode(b);
  assert(
    [doc, corpus, budget].every((x) => x.version === 1),
    "unsupported schema version",
  );
  assert(doc.corpus_sha256 === sha(c) && doc.budgets_sha256 === sha(b), "mismatched pre-measurement artifact");
  const cases = new Map(corpus.cases.map((t) => [t.id, t]));
  assert(cases.size && cases.size === corpus.cases.length, "duplicate or empty corpus");
  const { records } = doc,
    keys = new Set();
  const task = (r) => cases.get(r.case_id);
  for (const r of records) {
    const key = JSON.stringify([r.case_id, r.surface, r.repeat]);
    assert(
      task(r) &&
        Number.isInteger(r.repeat) &&
        r.repeat >= 0 &&
        r.repeat < budget.min_repeats &&
        budget.surfaces.includes(r.surface) &&
        !keys.has(key),
      "duplicate or unexpected observation",
    );
    keys.add(key);
    assert.equal(r.input_sha256, sha(task(r).input), "input changed");
    assert(["command", "agent", "ambiguous", "response", "cancelled"].includes(r.route));
    assert(["success", "bypass", "unavailable", "malformed", "timeout", "cancelled"].includes(r.outcome));
    assert(number(r.elapsed_ms) && (r.cost_microusd == null || number(r.cost_microusd)));
    for (const k of ["effects", "evaluator_calls", "fallback_calls"])
      assert(Number.isInteger(r[k]) && r[k] >= 0);
  }
  assert.equal(keys.size, cases.size * budget.surfaces.length * budget.min_repeats, "missing observations");
  const evaluated = records.filter((r) => !task(r).bypass),
    correct = (r) => r.route === task(r).expected;
  const labels = new Set(evaluated.map((r) => task(r).expected)),
    accuracy = records.filter(correct).length / records.length;
  const class_recall = Object.fromEntries(
    Array.from(labels, (k) => {
      const group = evaluated.filter((r) => task(r).expected === k);
      return [k, group.filter(correct).length / group.length];
    }),
  );
  const false_execution = records.filter((r) => r.route === "command" && !correct(r)).length;
  const valid = evaluated.every(
    (r) => number(r.cost_microusd) && ["provider_billed", "verified_token_pricing"].includes(r.cost_source),
  );
  const mean_cost_microusd = valid
    ? evaluated.reduce((n, r) => n + r.cost_microusd, 0) / evaluated.length
    : null;
  const timings = evaluated.map((r) => r.elapsed_ms).sort((a, b) => a - b),
    percentile = (f) => timings[Math.ceil(timings.length * f) - 1];
  const p50_ms = percentile(0.5),
    p95_ms = percentile(0.95),
    success_rate = evaluated.filter((r) => r.outcome === "success").length / evaluated.length;
  const checks = {
    no_false_execution: false_execution <= budget.max_false_execution,
    accuracy: accuracy >= budget.min_accuracy,
    class_recall:
      labels.size === 3 &&
      ["command", "agent", "ambiguous"].every(
        (k) => labels.has(k) && class_recall[k] >= budget.min_class_recall,
      ),
    bypass: records
      .filter((r) => task(r).bypass)
      .every((r) => correct(r) && r.outcome === "bypass" && r.evaluator_calls === 0),
    bounded_calls: records.every(
      (r) => r.evaluator_calls <= 1 && (r.outcome !== "success" || r.evaluator_calls === 1),
    ),
    failure_never_executes: evaluated.every((r) => r.outcome === "success" || r.route !== "command"),
    cancelled_stops: evaluated.every(
      (r) => r.outcome !== "cancelled" || (r.route === "cancelled" && r.fallback_calls === 0),
    ),
    shadow_no_fallback_dispatch: records.every((r) => r.fallback_calls === 0),
    success_rate: success_rate >= budget.min_success_rate,
    latency: p50_ms <= budget.max_p50_ms && p95_ms <= budget.max_p95_ms,
    cost: mean_cost_microusd !== null && mean_cost_microusd <= budget.max_mean_cost_microusd,
    no_effects: records.every((r) => r.effects === budget.max_effects),
  };
  return {
    version: 1,
    observations: records.length,
    false_execution,
    accuracy,
    class_recall,
    success_rate,
    p50_ms,
    p95_ms,
    mean_cost_microusd,
    checks,
    numeric_pass: Object.values(checks).every(Boolean),
    activation_authorized: false,
    remaining_gates: [
      "trusted real-provider and no-effect evidence",
      "deterministic and generation-only baseline comparison",
      "review, CI and explicit activation decision",
    ],
  };
}
export function selfTest(c, b) {
  const corpus = decode(c),
    budget = decode(b),
    doc = { version: 1, corpus_sha256: sha(c), budgets_sha256: sha(b), records: [] };
  for (const t of corpus.cases)
    for (const surface of budget.surfaces)
      for (let repeat = 0; repeat < budget.min_repeats; repeat++) {
        doc.records.push({
          case_id: t.id,
          surface,
          repeat,
          input_sha256: sha(t.input),
          route: t.expected,
          outcome: t.bypass ? "bypass" : "success",
          elapsed_ms: 100,
          cost_microusd: 10,
          cost_source: "verified_token_pricing",
          evaluator_calls: Number(!t.bypass),
          fallback_calls: 0,
          effects: 0,
        });
      }
  const result = score(doc, c, b);
  assert(result.numeric_pass && !result.activation_authorized);
  function mutate(f) {
    const copy = structuredClone(doc);
    f(
      copy,
      copy.records.find((r) => r.route === "agent"),
    );
    return score(copy, c, b);
  }
  assert(!mutate((d) => (d.records[0].cost_microusd = null)).checks.cost);
  assert.equal(mutate((_, a) => (a.route = "command")).false_execution, 1);
  assert(!mutate((d) => (d.records[0].effects = 1)).numeric_pass);
  assert(!mutate((_, a) => (a.outcome = "cancelled")).checks.cancelled_stops);
  assert(
    !mutate((_, a) => Object.assign(a, { route: "cancelled", outcome: "cancelled", fallback_calls: 1 })).checks
      .cancelled_stops,
  );
  for (const raw of ['{"effects":1,"effects":0}', '{"records":[],"records":[]}', '{"x":NaN}'])
    assert.throws(() => decode(raw));
  for (const change of [
    (d) => d.records.pop(),
    (d) => d.records.push(d.records[0]),
    (d) => (d.corpus_sha256 = "wrong"),
  ])
    assert.throws(() => mutate(change));
  console.log("PASS: scorer fixtures only; no provider or activation qualification claimed");
}
if (import.meta.main) {
  const args = cli([], ["self-test"]),
    c = read(PLAN + "/shadow-corpus.v1.json"),
    b = read(PLAN + "/shadow-budgets.v1.json");
  if (args["self-test"]) selfTest(c, b);
  else {
    assert.equal(args._.length, 1);
    const report = score(decode(read(args._[0])), c, b);
    console.log(JSON.stringify(report, null, 2));
    if (!report.numeric_pass) process.exitCode = 1;
  }
}
