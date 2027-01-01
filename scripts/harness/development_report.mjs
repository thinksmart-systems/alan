// Aggregate the existing live Observer ledger. Never export prompts, tool
// arguments, answers or reasoning. A missing provider receipt is not free.
import assert from "node:assert/strict";
import { records } from "./common.mjs";

export function usage(events) {
  const pending = new Set();
  let calls = 0;
  let inputs = 0;
  let outputs = 0;
  let estimated = 0;
  let elapsed = 0;
  for (const row of events) {
    assert(Number.isSafeInteger(row.elapsed_ms) && row.elapsed_ms >= elapsed);
    elapsed = row.elapsed_ms;
    if (row.event === "reserved") {
      assert.equal(row.call, ++calls);
      pending.add(row.call);
    }
    if (row.event === "settled") {
      assert(pending.delete(row.call), "missing or duplicate call receipt");
      for (const field of ["inputs", "outputs", "micro_usd"]) {
        assert(Number.isSafeInteger(row[field]) && row[field] >= 0);
      }
      inputs += row.inputs;
      outputs += row.outputs;
      estimated += row.micro_usd;
    }
  }
  return {
    elapsed_ms: elapsed,
    calls,
    unconfirmed: pending.size,
    reported_input: inputs,
    reported_output: outputs,
    estimated_micro_usd: pending.size ? null : estimated,
  };
}

if (import.meta.main) {
  for (const file of process.argv.slice(2)) console.log(JSON.stringify(usage(records(file))));
}
