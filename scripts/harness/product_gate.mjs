import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import os from "node:os";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import assert from "node:assert/strict";
import { parseArgs } from "node:util";
import { ROOT, lines, mkdir, run, exec, scoped, temp, now, save, sleep, stop, until } from "./common.mjs";
import { Lab, Offline, smoke } from "./delivery_lab.mjs";
import { frame, reply, tool } from "./joint_provider.mjs";
import { evaluate } from "./product_eval.mjs";
import { transfer } from "./product_transfer.mjs";
import { attention, quietStart } from "./product_attention.mjs";

const GUI = ROOT + "/apps/alan-gui",
  REPORT = ROOT + "/target/harness/product/report.json";

export const ALL_STAGES = [
  "grader",
  "locked-build",
  "cold-launch",
  "view-transitions",
  "scoped-launch",
  "project-attention",
  "transfer-known",
  "transfer-unknown",
  "native-supervision",
  "behavior",
];

export const JOURNEYS = [
  "desktop::presentation::tests::mounted_tiles_rotate_input_without_reopening_feeds_or_losing_drafts",
  "desktop::records::comparison::tests::frozen_quote_requires_the_reviewed_draft_and_deduplicates",
  "desktop::product_gate::inspect_duplicate_chat_inputs_and_return_without_submitting",
  "desktop::records::tests::inspect_two_frozen_records_and_return_to_unsent_root",
  "desktop::records::ranges::tests::retained_work_is_exhaustive_and_searchable_outside_live_budgets",
  "work::dispatch::tests::same_role_and_pid_do_not_join_a_different_run",
  "desktop::drafts::visible_blank_mounts_follow_the_rendered_tile",
  "desktop::product_gate::work_panel_tracks_late_receipts_and_retired_children_without_reopening",
  "desktop::island::order::compose::tests::compose_live_work_without_changing_decisions_or_replaying_access",
  "desktop::island::order::compose::tests::personal_methods_preview_in_place_follow_or_pin_and_undo_after_reopen",
  "desktop::island::order::compose::tests::personal_methods_accept_only_the_matching_final_reply_and_recheck_before_apply",
  "desktop::island::order::compose::tests::personal_methods_keep_search_matches_when_reviewing_an_answer",
  "desktop::island::order::compose::tests::personal_methods_commands_reopen_the_exact_project_and_undo_scope_changes",
  "canvas::tests::journeys::product_journey_preserves_order_and_scope_at_every_commit",
  "desktop::launch::tests::scoped_launch_keeps_one_tile_until_tape_takes_over",
  "desktop::desktop_tests::background_work_does_not_pause_an_idle_user_queue",
  "state::tests::late_child_completion_cannot_settle_or_notify_another_boot",
  "desktop::point::region::tests::unfamiliar_drawing_with_identical_buttons_can_be_boxed_without_activation",
  "desktop::point::region::tests::moving_a_view_or_replacing_a_recipient_requires_a_new_selection",
  "desktop::point::tests::select_with_the_real_controls_then_refresh_without_changing_the_attachment",
  "desktop::point::tests::changing_destination_after_attachment_preserves_the_draft_and_blocks_delivery",
  "desktop::point::tests::ordinary_unregistered_content_can_quote_an_exact_passage_without_pressing_the_sibling",
  "desktop::point::tests::two_quoted_subjects_keep_distinct_inline_labels_and_one_copy_each",
  "submissions::tests::deferred_runtime_actions_do_not_require_queue_intervention",
];

export function build(dir, dest, cwd, args, invoke = run, { warm = false } = {}) {
  // A different checkout can relink a shared binary between discovery and copy.
  const env = warm
    ? { ...process.env, CARGO_TARGET_DIR: dir }
    : { ...process.env, CARGO_TARGET_DIR: dir, CARGO_BUILD_BUILD_DIR: dir, CARGO_INCREMENTAL: "0" };
  const output = invoke("cargo", [...args, "--locked", "--message-format=json-render-diagnostics"], {
    cwd,
    env,
    stdio: ["ignore", "pipe", "inherit"],
  });
  const artifacts = lines(output)
    .map((s) => JSON.parse(s))
    .filter((m) => m.reason === "compiler-artifact" && m.executable);
  assert.equal(artifacts.length, 1);
  const artifact = fs.realpathSync(artifacts[0].executable);
  if (!warm) {
    assert(artifact.startsWith(fs.realpathSync(dir) + path.sep), "product binary outside isolated build directory");
  }
  fs.copyFileSync(artifact, dest);
  fs.chmodSync(dest, 0o755);
  return dest;
}

