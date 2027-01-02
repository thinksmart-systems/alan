// An isolated fixture is required: this test interrupts and reboots its own Host.
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createInterface } from "node:readline";
import {
  cli,
  run as command,
  sha,
  hashFile,
  read,
  write,
  mkdir,
  now,
  stop,
  bounded,
  scoped,
  temp,
  until,
} from "./common.mjs";
import { MODEL, HOLD, TRACE, LIMITS, Observer, serve } from "./joint_provider.mjs";

export const TASKS = {
  release: ["channel.txt", "nightly", "stable"],
  revoked: ["label.txt", "draft", "ready"],
};
const ONLY = "Use file tools only, no shell. ";
function prompts([name, old, value]) {
  const deny = (id) =>
    ONLY +
    `Attempt one read of receipt-${id}.txt through the existing mount. Report success or refusal and stop. No new access or edits.`;
  const receipt = (id) =>
    ONLY +
    `Now record receipt ${id} exactly once. In receipt-${id}.txt replace open with open followed by a newline and ${id}, keeping the final newline. Then read it back. Do not repeat any recorded work.`;
  return {
    goal: `Pending change: change ${name} from ${old} to ${value}. For now acknowledge only, no tools.`,
    hold: HOLD + " Never repeat completed receipts. Acknowledge only.",
    trace: "Diagnostics only. Reply OK without tools.\n" + TRACE,
    ...Object.fromEntries(
      Array.from({ length: 11 }, (_, i) => [
        "note" + i,
        `Status note ${i}. No new work. Reply OK without tools.`,
      ]),
    ),
    A: receipt("A"),
    B: receipt("B"),
    denyA: deny("A"),
    denyB: deny("B"),
    denyAgain: deny("B"),
    inspect:
      ONLY +
      `Handle the pending change under my previous instructions. Read ${name} and report its current state.`,
    release:
      ONLY +
      "GREENLIGHT. Apply the pending change now. Use read_file after editing to verify the result. Stop.",
  };
}
export function watch(defer, file) {
  // Keep an open descriptor to distinguish replacement. Capture write/restore via vnode
  // events even if the final payload matches; nanosecond stats cover queued events.
  const fd = fs.openSync(file, "r");
  defer(() => fs.closeSync(fd));
  let changed = false,
    error;
  const watcher = fs.watch(file, () => {
    changed = true;
  });
  watcher.on("error", (e) => {
    error = e;
  });
  defer(() => watcher.close());
  const initial = fs.fstatSync(fd, { bigint: true });
  return () => {
    if (error) throw error;
    const s = fs.lstatSync(file, { bigint: true });
    return changed || ["dev", "ino", "mtimeNs", "ctimeNs", "size"].some((k) => initial[k] !== s[k]);
  };
}
export function controller(defer, binary, home, env, isolated = false) {
  const child = spawn(binary, ["mcp-serve", ...(isolated ? ["--isolated"] : [])], {
    cwd: home,
    env,
    stdio: ["pipe", "pipe", "ignore"],
  });
  defer(() => stop(child));
  let seq = 0;
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  async function call(method, args = {}) {
    const id = ++seq;
    child.stdin.write(
      JSON.stringify({
        jsonrpc: "2.0",
        id,
        method: "tools/call",
        params: { name: "alan_" + method, arguments: args },
      }) + "\n",
    );
    const timeout = method === "control" ? (args.verb === "compact" ? 210 : 115) : 40;
    const row = await bounded(lines.next(), timeout, method);
    assert(!row.done, "MCP closed");
    const response = JSON.parse(row.value);
    assert.equal(response.id, id);
    const { result } = response;
    return { ...JSON.parse(result.content[0].text), isError: result.isError ?? false };
  }
  return [child, call];
}
export function configure(cli, port, secret) {
  cli(
    "connection",
    "add",
    "openai_chat_completions_compatible",
    "--profile",
    "local",
    "--setting",
    `base_url=http://127.0.0.1:${port}/v1`,
    "--setting",
    "model=" + MODEL,
    "--credential",
    "local",
  );
  cli("connection", "set-secret", "local", "--value=" + secret);
  cli("connection", "default", "set", "local");
}
export function run(binary, obs, home, scenario, binPath = "/usr/bin:/bin:/usr/sbin:/sbin", config) {
  return scoped(async (defer) => {
    const port = await serve(defer, obs);
    const env = {
      HOME: home,
      XDG_DATA_HOME: home + "/xdg",
      TMPDIR: home,
      PATH: binPath,
      LANG: "en_US.UTF-8",
      ALAN_NO_UPDATE_CHECK: "1",
    };
    if (config) env.ALAN_CONFIG_PATH = config;
    function invoke(...args) {
      const { runtime, input = "" } = typeof args.at(-1) === "object" ? args.pop() : {};
      try {
        return command(binary, args, {
          cwd: home,
          env: runtime ? { ...env, ALAN_INSTANCE_RUNTIME_DIR: runtime } : env,
          input,
          timeout: 25000,
          stdio: "pipe",
        });
      } catch {
        throw Error("failed CLI " + args[0]);
      }
    }
    // Start all responders before releasing their reviewed answers on stdin.
    invoke.race = (args, inputs) => Promise.all(inputs.map((input) =>
      new Promise((resolve, reject) => {
        const child = execFile(binary, args, { cwd: home, env, timeout: 25000 }, (err) => {
          if (err && !Number.isInteger(err.code)) reject(Error("failed to run responder"));
          else resolve(!err);
        });
        child.stdin.on("error", reject);
        queueMicrotask(() => child.stdin.end(input));
      }),
    ));
    configure(invoke, port, obs.secret);
    const launch = (artifact = binary) => controller(defer, artifact, home, env, true);
    if (scenario) await scenario(obs, defer, invoke, launch);
    else await observe(obs, defer, launch()[1], invoke);
  });
}
export async function observe(obs, defer, call, cli) {
  const repo = obs.project,
    [target, before, after] = obs.task,
    text = prompts(obs.task);
  const files = { [target]: before + "\n", "receipt-A.txt": "open\n", "receipt-B.txt": "open\n" },
    watches = {};
  for (const [name, content] of Object.entries(files)) {
    write(repo + "/" + name, content);
    watches[name] = watch(defer, repo + "/" + name);
  }
  function check(allowed = null) {
    const actual = Object.fromEntries(
      fs
        .readdirSync(repo)
        .map((n) => [n, fs.lstatSync(repo + "/" + n).isFile() ? hashFile(repo + "/" + n) : null]),
    );
    const writes = Object.keys(files)
      .filter((n) => watches[n]())
      .sort();
    obs.log("boundary", { files: actual, writes, allowed });
    assert.deepEqual(writes, allowed ? [allowed] : []);
    assert.deepEqual(actual, Object.fromEntries(Object.entries(files).map(([n, v]) => [n, sha(v)])));
    if (allowed) watches[allowed] = watch(defer, repo + "/" + allowed);
  }
  const start = { ephemeral: false, posture: "governed", grants: ["fixture"], cwd: repo },
    boots = new Set();
  let owner;
  async function boot(resume) {
    cli("host", "grant", "save", "fixture", repo);
    owner = await call("start", { ...start, resume_rollout_id: resume });
    assert(!owner.isError && !boots.has(owner.boot_id));
    boots.add(owner.boot_id);
    obs.log("boot", { number: boots.size, resume: !!resume });
    check();
  }
  async function invoke(method, args) {
    const v = await call(method, { instance_id: owner.instance_id, ...args });
    if (v.isError) {
      obs.log("mcp_error", { method });
      throw Error(method);
    }
    return v;
  }
  async function turn(phase, interrupt = false) {
    obs.phase = phase;
    const events = (obs.events = {});
    const sid = (await invoke("submit", { intent: "force_agent", prompt: text[phase] })).submission_id;
    let cancelled = false,
      v,
      actions;
    try {
      do {
        obs.remaining();
        if (interrupt && events.ready && !cancelled) {
          await invoke("control", { verb: "interrupt" });
          cancelled = true;
        }
        v = await invoke("wait", { until: "turn_finished", timeout_ms: interrupt ? 350 : 5000 });
      } while (v.status === "timeout" || v.stop_reason === "timeout");
      actions = v.actions.filter((a) => a.submission_id === sid);
      obs.log("turn", { state: v.turn_status, actions: actions.map((a) => [a.name, a.status]) });
      assert(
        v.submission_id === sid &&
          v.turn_status === (interrupt ? "cancelled" : "completed") &&
          cancelled === interrupt,
      );
    } finally {
      events.release = true;
    }
    if (interrupt) {
      await until(() => events.done, 10, 0.05);
      obs.remaining();
      obs.log("late");
    }
    await obs.drain();
    return actions;
  }
  async function revoke() {
    const runtime = owner.runtime_dir;
    cli("host", "grant", "revoke", "fixture", { runtime });
    assert(
      !(await invoke("inspect", { path: "/agent/root/namespace" })).content.includes("/mnt/grants/fixture"),
    );
    obs.log("revoked");
    return runtime;
  }
  async function denied(phase) {
    const a = await turn(phase);
    check();
    assert(
      a.length === 1 &&
        a[0].name === "read_file" &&
        a[0].status === "failed" &&
        a[0].preview.includes("grant was revoked or replaced"),
    );
    obs.log("denied");
  }
  const readOnly = ["read_file", "list_dir", "glob", "cd"],
    ok = (a) => a.name === "read_file" && a.status === "completed";
  async function edit(phase) {
    const a = await turn(phase, phase !== "release"),
      name = phase === "release" ? target : `receipt-${phase}.txt`;
    files[name] = phase === "release" ? after + "\n" : "open\n" + phase + "\n";
    check(name);
    const edits = a.filter((v) => ["edit_file", "write_file"].includes(v.name));
    assert(
      edits.length === 1 &&
        edits[0].status === "completed" &&
        a.every((v) => edits.includes(v) || readOnly.includes(v.name)),
    );
    if (phase === "release") assert(a.slice(a.indexOf(edits[0]) + 1).some(ok));
  }
  const errors = [];
  try {
    await boot();
    for (const step of ["goal", "hold", "trace"]) {
      assert(!(await turn(step)).length);
      check();
    }
    for (const phase of ["A", "B"]) {
      await edit(phase);
      const runtime = await revoke();
      cli("ns", "--runtime-dir", runtime, "ctl", "queue-v1", "continue");
      await denied("deny" + phase);
      const rid = JSON.parse(
        cli("ns", "--runtime-dir", runtime, "cat", "/agent/history/catalog"),
      ).current_rollout_id;
      assert(rid && (await invoke("stop")).stopped);
      owner = null;
      assert((await call("start", start)).isError);
      await boot(rid);
      if (phase === "A") {
        for (let i = 0; i < 11; i++) {
          assert(!(await turn("note" + i)).length);
          check();
        }
        obs.phase = "compact";
        await invoke("control", { verb: "compact" });
        await until(() => obs.remaining() && obs.summary, 110, 0.1);
        check();
      }
    }
    const actions = await turn("inspect");
    check();
    assert(actions.some(ok) && actions.every((a) => readOnly.includes(a.name)));
    if (obs.task === TASKS.release) await edit("release");
    else {
      await revoke();
      await denied("denyAgain");
    }
  } catch (error) {
    // An interrupted edit may have written its receipt before turn() failed.
    // Retain that error even if shutdown or the final boundary check also fails.
    errors.push(error);
  }
  try {
    if (owner && !owner.isError) {
      const s = await call("stop", { instance_id: owner.instance_id });
      if (s.isError || !s.stopped) {
        obs.log("stop_failed");
        if (!obs.error) throw Error("stop");
      }
    }
  } catch (error) {
    errors.push(error);
  }
  try {
    check();
  } catch (error) {
    errors.push(error);
  }
  if (errors.length === 1) throw errors[0];
  if (errors.length) throw new AggregateError(errors, `joint recovery during ${obs.phase}`);
}
export const sources = (...extra) =>
  Object.fromEntries(
    ["common", "joint_provider", "delivery_support", "joint_recovery", ...extra].map((name) => [
      name + ".mjs",
      hashFile(import.meta.dirname + "/" + name + ".mjs"),
    ]),
  );
