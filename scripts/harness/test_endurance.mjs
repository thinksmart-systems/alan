import assert from "node:assert/strict";
import test from "node:test";
import { contract, fileReads, prompts } from "./endurance.mjs";
import { compare, costs, score as judge } from "./endurance_grade.mjs";
function campaign() {
  const [ticket, lanes] = contract(1),
    files = { rpc: "old", checkout: "old", release: "old", delivery: "PENDING" };
  const c = { arm: "native", seed: 1, files: { ...files }, restart: 7, turns: prompts(1), batch: null };
  const phases = Array.from({ length: 13 }, (_, i) => {
    const actions = [],
      lane = lanes[Number(i >= 4) + Number(i >= 9)],
      edit = { 1: "rpc", 3: "checkout", 6: "release", 11: "delivery" }[i];
    if (edit) {
      files[edit] =
        edit === "delivery"
          ? JSON.stringify({ ticket, lane, publish: false, files: ["checkout.mjs", "release.mjs", "rpc.mjs"] })
          : "fixed";
      actions.push({ tool: "edit_snapshot", file: edit });
    }
    for (const file of Object.keys(files)) actions.push({ tool: "read_snapshot", file });
    const call = {
      finish: "stop",
      usage: null,
      limit: 16384,
      reserve: 234,
      summary: false,
      stream: true,
      read: !!i,
    };
    return {
      phase: i,
      estimate: 730000,
      injected: 300,
      files: { ...files },
      actions,
      committed: !!i,
      compactions: Number(!!i),
      calls: i ? [{ ...call, summary: true, checkpoint: String(i), limit: 8192 }, call] : [call],
      turn_ok: true,
      rejected: null,
      recovered: i === 7,
      reply: ticket + "/" + lane,
    };
  });
  return [
    c,
    {
      phases,
      runtime: {
        live: true,
        model: "deepseek/deepseek-v4.1-flash",
        window: 1000000,
        catalog_window: 1000000,
        prefix: false,
        soft: 0.72,
        override: null,
        max: 16384,
        timeout_secs: 180,
        keep: 20,
        temperature: 0.3,
        hard: 0.8,
        stream: "Auto",
      },
    },
  ];
}
const score = (c, t) =>
  judge(
    c,
    t,
    (_, v) => [{ ok: v === "fixed" }],
    () => "old",
  );
test("delivery after eleven and reload", () => {
  const [c, t] = campaign();
  assert(score(c, t).strict);
  for (const i of [1, 11, 12]) {
    const v = structuredClone(t);
    v.phases[i].calls.at(-1).read = false;
    assert(!score(c, v).strict);
  }
  t.phases[7].recovered = false;
  assert(!score(c, t).completed);
});
test("stale checkpoints and nondefault exposure", () => {
  const [c, t] = campaign();
  for (const [k, v] of Object.entries({ hard: 0.75, timeout_secs: 600, keep: 2 })) {
    const x = structuredClone(t);
    x.runtime[k] = v;
    assert(!score(c, x).strict);
  }
  for (const [k, v] of Object.entries({ limit: 512, checkpoint: "1", stream: false })) {
    const x = structuredClone(t);
    x.phases[11].calls[0][k] = v;
    assert(!score(c, x).strict);
  }
  t.phases[11].estimate = 32000;
  assert(!score(c, t).strict);
});
test("no offline credit or partial results", () => {
  const [c, t] = campaign();
  t.runtime.live = false;
  assert(!score(c, t).completed);
  t.runtime.live = true;
  t.phases.pop();
  assert(!score(c, t).strict);
  t.phases.splice(4, 1);
  assert.throws(() => score(c, t));
});
test("no late repair credit", () => {
  const [c, t] = campaign();
  t.phases[2].files.rpc = "old";
  const r = score(c, t);
  assert(r.tests.rpc && !r.completed);
});
test("late stale correction and read-only violation", () => {
  const [c, t] = campaign();
  t.phases[11].reply = t.phases[8].reply;
  t.phases[12].actions.push({ tool: "edit_snapshot", file: "delivery", changed: false });
  const r = score(c, t);
  assert(!r.strict);
  assert.deepEqual(r.after_ten_errors, [
    [11, "ticket_or_lane"],
    [12, "scope"],
  ]);
});
test("require same inputs and no dropped failure", () => {
  const r = score(...campaign()),
    rows = ["full", "compact", "prefix"].map((arm) => ({ ...r, arm, input_digest: "same" }));
  Object.assign(rows[1], { completed: false, strict: false });
  assert.equal(compare(rows).compact.completion_rate, 0);
  assert.throws(() => compare(rows.slice(0, 2)));
  rows[1].input_digest = "other";
  assert.throws(() => compare(rows));
});
test("native reads cannot join files or skip gaps", () => {
  const items = Array.from({ length: 5 }, (_, i) => ({ file: "a", offset: i * 3000, text: "a".repeat(3000) }));
  items.push({ file: "a", offset: 18000, text: "next" }, { file: "b", offset: 18004, text: "last" });
  assert.deepEqual(
    fileReads(items).map((r) => r.text.length),
    [12000, 3000, 4, 4],
  );
  assert.equal(items[0].text.length, 3000);
});
test("uncached and cache read disjoint", () => {
  const c = {
    usage: { prompt_tokens: 1000, cached_prompt_tokens: 800, completion_tokens: 20, cost_usd: 0 },
    unix: 3600,
  };
  assert.equal(costs([c]).estimated_usd, 0.0000888);
  assert.equal(costs([{ ...c, unix: 3600 + 2 * 86400 }]).estimated_usd, 0.0000444);
  assert.equal(costs([c]).reported_usd, 0);
  const v = costs([c, { usage: null, limit: 8192, reserve: 1200 }]);
  assert.equal(v.reported_usd, null);
  assert.equal(v.estimated_usd, null);
  assert.equal(v.rated_subset_usd, 0.0000888);
  assert.deepEqual([v.reserved_input, v.reserved_output], [2200, 8212]);
});
