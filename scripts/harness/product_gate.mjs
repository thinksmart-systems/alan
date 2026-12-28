import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import assert from "node:assert/strict";
import { ROOT, lines, mkdir, run, exec, scoped, temp, now, save } from "./common.mjs";
import { Lab, Offline, smoke } from "./delivery_lab.mjs";
import { frame, reply } from "./joint_provider.mjs";
import { evaluate } from "./product_eval.mjs";
import { transfer } from "./product_transfer.mjs";
const GUI = ROOT + "/apps/alan-gui",
  REPORT = ROOT + "/target/harness/product/report.json";
export const JOURNEYS = [
  "canvas::tests::journeys::product_journey_preserves_order_and_scope_at_every_commit",
  "desktop::launch::tests::scoped_launch_keeps_one_tile_until_tape_takes_over",
  "desktop::desktop_tests::background_work_does_not_pause_an_idle_user_queue",
  "state::tests::late_child_completion_cannot_settle_or_notify_another_boot",
  "submissions::tests::deferred_runtime_actions_do_not_require_queue_intervention",
];
function build(dest, cwd, ...args) {
  const output = run("cargo", [...args, "--locked", "--message-format=json-render-diagnostics"], {
    cwd,
    stdio: ["ignore", "pipe", "inherit"],
  });
  const artifacts = lines(output)
    .map((s) => JSON.parse(s))
    .filter((m) => m.reason === "compiler-artifact" && m.executable);
  assert.equal(artifacts.length, 1);
  fs.copyFileSync(artifacts[0].executable, dest);
  return dest;
}
export function journeys(tests, invoke = run) {
  const output = invoke(tests, ["--exact", ...JOURNEYS], { cwd: GUI });
  for (const name of JOURNEYS)
    assert(lines(output).includes("test " + name + " ... ok"), "required journey did not run: " + name);
  console.log(output);
  return JOURNEYS;
}
function launch(cli, tests, root) {
  class FirstReply extends Offline {
    simulate(data, phase) {
      if (data.tools?.length) assert(JSON.stringify(data.messages).includes("launch-probe"));
      return frame(data, phase, reply(data.tools?.length ? "reply-received" : '{"writes":[]}'));
    }
  }
  return scoped(async (defer) => {
    const lab = new Lab(defer, cli, root);
    await lab.boot(new FirstReply(root, root));
    await exec(
      tests,
      ["--ignored", "--exact", "desktop::launch::tests::product_launch_through_first_reply"],
      {
        cwd: lab.home,
        timeout: 80000,
        env: { ...lab.env, ALAN_LAUNCH_FIXTURE: lab.home, ALAN_FIXTURE_BOOT: lab.boot_id },
      },
    );
    assert(fs.statSync(lab.home + "/launch-confirmed").isFile());
    return { first_reply: true, views: 1 };
  });
}
async function main() {
  assert.equal(process.platform, "darwin", "product gate requires macOS");
  fs.mkdirSync(path.dirname(REPORT), { recursive: true });
  const git = (...args) => run("git", args, { cwd: ROOT }).trim();
  const report = {
    revision: git("rev-parse", "HEAD"),
    dirty: !!git("status", "--porcelain"),
    provider: "loopback-scripted",
    passed: false,
    stages: {},
  };
  async function stage(name, check) {
    console.log("Checking", name);
    const start = now(),
      item = (report.stages[name] = { passed: false });
    save(REPORT, report);
    const evidence = await check();
    Object.assign(item, {
      passed: true,
      seconds: Math.round(100 * (now() - start)) / 100,
      evidence: evidence ?? null,
    });
    save(REPORT, report);
  }
  const cache = os.homedir() + "/.cache";
  fs.mkdirSync(cache, { recursive: true });
  await scoped(async (defer) => {
    const root = temp(defer, "alan-eval-", cache);
    await stage("grader", () => {
      run(process.execPath, ["--test", "test_product_eval.mjs"], {
        cwd: import.meta.dirname,
        stdio: "inherit",
      });
      return 0;
    });
    let cli, app, tests;
    await stage("locked-build", () => {
      cli = build(root + "/alan", ROOT, "build", "-p", "alan", "--bin", "alan");
      app = build(root + "/alan-gui", GUI, "build", "--bin", "alan-gui");
      mkdir(root + "/harness");
      tests = build(root + "/harness/gui-tests", GUI, "test", "--lib", "--no-run");
    });
    await stage("view-transitions", () => journeys(tests));
    await stage("scoped-launch", () => launch(cli, tests, root));
    for (const mode of ["known", "unknown"])
      await stage("transfer-" + mode, () => transfer(cli, tests, root + "/" + mode, mode === "known"));
    mkdir(root + "/native");
    await stage("native-supervision", () => smoke(cli, root + "/native", app, { checkProgress: true }));
    mkdir(root + "/tasks");
    await stage("behavior", () => evaluate(cli, root + "/tasks"));
  });
  for (const s of [
    "grader",
    "locked-build",
    "view-transitions",
    "scoped-launch",
    "transfer-known",
    "transfer-unknown",
    "native-supervision",
    "behavior",
  ])
    assert(report.stages[s]?.passed, "missing stage: " + s);
  for (const kind of ["access", "source", "denied"])
    assert(
      report.stages.behavior.evidence.some((r) => r.kind === kind),
      "missing " + kind,
    );
  report.passed = true;
  save(REPORT, report);
  console.log(report);
}
if (import.meta.main) await main();