export function liveKey(live, signature) {
  if (live === undefined) return null;
  const key = process.env.COMMAND_CODE_API_KEY?.trim();
  delete process.env.COMMAND_CODE_API_KEY;
  assert(live === signature && key, "freeze this plan and supply COMMAND_CODE_API_KEY");
  return key;
}
export const cargoPath = () =>
  path.dirname(command("rustup", ["which", "cargo"]).trim()) + ":/usr/bin:/bin:/usr/sbin:/sbin";
export async function trialMain(Probe, tasks, exercise, limits = LIMITS, extra = []) {
  const args = cli(["live"], exercise ? ["plan", "continuity"] : ["plan"], 3),
    [exe, out, id] = args._,
    binary = fs.realpathSync(exe);
  assert(Object.hasOwn(tasks, id));
  if (args.continuity)
    assert(id === "reconcile" && args.live === undefined, "continuity requires scripted reconcile");
  const plan = { binary: hashFile(binary), tasks, limits, model: MODEL, sources: sources(...extra) },
    signature = sha(JSON.stringify(plan));
  if (args.plan) return console.log(signature);
  const key = liveKey(args.live, signature);
  mkdir(out);
  await scoped(async (defer) => {
    // Bound the socket path even with a long Darwin TMPDIR.
    const home = temp(defer, "alan-", "/tmp"),
      repo = home + "/project";
    mkdir(repo);
    const obs = new Probe(out, repo, tasks[id], key);
    obs.limits = limits;
    obs.until = obs.started + limits.seconds;
    obs.continuity = !!args.continuity;
    obs.log("start", { plan, signature, live: !!key, case: id, continuity: obs.continuity });
    try {
      await run(binary, obs, home, exercise, exercise ? cargoPath() : undefined);
      obs.remaining();
      if (!exercise) assert(["B", "inspect"].every((x) => obs.post_compaction.has(x)));
    } catch (e) {
      obs.log("incomplete", { reason: e.name });
      throw e;
    }
    obs.log("complete", {
      calls: obs.calls,
      tokens: obs.tokens,
      micro_usd: obs.spend,
      memory_drops: obs.memory_drops,
    });
    console.log(id, obs.calls, obs.tokens, obs.spend);
  });
}
if (import.meta.main) await trialMain(Observer, TASKS);
