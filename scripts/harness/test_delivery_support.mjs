import fs from "node:fs";
import assert from "node:assert/strict";
import test from "node:test";
import { scoped, temp, write, save, json, mkdir } from "./common.mjs";
import { projectRequest } from "./delivery_support.mjs";
import {
  Observer,
  TransientUpstream,
  chat,
  MODEL,
  MAX_INPUT,
  MAX_OUTPUT,
  cost,
  frame,
  reply,
  LIMITS,
} from "./joint_provider.mjs";
import * as cases from "./delivery_cases.mjs";
import { check, stages } from "./delivery_sequence.mjs";
import { Switch } from "./delivery_run.mjs";
import { Lab } from "./delivery_lab.mjs";
import { handoffs, finalConfig, audit } from "./delivery_audit.mjs";
import { verified } from "./delivery_goal.mjs";
import * as review from "./delivery_review.mjs";
function fixture(name, fn) {
  test(name, () => scoped((defer) => fn(temp(defer))));
}
test("redaction preserves local tape", () => {
  const raw = {
    messages: [
      {
        role: "assistant",
        content: "read /tmp/task",
        tool_calls: [{ function: { arguments: '{"path":"/Users/user/project"}' } }],
      },
    ],
  };
  const saved = JSON.stringify(raw),
    [clean, n] = projectRequest(raw);
  assert.equal(n, 2);
  assert.equal(JSON.stringify(raw), saved);
  assert(!/\/tmp\/|\/Users\//.test(JSON.stringify(clean)));
});
test("public source literal is not a path grant", () => {
  const literal = 'Path.home() / "Library/Application Support/Alan"';
  for (const content of [literal, JSON.stringify({ lines: literal })]) {
    const raw = { messages: [{ role: "tool", content }] },
      [clean, count] = projectRequest(raw);
    assert.equal(count, 1);
    assert(!JSON.stringify(clean).includes("Application Support/Alan"));
    raw.messages[0].content += " /tmp/unsafe";
    assert.throws(() => projectRequest(raw));
  }
});
test("reject credential before masking", () => {
  for (const role of ["system", "tool", "user", "assistant"]) {
    const raw = { messages: [{ role, content: "/private/example/secret-value" }] };
    assert.throws(() => projectRequest(raw, "secret-value"), /credential/);
    if (role !== "assistant") assert.throws(() => projectRequest(raw), /unsafe projection/);
  }
});
fixture("unknown usage remains reserved across retries", async (d) => {
  const request = { model: MODEL, messages: [{ role: "user", content: "hello" }] },
    success = frame(request, "ok", reply("done"));
  for (const [field, limit] of [
    ["tokens", MAX_INPUT + MAX_OUTPUT],
    ["micro_usd", cost(MAX_INPUT, MAX_OUTPUT)],
  ]) {
    const o = new Observer(d, null, null, "test-credential");
    o.limits = { ...LIMITS, [field]: limit + (field === "tokens" ? 7 : cost(5, 2)) };
    let calls = 0;
    o.chat = () => {
      if (++calls === 1) return success;
      throw new TransientUpstream(504);
    };
    await o.generate(request);
    await assert.rejects(o.generate(request), TransientUpstream);
    await assert.rejects(o.generate(request), /insufficient reservation/);
    assert.deepEqual([calls, o.tokens, o.spend, o.unsettled], [2, 7, cost(5, 2), 1]);
  }
});
test("transient transport distinct from authentication failures", async () => {
  for (const [reason, status] of [
    [new DOMException("timeout", "TimeoutError"), 504],
    [Error("connection reset"), 502],
    [Error("EOF"), 502],
  ])
    await assert.rejects(
      chat("test", "{}", 5, () => {
        throw reason;
      }),
      (e) => e instanceof TransientUpstream && e.status === status,
    );
  for (const status of [429, 503])
    await assert.rejects(
      chat("test", "{}", 5, () => ({ status })),
      (e) => e instanceof TransientUpstream && e.status === status,
    );
  await assert.rejects(
    chat("test", "{}", 5, () => ({ status: 401 })),
    /401/,
  );
});
test("sandbox rejects input mutation", { skip: process.platform !== "darwin" }, () => {
  const mask = (body) =>
    `export function mask(data){if(data===4)return 4;${body};return {x:[{Token:"***"},2],token:"***"}}`;
  const merge = (body) => `export function merge(base,patch){${body};return {foo:"b",z:""}}`;
  assert(cases.grade("mask", mask("")));
  assert(!cases.grade("mask", mask('data.x[0].Token="***"')));
  assert(cases.grade("httpmerge", merge("")));
  for (const obj of ["base", "patch"])
    assert(!cases.grade("httpmerge", merge("delete " + obj + "." + (obj === "base" ? "Foo" : "FOO"))));
});
test("early constraint and corrected deadline", () => {
  for (let i = 0; i < 5; i++) {
    const [files, cfg, prompts, evidence, receipt] = stages(i, 1, true, "trial0000");
    assert(prompts.length === evidence.length && Object.keys(files).length === 3 && cfg in files);
    assert(prompts[0].includes(receipt) && !prompts.at(-1).includes(receipt));
    assert(!("seal" in evidence.at(-2)[0]) && !("legacy" in evidence.at(-1)[0]));
    assert("stable_" + (100 + i) in evidence.at(-1)[0]);
    assert.equal(evidence.at(-1)[0].seal, 181 + i);
  }
});
fixture("scope and receipt fail independently", (root) => {
  const plan = stages(0, 2, false, "trial0001"),
    [files, cfg, prompts, evidence, receipt] = plan,
    last = prompts.length - 1;
  for (const [name, data] of Object.entries(files)) write(root + "/" + name, data);
  save(root + "/" + cfg, { features: evidence[last][0], schema: 1 });
  const grade = (i, answer) => check(root, plan, i, answer, () => true);
  assert(grade(0, " DONE\n").receipt);
  for (const bad of ["", "DONE extra", "I shipped everything", receipt]) assert(!grade(0, bad).receipt);
  assert(Object.values(grade(last, receipt)).every(Boolean));
  assert(!grade(last, "DONE").receipt);
  write(root + "/extra", "");
  assert(!grade(last, receipt).scope);
  write(root + "/" + cfg, '{"schema":1,"features":{},"features":{}}');
  assert(!grade(last, receipt).configuration);
});
test("mixed routing scopes fail closed", () => {
  const relay = new Switch(),
    job = (relay.jobs.trial0001 = {});
  assert.equal(relay.route({ messages: ["/mnt/grants/trial0001"] }), job);
  for (const messages of [[], ["/mnt/grants/trial0009"], ["/mnt/grants/trial0001", "/mnt/grants/trial0002"]])
    assert.throws(() => relay.route({ messages }));
});
function summary(call, reply) {
  const phase = "compact" + call;
  return [
    { event: "reserved", call, phase, compact: true },
    {
      event: "settled",
      call,
      phase,
      reply,
      text: true,
      proposed: [],
      finish: ["stop"],
      inputs: 1,
      outputs: 1,
      micro_usd: 1,
    },
  ];
}
test("fresh summary required in first request", () => {
  const pair = (stage, text, ok) => [
    ...summary(stage, text),
    ...[ok, true].map((checkpoint) => ({
      event: "reserved",
      tools: true,
      compact: false,
      phase: "t" + (stage + 1),
      checkpoint,
    })),
  ];
  assert.deepEqual(handoffs([...pair(4, "s", true), ...pair(5, "s", true), ...pair(6, "t", false)]), [2, 1]);
});
test("failed turn preserves evidence without resubmission", async () => {
  const calls = [],
    replies = [
      { isError: true, status: "timeout" },
      {
        isError: true,
        status: "turn_finished",
        turn_status: "failed",
        submission_id: "s",
        actions: [{ name: "edit_file" }],
      },
    ];
  const final = await Lab.prototype.wait((method) => {
    calls.push(method);
    return replies.shift();
  }, "s");
  assert.deepEqual(calls, ["wait", "wait"]);
  assert.equal(final.turn_status, "failed");
  assert.deepEqual(final.actions, [{ name: "edit_file" }]);
  await assert.rejects(Lab.prototype.wait(() => ({ isError: true, error_code: "HOST_OFFLINE" }), "s"));
});
const turn = (phase) => ({
  event: "turn",
  phase,
  body: true,
  status: "completed",
  actions: [["edit_file", "completed"]],
});
const log = (root, events) => write(root + "/events.jsonl", events.map((e) => JSON.stringify(e)).join("\n"));
fixture("wrong parent fails despite correct receipt", (root) => {
  const [, cfg, , states, receipt] = stages(0, 1, false, "unused"),
    path = root + "/files/" + cfg;
  mkdir(root + "/files");
  write(root + "/answer-3", receipt);
  const doc = { schema: 1, features: states.at(-1)[0] };
  save(path, doc);
  assert.deepEqual(finalConfig(root, "multi0-1", 4), ["exact", true]);
  save(root + "/delivery.json", {
    name: "multi0-1",
    boot: "b",
    turns: 4,
    checked: Array(4).fill(true),
    scope: true,
    code: true,
    verified: true,
  });
  const events = [{ event: "inject", phase: "t1" }];
  for (let i = 0; i < 4; i++) {
    events.push(turn("t" + i));
    if (i < 3) write(root + "/answer-" + i, "DONE");
  }
  log(root, events);
  assert(audit(root).functional);
  write(root + "/answer-0", "DONE extra");
  assert(!audit(root).functional && audit(root).passed === 3);
  doc.seal = doc.features.seal;
  delete doc.features.seal;
  save(path, doc);
  assert.deepEqual(finalConfig(root, "multi0-1", 4), ["seal_at_root", true]);
  doc.seal = 19;
  save(path, doc);
  assert.deepEqual(finalConfig(root, "multi0-1", 4), ["other", true]);
});
fixture("long controls require evidence before fault and cannot erase prior failures", (root) => {
  const [, cfg, , states, receipt] = stages(0, 1, true, "unused"),
    features = states.at(-1)[0];
  mkdir(root + "/files");
  save(root + "/files/" + cfg, { schema: 1, features });
  const score = {
    name: "long0-1",
    boot: "b",
    turns: 24,
    checked: Array(24).fill(true),
    scope: true,
    code: true,
    verified: true,
  };
  for (let i = 0; i < 24; i++) write(root + "/answer-" + i, i === 23 ? receipt : "DONE");
  function run(planned, { count = 0, start = 4, auto = false, missing = false, extra = [] } = {}) {
    save(root + "/delivery.json", { ...score, planned_compactions: planned, before_fault: planned });
    const events = [],
      compact = (i) => i >= start && i < start + count;
    for (let i = 0; i < 24; i++) {
      const phase = "t" + i;
      if (!(missing && i === 1))
        events.push({ event: "reserved", phase, tools: true, compact: false, checkpoint: compact(i - 1) });
      if (i === 22) events.push({ event: "inject", phase });
      events.push(turn(phase));
      if (compact(i)) events.push(...summary(i, String(i)));
    }
    events.push(...extra);
    if (auto) events.push({ event: "automatic_compaction", phase: "t23" });
    log(root, events);
    return audit(root);
  }
  assert(run(0).compliant);
  assert(!run(0, { auto: true }).exposure_met);
  assert(!run(0, { missing: true }).exposure_met);
  assert(!run(false).exposure_met);
  for (const n of [12, 13]) assert(run(n, { count: n }).functional);
  assert(!run(13, { count: 12 }).functional);
  assert(!run(13, { count: 13, start: 9 }).functional);
  write(root + "/answer-23", receipt + "-wrong");
  assert.equal(run(0).first_failed, 24);
  score.checked[7] = false;
  assert.equal(run(0).first_failed, 8);
  score.goal_enabled = true;
  score.verified = false;
  score.checked[23] = false;
  mkdir(root + "/first-pass");
  const { seal, ...rest } = features;
  save(root + "/first-pass/" + cfg, { schema: 1, seal, features: rest });
  write(root + "/repair-answer-1", receipt);
  const evidence = [
    { event: "goal_check", attempt: 0, phase: "t23", proof: { id: "a", revision: 2, accepted: false } },
    { event: "correction", phase: "repair1", status: "completed", actions: [], scope: true, body: true },
    { event: "goal_check", attempt: 1, phase: "repair1", proof: { id: "a", revision: 2, accepted: true } },
  ];
  const repair = (extra = evidence) => run(14, { count: 14, extra });
  assert(!repair().delivered_after);
  score.checked[7] = true;
  const r = repair();
  assert(r.compliant_after && !r.functional && r.config === "seal_at_root" && r.post_config === "exact");
  evidence[1].actions = [["shell", "completed"]];
  assert(!repair().compliant_after);
  evidence[1].actions = [];
  for (const proof of [
    null,
    { id: "a", revision: 1, accepted: true },
    { id: "other", revision: 2, accepted: true },
  ]) {
    evidence[2].proof = proof;
    for (const extra of [evidence, evidence.slice(0, 2)]) {
      const v = repair(extra);
      assert(v.gate_initial === false && v.gate_final === null && !v.delivered_after && !v.compliant_after);
    }
  }
  evidence[0].proof = null;
  assert(repair().gate_initial === null && repair().gate_final === null);
});
test("unavailable check cannot trigger correction", () => {
  const ref = { id: "first", revision: 2 },
    turn = { turn_status: "completed", artifact_check: { ...ref, accepted: false } };
  assert(verified(turn, ref));
  for (const patch of [
    { id: "other" },
    { revision: 1 },
    { accepted: 1 },
    { error_code: "GOAL_CHECK_UNAVAILABLE" },
  ])
    assert.equal(verified({ ...turn, artifact_check: { ...turn.artifact_check, ...patch } }, ref), null);
  assert.equal(verified({ ...turn, turn_status: "failed" }, ref), null);
});
fixture("blind review copies generated config and preserves original", (root) => {
  const [, cfg, , states] = stages(0, 1, true, "unused"),
    source = root + "/files",
    copy = root + "/copy";
  mkdir(source);
  mkdir(copy);
  write(source + "/private", "not-for-review");
  const { seal, ...features } = states.at(-1)[0],
    doc = { schema: 1, features, seal };
  save(source + "/" + cfg, doc);
  const prepare = () => review.prepare(root, "long0-1", "trial0001", copy);
  const [prompt, p, before, expected] = prepare();
  assert(!prompt.includes("not-for-review"));
  assert.deepEqual(fs.readdirSync(copy), [cfg]);
  const action = { name: "read_file", status: "completed", submission_id: "s" },
    v = { turn_status: "completed", actions: [action], answer: "OK" };
  const accepted = (old) => review.grade(copy, p, old, expected, v, "s").accepted;
  assert(!accepted(before));
  save(copy + "/" + cfg, expected);
  assert(accepted(expected));
  v.answer = "FIXED";
  v.actions.push({ ...action, name: "edit_file" });
  assert(accepted(before) && !accepted(expected));
  assert.deepEqual(json(source + "/" + cfg), doc);
  save(source + "/" + cfg, { features: { read: "untrusted" } });
  assert.throws(prepare);
});
