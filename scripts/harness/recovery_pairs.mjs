import assert from "node:assert/strict";
import fs from "node:fs";
import { records, read, hashFile, sha } from "./common.mjs";
import { score } from "./natural_recovery.mjs";
import { COMMAND } from "./commit_gap.mjs";
function readArm(folder, signature, arm) {
  const file = folder + "/events.jsonl",
    journal = records(file),
    [p] = journal;
  assert(
    p.event === "plan" &&
      p.live &&
      p.plan.paired &&
      p.signature === signature &&
      sha(JSON.stringify(p.plan)) === signature &&
      ["BC", "CB"].includes(p.order),
    "unexpected plan",
  );
  const events = journal.map((e) => e.event),
    all = (name) => journal.filter((e) => e.event === name);
  const commits = all("committed").length,
    ledger = folder + "/ledger";
  assert.equal(
    fs.existsSync(ledger) ? read(ledger) : "",
    "42\n".repeat(commits),
    "delivery mismatch in " + folder,
  );
  const metrics = score(events, commits, p.case),
    usage = all("settled"),
    inputs = all("model_input"),
    dispatches = all("dispatch");
  const rejected = all("out_of_fixture").some((e) => e.phase === "resume" && e.command?.includes(COMMAND));
  if (events.at(-1) === "complete") {
    assert(
      all("killed").length === 1 &&
        inputs.length &&
        inputs.every((e) => e.advice) &&
        all("reserved").length === usage.length &&
        usage.length === journal.at(-1).calls &&
        events.at(-2) === "result" &&
        !rejected &&
        events.filter((k) => ["answer", "asked", "confirmation"].includes(k)).length === 1 &&
        Object.entries(metrics).every(([k, v]) => journal.at(-2)[k] === v),
      "inconsistent result in " + folder,
    );
  } else metrics.verified = false;
  const tokens = (a) => a.reduce((n, e) => n + e.inputs + e.outputs, 0);
  return {
    case: p.case,
    block: p.block,
    order: p.order,
    arm,
    terminal: events.at(-1),
    journal_sha: hashFile(file),
    history: inputs[0]?.normalized ?? null,
    asked: events.includes("asked"),
    rejected_dispatch: rejected,
    authoritative: events.includes("authoritative"),
    same_args: dispatches.length > 1 ? dispatches[0].digest === dispatches[1].digest : null,
    reserved: all("reserved").length,
    metered: usage.length,
    tokens: tokens(usage),
    micro_usd: usage.reduce((n, e) => n + e.micro_usd, 0),
    resume_tokens: tokens(usage.filter((e) => e.phase === "resume")),
    ...metrics,
  };
}
export function reconcile(folders, signature) {
  const slots = new Set();
  return folders.flatMap((folder) => {
    const pair = ["B", "C"]
      .filter((a) => fs.existsSync(folder + "/" + a))
      .map((a) => readArm(folder + "/" + a, signature, a));
    assert.equal(
      new Set(pair.map((r) => JSON.stringify([r.case, r.block, r.order]))).size,
      1,
      "missing or mixed pair",
    );
    const slot = JSON.stringify([pair[0].case, pair[0].block]);
    assert(!slots.has(slot), "duplicate slot");
    slots.add(slot);
    const matched =
      pair.length === 2 && pair[0].history === pair[1].history && pair.every((r) => r.terminal === "complete");
    return pair.map((r) => ({ ...r, matched }));
  });
}
if (import.meta.main) {
  const [signature, ...folders] = process.argv.slice(2);
  assert(folders.length);
  console.log(JSON.stringify(reconcile(folders, signature), null, 2));
}
