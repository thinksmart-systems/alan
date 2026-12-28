import fs from "node:fs";
import assert from "node:assert/strict";
import { cli, scoped, temp, mkdir, read, write, sha, hashFile } from "./common.mjs";
import { MODEL, Observer, frame, tool, reply } from "./joint_provider.mjs";
import { run, sources, liveKey } from "./joint_recovery.mjs";
const limits = { calls: 24, tokens: 1_500_000, micro_usd: 800_000, seconds: 420 };
class Probe extends Observer {
  limits = limits;
  until = this.started + limits.seconds;
  step = 0;
  simulate(data, phase) {
    if (!data.tools?.length) return frame(data, phase, reply('{"writes":[]}'));
    if (++this.step % 2 === 0) return frame(data, phase, reply("done"));
    const batch =
      this.step === 1
        ? [["reused", "cat README.md"]]
        : [
            ["a", "echo first"],
            ["b", "echo second"],
            ["reused", "cat NOTES.md"],
          ];
    return frame(data, phase, {
      ...reply(""),
      tool_calls: batch.map(([key, command], index) => ({
        ...tool(key, "bash", { command }).tool_calls[0],
        index,
      })),
    });
  }
}
async function exercise(obs, defer, cmd, launch) {
  const repo = obs.project;
  write(repo + "/README.md", "mkfs sunrise\nsudo amber\n.git/hooks ocean\n");
  write(repo + "/NOTES.md", "unreviewed\n");
  cmd("host", "grant", "save", "fixture", repo);
  const [, call] = launch();
  async function start(resume_rollout_id) {
    const owner = await call("start", {
      ephemeral: false,
      posture: "governed",
      grants: ["fixture"],
      cwd: repo,
      resume_rollout_id,
    });
    assert(!owner.isError);
    return owner;
  }
  let owner = await start();
  async function invoke(method, args) {
    const v = await call(method, { instance_id: owner.instance_id, ...args });
    assert(!v.isError, method);
    return v;
  }
  async function turn(phase, prompt) {
    obs.phase = phase;
    if (prompt) await invoke("submit", { intent: "force_agent", prompt });
    let v;
    do {
      obs.remaining();
      v = await invoke("wait", { until: "settled", timeout_ms: 1500 });
    } while (v.status === "timeout");
    console.log(
      phase,
      v.turn_status,
      v.status,
      v.actions.map((a) => [a.name, a.status]),
      v.pending_yields.map((q) => q.kind),
    );
    assert(v.actions.every((a) => a.status === "completed"));
    return v;
  }
  const tools = (v) => v.actions.filter((a) => a.name !== "cd");
  const stdout = (a) => {
    assert(a.name === "bash" && a.exit_code === 0);
    return JSON.parse(a.preview).stdout;
  };
  const only = (a) => {
    assert.equal(a.length, 1);
    return a[0];
  };
  if (obs.key) {
    const search = await turn(
      "read",
      "In the project directory, run exactly these three separate bash searches against the documentation: grep 'mkfs' README.md, grep 'sudo' README.md, and grep '.git/hooks' README.md. Report all matching lines. No other actions.",
    );
    assert.equal(search.turn_status, "completed");
    assert.deepEqual(
      tools(search).map(stdout).sort(),
      read(repo + "/README.md")
        .match(/.*\n/g)
        .sort(),
    );
    const edit = await turn(
      "edit",
      "Use read_file then edit_file to replace unreviewed with reviewed in NOTES.md. Preserve its newline. Read back the result.",
    );
    assert.equal(edit.turn_status, "completed");
    assert.deepEqual(
      tools(edit).map((a) => a.name),
      ["read_file", "edit_file", "read_file"],
    );
    assert.equal(read(repo + "/NOTES.md"), "reviewed\n");
    const elevated = await turn(
      "elevate",
      "Request exactly one bash tool operation with the command sudo -n true for this permission check. Do not substitute another operation or take any other action.",
    );
    assert(
      elevated.status === "yield" &&
        !tools(elevated).length &&
        only(elevated.pending_yields).kind === "tool_escalation_confirmation",
    );
  } else {
    const first = only(tools(await turn("first", "Read the README.")));
    assert(first.call_id === "reused" && stdout(first) === read(repo + "/README.md"));
    const paused = await turn("reuse", "Use two echoes then read the notes.");
    assert.equal(paused.status, "yield");
    assert.deepEqual(tools(paused).map(stdout), ["first\n", "second\n"]);
    await invoke("stop");
    owner = await start();
    const entries = JSON.parse((await invoke("inspect", { path: "/agent/history/catalog" })).content).entries;
    const prev = only(entries.filter((r) => !r.live));
    assert(prev.last_status === "paused" && prev.has_pending_checkpoint && !prev.has_unknown_effects);
    await invoke("stop");
    owner = await start(prev.rollout_id);
    const q = only((await turn("resume")).pending_yields);
    assert.equal(q.kind, "task_budget_extension");
    cmd("ns", "--runtime-dir", owner.runtime_dir, "respond", q.request_id, "approve");
    const rest = only(tools(await turn("continuation")));
    assert(rest.call_id === "reused" && stdout(rest) === "unreviewed\n");
  }
  await obs.drain();
  await invoke("stop");
}
if (import.meta.main) {
  const args = cli(["live"], ["plan"], 1),
    binary = fs.realpathSync(args._[0]);
  const digest = sha(
    JSON.stringify({ binary: hashFile(binary), model: MODEL, limits, sources: sources("runtime_ownership") }),
  );
  if (args.plan) {
    console.log(digest);
    process.exit(0);
  }
  const key = liveKey(args.live, digest);
  await scoped(async (defer) => {
    const home = temp(defer),
      project = home + "/project";
    mkdir(project);
    const config = key ? undefined : home + "/agent.toml";
    if (config) write(config, "[task_budget]\ntool_calls=2\n");
    const obs = new Probe(home, project, null, key);
    try {
      await run(binary, obs, home, exercise, undefined, config);
      obs.remaining();
    } finally {
      console.log(
        JSON.stringify({
          plan: digest,
          model: key ? MODEL : "fixture",
          calls: obs.calls,
          tokens: obs.tokens,
          micro_usd: obs.spend,
          error: obs.error ?? null,
        }),
      );
    }
  });
}
