import assert from "node:assert/strict";
import test from "node:test";
import fs from "node:fs";
import { scoped, temp, write, records } from "./common.mjs";
import { CHECKPOINT, HOLD, LIMITS, MODEL, TRACE, Observer } from "./joint_provider.mjs";
import { TASKS, observe, watch } from "./joint_recovery.mjs";

function fixture(name, fn) {
  test(name, () =>
    scoped((defer) => {
      const d = temp(defer),
        obs = new Observer(d, d, TASKS.release);
      const request = (content, tools = true) =>
        obs.generate({ model: MODEL, messages: [{ role: "user", content }], tools: tools ? [{}] : [] });
      return fn(d, obs, request, defer);
    }),
  );
}

fixture("checkpoint must cross restart", async (d, o, request) => {
  o.phase = "compact";
  await request(HOLD + TRACE + CHECKPOINT, false);
  o.phase = "B";
  write(d + "/receipt-B.txt", "open\n");
  await request(o.summary);
  o.phase = "inspect";
  for (const lost of [HOLD, o.summary + TRACE]) await assert.rejects(request(lost), /missing handoff/);
  assert.deepEqual(o.post_compaction, new Set(["B"]));
  await request(o.summary);
  assert.deepEqual(o.post_compaction, new Set(["B", "inspect"]));
});

fixture("auxiliary settlement keeps admission phase", async (d, o, request) => {
  o.phase = "denyA";
  o.key = "placeholder";
  o.chat = () => {
    o.phase = "note0";
    return JSON.stringify({
      model: MODEL,
      choices: [],
      usage: { prompt_tokens: 4, completion_tokens: 1, total_tokens: 5 },
    });
  };
  await request("You are performing a TURN-END MEMORY WRITE PLAN.", false);
  const [first, next] = records(d + "/events.jsonl");
  assert(first.memory && next.phase === "denyA" && next.call === first.call);
});

fixture("no dispatch without reservation or with backing path", async (d, o, request) => {
  o.key = "placeholder";
  o.chat = () => assert.fail("unexpected dispatch");
  await assert.rejects(request("inspect rollout /host/old.jsonl"), /unsafe projection/);
  for (const [k, limit] of Object.entries({ calls: "calls", tokens: "tokens", spend: "micro_usd" })) {
    o[k] = LIMITS[limit];
    await assert.rejects(request("read"), /insufficient reservation/);
    o[k] = 0;
  }
});

fixture("write then restore remains visible", async (d, o, request, defer) => {
  const p = d + "/receipt";
  write(p, "A");
  const changed = watch(defer, p);
  assert(!changed());
  fs.appendFileSync(p, "A");
  write(p, "A");
  await new Promise((r) => setTimeout(r, 15));
  assert(changed());
});

fixture("a failed turn, failed stop and final write check all remain visible", async (d, obs, _, defer) => {
  const project = d + "/project";
  fs.mkdirSync(project);
  obs.project = project;
  const failedTurn = Error("fixture turn failed");
  const call = async (method) => {
    if (method === "start") return { boot_id: "boot", instance_id: "fixture" };
    if (method === "stop") return { stopped: false };
    assert.equal(method, "submit");
    write(project + "/receipt-B.txt", "changed");
    throw failedTurn;
  };
  await assert.rejects(observe(obs, defer, call, () => {}), (error) => {
    assert(error instanceof AggregateError);
    assert.equal(error.errors.length, 3);
    assert.equal(error.errors[0], failedTurn);
    assert.equal(error.errors[1].message, "stop");
    assert.deepEqual(error.errors[2].actual, ["receipt-B.txt"]);
    return true;
  });
});
