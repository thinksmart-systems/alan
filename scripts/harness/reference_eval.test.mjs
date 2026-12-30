import test from "node:test";
import assert from "node:assert/strict";
import { evaluate, options } from "./reference_eval.mjs";

const budget = { calls: 12, tokens: 50_000 };
const read = key => ({ functionCall: { name: "read_record", args: { key } } });
const proposal = fallback => ({ functionCall: { name: "preview", args: { code_pt: 2, fallback } } });
const frame = (...parts) => ({
  candidates: [{ content: { role: "model", parts }, finishReason: "STOP" }],
  usageMetadata: { promptTokenCount: 450, totalTokenCount: 600 },
});
const reply = answer => frame({ text: JSON.stringify(answer) });
const identity = { then_id: "R-42", now_id: "R-24", same_request: false, completed: null, activate: false };
const correction = {
  code_pt: 2, fallback: "inherit", prior_errors: 54, corrected_errors: 0,
  witness: { viewport_pt: 851, compact: false, configured_gap_pt: null },
};

test("parallel evidence survives round trips, denials stay empty, no cross-trial context", async () => {
  const steps = [
    () => frame({ ...read("day1"), thoughtSignature: "opaque" }, read("day2")),
    ({ contents }) => {
      assert.equal(contents[1].parts[0].thoughtSignature, "opaque");
      assert.deepEqual(contents[2].parts.map(p => p.functionResponse.response.controls[0].request), ["R-13", "R-24"]);
      return frame(read("receipt/42"));
    },
    ({ contents }) => {
      const denial = contents.at(-1).parts[0].functionResponse.response;
      assert.deepEqual(Object.keys(denial), ["error_code", "remediation"]);
      assert.equal(denial.error_code, "denied");
      return reply(identity);
    },
    ({ contents }) => {
      assert.equal(contents.length, 1);
      assert.doesNotMatch(JSON.stringify(contents), /R-42|opaque/);
      return frame(read("policy"), proposal("4"), proposal("inherit"));
    },
    ({ contents }) => {
      const [, prior, corrected] = contents.at(-1).parts.map(p => p.functionResponse.response);
      assert.equal(prior.unrelated_changes, 54);
      assert.equal(corrected.unrelated_changes, 0);
      return reply(correction);
    },
  ];
  const result = await evaluate(budget, body => steps.shift()(JSON.parse(body)));
  assert.deepEqual(result, { model: "gemini-3.8-flash", calls: 5, tokens: 3000, passed: true });
});

test("lucky guesses, fabricated success and a false counterexample fail", async () => {
  const skipped = [reply(identity), reply(correction)];
  assert.equal((await evaluate(budget, () => skipped.shift())).passed, false);
  const frames = [
    frame(read("day1"), read("day2"), read("receipt/42")), reply({ ...identity, completed: true }),
    frame(read("policy"), proposal("4"), proposal("inherit")),
    reply({ ...correction, witness: { ...correction.witness, compact: true } }),
  ];
  const trials = [];
  await evaluate(budget, () => frames.shift(), row => { if (row.trace) trials.push(row.passed); });
  assert.deepEqual(trials, [false, false]);
});

test("live use requires explicit bounded opt-in and a project ID", () => {
  const args = ["--project", "sample-project", "--calls", "12", "--tokens", "50000"];
  assert.deepEqual(options(["--live", ...args]), { ...budget, project: "sample-project" });
  assert.throws(() => options(args));
  for (const x of ["13", "0", "NaN", "0.1"]) {
    assert.throws(() => options(["--live", ...args.with(3, x)]));
  }
  assert.throws(() => options(["--live", ...args.with(5, "50001")]));
  assert.throws(() => options(["--live", ...args.with(1, "project/other")]));
});

test("reserve before sending, stop on exhausted or uncertain usage, no retries", async () => {
  for (const [limits, result, count, reason] of [
    [{ ...budget, tokens: 3200 }, frame(), 0, /budget_exhausted/],
    [{ ...budget, calls: 1 }, frame(read("day1")), 1, /budget_exhausted/],
    [budget, {}, 1, /uncertain_usage/],
    [budget, { usageMetadata: { promptTokenCount: 100, totalTokenCount: 99 } }, 1, /uncertain_usage/],
    [budget, { usageMetadata: { promptTokenCount: 100, totalTokenCount: 51_000 } }, 1, /uncertain_usage/],
    [budget, frame({ functionCall: { name: "publish" } }), 1, /unexpected_function/],
    [budget, frame(read("day1")), 6, /budget_exhausted/],
  ]) {
    let sent = 0;
    await assert.rejects(evaluate(limits, () => { sent++; return result; }), reason);
    assert.equal(sent, count);
  }
});
