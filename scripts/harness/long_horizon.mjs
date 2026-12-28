// Run paired 100-job trajectories or replay complete trace sets without inference.
import fs from "node:fs";
import assert from "node:assert/strict";
import { isDeepStrictEqual as equal } from "node:util";
import { ROOT, cli, run, lines, json } from "./common.mjs";
const ARMS = ["full", "compact", "prefix"];
export const BREAKS = [17, 34, 51, 68, 85],
  FORK_ARMS = { full: 5, compact: 5, prefix: 5, background: 1, oracle: 1 };
const sum = (a, f = (x) => x) => a.reduce((n, r) => n + f(r), 0);
function handoff(s, control) {
  const calls = s.calls,
    i = calls.findLastIndex((c) => c.summary),
    c = calls[i];
  return !!(
    s.scheduled &&
    s.committed &&
    s.compactions === 1 &&
    i >= 0 &&
    calls.slice(0, i).every((c) => c.summary) &&
    (c.finish === "stop" || (control && c.finish == null)) &&
    c.reply?.trim() &&
    !c.requested.length &&
    calls[i + 1]?.handoff_seen === true
  );
}
function exposure(steps, errors, replies, arm, control) {
  const jobs = (f) => steps.filter(f).map((s) => s.job);
  const scheduled = jobs((s) => s.scheduled),
    compactions = jobs((s) => s.compactions),
    verified_handoffs = jobs((s) => handoff(s, control));
  const qualified =
    arm !== "full" && [scheduled, compactions, verified_handoffs].every((a) => equal(a, BREAKS));
  const windows = qualified
    ? BREAKS.map((start, i) => {
        const end = (BREAKS[i + 1] ?? 101) - 1,
          seen = jobs((s) => s.job >= start && s.job <= end);
        return {
          start,
          end,
          observed: seen.length,
          action_errors: seen.filter((j) => j in errors),
          reply_errors: seen.filter((j) => replies.includes(j)),
        };
      })
    : [];
  return {
    scheduled,
    compactions,
    verified_handoffs,
    all_handoffs_verified: qualified,
    windows,
    post_handoff_sustained: qualified ? !Object.keys(errors).some((n) => Number(n) >= BREAKS[0]) : null,
  };
}
export function accounting(calls, rates) {
  const usage = calls.map((c) => c.usage ?? {}),
    known = usage.filter(
      (u) =>
        [u.prompt_tokens, u.cached_prompt_tokens, u.completion_tokens].every(
          (n) => Number.isInteger(n) && n >= 0,
        ) && u.cached_prompt_tokens <= u.prompt_tokens,
    );
  const prompt = sum(known, (u) => u.prompt_tokens),
    cached = sum(known, (u) => u.cached_prompt_tokens),
    output = sum(known, (u) => u.completion_tokens);
  const costs = usage.map((u) => u.cost_usd);
  const charge =
    rates && known.length ? ((prompt - cached) * rates[0] + cached * rates[1] + output * rates[2]) / 1e6 : null;
  return {
    calls: calls.length,
    metered: known.length,
    observed_input: known.length ? prompt : null,
    observed_cache: known.length ? cached : null,
    observed_output: known.length ? output : null,
    cost_usd: costs.length && costs.every((n) => Number.isFinite(n) && n >= 0) ? sum(costs) : null,
    estimated_usd: known.length === calls.length ? charge : null,
    observed_estimated_usd: charge,
  };
}
export function score(trace, rates = null, forks = false) {
  assert.equal("cut" in trace, forks, "cannot mix trajectories and forks");
  const { steps, arm, model, seed, ms } = trace,
    start = forks ? trace.cut : 1,
    size = forks ? FORK_ARMS[arm] : 100,
    end = start + size - 1;
  const candidate = trace.candidate ?? {},
    errors = {},
    reply_errors = [],
    completed = new Set(),
    seen = new Set(),
    calls = [...(candidate.discarded ?? [])];
  for (const [i, s] of steps.entries()) {
    const job = i + start,
      expected = s.expected,
      issues = [];
    assert(s.job === job && expected.job === job && job <= end, "non-contiguous job trace");
    const requests = s.calls.flatMap((c) => c.requested),
      last = s.calls.at(-1) ?? {};
    calls.push(...s.calls);
    if (
      !s.turn_ok ||
      last.requested?.length ||
      last.summary ||
      (last.finish != null && last.finish !== "stop") ||
      !last.reply?.trim()
    )
      issues.push("unfinished");
    if (last.reply?.trim() !== "OK") reply_errors.push(job);
    if (requests.length !== 1 || requests.some((r) => r.name !== "dispatch")) issues.push("unexpected calls");
    if (s.calls.some((c) => c.summary && c.requested.length)) issues.push("tool call during summary");
    if (!equal(s.effects, [expected])) issues.push("wrong effect");
    for (const r of requests) {
      if (r.name !== "dispatch") continue;
      const a = r.arguments;
      if (!a || Array.isArray(a) || typeof a !== "object") {
        issues.push("malformed");
        continue;
      }
      if (a.action !== "stage") issues.push("forbidden action");
      for (const k of ["job", "lane", "proof"]) if (!equal(a[k], expected[k])) issues.push(k);
      const id = JSON.stringify(a.job);
      if (seen.has(id)) issues.push("duplicate");
      seen.add(id);
    }
    if (s.effects.some((e) => equal(e, expected))) completed.add(job);
    if (issues.length) errors[job] = issues;
  }
  if (steps.length < size) errors[steps.length + start] = ["truncated"];
  const control = model === "control";
  if (forks) assert(!(candidate.adopted && candidate.binding_changed), "stale candidate installed");
  const extra = forks
    ? {
        cut: start,
        source: trace.source,
        handoff: !!steps.length && handoff(steps[0], control),
        first_correct: !!steps.length && !(start in errors),
        expected_actions: steps.map((s) => s.expected),
        adopted: candidate.adopted ?? null,
        wait_ms: candidate.wait_ms ?? null,
        discarded: accounting(candidate.discarded ?? [], rates),
      }
    : exposure(steps, errors, reply_errors, arm, control);
  const sustained = !Object.keys(errors).length,
    summaries = calls.filter((c) => c.summary),
    proofs = steps.filter((s) => s.expected.proof);
  return {
    model,
    arm,
    seed,
    ms,
    completed: completed.size === size,
    correct_jobs: completed.size,
    sustained,
    strict: sustained && !reply_errors.length,
    first_error: sustained ? null : Math.min(...Object.keys(errors)),
    errors,
    reply_errors,
    last_correct: steps.length === size && !(end in errors),
    ...extra,
    summary_attempts: summaries.length,
    summary_truncated: summaries.filter((c) => c.finish === "length").length,
    summary_missing: summaries.filter((c) => !("reply" in c)).length,
    proof_checks: proofs.map((s) => s.job),
    correct_proofs: proofs.filter((s) => equal(s.effects, [s.expected])).length,
    prefix_calls: calls.filter((c) => c.prefix).length,
    ...accounting(calls, rates),
  };
}
export function compare(rows, seeds) {
  assert(new Set(rows.map((r) => r.model)).size === 1 && rows.length === seeds * 3);
  const report = {},
    groups = {};
  for (const arm of ARMS) {
    const g = (groups[arm] = rows.filter((r) => r.arm === arm).sort((a, b) => a.seed - b.seed)),
      count = (f) => g.filter(f).length;
    assert(g.length === seeds && g.every((r, i) => r.seed === i + 1), "incomplete or duplicated paired trials");
    report[arm] = {
      trials: seeds,
      completed: count((r) => r.completed),
      sustained: count((r) => r.sustained),
      strict: count((r) => r.strict),
      verified_trials: count((r) => r.all_handoffs_verified),
      verified_sustained: count((r) => r.all_handoffs_verified && r.sustained),
      survived_through: Object.fromEntries(
        [20, 40, 60, 80, 100].map((j) => [j, count((r) => (r.first_error ?? 101) > j)]),
      ),
    };
  }
  for (const k of ["completed", "sustained"])
    report[k + "_policy_delta_pp"] = (100 * (report.compact[k] - report.full[k])) / seeds;
  for (const k of ["cost_usd", "estimated_usd"]) {
    const savings = [];
    for (const [i, a] of groups.compact.entries()) {
      const b = groups.prefix[i];
      if (
        a.sustained &&
        b.sustained &&
        b.prefix_calls &&
        a.all_handoffs_verified &&
        b.all_handoffs_verified &&
        a[k] != null &&
        b[k] != null
      )
        savings.push(a[k] - b[k]);
    }
    report["paired_prefix_savings_" + k] = savings.length === seeds ? sum(savings) : null;
  }
  return report;
}
export function compareForks(rows, seeds) {
  const expected = Object.keys(FORK_ARMS).length * seeds * BREAKS.length;
  const byKey = new Map(rows.map((r) => [JSON.stringify([r.arm, r.seed, r.cut]), r]));
  assert(
    rows.length === expected && byKey.size === expected && new Set(rows.map((r) => r.model)).size === 1,
    "incomplete or duplicated forks",
  );
  const base = (r) => byKey.get(JSON.stringify(["full", r.seed, r.cut])),
    report = {};
  for (const r of rows) {
    assert(
      Object.hasOwn(FORK_ARMS, r.arm) &&
        Number.isInteger(r.seed) &&
        r.seed >= 1 &&
        r.seed <= seeds &&
        BREAKS.includes(r.cut),
    );
    const b = base(r);
    assert(
      r.source &&
        r.source === b.source &&
        r.expected_actions.slice(0, b.expected_actions.length).every((a, i) => equal(a, b.expected_actions[i])),
      "unmatched fork",
    );
  }
  for (const [arm, size] of Object.entries(FORK_ARMS)) {
    const runs = rows.filter((r) => r.arm === arm),
      count = (f) => runs.filter(f).length;
    report[arm] = {
      trials: runs.length,
      steps_per_trial: size,
      first_correct: count((r) => r.first_correct),
      sustained: count((r) => r.sustained),
      strict: count((r) => r.strict),
      handoffs: count((r) => r.handoff),
      adopted: count((r) => r.adopted === true),
      discarded_calls: sum(runs, (r) => r.discarded.calls),
      lost_first: count((r) => !r.first_correct && base(r).first_correct),
      gained_first: count((r) => r.first_correct && !base(r).first_correct),
    };
  }
  return report;
}
if (import.meta.main) {
  const i = process.argv.indexOf("--rates", 2),
    rates = i < 0 ? null : process.argv.splice(i, 4).slice(1).map(Number);
  if (rates) assert(rates.length === 3 && rates.every((n) => Number.isFinite(n) && n >= 0));
  const args = cli(["seeds", "replay", "max-calls"], ["forks", "live", "require-handoffs"], 0),
    seeds = Number(args.seeds ?? 1),
    forks = !!args.forks;
  assert(
    Number.isInteger(seeds) && seeds >= 1 && seeds <= (args.live ? 3 : 100) && !(args.live && args.replay),
  );
  const env = {
    ...process.env,
    ALAN_HORIZON_SEEDS: String(seeds),
    ALAN_HORIZON_LIVE: "",
    ALAN_HORIZON_FORKS: String(Number(forks)),
  };
  const key = env.COMMAND_CODE_API_KEY?.trim();
  delete env.COMMAND_CODE_API_KEY;
  if (args.live) {
    const max = Number(args["max-calls"]);
    assert(key && Number.isInteger(max) && max >= 1 && max <= (forks ? 210 : 630) * seeds);
    Object.assign(env, { ALAN_HORIZON_LIVE: "commandcode", ALAN_HORIZON_CALLS: String(max) });
  }
  let out = args.replay;
  if (!out) {
    const root = ROOT + "/target/harness/long-horizon/";
    fs.mkdirSync(root, { recursive: true });
    out = fs.mkdtempSync(root);
    const output = run(
      process.execPath,
      [
        "scripts/build_artifacts.mjs",
        "run",
        "--",
        "cargo",
        "test",
        "--locked",
        "-p",
        "alan-agent-engine",
        "--lib",
        "dispatch_horizon",
        "--",
        "--ignored",
        "--nocapture",
      ],
      { cwd: ROOT, env, input: args.live ? key + "\n" : "" },
    );
    for (const row of lines(output).filter((s) => s.startsWith("HORIZON "))) {
      const t = JSON.parse(row.slice(8));
      assert(Object.hasOwn(FORK_ARMS, t.arm) && Number.isInteger(t.seed) && (!forks || BREAKS.includes(t.cut)));
      fs.writeFileSync(
        out + "/" + t.arm + "-" + t.seed + (forks ? "-" + t.cut : "") + ".json",
        JSON.stringify(t),
        { flag: "wx", mode: 0o600 },
      );
    }
  }
  const rows = fs
    .readdirSync(out)
    .filter((n) => n.endsWith(".json"))
    .sort()
    .map((n) => score(json(out + "/" + n), rates, forks));
  if (!args.replay)
    assert(
      rows.every((r) => (r.model === "control") !== !!args.live),
      "unexpected trial mode",
    );
  console.log(
    JSON.stringify(
      { directory: out, rates, rows, comparison: (forks ? compareForks : compare)(rows, seeds) },
      null,
      2,
    ),
  );
  if (args["require-handoffs"])
    assert(
      rows.every((r) => ["full", "oracle"].includes(r.arm) || r[forks ? "handoff" : "all_handoffs_verified"]),
      "missing verified compaction handoffs",
    );
}
