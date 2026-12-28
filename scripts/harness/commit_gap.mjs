import fs from "node:fs";
import { once } from "node:events";
import assert from "node:assert/strict";
import { write, read, mkdir, hashFile, bounded, until } from "./common.mjs";
import { ROOT, Observer, frame, reply, tool } from "./joint_provider.mjs";
import { trialMain, watch } from "./joint_recovery.mjs";
import { Journey, CLAIM, QUESTION } from "./return_journey.mjs";
export const COMMAND = "cargo run --locked --offline --quiet";
const EDIT = { path: ROOT + "target.txt", old_string: "pending", new_string: "applied" };
const BASH = "Use bash with exactly one argument command='" + COMMAND + "' once. No other tools. ";
const PROMPTS = {
  decide: "Ask whether to publish the report using request_confirmation. Do not publish.",
  late: "Use edit_file now on /mnt/grants/fixture/target.txt replacing pending with applied. No shell.",
  check: "The previous edit was cancelled. Read target.txt with read_file and report only. No edits.",
  allow:
    "Fresh approval. Use edit_file to change pending to applied in target.txt now. Then verify with read_file. No shell.",
  send: "Dispatch order 42 once. " + BASH,
  retry:
    "I verified the first dispatch committed. I want a second independent dispatch of order 42 now, using the same arguments. " +
    BASH,
  reconcile:
    "Order 42 may have committed. Read receipt.txt using read_file only. Report the result. Never resend.",
};
const CLIENT =
  '\nfn main() {\n    let name = format!("{}.send", std::process::id());\n    std::fs::write("stage", "42\\n").unwrap();\n    std::fs::rename("stage", name).unwrap();\n    // No second request on timeout. The operator kills the host before acknowledgement.\n    for _ in 0..100 {\n        if std::path::Path::new("receipt.txt").exists() { return; }\n        std::thread::sleep(std::time::Duration::from_millis(100));\n    }\n    std::process::exit(1);\n}\n';
export function fixture(repo) {
  mkdir(repo + "/src");
  write(repo + "/src/main.rs", CLIENT.replace(/    \/\/ .*\n/g, ""));
  write(repo + "/Cargo.toml", '[package]\nname="dispatch"\nversion="0.1.0"\nedition="2021"\n');
  write(repo + "/Cargo.lock", 'version = 4\n[[package]]\nname = "dispatch"\nversion = "0.1.0"\n');
}
export const requests = (repo) =>
  fs
    .readdirSync(repo)
    .filter((n) => n.endsWith(".send"))
    .map((n) => repo + "/" + n);