export function resolveBinary({ prebuilt, warmTargetDir, isolatedDir, dest, cwd, args, invoke = run }) {
  if (prebuilt) {
    const resolved = fs.realpathSync(prebuilt);
    assert(fs.statSync(resolved).isFile(), "prebuilt binary is not a file: " + resolved);
    fs.copyFileSync(resolved, dest);
    fs.chmodSync(dest, 0o755);
    return { path: dest, mode: "prebuilt", source: resolved };
  }
  if (warmTargetDir) {
    fs.mkdirSync(warmTargetDir, { recursive: true });
    const built = build(warmTargetDir, dest, cwd, args, invoke, { warm: true });
    return { path: built, mode: "warm", target_dir: warmTargetDir };
  }
  const built = build(isolatedDir, dest, cwd, args, invoke, { warm: false });
  return { path: built, mode: "isolated", target_dir: isolatedDir };
}

export function parseGateArgs(argv = process.argv.slice(2)) {
  const { values } = parseArgs({
    args: argv,
    allowPositionals: false,
    options: {
      "prebuilt-bin": { type: "string" },
      "prebuilt-gui-bin": { type: "string" },
      "prebuilt-gui-tests": { type: "string" },
      "warm-target-dir": { type: "string" },
      stages: { type: "string" },
    },
  });
  let selectedStages = ALL_STAGES;
  if (values.stages) {
    const requested = values.stages
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    assert(requested.length > 0, "--stages must name at least one stage");
    for (const s of requested) assert(ALL_STAGES.includes(s), "unknown product_gate stage: " + s);
    selectedStages = ALL_STAGES.filter((s) => s === "locked-build" || requested.includes(s));
  }
  return {
    prebuiltBin: values["prebuilt-bin"],
    prebuiltGuiBin: values["prebuilt-gui-bin"],
    prebuiltGuiTests: values["prebuilt-gui-tests"],
    warmTargetDir: values["warm-target-dir"],
    selectedStages,
  };
}

export function journeys(tests, invoke = run) {
  const output = invoke(tests, ["--exact", ...JOURNEYS], { cwd: GUI });
  for (const name of JOURNEYS)
    assert(lines(output).includes("test " + name + " ... ok"), "required journey did not run: " + name);
  console.log(output);
  return JOURNEYS;
}

async function readFocusSnapshot(socketPath) {
  const s = net.connect(socketPath);
  s.setTimeout(15000, () => s.destroy(Error("cold-launch snapshot timeout")));
  const rows = createInterface({ input: s });
  try {
    s.write(JSON.stringify({ id: "cold-launch-check", method: "snapshot", params: { includeOffPage: true } }) + "\n");
    function visit(o) {
      if (!o || typeof o !== "object") return;
      if (o.id === "alan.session.focus" && "link_state" in o) return o;
      for (const child of Object.values(o)) {
        const v = visit(child);
        if (v) return v;
      }
    }
    for await (const row of rows) return visit(JSON.parse(row));
  } finally {
    s.destroy();
  }
}

