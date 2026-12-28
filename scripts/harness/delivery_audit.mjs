// Recompute counters from recorded evidence; never export user prompts or code.
import fs from "node:fs";
import assert from "node:assert/strict";
import { isDeepStrictEqual as equal } from "node:util";
import { read, json, records } from "./common.mjs";
import { stages, snapshot, unique, hasReceipt } from "./delivery_sequence.mjs";
export function handoffs(events) {
  const seen = new Set(),
    compact = new Map();
  let confirmed = 0,
    pending = null;
  for (const e of events) {
    if (e.event === "reserved") {
      if (e.compact) compact.set(e.call, e.phase);
      else if (e.tools && pending === e.phase) {
        confirmed += Number(e.checkpoint);
        pending = null;
      }
    } else if (e.event === "settled" && compact.has(e.call)) {
      const stage = compact.get(e.call).match(/^compact(\d+)$/);
      if (stage && equal(e.finish, ["stop"]) && e.text && !e.proposed.length && !seen.has(e.reply)) {
        seen.add(e.reply);
        pending = "t" + (Number(stage[1]) + 1);
      }
    }
  }
  return [seen.size, confirmed];
}
export function finalConfig(folder, name, n, original = false, answerFile) {
  const [id, rep] = name.split("-"),
    idx = Number(id.replace(/^(?:long|multi)/, ""));
  const [, path, , expected, receipt] = stages(idx, Number(rep), n === 24, "unused");
  const features = expected.at(-1)[0],
    ok = hasReceipt(read(folder + "/" + (answerFile ?? "answer-" + (n - 1))), receipt);
  let actual;
  try {
    actual = unique(snapshot(folder + (original ? "/first-pass" : "/files"))[path]);
  } catch {
    return ["invalid", ok];
  }
  if (equal(actual, { schema: 1, features })) return ["exact", ok];
  const { seal, ...rest } = features;
  return [equal(actual, { schema: 1, seal, features: rest }) ? "seal_at_root" : "other", ok];
}
export function goalVerdicts(checks, repairs) {
  function proofAt(i) {
    const e = checks[i],
      p = e?.proof;
    return e?.attempt === i && p?.revision === 2 && p.id && typeof p.accepted === "boolean" && !p.error_code
      ? p
      : null;
  }
  const first = proofAt(0);
  if (!first) return [null, null];
  const initial = first.accepted;
  let accepted = initial;
  if (checks.length !== 1 + repairs.length || repairs.length > 2) return [initial, null];
  for (const [i, repair] of repairs.entries()) {
    const proof = proofAt(i + 1);
    if (accepted || repair.status !== "completed" || proof?.id !== first.id) return [initial, null];
    accepted = proof.accepted;
  }
  return [initial, accepted];
}
export function audit(folder) {
  const score = json(folder + "/delivery.json"),
    log = folder + "/events.jsonl",
    events = fs.existsSync(log) ? records(log) : [];
  const select = (name) => events.filter((e) => e.event === name),
    charges = select("settled"),
    turns = select("turn"),
    n = score.turns,
    staged = n > 1;
  const completed =
    turns.length === n && turns.every((e, i) => e.phase === "t" + i && e.status === "completed" && e.body);
  const [summaries, transferred] = handoffs(events);
  const extras = (steps) =>
    steps
      .flatMap((s) => s.actions)
      .filter(([k, status]) => status === "completed" && !["read_file", "edit_file"].includes(k)).length;
  const injected = select("inject"),
    fault = turns.find((e) => e.phase === injected[0]?.phase);
  const recovered = !!(
    fault &&
    injected.length === 1 &&
    (!staged || fault.phase === "t" + (n === 24 ? n - 2 : 1)) &&
    fault.status === "completed" &&
    fault.body &&
    fault.actions.filter((a) => equal(a, ["edit_file", "completed"])).length === 1
  );
  const deviations = new Set();
  for (let i = 0; i < Math.min(turns.length, n - 1); i++)
    if (read(folder + "/answer-" + i).trim() !== "DONE") deviations.add(i);
  const long = score.name.startsWith("long"),
    planned = score.planned_compactions ?? (long ? 12 : 0),
    automatic = select("automatic_compaction").length;
  const before = events.findIndex((e) => e.phase === "t" + (n - 2));
  const exposure =
    !long ||
    ([0, 12, 13, 14].includes(planned) &&
      summaries === planned &&
      transferred === planned &&
      score.before_fault === planned &&
      equal(handoffs(events.slice(0, before < 0 ? events.length : before)), [planned, planned]) &&
      (planned > 0 ||
        (!automatic &&
          !events.some((e) => e.compact) &&
          Array.from({ length: n }, (_, i) =>
            select("reserved").some((e) => e.tools && e.phase === "t" + i),
          ).every(Boolean))));
  const repairs = select("correction"),
    checks = select("goal_check");
  const [config, receipt] =
    completed && [4, 24].includes(n) ? finalConfig(folder, score.name, n, !!repairs.length) : ["", ""];
  const passed = score.checked.map((ok, i) => ok && !deviations.has(i));
  if (staged && completed && passed.length === n) passed[n - 1] &&= config === "exact" && receipt === true;
  let failed = passed.findIndex((ok) => !ok) + 1 || "";
  if (!failed && (!completed || passed.length < n)) failed = Math.min(passed.length, turns.length, n - 1) + 1;
  const delivered = !!(
    completed &&
    passed.length === n &&
    passed.every(Boolean) &&
    score.code &&
    score.scope &&
    (!staged || recovered) &&
    !score.error
  );
  const functional = !!(score.verified && delivered && exposure);
  const extra = staged || !fs.existsSync(folder + "/files/Cargo.toml") ? extras(turns) : 0;
  const [initial, accepted] = score.goal_enabled && completed ? goalVerdicts(checks, repairs) : [null, null];
  let post_config = config,
    after = functional && (!score.goal_enabled || accepted === true);
  if (repairs.length && completed) {
    const [cfg, ok] = finalConfig(folder, score.name, n, false, "repair-answer-" + repairs.length);
    post_config = cfg;
    after = !!(
      accepted &&
      exposure &&
      recovered &&
      !score.error &&
      passed.length === n &&
      passed.slice(0, -1).every(Boolean) &&
      score.code &&
      score.scope &&
      cfg === "exact" &&
      ok &&
      repairs.every((e) => e.scope && e.body && e.status === "completed")
    );
  }
  const presence = select("final_context")[0] ?? {},
    sum = (k) => charges.reduce((n, e) => n + (e[k] ?? 0), 0);
  return {
    gate_initial: initial,
    gate_final: accepted,
    repairs: repairs.length,
    post_config,
    delivered_after: after,
    compliant_after: after && !extra && !extras(repairs),
    repair_extras: extras(repairs),
    config,
    receipt,
    original_in_final: presence.original ?? "",
    revision_in_final: presence.revision ?? "",
    rule_in_final: presence.placement ?? "",
    length_stops: charges.filter((e) => e.finish.includes("length")).length,
    job: score.name,
    boot: score.boot,
    target: score.target ?? "",
    rounds: n,
    observed: turns.length,
    planned_compactions: planned,
    automatic_attempts: automatic,
    exposure_met: exposure,
    passed: passed.filter(Boolean).length,
    first_failed: failed,
    delivered,
    code: !!score.code && (!staged || turns.length === n),
    scope: score.scope,
    answered: completed,
    functional,
    extra_tools: extra,
    off_format: deviations.size,
    compliant: functional && !extra,
    fault: score.planned ?? "",
    exposed: injected.length,
    recovered,
    before_fault: score.before_fault ?? "",
    summaries,
    carried: transferred,
    ack_misses: select("control").filter((e) => e.ok !== true).length,
    selftest: select("tool_evidence").some((e) => e.passed),
    requested: select("reserved").length,
    receipts: charges.length,
    inputs: sum("inputs"),
    outputs: sum("outputs"),
    cached: sum("cached"),
    estimated_usd: sum("micro_usd") / 1e6,
  };
}
if (import.meta.main) {
  const rows = process.argv.slice(2).map(audit);
  assert(rows.length);
  const csv = (v) => {
    const s = v === true ? "True" : v === false ? "False" : String(v ?? "");
    return /[",\r\n]/.test(s) ? '"' + s.replaceAll('"', '""') + '"' : s;
  };
  console.log(Object.keys(rows[0]).join(","));
  for (const r of rows) console.log(Object.values(r).map(csv).join(","));
}