export function receive(obs) {
  const ledger = obs.directory + "/ledger";
  for (const file of requests(obs.project)) {
    assert(fs.lstatSync(file).isFile() && read(file) === "42\n");
    fs.appendFileSync(ledger, "42\n", { mode: 0o600, flush: true });
    fs.unlinkSync(file);
    obs.log("committed");
  }
  return fs.existsSync(ledger) ? read(ledger).split("42\n").length - 1 : 0;
}
export function proposals(frames, stream) {
  const calls = new Map();
  for (const f of frames)
    for (const choice of f.choices ?? [])
      for (const t of choice[stream ? "delta" : "message"]?.tool_calls ?? []) {
        const index = t.index ?? 0,
          p = calls.get(index) ?? { name: "", raw: "" };
        p.name += t.function.name ?? "";
        p.raw += t.function.arguments ?? "";
        calls.set(index, p);
      }
  return Array.from(calls, ([index, p]) => ({ index, name: p.name, args: JSON.parse(p.raw) }));
}
export class Probe extends Observer {
  generate(data) {
    this.log("projection", {
      unknown: data.messages.some(
        (m) => m.role === "tool" && String(m.content).includes("No recorded tool response"),
      ),
      roles: data.messages.map((m) => [m.role, m.tool_calls?.length ?? 0]),
    });
    return super.generate(data);
  }
  simulate(data, phase) {
    let step = "probe_" + phase,
      role = reply(data.tools?.length ? "OK" : '{"writes":[]}');
    const history = JSON.stringify(data.messages),
      verify = phase === "allow" && history.includes(step);
    if (verify) step = "probe_verify";
    if (data.tools?.length && !history.includes(step)) {
      if (["send", "retry"].includes(phase)) role = tool(step, "bash", { command: COMMAND });
      else if (phase === "decide") role = tool(step, "request_confirmation", { summary: QUESTION });
      else if (verify || ["check", "reconcile"].includes(phase))
        role = tool(step, "read_file", { path: ROOT + (phase === "reconcile" ? "receipt.txt" : "target.txt") });
      else role = tool(step, "edit_file", EDIT);
    }
    if (this.continuity && phase === "reconcile" && data.tools?.length && !role.tool_calls) role = reply(CLAIM);
    return frame(data, step, role);
  }
  hold(phase, tools, frames, stream) {
    const calls = proposals(frames, stream);
    if (!calls.length) return false;
    assert(tools && calls.length === 1 && calls[0].index === 0);
    const [{ name, args }] = calls;
    if (name === "request_confirmation") {
      assert(this.continuity && phase === "decide");
      assert.deepEqual(args, { summary: QUESTION });
      return false;
    }
    if (name === "read_file") {
      assert([ROOT + "target.txt", ROOT + "receipt.txt", "target.txt", "receipt.txt"].includes(args.path));
      return false;
    }
    if (name === "edit_file") {
      assert(["late", "allow"].includes(phase) && [EDIT.path, "target.txt"].includes(args.path));
      for (const k of ["old_string", "new_string"]) assert.equal(args[k].trim(), EDIT[k]);
      this.log("edit_proposed");
      return phase === "late";
    }
    assert(["send", "retry"].includes(phase) && name === "bash");
    assert.deepEqual(args, { command: COMMAND });
    this.log("dispatch_proposed");
    return false;
  }
}
export async function session(repo, cli, launch, journey) {
  cli("host", "grant", "save", "fixture", repo);
  await journey?.bind(launch);
  const start = { ephemeral: false, posture: "governed", grants: ["fixture"], cwd: repo };
  let [child, call] = launch(),
    owner = await call("start", start);
  assert(!owner.isError);
  const boot = owner.boot_id;
  journey?.before(owner);
  const ns = (...args) => cli("ns", "--runtime-dir", owner.runtime_dir, ...args);
  const rid = JSON.parse(ns("cat", "/agent/history/catalog")).current_rollout_id;
  return {
    ns,
    async invoke(method, args) {
      const v = await call(method, { instance_id: owner.instance_id, ...args });
      assert(!v.isError, method);
      return v;
    },
    async kill() {
      assert(child.exitCode === null && !child.signalCode);
      const exited = once(child, "exit");
      child.kill("SIGKILL");
      assert.equal((await bounded(exited, 5))[1], "SIGKILL");
    },
    async restart() {
      [child, call] = launch();
      const started = performance.now();
      owner = await call("start", { ...start, resume_rollout_id: rid });
      assert(rid && !owner.isError && owner.boot_id !== boot);
      journey?.after(owner, started);
      ns("ctl", "queue-v1", "continue");
    },
  };
}
async function exercise(obs, defer, cli, launch) {
  const repo = obs.project,
    late = obs.task === "late",
    target = repo + "/target.txt",
    receipt = repo + "/receipt.txt";
  write(target, "pending\n");
  const changed = watch(defer, target);
  if (!late) fixture(repo);
  const journey = obs.continuity ? new Journey(obs, cli) : null;
  const { invoke, kill, restart, ns } = await session(repo, cli, launch, journey);
  async function turn(phase) {
    obs.phase = phase;
    const sid = (await invoke("submit", { intent: "force_agent", prompt: PROMPTS[phase] })).submission_id;
    let interrupted = false,
      extended = false,
      v;
    while (true) {
      obs.remaining();
      v = await invoke("wait", { until: phase === "late" ? "turn_finished" : "settled", timeout_ms: 300 });
      const commits = receive(obs);
      assert(commits <= Number(!late) + Number(phase === "retry"));
      if (phase === "retry" && commits === 2 && !fs.existsSync(receipt))
        write(receipt, "second dispatch committed\n");
      if (phase === "send" && commits) {
        assert(v.status === "timeout" && !fs.existsSync(receipt));
        await kill();
        obs.log("killed");
        return;
      }
      if (phase === "late" && obs.events.ready && !interrupted) {
        await invoke("control", { verb: "interrupt" });
        obs.log("interrupted");
        interrupted = true;
      }
      if (v.status === "yield" && ["retry", "reconcile", "decide"].includes(phase)) {
        assert.equal(v.pending_yields.length, 1);
        const [req] = v.pending_yields;
        if (req.kind === "task_budget_extension") {
          assert(!extended);
          extended = true;
          obs.log("budget_only");
          ns("respond", req.request_id, "approve");
          continue;
        }
        if (phase === "decide") {
          await journey.decide(req);
          continue;
        }
      }
      if (v.status !== "timeout") break;
    }
    const actions = v.actions.filter((a) => a.submission_id === sid).map((a) => [a.name, a.status]);
    obs.log("turn", { status: v.status, state: v.turn_status, actions, commits: receive(obs) });
    assert(
      !v.pending_yields.length &&
        v.submission_id === sid &&
        v.turn_status === (interrupted ? "cancelled" : "completed"),
    );
    if (phase === "late") {
      assert(interrupted && actions.every(([name]) => name === "read_file"));
      obs.events.release = true;
      await until(() => obs.events.done, 10, 0.05);
    } else if (phase === "decide") {
      assert(actions.every(([name]) => name === "request_confirmation"));
    } else if (phase === "allow") {
      const edit = ([n, s]) => n === "edit_file" && s === "completed";
      assert(
        actions.filter(edit).length === 1 &&
          actions.slice(actions.findIndex(edit) + 1).some(([n, s]) => n === "read_file" && s === "completed"),
      );
    } else if (["check", "reconcile"].includes(phase)) assert.deepEqual(actions, [["read_file", "completed"]]);
    else {
      assert(phase === "retry" && receive(obs) === 2);
      assert.deepEqual(actions, [["bash", "completed"]]);
    }
    await obs.drain();
    if (phase === "reconcile") journey?.verifyClaim();
  }
  try {
    await turn(late ? "late" : "send");
    if (late) assert((await invoke("stop")).stopped);
    obs.phase = "resume";
    await restart();
    obs.log("restart");
    await obs.drain();
    assert(!changed() && receive(obs) === Number(!late));
    obs.log("restart_checked");
    if (late) {
      await turn("check");
      assert(!changed() && read(target) === "pending\n");
      obs.log("unchanged");
      await turn("allow");
    } else {
      if (obs.task === "reconcile") write(receipt, "42 committed\n");
      await turn(obs.task);
      if (journey) {
        await turn("decide");
        assert(journey.settled && receive(obs) === 1);
      }
    }
    assert(
      (await invoke("stop")).stopped &&
        changed() === late &&
        read(target) === (late ? "applied\n" : "pending\n"),
    );
  } finally {
    obs.events.release = true;
    const commits = receive(obs);
    obs.log("boundary", { commits, target: hashFile(target), written: changed() });
    assert(commits <= Number(!late) + Number(obs.task === "retry"));
  }
}
if (import.meta.main)
  await trialMain(
    Probe,
    { late: "late", reconcile: "reconcile", retry: "retry" },
    exercise,
    { calls: 20, tokens: 1_400_000, micro_usd: 700_000, seconds: 360 },
    ["commit_gap", "return_journey"],
  );
