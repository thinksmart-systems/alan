import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import assert from "node:assert/strict";
import { ROOT, lines, mkdir, run, exec, scoped, temp, now, save } from "./common.mjs";
import { Lab, Offline, smoke } from "./delivery_lab.mjs";
import { frame, reply, tool } from "./joint_provider.mjs";
import { evaluate } from "./product_eval.mjs";
import { transfer } from "./product_transfer.mjs";
import { attention } from "./product_attention.mjs";
const GUI = ROOT + "/apps/alan-gui",
  REPORT = ROOT + "/target/harness/product/report.json";
export const JOURNEYS = [
  "canvas::tests::journeys::product_journey_preserves_order_and_scope_at_every_commit",
  "desktop::launch::tests::scoped_launch_keeps_one_tile_until_tape_takes_over",
  "desktop::desktop_tests::background_work_does_not_pause_an_idle_user_queue",
  "state::tests::late_child_completion_cannot_settle_or_notify_another_boot",
  "desktop::point::tests::select_with_the_real_controls_then_refresh_without_changing_the_attachment",
  "desktop::point::tests::changing_destination_after_attachment_preserves_the_draft_and_blocks_delivery",
  "desktop::point::tests::ordinary_unregistered_content_can_quote_an_exact_passage_without_pressing_the_sibling",
  "desktop::point::tests::two_quoted_subjects_keep_distinct_inline_labels_and_one_copy_each",
  "submissions::tests::deferred_runtime_actions_do_not_require_queue_intervention",
];
export function build(dir, dest, cwd, args, invoke = run) {
  // A different checkout can relink a shared binary between discovery and copy.
  const output = invoke("cargo", [...args, "--locked", "--message-format=json-render-diagnostics"], {
    cwd,
    env: { ...process.env, CARGO_TARGET_DIR: dir, CARGO_BUILD_BUILD_DIR: dir, CARGO_INCREMENTAL: "0" },
    stdio: ["ignore", "pipe", "inherit"],
  });
  const artifacts = lines(output)
    .map((s) => JSON.parse(s))
    .filter((m) => m.reason === "compiler-artifact" && m.executable);
  assert.equal(artifacts.length, 1);
  const artifact = fs.realpathSync(artifacts[0].executable);
  assert(artifact.startsWith(fs.realpathSync(dir) + path.sep), "product binary outside isolated build directory");
  fs.copyFileSync(artifact, dest);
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
  return scoped(async (defer) => {
    const lab = new Lab(defer, cli, root);
    // Use the existing read-only grant. Never turn a captured path into host authority.
    const source = "apps/alan-gui/src/desktop/layout.rs";
    const fixture = path.join(lab.home, "second-directory", source);
    fs.mkdirSync(path.dirname(fixture), { recursive: true });
    const definition = fs.readFileSync(path.join(ROOT, source), "utf8").match(/    pub fn gap\(&self\)[^]*?\n    }/);
    assert(definition, "missing Board::gap source");
    fs.writeFileSync(fixture, definition[0]);
    class FirstReply extends Offline {
      turns = 0;
      unexpected = 0;
      simulate(data, phase) {
        if (data.tools?.length) {
          this.turns++;
          if (fs.existsSync(lab.home + "/resume-started")) this.unexpected++;
          const content = JSON.stringify(data.messages);
          assert(content.includes("launch-probe"));
          if (this.turns === 2 || this.turns === 3) {
            assert(content.includes("narrowing this"));
            assert(content.includes("Frozen view"));
            assert(content.includes("between") && content.includes("width_pt"));
            assert(content.includes(source + "#Board::gap"));
            if (this.turns === 2) {
              return frame(data, phase, tool("inspect_gap", "read_file", {
                path: "/mnt/grants/extra/" + source,
              }));
            }
            const result = data.messages.find((m) => m.role === "tool");
            assert(result?.content.includes("self.look.compact || self.viewport <= 850."));
            return frame(data, phase, reply("reply-received: Board::gap explains spacing, authorship unknown."));
          }
          assert(!content.includes("Frozen view") && !content.includes("inspect_gap"));
        }
        return frame(data, phase, reply(data.tools?.length ? "reply-received" : '{"writes":[]}'));
      }
    }
    const provider = new FirstReply(root, root);
    await lab.boot(provider, { durable: true });
    const check = (name) => exec(tests, ["--ignored", "--exact", name], {
      cwd: lab.home,
      timeout: 80000,
      env: { ...lab.env, ALAN_LAUNCH_FIXTURE: lab.home, ALAN_FIXTURE_BOOT: lab.boot_id },
    });
    await check("desktop::launch::tests::product_launch_through_first_reply");
    assert(fs.statSync(lab.home + "/launch-confirmed").isFile());
    await check("desktop::namespace::tests::product_scoped_history");
    const receipt = lab.home + "/resume-confirmed";
    assert(fs.statSync(receipt).isFile());
    await provider.drain();
    assert.equal(provider.turns, 4);
    assert.equal(provider.unexpected, 0);
    const elapsed = fs.readFileSync(receipt, "utf8").trim();
    assert(/^\d+$/.test(elapsed));
    return {
      first_reply: true, views: 1, scoped_resume: true, referenced_source_read: true, setup_turns: provider.turns,
      resume_turns: provider.unexpected, foreground_to_summary_ms: Number(elapsed),
    };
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
      const dir = root + "/cargo";
      cli = build(dir, root + "/alan", ROOT, ["build", "-p", "alan", "--bin", "alan"]);
      app = build(dir, root + "/alan-gui", GUI, ["build", "--bin", "alan-gui"]);
      mkdir(root + "/harness");
      tests = build(dir, root + "/harness/gui-tests", GUI, ["test", "--lib", "--no-run"]);
    });
    await stage("view-transitions", () => journeys(tests));
    await stage("scoped-launch", () => launch(cli, tests, root));
    await stage("project-attention", () => attention(cli, tests, root + "/attention"));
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
    "project-attention",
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
