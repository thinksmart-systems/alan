import test from "node:test";
import assert from "node:assert/strict";
import { usage } from "./development_report.mjs";

const start = { event: "reserved", call: 1, elapsed_ms: 3 };
const end = { event: "settled", call: 1, inputs: 7, outputs: 2, micro_usd: 8, elapsed_ms: 14, reply: "private" };

test("retain an interrupted call without projecting a total price or a reply", () => {
  assert.deepEqual(usage([start, end, { ...start, call: 2, elapsed_ms: 15 }]), {
    calls: 2, unconfirmed: 1, elapsed_ms: 15,
    reported_input: 7, reported_output: 2, estimated_micro_usd: null,
  });
  assert.equal(usage([start, end]).estimated_micro_usd, 8);
  assert.throws(() => usage([start, end, end]));
  assert.throws(() => usage([end]));
});