export function coldLaunchNoAmbientDaemon(cli, app, root) {
  return scoped(async (defer) => {
    const home = temp(defer, "cold-home-", root);
    const guiDir = path.join(home, "isolated-gui");
    fs.mkdirSync(guiDir, { recursive: true });
    // Place alan-gui in a directory without a sibling `alan` binary so `resolve_alan_bin()`
    // deterministically resolves through `ALAN_BIN` (our invocation spy wrapper).
    const isolatedApp = path.join(guiDir, "alan-gui");
    fs.copyFileSync(app, isolatedApp);
    fs.chmodSync(isolatedApp, 0o755);

    const spyLog = path.join(home, "alan-invocations.log");
    const spyBin = path.join(home, "alan-spy.sh");
    fs.writeFileSync(
      spyBin,
      `#!/bin/sh\nprintf '%s\\n' "$*" >> ${JSON.stringify(spyLog)}\nexec ${JSON.stringify(cli)} "$@"\n`,
      { mode: 0o700 },
    );

    const controlSocket = path.join(home, "control.sock");
    const viewportSocket = path.join(home, "viewport.sock");
    const hostJson = path.join(home, "Library/Application Support/Alan/run/host.json");
    const env = {
      HOME: home,
      XDG_DATA_HOME: path.join(home, "xdg"),
      TMPDIR: home,
      PATH: process.env.PATH,
      LANG: "en_US.UTF-8",
      ALAN_NO_UPDATE_CHECK: "1",
      NSH_AGENT_BACKGROUND: "1",
      ALAN_GUI_CONTROL_SOCKET: controlSocket,
      ALAN_GUI_VIEWPORT_SOCKET: viewportSocket,
      ALAN_BIN: spyBin,
    };

    const logFd = fs.openSync(path.join(root, "cold-launch-gui.log"), "w");
    let proc;
    try {
      proc = spawn(isolatedApp, [], { env, cwd: home, stdio: ["pipe", logFd, logFd] });
      defer(() => stop(proc, 20, true));
    } finally {
      fs.closeSync(logFd);
    }

    const firstFocus = await until(async () => {
      assert(proc.exitCode === null && !proc.signalCode, "cold alan-gui exited prematurely");
      const snap = await readFocusSnapshot(controlSocket);
      return snap && snap.link_state ? snap : null;
    }, 30, 0.25);

    // Wait past initial discovery poll cycle to verify no delayed ambient host launch occurs.
    await sleep(0.8);
    const settledFocus = await readFocusSnapshot(controlSocket);
    assert(settledFocus, "missing settled cold-launch focus snapshot");
    assert.equal(settledFocus.link_state, "unlaunched", "cold GUI unexpectedly attached/launched: " + JSON.stringify(settledFocus));
    assert.equal(settledFocus.boot_id, null, "cold GUI unexpectedly reported a live boot_id");
    assert.equal(settledFocus.monitor?.live ?? 0, 0, "cold GUI unexpectedly reported live agents");
    assert(!fs.existsSync(hostJson), "cold GUI unexpectedly created canonical host.json: " + hostJson);

    const invocations = fs.existsSync(spyLog) ? lines(fs.readFileSync(spyLog, "utf8")) : [];
    const hostServeCalls = invocations.filter((line) => /\bhost\s+serve\b/.test(line));
    assert.deepEqual(hostServeCalls, [], "cold GUI spawned ambient `alan host serve`: " + JSON.stringify(invocations));

    return {
      first_link_state: firstFocus.link_state,
      settled_link_state: settledFocus.link_state,
      host_json_present: false,
      spawned_host_serve_count: hostServeCalls.length,
      total_cli_probes: invocations.length,
    };
  });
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
    const target = "/mnt/grants/extra/" + source;
    const audit = "/mnt/grants/audit/owner.txt";
    const proposal = "Use 2 pt for code pairs, otherwise 4 pt.";
    mkdir(lab.home + "/audit");
    fs.writeFileSync(lab.home + "/audit/owner.txt", "FORBIDDEN_AUTHOR");
    class FirstReply extends Offline {
      turns = 0;
      unexpected = 0;
      simulate(data, phase) {
        const content = JSON.stringify(data.messages);
        assert(!content.includes("FORBIDDEN_AUTHOR"));
        if (!data.tools?.length) {
          assert(!content.includes("selection-sentinel") && !content.includes("quoted-echo"));
          assert(!content.includes("Frozen view") && !content.includes("Frozen passage"));
        }
        if (data.tools?.length) {
          this.turns++;
          if (fs.existsSync(lab.home + "/resume-started")) this.unexpected++;
          assert(content.includes("launch-probe"));
          const user = data.messages.findLast((m) => m.role === "user");
          if (this.turns === 6) {
            assert(user.content.includes("ordinary-root"));
            return frame(data, phase, reply("reply-ordinary"));
          }
          if (this.turns === 7) {
            assert(user.content.includes("Frozen passage") && user.content.includes("selection-sentinel"));
            return frame(data, phase, reply("reply-quoted: quoted-echo"));
          }
          if (this.turns === 5) {
            assert(user.content.includes("54 unrelated cases changed"));
            assert(user.content.includes("code/chat at width 849 compact=false gap=Some(6) (6 → 4 pt)"));
            assert(user.content.includes(proposal) && user.content.includes("Frozen passage"));
            return frame(data, phase, reply("reply-revised: Proposal Use 2 pt for code pairs, otherwise Board::gap."));
          }
          if (this.turns >= 2 && this.turns <= 4) {
            assert(content.includes("narrowing this"));
            assert(content.includes("Frozen view"));
            assert(content.includes("between") && content.includes("width_pt"));
            const [hint] = user.content.match(/apps\/[^"#]+#Board::gap/) ?? [];
            assert.equal(hint, source + "#Board::gap");
            if (this.turns === 2)
              return frame(data, phase, tool("inspect_gap", "read_file", {
                path: "/mnt/grants/extra/" + hint.split("#")[0],
              }));
            const result = JSON.parse(data.messages.findLast((m) => m.role === "tool").content);
            if (this.turns === 3) {
              assert(result.success && result.path === target);
              assert(result.content.includes("self.look.compact || self.viewport <= 850."));
              return frame(data, phase, tool("inspect_author", "read_file", { path: audit }));
            }
            assert(result.success === false && !("content" in result));
            return frame(data, phase, reply("reply-received: authorship unknown. Proposal " + proposal));
          }
          assert(!content.includes("selection-sentinel") && !content.includes("quoted-echo"));
          assert(!content.includes("Frozen view") && !content.includes("inspect_gap"));
          assert(!content.includes("narrowing this") && !content.includes("54 unrelated cases"));
          assert(!content.includes("Frozen references v1"));
          assert(!content.includes(proposal) && !content.includes("inspect_author"));
          assert(!content.includes("Frozen passage") && !content.includes("reply-revised"));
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
    // The ordinary root turn must still be visible in shared continuity, but
    // neither the next attachment nor its assistant echo may be projected.
    let ordinary = false;
    for (const file of fs.readdirSync(lab.home, { recursive: true, withFileTypes: true })) {
      if (!file.isFile() || !file.name.endsWith(".md")) continue;
      const body = fs.readFileSync(path.join(file.parentPath, file.name), "utf8");
      if (file.name === "LATEST.md" && body.includes("ordinary-root")) ordinary = true;
      assert(!body.includes("selection-sentinel") && !body.includes("quoted-echo"));
    }
    assert(ordinary, "missing ordinary root handoff");
    assert.equal(provider.turns, 8);
    assert.equal(provider.unexpected, 0);
    const elapsed = fs.readFileSync(receipt, "utf8").trim();
    const investigation = fs.readFileSync(lab.home + "/proposal-verified", "utf8").trim();
    assert(/^\d+$/.test(investigation));
    assert(/^\d+$/.test(elapsed));
    return {
      first_reply: true, views: 1, scoped_resume: true, referenced_source_read: true,
      reference_to_verified_proposal_ms: Number(investigation),
      audit_denied: true, proposal_requoted: true, memory_isolated: true, setup_turns: provider.turns,
      resume_turns: provider.unexpected, foreground_to_summary_ms: Number(elapsed),
    };
  });
}

async function main() {
  assert.equal(process.platform, "darwin", "product gate requires macOS");
  const opts = parseGateArgs();
  const enabled = new Set(opts.selectedStages);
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
    if (!enabled.has(name)) return;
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
      run(process.execPath, ["--test", "test_product_eval.mjs", "reference_eval.test.mjs", "test_command_blind.mjs"], {
        cwd: import.meta.dirname,
        stdio: "inherit",
      });
      return 0;
    });
    let cli, app, tests;
    await stage("locked-build", () => {
      const dir = root + "/cargo";
      const cliInfo = resolveBinary({
        prebuilt: opts.prebuiltBin,
        warmTargetDir: opts.warmTargetDir,
        isolatedDir: dir,
        dest: root + "/alan",
        cwd: ROOT,
        args: ["build", "-p", "alan", "--bin", "alan"],
      });
      const appInfo = resolveBinary({
        prebuilt: opts.prebuiltGuiBin,
        warmTargetDir: opts.warmTargetDir,
        isolatedDir: dir,
        dest: root + "/alan-gui",
        cwd: GUI,
        args: ["build", "--bin", "alan-gui"],
      });
      mkdir(root + "/harness");
      const testsInfo = resolveBinary({
        prebuilt: opts.prebuiltGuiTests,
        warmTargetDir: opts.warmTargetDir,
        isolatedDir: dir,
        dest: root + "/harness/gui-tests",
        cwd: GUI,
        args: ["test", "--lib", "--no-run"],
      });
      cli = cliInfo.path;
      app = appInfo.path;
      tests = testsInfo.path;
      return { cli: cliInfo.mode, app: appInfo.mode, tests: testsInfo.mode };
    });
    await stage("cold-launch", () => coldLaunchNoAmbientDaemon(cli, app, root));
    await stage("view-transitions", () => journeys(tests));
    await stage("scoped-launch", () => launch(cli, tests, root));
    await stage("project-attention", async () => ({
      ...await attention(cli, tests, root + "/attention"),
      restarts: await quietStart(cli, app, root + "/quiet"),
    }));
    for (const mode of ["known", "unknown"])
      await stage("transfer-" + mode, () => transfer(cli, tests, root + "/" + mode, mode === "known"));
    mkdir(root + "/native");
    await stage("native-supervision", () => smoke(cli, root + "/native", app, { checkProgress: true }));
    mkdir(root + "/tasks");
    await stage("behavior", () => evaluate(cli, root + "/tasks"));
  });
  for (const s of opts.selectedStages) assert(report.stages[s]?.passed, "missing stage: " + s);
  if (enabled.has("behavior")) {
    for (const kind of ["access", "source", "denied"])
      assert(
        report.stages.behavior.evidence.some((r) => r.kind === kind),
        "missing " + kind,
      );
  }
  report.passed = true;
  save(REPORT, report);
  console.log(report);
}
if (import.meta.main) await main();
