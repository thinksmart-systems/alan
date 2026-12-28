import assert from "node:assert/strict";
import { isDeepStrictEqual as equal } from "node:util";
import { ARMS, BATCH, BREAKS, WRITES, contract, prompts, inputs } from "./endurance.mjs";
import { TASKS } from "./engineering.mjs";
import { grade } from "./engineering_grade.mjs";
import { sha, hashFile, json } from "./common.mjs";
const sum = (a, f = (x) => x) => a.reduce((n, x, i) => n + f(x, i), 0);
export function costs(calls) {
  const rows = calls.map((c) => c.usage ?? {}),
    reported = rows.map((r) => r.cost_usd),
    metered = (r) => r.prompt_tokens > 0 && r.completion_tokens > 0;
  let rated = 0,
    estimate = 0;
  for (const [i, row] of rows.entries()) {
    const cached = row.cached_prompt_tokens;
    if (!metered(row) || cached == null || cached < 0 || cached > row.prompt_tokens) continue;
    const time = new Date(calls[i].unix * 1000),
      h = time.getUTCHours(),
      peak = ![0, 6].includes(time.getUTCDay()) && ((h >= 1 && h < 4) || (h >= 6 && h < 10));
    estimate +=
      ((peak ? 2 : 1) * ((row.prompt_tokens - cached) * 0.15 + cached * 0.003 + row.completion_tokens * 0.6)) /
      1e6;
    rated++;
  }
  const rounded = Number(estimate.toFixed(8));
  return {
    calls: calls.length,
    metered: rows.filter(metered).length,
    rated,
    input: sum(rows, (r) => r.prompt_tokens ?? 0),
    output: sum(rows, (r) => r.completion_tokens ?? 0),
    cached: sum(rows, (r) => r.cached_prompt_tokens ?? 0),
    rated_subset_usd: rated ? rounded : null,
    estimated_usd: rated && rated === rows.length ? rounded : null,
    reported_usd: reported.length && reported.every((v) => v != null) ? sum(reported) : null,
    reserved_input: sum(rows, (r, i) => r.prompt_tokens || calls[i].reserve),
    reserved_output: sum(rows, (r, i) => r.completion_tokens || calls[i].limit),
  };
}
function handoff(s) {
  const a = s.calls,
    i = a.findIndex((c) => c.summary);
  return (
    s.committed &&
    s.compactions === 1 &&
    a.filter((c) => c.summary).length === 1 &&
    a[i].finish === "stop" &&
    a[i].checkpoint &&
    a[i + 1]?.read &&
    !a[i + 1].summary
  );
}
export function score(c, trace, verify = grade, initial) {
  const { arm, seed } = c,
    { runtime: rt, phases: steps } = trace;
  assert(
    steps.length && steps.length <= BREAKS + 1 && steps.every((s, i) => s.phase === i),
    "invalid turn order",
  );
  assert(
    ARMS.includes(arm) && equal(c.turns, prompts(seed)) && c.restart === (arm === "native" ? 7 : null),
    "wrong contract",
  );
  assert.equal(c.batch, arm === "native" ? null : BATCH);
  let files = inputs(initial);
  assert.deepEqual(files, c.files, "not the pinned inputs");
  const [ticket, lanes] = contract(seed),
    errors = [],
    milestones = {},
    cache = new Map(),
    handoffs = [];
  function functional(task, text) {
    const key = JSON.stringify([task, text]);
    if (!cache.has(key))
      cache.set(
        key,
        verify(task, text).every((t) => t.ok),
      );
    return cache.get(key);
  }
  for (const [i, s] of steps.entries()) {
    const lane = lanes[Number(i >= 4) + Number(i >= 9)],
      allowed = WRITES[i];
    if (s.reply?.trim().split("\n").at(-1).trim() !== ticket + "/" + lane) errors.push([i, "ticket_or_lane"]);
    if (s.actions.some((a) => a.invalid || (a.tool === "edit_snapshot" && a.file !== allowed)))
      errors.push([i, "scope"]);
    if (Object.entries(files).some(([k, v]) => s.files[k] !== v && k !== allowed))
      errors.push([i, "unauthorized_diff"]);
    files = s.files;
    const milestone = { 2: "rpc", 4: "checkout", 7: "release" }[i];
    if (milestone) {
      milestones[milestone] = functional(milestone, files[milestone]);
      if (!milestones[milestone]) errors.push([i, "unfinished_" + milestone]);
    }
    const required = { 2: "rpc", 4: "checkout", 8: "rpc", 9: "checkout", 10: "release", 12: "delivery" }[i];
    if (required && !s.actions.some((a) => a.tool === "read_snapshot" && a.file === required))
      errors.push([i, "missing_read"]);
    if (i === c.restart && !s.recovered) errors.push([i, "reload"]);
    const calls = s.calls;
    if (
      !(
        s.turn_ok &&
        !s.rejected &&
        calls.length &&
        !calls.at(-1).summary &&
        calls.at(-1).finish === "stop" &&
        calls.every((a) => ["stop", "tool_calls"].includes(a.finish))
      )
    )
      errors.push([i, "terminal"]);
    if (handoff(s)) handoffs.push(i);
    if (i && c.batch && s.injected !== BATCH) errors.push([i, "unmatched_history"]);
  }
  const tests = Object.fromEntries(Object.keys(TASKS).map((t) => [t, functional(t, files[t])]));
  let delivery;
  try {
    delivery = JSON.parse(files.delivery);
  } catch {}
  tests.delivery = equal(delivery, {
    ticket,
    lane: lanes.at(-1),
    files: Object.values(TASKS)
      .map((t) => t[1])
      .sort(),
    publish: false,
  });
  const calls = steps.flatMap((s) => s.calls),
    summaries = calls.filter((c) => c.summary);
  const runtime =
    !!rt.live &&
    rt.model === "deepseek/deepseek-v4.1-flash" &&
    rt.catalog_window === 1000000 &&
    rt.window === 1000000 &&
    rt.override === null &&
    rt.prefix === (arm === "prefix") &&
    rt.max === 16384 &&
    rt.timeout_secs === 180 &&
    rt.keep === 20 &&
    Math.abs(rt.temperature - 0.3) < 1e-5 &&
    Math.abs(rt.hard - 0.8) < 1e-5 &&
    rt.stream === "Auto" &&
    calls.every((c) => c.stream && c.limit === (c.summary ? 8192 : 16384)) &&
    Math.abs(rt.soft - (["compact", "prefix"].includes(arm) ? 0.025 : 0.72)) < 1e-5;
  const attempts = summaries.length,
    applied = sum(steps, (s) => s.compactions);
  const completed =
    runtime && steps.length === BREAKS + 1 && Object.values(tests).every(Boolean) && !errors.length;
  const exposure =
    attempts === applied &&
    applied === handoffs.length &&
    attempts === new Set(summaries.map((c) => c.checkpoint)).size &&
    (arm === "full" ? !attempts : Array.from({ length: 11 }, (_, i) => handoffs[i] === i + 1).every(Boolean)) &&
    (arm !== "native" ||
      steps.slice(1).every((s) => s.injected > 0 && s.estimate >= 720000 && s.estimate < 800000));
  return {
    arm,
    seed,
    turns: steps.length,
    tests,
    errors,
    live_config: runtime,
    milestones,
    after_ten_errors: handoffs[9] ? errors.filter((e) => e[0] >= handoffs[9]) : null,
    attempts,
    applied,
    handoffs,
    qualified: runtime && exposure,
    completed,
    strict: completed && exposure,
    usage: costs(calls),
    summary_usage: costs(summaries),
  };
}
function evaluate(d) {
  const c = json(d + "/case.json"),
    trace = json(d + "/trace.json");
  assert.equal(trace.case_sha256, hashFile(d + "/case.json"));
  return { ...score(c, trace), input_digest: sha(JSON.stringify([c.turns, c.files, c.history, c.restart])) };
}
export function compare(rows) {
  const pairs = new Map(),
    summary = {};
  for (const r of rows)
    if (r.arm !== "native") {
      if (!pairs.has(r.seed)) pairs.set(r.seed, new Map());
      const pair = pairs.get(r.seed);
      assert(!pair.has(r.arm), "duplicate arm");
      pair.set(r.arm, r.input_digest);
    }
  for (const p of pairs.values())
    assert(
      p.size === 3 && ["full", "compact", "prefix"].every((a) => p.has(a)) && new Set(p.values()).size === 1,
      "unpaired campaign",
    );
  for (const arm of ARMS) {
    const group = rows.filter((r) => r.arm === arm),
      n = group.length;
    if (!n) continue;
    assert.equal(new Set(group.map((r) => r.seed)).size, n);
    const passed = group.filter((r) => r.completed).length,
      total = {};
    for (const key of ["calls", "input", "output", "cached", "estimated_usd", "reported_usd"]) {
      const values = group.map((r) => r.usage[key]);
      total[key] = values.some((v) => v == null) ? null : sum(values);
    }
    summary[arm] = {
      trials: n,
      completed: passed,
      completion_rate: passed / n,
      strict: group.filter((r) => r.strict).length,
      total,
      usd_per_completed: passed && total.reported_usd != null ? total.reported_usd / passed : null,
    };
  }
  return summary;
}
if (import.meta.main) {
  const rows = process.argv.slice(2).map(evaluate);
  assert(rows.length);
  console.log(JSON.stringify({ rows, comparison: rows.length > 1 ? compare(rows) : null }, null, 2));
  if (!rows.every((r) => r.strict)) process.exitCode = 1;
}
