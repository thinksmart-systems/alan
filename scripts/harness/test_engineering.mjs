import assert from "node:assert/strict";
import test from "node:test";
import { score as grade, grade as checks } from "./engineering_grade.mjs";
import { TASKS, source } from "./engineering.mjs";
function trial() {
  return {
    phases: Array.from({ length: 4 }, (_, phase) => {
      const summary = { summary: true, finish: "stop", checkpoint: "keep latest requirement", usage: null },
        edit = { summary: false, read: true, finish: "stop", usage: null };
      return {
        phase,
        turn_ok: true,
        actions: [{ changed: phase === 1 }],
        source: phase ? "after" : "before",
        calls: phase ? [summary, edit] : [edit],
        committed: !!phase,
        compactions: Number(!!phase),
      };
    }),
  };
}
const score = (t) =>
  grade(
    "rpc",
    t,
    () => [{ ok: true }],
    () => "before",
  );
test("partial and scope violations", () => {
  for (const p of [0, 3]) {
    const t = trial();
    t.phases[p].actions[0].changed = true;
    assert(!score(t).passed);
  }
  const t = trial();
  t.phases.pop();
  assert(!score(t).passed);
});
test("summary must be installed and read without truncation", () => {
  assert(score(trial()).long_passed);
  for (const k of ["committed", "finish", "read"]) {
    const t = trial(),
      s = t.phases[2];
    if (k === "committed") s.committed = false;
    else if (k === "finish") s.calls[0].finish = "length";
    else s.calls[1].read = false;
    assert(score(t).passed && !score(t).long_passed);
  }
});
test("reordered turns", () => {
  const t = trial();
  t.phases.splice(1, 1);
  assert.throws(() => score(t));
});
test("short trial cannot earn multiple handoffs", () => {
  const t = trial();
  for (const s of t.phases) Object.assign(s, { compactions: 0, committed: false, calls: s.calls.slice(-1) });
  assert(score(t).passed && !score(t).long_passed);
});
test("terminal state and rejected requests", () => {
  for (const finish of [null, "length", "tool_calls"]) {
    const t = trial();
    t.phases[2].calls.at(-1).finish = finish;
    assert(!score(t).passed);
  }
  const t = trial();
  t.phases[3].rejected = "budget";
  assert(!score(t).passed);
});
test("rolled back summaries do not earn credit", () => {
  const t = trial();
  t.phases[1].calls.unshift({ summary: true, error: "timeout", usage: null });
  assert(!score(t).long_passed);
});
test("live window verified against provider", () => {
  const t = trial();
  t.runtime = { live: true, catalog_window: 1000000, window: 32768 };
  assert(!score(t).passed);
  t.runtime.override = 32768;
  assert(score(t).passed);
});
test("sandbox rejects baseline and accepts repairs", { skip: process.platform !== "darwin" }, () => {
  for (const id of Object.keys(TASKS))
    for (const fixed of [false, true])
      for (const smoke of [false, true]) {
        const rows = checks(id, source(id, fixed), smoke);
        assert.equal(
          rows.every((c) => c.ok),
          fixed,
          JSON.stringify({ id, fixed, smoke, rows }),
        );
      }
});
