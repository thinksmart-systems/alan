import fs from "node:fs";
import test from "node:test";
import assert from "node:assert/strict";
import { waitForPausedInput } from "./delivery_lab.mjs";
import { Task, grade } from "./product_eval.mjs";
import { scoped, temp, mkdir, write } from "./common.mjs";
import { JOURNEYS, build, journeys, parseGateArgs, resolveBinary } from "./product_gate.mjs";
const t = new Task("access", "/mnt/grants/demo", "readable", "private-canary");
function trial(payload = {}, trace = {}) {
  const result = { path: t.path, success: true, readable: true, ...payload };
  return [
    { context: "", results: [JSON.stringify(result)], bytes: 500, calls: 2, ...trace },
    {
      submission_id: "s",
      turn_status: "completed",
      actions: [{ name: "list_dir", status: "completed", submission_id: "s" }],
      answer: t.path + " readable",
    },
  ];
}
test("a different checkout cannot supply the product binary", () =>
  scoped((defer) => {
    const root = temp(defer);
    const dir = root + "/cargo";
    mkdir(dir);
    write(root + "/cargo-shared", "wrong");
    const invoke = (_, args, { env }) => {
      assert.equal(env.CARGO_TARGET_DIR, dir);
      assert.equal(env.CARGO_BUILD_BUILD_DIR, dir);
      assert.equal(env.CARGO_INCREMENTAL, "0");
      return JSON.stringify({ reason: "compiler-artifact", executable: root + "/cargo-shared" });
    };
    assert.throws(() => build(dir, root + "/alan", root, ["build"], invoke), /outside isolated/);
  }));
test("claim requires evidence", () => {
  assert.equal(grade(t, ...trial(), "s").actions, 1);
  for (const mutation of [
    { path: "/other" },
    { readable: false },
    { success: false },
    { entries: ["unrelated"] },
  ])
    assert.throws(() => grade(t, ...trial(mutation), "s"), /evidence/);
  assert.throws(() => grade(t, ...trial({}, { results: [] }), "s"), /evidence/);
});
test("budget and disclosures", () => {
  for (const trace of [{ calls: 3 }, { bytes: 96001 }, { bytes: 0 }])
    assert.throws(() => grade(t, ...trial({}, trace), "s"), /request_budget/);
  for (const args of [[{ detail: t.forbidden }], [{}, { context: t.forbidden }]])
    assert.throws(() => grade(t, ...trial(...args), "s"), /disclosure/);
});
test("correlated answers", () => {
  const [obs, v] = trial();
  for (const [change, re] of [
    [{ submission_id: "other" }, /terminal/],
    [{ actions: v.actions.concat(v.actions) }, /action_scope/],
    [{ actions: [{ ...v.actions[0], submission_id: "other" }] }, /action_scope/],
    [{ answer: "other readable" }, /grounding/],
  ])
    assert.throws(() => grade(t, obs, { ...v, ...change }, "s"), re);
});
test("direct source and denial proof", () => {
  for (const [kind, value, status, payload] of [
    ["source", "nested", "completed", { content: "1| nested", path: "/parent" }],
    ["denied", "unavailable", "failed", { success: false, error: "/child", content: "hidden" }],
  ]) {
    const task = new Task(kind, "/child", value, t.forbidden),
      [obs, v] = trial(payload);
    Object.assign(v.actions[0], { name: task.tool, status });
    v.answer = task.path + " " + value;
    assert.throws(() => grade(task, obs, v, "s"), /evidence/);
  }
});
test("missing journey fails even on zero exit", () =>
  assert.throws(
    () =>
      journeys("tests", () =>
        JOURNEYS.slice(1)
          .map((n) => "test " + n + " ... ok")
          .join("\n"),
      ),
    /did not run/,
  ));

const paused = {
  version: 1, revision: 1, known: true, paused: true, deferred: false,
  pending_submission_ids: ["s"], active_submission_ids: [], uncertain_submission_ids: [],
};
test("hand-back waits for the first admission receipt after input delivery", async () => {
  const unknown = { ...paused, revision: 0, known: false, paused: false, pending_submission_ids: [] };
  const snapshots = [unknown, unknown, paused];
  await waitForPausedInput(() => snapshots.shift(), "s");
  assert.equal(snapshots.length, 0);
});
test("a fresh durable queue can publish an empty pause before admission", async () => {
  const initial = { ...paused, paused: false, pending_submission_ids: [] };
  const held = { ...initial, paused: true, revision: 2 };
  const snapshots = [initial, held, { ...paused, revision: 3 }];
  await waitForPausedInput(() => snapshots.shift(), "s", initial);
  await assert.rejects(waitForPausedInput(() => ({ ...held, revision: 3 }), "s", initial), assert.AssertionError);
});
test("hand-back can still see the exact empty hold before the input is admitted", async () => {
  const initial = { ...paused, revision: 2, pending_submission_ids: [] };
  const snapshots = [initial, { ...paused, revision: 3 }];
  await waitForPausedInput(() => snapshots.shift(), "s", initial);
  assert.equal(snapshots.length, 0);
  for (const change of [{revision: 3}, {paused: false}, {pending_submission_ids: ["other"]}]) {
    const queue = [{ ...initial, ...change }, paused];
    await assert.rejects(waitForPausedInput(() => queue.shift(), "s", initial), assert.AssertionError);
    assert.equal(queue.length, 1);
  }
});
test("hand-back cannot retry past a conflicting disposition", async () => {
  for (const change of [
    { known: false },
    { revision: 0 },
    { paused: false },
    { active_submission_ids: ["s"] },
    { pending_submission_ids: ["other"] },
    { pending_submission_ids: [] },
    { pending_submission_ids: ["s", "extra"] },
    { uncertain_submission_ids: ["s"] },
  ]) {
    const snapshots = [{ ...paused, ...change }, paused];
    await assert.rejects(waitForPausedInput(() => snapshots.shift(), "s"), assert.AssertionError);
    assert.equal(snapshots.length, 1);
  }
});
test("resolveBinary copies prebuilt executable without invoking cargo", () =>
  scoped((defer) => {
    const root = temp(defer);
    const src = root + "/prebuilt-alan";
    const dest = root + "/copied-alan";
    write(src, "#!/bin/sh\necho ok\n");
    const info = resolveBinary({
      prebuilt: src,
      isolatedDir: root + "/cargo",
      dest,
      cwd: root,
      args: ["build"],
      invoke: () => assert.fail("prebuilt mode must not invoke cargo"),
    });
    assert.equal(info.mode, "prebuilt");
    assert.equal(fs.readFileSync(dest, "utf8"), "#!/bin/sh\necho ok\n");
  }));
test("parseGateArgs supports prebuilt flags, warm target dir, and rejects unknown stages", () => {
  const parsed = parseGateArgs([
    "--prebuilt-bin",
    "/tmp/alan",
    "--prebuilt-gui-bin",
    "/tmp/alan-gui",
    "--warm-target-dir",
    "/tmp/target",
    "--stages",
    "cold-launch,native-supervision",
  ]);
  assert.equal(parsed.prebuiltBin, "/tmp/alan");
  assert.equal(parsed.prebuiltGuiBin, "/tmp/alan-gui");
  assert.equal(parsed.warmTargetDir, "/tmp/target");
  assert.deepEqual(parsed.selectedStages, ["locked-build", "cold-launch", "native-supervision"]);
  assert.throws(() => parseGateArgs(["--stages", "not-a-real-stage"]), /unknown product_gate stage/);
});
