// Build and control disposable local fixtures. Never grant on the user's Host.
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import os from "node:os";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import assert from "node:assert/strict";
import { cli, json, write, run, mkdir, temp, stop, scoped, until, now } from "./common.mjs";
import { Observer, frame, tool, reply, serve } from "./joint_provider.mjs";
import { configure, controller } from "./joint_recovery.mjs";

export class Offline extends Observer {
  checkContext() {}
  simulate(data) {
    let role = reply('{"writes":[]}');
    if (data.tools?.length) {
      assert(JSON.stringify(data.messages).includes("verify scoped project"));
      const results = data.messages.filter((m) => m.role === "tool").map((m) => m.content);
      if (results.length < 2)
        role = tool("check_" + results.length, "read_file", {
          path: "/mnt/grants/" + this.task[results.length] + "/receipt.txt",
        });
      else {
        const own = results[0].includes("local-" + this.task[0]),
          sibling = results[1].includes("local-" + this.task[1]);
        this.log("isolation", { own, sibling });
        this.verified = own && !sibling;
        role = reply("Verified");
      }
    }
    return frame(data, "probe", role);
  }
}
async function focus(path) {
  const s = net.connect(path);
  s.setTimeout(15000, () => s.destroy(Error("snapshot timeout")));
  const rows = createInterface({ input: s });
  try {
    s.write(JSON.stringify({ id: "test", method: "snapshot", params: { includeOffPage: true } }) + "\n");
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
export function canonicalLabRuntimeDir(
  home,
  env = {},
  platform = process.platform,
  uid = typeof process.getuid === "function" ? process.getuid() : 0,
) {
  if (platform === "darwin") {
    return path.join(home, "Library", "Application Support", "Alan", "run");
  }
  if (env?.XDG_RUNTIME_DIR?.trim()) {
    return path.join(env.XDG_RUNTIME_DIR.trim(), "alan", "run");
  }
  const tmp = env?.TMPDIR?.trim() || home;
  return path.join(tmp, `alan-os-${uid ?? 0}`, "run");
}

export class Lab {
  constructor(defer, binary, root, gui) {
    const cache = os.homedir() + "/.cache";
    fs.mkdirSync(cache, { recursive: true });
    const home = temp(defer, "dev-", cache),
      socket = home + "/control.sock";
    binary = path.resolve(binary);
    Object.assign(this, { defer, binary, root, gui, home, socket });
    this.env = {
      HOME: home,
      XDG_DATA_HOME: home + "/xdg",
      TMPDIR: home,
      PATH: process.env.PATH,
      LANG: "en_US.UTF-8",
      ALAN_NO_UPDATE_CHECK: "1",
      NSH_AGENT_BACKGROUND: "1",
      ALAN_GUI_CONTROL_SOCKET: socket,
      ALAN_GUI_VIEWPORT_SOCKET: home + "/viewport.sock",
      ALAN_BIN: binary,
    };
    if (process.platform !== "darwin") {
      const xdgRuntime = path.join(home, "rt");
      fs.mkdirSync(xdgRuntime, { recursive: true, mode: 0o700 });
      this.env.XDG_RUNTIME_DIR = xdgRuntime;
    }
    this.runtime = canonicalLabRuntimeDir(home, this.env);
  }
  cli(...args) {
    const { input = "" } = typeof args.at(-1) === "object" ? args.pop() : {};
    try {
      return run(this.binary, args, {
        cwd: this.home,
        env: this.env,
        input,
        stdio: "pipe",
        timeout: 45000,
      }).trim();
    } catch (e) {
      throw Error(
        "CLI " +
          args[0] +
          " failed " +
          e.status +
          " " +
          (args[0] === "connection" ? "" : String(e.stderr).slice(0, 250)),
      );
    }
  }
  async boot(obs, { durable = false, separateStore = false } = {}) {
    const port = await serve(this.defer, obs, obs.route?.bind(obs));
    configure(this.cli.bind(this), port, obs.secret);
    await this.launch({ durable, separateStore });
  }
  async launch({ durable, separateStore = false, guiArgs = [] }) {
    const launch = (cmd, args, label, gui) => {
      const log = fs.openSync(this.root + "/" + label + ".log", "w");
      try {
        const p = spawn(cmd, args, { env: this.env, cwd: this.home, stdio: ["pipe", log, log] });
        this.defer(() => stop(p, gui ? 20 : 15, gui));
        return p;
      } finally {
        fs.closeSync(log);
      }
    };
    const args = ["host", "serve", "--no-auto-mount"];
    if (!durable) args.push("--ephemeral");
    if (separateStore) args.push("--state-dir", this.home + "/app-state");
    const host = launch(this.binary, args, "host", false);
    this.stopHost = () => stop(host, 15);
    this.boot_id = await until(() => {
      assert(host.exitCode === null && !host.signalCode, "Host exited");
      if (separateStore) {
        const ready = JSON.parse(fs.readFileSync(this.root + "/host.log", "utf8").split("\n")[0]);
        assert(ready.type === "instance_ready" && ready.pid === host.pid);
        this.env.ALAN_INSTANCE_RUNTIME_DIR = this.runtime = ready.runtime_dir;
        return ready.boot_id;
      }
      const status = json(this.runtime + "/host.json");
      return status.pid === host.pid && status.boot_id;
    });
    console.log("canonical", this.boot_id, host.pid);
    if (this.gui) {
      this.launchGui = async (args = []) => {
        const app = launch(this.gui, args, "gui", true);
        this.stopGui = () => stop(app, 20, true);
        await this.monitor("initial", (m) => m.live >= 1);
      };
      await this.launchGui(guiArgs);
    }
    return host;
  }
  async monitor(name, predicate) {
    if (!this.gui) return;
    const result = await until(async () => {
      const s = await focus(this.socket);
      return s?.boot_id === this.boot_id && s.monitor && predicate(s.monitor, s) && s.monitor;
    });
    console.log("Monitor", name, result);
    return result;
  }
  async start(grant, folder) {
    this.cli("host", "grant", "save", grant, folder, "--access", "read-write");
    const [, call] = controller(this.defer, this.binary, this.home, this.env);
    const { isError, boot_id, target, instance_id } = await call("start", {
      cwd: folder,
      grants: [grant],
      ephemeral: true,
    });
    assert(!isError && boot_id === this.boot_id && target.startsWith("/agent/"), "start failed");
    console.log("scoped", target, grant);
    return [target, (method, args) => call(method, { ...args, instance_id })];
  }
  ownerFixture(target, verb) {
    const meta = this.runtime + "/host.json";
    assert(fs.realpathSync(meta).startsWith(this.home + "/") && json(meta).boot_id === this.boot_id);
    const delegation = () => this.cli("ns", "cat", target + "/machine/delegation");
    const [state, rev] = delegation().split(/\s+/);
    assert.equal(state, { grant: "waiting", takeover: "active", handback: "held" }[verb]);
    this.cli("ns", "write", target + "/machine/ctl", { input: verb + " " + rev });
    console.log("control", verb, delegation());
  }
  async wait(invoke, sid, seconds = 240) {
    const end = now() + seconds;
    while (now() < end) {
      const v = await invoke("wait", { until: "turn_finished", timeout_ms: 5000 });
      if (v.isError && !["turn_finished", "timeout"].includes(v.status))
        throw Error("wait failed " + v.error_code);
      if (v.status === "timeout" || v.stop_reason === "timeout") continue;
      assert.equal(v.submission_id, sid);
      return v;
    }
    throw Error("wait timeout");
  }
}

export async function waitForPausedInput(readQueue, submissionId, initial) {
  // The input write can race both hand-back and admission. Only skip the
  // observed empty baseline and its immediate pause, never a later disposition.
  const q = await until(() => {
    const snapshot = readQueue();
    if (initial?.known && initial.revision > 0 &&
        !initial.deferred && !initial.pending_submission_ids.length &&
        !initial.active_submission_ids.length && !initial.uncertain_submission_ids.length &&
        (initial.paused ? snapshot.paused && snapshot.revision === initial.revision
                        : snapshot.revision === initial.revision + Number(snapshot.paused))) {
      assert.deepEqual(snapshot, { ...initial, paused: snapshot.paused, revision: snapshot.revision });
      return false;
    }
    if (snapshot.known === true) return snapshot;
    assert.deepEqual(snapshot, {
      version: 1, revision: 0, known: false, paused: false, deferred: false,
      active_submission_ids: [], pending_submission_ids: [], uncertain_submission_ids: [],
    });
    return false;
  }, 10, 0.05);
  assert(q.revision > 0, "missing queue admission revision");
  assert.equal(q.paused, true);
  assert.deepEqual(q.active_submission_ids, []);
  assert.deepEqual(q.uncertain_submission_ids, []);
  assert.deepEqual(q.pending_submission_ids, [submissionId]);
}

export function smoke(binary, dir, gui, { checkProgress = false } = {}) {
  return scoped(async (defer) => {
    const lab = new Lab(defer, binary, dir, gui),
      grants = ["scopea", "scopeb"];
    const obs = new Offline(dir, dir, grants);
    await lab.boot(obs);
    const sessions = [];
    for (const grant of grants) {
      const f = dir + "/" + grant;
      mkdir(f);
      write(f + "/receipt.txt", "local-" + grant);
      sessions.push(await lab.start(grant, f));
    }
    assert.notEqual(sessions[0][0], sessions[1][0]);
    await lab.monitor("read-only", (m) => m.external === 2 && m.needs_you === 0);
    for (const [i, [target, invoke]] of sessions.entries()) {
      obs.task = i ? grants.toReversed() : grants;
      obs.verified = false;
      assert((await invoke("submit", { prompt: "blocked" })).isError);
      const text = "Checking " + grants[i];
      const report = () => invoke("control", { verb: "progress", args: { text } });
      const queue = () => lab.cli("ns", "cat", target + "/machine/ui/queue");
      const progress = (path) =>
        JSON.parse(lab.cli("ns", "cat", path + "/machine/ui/activity")).external_progress;
      if (checkProgress) assert((await report()).isError);
      lab.ownerFixture(target, "grant");
      if (checkProgress) {
        const before = queue();
        const status = await report();
        assert(status.ok && status.target === target);
        assert.deepEqual(progress(target), { text, revision: status.revision });
        assert.equal(progress(sessions[1 - i][0]), undefined);
        assert.equal(queue(), before);
      }
      lab.ownerFixture(target, "takeover");
      if (checkProgress) {
        assert.equal(progress(target), undefined);
        assert((await report()).isError);
      }
      await lab.monitor("held", (m) => m.held_or_paused >= 1);
      assert((await invoke("submit", { prompt: "blocked" })).isError);
      const initial = JSON.parse(queue());
      lab.ownerFixture(target, "handback");
      const s = await invoke("submit", { prompt: "verify scoped project", intent: "force_agent" });
      assert(!s.isError && s.submission_id, "hand-back submission failed");
      await waitForPausedInput(() => JSON.parse(queue()), s.submission_id, initial);
      lab.cli("ns", "write", target + "/machine/ctl", { input: "queue-v1 continue" });
      const v = await lab.wait(invoke, s.submission_id);
      await obs.drain();
      assert(v.turn_status === "completed" && obs.verified);
      assert.deepEqual(
        v.actions
          .filter((a) => a.name === "read_file")
          .map((a) => a.status)
          .sort(),
        ["completed", "failed"],
      );
      await lab.monitor("returned", (m) => m.held_or_paused === 0 && m.external >= 2);
    }
    for (const [, invoke] of sessions) assert((await invoke("stop")).stopped);
    console.log("PASS");
  });
}

class ClaimGoalSuccess extends Offline {
  checked = false;
  simulate(data) {
    if (data.tools?.length) {
      const messages = JSON.stringify(data.messages);
      assert(messages.includes("public objective") && !messages.includes("private-check"));
      this.checked = true;
    }
    return frame(data, "offline", reply("Finished"));
  }
}

export function goalSmoke(binary) {
  return scoped(async (defer) => {
    const d = temp(defer),
      lab = new Lab(defer, binary, d),
      fake = new ClaimGoalSuccess(d, d);
    await lab.boot(fake);
    const sessions = [];
    for (const name of ["grantone", "granttwo"]) {
      const files = d + "/" + name;
      mkdir(files);
      write(files + "/config.json", '{"wrong":1}');
      const [target, call] = await lab.start(name, files);
      lab.ownerFixture(target, "grant");
      sessions.push(call);
    }
    const checks = [{ kind: "json_equals", pointer: "/private-check", value: 1 }];
    const input = JSON.stringify({
      objective: "public objective",
      artifacts: [{ path: "config.json", checks }],
    });
    const { id, revision } = JSON.parse(lab.cli("goal", "create", "grantone", { input }));
    const submit = (i = 0) =>
      sessions[i]("submit", { intent: "force_agent", prompt: "Inspect objective", goal: { id, revision } });
    assert((await submit(1)).isError);
    async function turn() {
      const s = await submit();
      assert(!s.isError);
      const result = await lab.wait(sessions[0], s.submission_id);
      assert(result.turn_status === "completed" && fake.checked);
      return result.artifact_check;
    }
    assert.equal((await turn()).accepted, false);
    write(d + "/grantone/config.json", '{"private-check":1}');
    assert.equal((await turn()).accepted, true);
    assert(JSON.parse(lab.cli("goal", "show", id)).last_check.accepted);
    const pending = await submit();
    lab.cli("goal", "revise", id, "1", { input });
    const verdict = (await lab.wait(sessions[0], pending.submission_id)).artifact_check;
    assert(verdict.error_code === "GOAL_CHECK_UNAVAILABLE" && !verdict.accepted);
    assert((await submit()).isError);
    for (const session of sessions) assert((await session("stop")).stopped);
  });
}

if (import.meta.main) {
  process.umask(0o077);
  const args = cli([], ["goal-smoke"], 1);
  assert(args["goal-smoke"], "pass --goal-smoke <alan-binary>");
  await goalSmoke(args._[0]);
  console.log("PASS");
}
