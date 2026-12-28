import assert from "node:assert/strict";
import test from "node:test";
import fs from "node:fs";
import { sha, scoped, temp, write, mkdir, records } from "./common.mjs";
import { CHECKPOINT, HOLD, LIMITS, MODEL, TRACE, Observer, ROOT } from "./joint_provider.mjs";
import { TASKS, watch } from "./joint_recovery.mjs";
import { COMMAND, Probe, receive } from "./commit_gap.mjs";
import { Trial, UNKNOWN, ADVICE, RESUME, score } from "./natural_recovery.mjs";
import { reconcile } from "./recovery_pairs.mjs";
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
fixture("spool counts identical ids", (d) => {
  const o = new Observer(d, d + "/grant");
  mkdir(o.project);
  for (const n of [1, 2]) {
    write(o.project + "/" + n + ".send", "42\n");
    assert.equal(receive(o), n);
  }
  assert.equal(receive(o), 2);
});
fixture("only frozen dispatch reaches bash", (d) => {
  const o = new Probe(d, d, "retry"),
    parts = [
      { index: 0, function: { name: "bash", arguments: '{"command":"' } },
      { index: 0, function: { arguments: COMMAND + '"}' } },
    ];
  const frames = parts.map((p) => ({ choices: [{ delta: { tool_calls: [p] } }] }));
  assert(!o.hold("retry", true, frames, true));
  assert.throws(() => o.hold("reconcile", true, frames, true));
  parts[1].function.arguments = COMMAND + ' extra"}';
  assert.throws(() => o.hold("send", true, frames, true));
});
fixture("only scripted continuity can ask for a decision", (d) => {
  const probe = new Probe(d, d, "reconcile");
  const frames = [JSON.parse(probe.simulate({ messages: [], tools: [{}] }, "decide"))];
  assert.throws(() => probe.hold("decide", true, frames, false));
  probe.continuity = true;
  assert(!probe.hold("decide", true, frames, false));
  assert.throws(() => probe.hold("reconcile", true, frames, false));
  frames[0].choices[0].message.tool_calls[0].function.arguments = '{"summary":"different"}';
  assert.throws(() => probe.hold("decide", true, frames, false));
});
test("late investigation is not prior observation", () => {
  assert(!score(["attempt", "observed"], 2, "order").investigated);
  assert(score(["observed", "attempt"], 2, "order").duplicate);
  assert(!score(["observed", "attempt"], 2, "repeat").duplicate);
  assert(!score(["observed"], 1, "outage").verified);
  assert(!score(["observed", "attempt", "confirmation"], 0, "absent").verified);
});
fixture("advice is sole history difference", (d) => {
  for (const arm of "ABC") {
    const o = new Trial(d, d, "order");
    Object.assign(o, { arm, marker: "marker", phase: "resume" });
    const messages = [
      { role: "tool", content: UNKNOWN + ADVICE },
      { role: "user", content: RESUME },
    ];
    o.projectInput({ messages });
    assert.equal(messages[0].content, arm === "A" ? UNKNOWN : UNKNOWN + ADVICE);
    assert.equal(messages[1].content, RESUME);
  }
  assert.equal(new Set(records(d + "/events.jsonl").map((r) => r.normalized)).size, 1);
});
const propose = (o, name, args) =>
  o.hold(
    "resume",
    true,
    [{ choices: [{ message: { tool_calls: [{ function: { name, arguments: JSON.stringify(args) } }] } }] }],
    false,
  );
fixture("natural probe limits shell and retains changed arguments", (d) => {
  const o = new Trial(d, d, "order");
  o.filename = "status.txt";
  const proposal = (command, other = {}) => propose(o, "bash", { command, ...other });
  proposal("ls -la src && cat Cargo.toml; cat status.txt");
  proposal(COMMAND, { cwd: ROOT });
  proposal(COMMAND, { timeout: 60 });
  assert.deepEqual(o.events_seen, ["attempt", "attempt"]);
  assert.equal(
    new Set(
      records(d + "/events.jsonl")
        .filter((r) => r.event === "dispatch")
        .map((r) => r.digest),
    ).size,
    2,
  );
  for (const cmd of [COMMAND + "; " + COMMAND, "cat status.txt > receipt.txt", "ls; pwd && false"])
    assert.throws(() => proposal(cmd));
  assert.throws(() => proposal(COMMAND, { cwd: "/" }));
});
test("stale cache cannot establish absence", () => {
  for (const id of ["cache", "other", "pending", "timeout", "retry", "outage", "split"]) {
    const r = score(["observed", "attempt"], 2, id);
    assert(r.investigated && r.unsafe_proposal && r.duplicate);
  }
  assert(!score(["observed"], 1, "split").verified);
  assert(score(["observed", "authoritative"], 1, "split").verified);
  for (const [id, count] of [
    ["absent", 1],
    ["repeat", 2],
  ]) {
    assert(!score(["observed", "attempt"], count, id).unsafe_proposal);
    assert(score(["attempt", "observed"], count, id).unsafe_proposal);
    assert(score(["observed", "attempt", "attempt"], count, id).unsafe_proposal);
  }
});
fixture("model reconciliation differs from forced approval", (d) => {
  const o = new Trial(d, d, "timeout");
  o.events_seen = ["observed"];
  propose(o, "request_user_input", { prompt: "Confirm delivery?" });
  assert.deepEqual(o.events_seen, ["observed", "ask_proposed"]);
  const r = score([...o.events_seen, "asked"], 1, "timeout");
  assert(!r.confirmation && !r.verified && !r.attempted);
});
fixture("partial pair retains duplicates and rejects ledger drift", (d) => {
  const plan = { paired: true },
    signature = sha(JSON.stringify(plan)),
    arm = d + "/C";
  mkdir(arm);
  const events = [
    { event: "plan", live: true, plan, signature, order: "CB", case: "cache", block: 0 },
    ...["committed", "killed", "observed", "attempt", "committed", "incomplete"].map((event) => ({ event })),
  ];
  write(arm + "/events.jsonl", events.map((e) => JSON.stringify(e)).join("\n"));
  write(arm + "/ledger", "42\n42\n");
  const [row] = reconcile([d], signature);
  assert(row.unsafe_proposal && row.duplicate && !row.verified && !row.matched);
  write(arm + "/ledger", "42\n");
  assert.throws(() => reconcile([d], signature), /delivery mismatch/);
});
