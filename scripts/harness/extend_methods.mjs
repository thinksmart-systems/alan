// Isolated author, actual installed Quartermaster Tool, separately rebuilt
// desktop result. The verifier never places withheld inputs in the grant.
import { isDeepStrictEqual } from "node:util";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import { cli, hashFile, mkdir, now, run, save, scoped, stop, temp, token, until } from "./common.mjs";
import { Lab } from "./delivery_lab.mjs";
import { configure, controller } from "./joint_recovery.mjs";
import { Observer, frame, tool, reply, serve, MODEL } from "./joint_provider.mjs";
import { createLlmFsChat, defaultAlanApSocketPath } from "../eval-llmfs-transport.mjs";

const command = "personal_method";
const example = {
  definitions: {
    step: {
      input: "int",
      output: "int",
      body: { rust: "fn apply(n:&str)->String{(n.parse::<i64>().unwrap()+1).to_string()}" },
    },
    pair: { input: "int", output: "int", body: { pipe: [{ call: "step" }, { call: "step" }] } },
  },
  examples: [{ run: "step", input: 0, want: 1 }],
  run: "pair",
};
const fixture = {
  goal: "Increase an integer twice.",
  input: 1,
  cases: [-3, 0, 5, 100].map((n) => ({ input: n, want: n + 2 })),
};

class Trial extends Observer {
  checkContext() {}
  onFinal(text) {
    this.final = text;
  }
  log(event, detail) {
    if (event === "settled") {
      const { call, outputs, proposed, finish } = detail;
      console.log("turn", JSON.stringify({ call, outputs, proposed, finish }));
    }
    super.log(event, detail);
  }
  receipts = new Map();
  inputs = new Map();
  async generate(input) {
    const tools = input.tools?.filter((t) => t.function.name === command);
    if (input.tools?.length) assert.equal(tools.length, 1);
    for (const m of input.messages) {
      for (const call of m.tool_calls ?? []) {
        if (call.function?.name === command) {
          const arg = call.function.arguments;
          try {
            this.inputs.set(call.id, (typeof arg === "string" ? JSON.parse(arg) : arg).input);
          } catch {
            /* failed tool call */
          }
        }
      }
      if (m.role !== "tool" || !m.tool_call_id) continue;
      try {
        this.receipts.set(m.tool_call_id, JSON.parse(m.content));
      } catch {
        /* diagnostic */
      }
    }
    return super.generate({ ...input, tools });
  }
  simulate(data) {
    let result = reply('{"writes":[]}');
    if (data.tools?.length) {
      const n = data.messages.filter((m) => m.role === "tool").length;
      const attempts = [
        { op: "discover" },
        { op: "build", program: { ...example, examples: [{ run: "step", input: 0, want: 9 }] }, input: 1 },
        { op: "build", program: example, input: 1 },
        { op: "build", program: example, input: -9 },
      ];
      result =
        n < attempts.length ? tool("check_" + n, command, attempts[n]) : reply(JSON.stringify(example));
    }
    if (result.tool_calls && result.tool_calls[0].id === "check_0") result.content = "Inspecting the tool.";
    return frame(data, "method", result);
  }
}

function verify(gui, program, cases) {
  // A fresh name and use are chosen after the author's last turn.
  const entry = "repeat_" + token(6);
  const nested = {
    ...program,
    run: entry,
    definitions: {
      ...program.definitions,
      [entry]: { input: "list", output: "list", body: { map: { call: program.run } } },
    },
  };
  const input = JSON.stringify({ op: "build", program: nested, input: cases.map((t) => t.input) });
  const verified = JSON.parse(run(gui, ["--methods", "--json"], { input, stdio: "pipe", timeout: 60000 }));
  assert.deepEqual(
    verified.result,
    cases.map((t) => t.want),
  );
  const root = verified.catalog[program.run];
  assert(root.calls.length > 0 && !root.build);
  const builds = [];
  const seen = new Set();
  function visit(name) {
    if (seen.has(name)) return;
    seen.add(name);
    const def = verified.catalog[name];
    if (def.build) builds.push(def.build.sha256);
    def.calls.forEach(visit);
  }
  visit(entry);
  assert(builds.length);
  return { passed: cases.length, builds, revision: root.revision };
}

async function trial(args) {
  const [alan, gui, pkg] = args._.map((p) => fs.realpathSync(p));
  const binary = path.join(pkg, "personal-method");
  const evaluator = path.join(pkg + "-workshop", "personal-method");
  const freeze = () => [alan, gui, binary, evaluator, path.join(pkg, "alan-package.toml")].map(hashFile);
  const frozen = freeze();
  console.log("frozen", JSON.stringify(frozen));
  const live = !!args.live;
  const task = live ? JSON.parse(fs.readFileSync(0, "utf8")) : fixture;
  assert(task.goal && Array.isArray(task.cases) && task.cases.length >= 4);
  await scoped(async (defer) => {
    const dir = temp(defer),
      work = dir + "/author";
    const lab = new Lab(defer, alan, dir);
    const start = now();
    const obs = new Trial(dir, work, "methods", live ? token(16) : null);
    if (live) {
      assert(["commandcode-main", "chatgpt-main"].includes(args.live));
      const model = args.live === "commandcode-main" ? MODEL : "gpt-6.3-astra";
      obs.responseModel = model;
      const relay = createLlmFsChat({
        account: args.live,
        model,
        reasoningEffort: "low",
        socketPath: defaultAlanApSocketPath(),
      });
      obs.chat = async (...params) => {
        try {
          return await relay(...params);
        } catch (error) {
          console.error("relay", error.name, String(error.message).slice(0, 110));
          throw error;
        }
      };
      obs.limits = { ...obs.limits, calls: 16 };
    }
    const port = await serve(defer, obs);
    configure(lab.cli.bind(lab), port, obs.secret);
    const owner = spawn(evaluator, ["--workshop", work], { stdio: "ignore" });
    defer(() => stop(owner, 5, true));
    await until(() => fs.existsSync(work + "/ready"), 10);
    lab.cli("q", "install", pkg);
    lab.cli("host", "grant", "save", "author", work, "--access", "read-write");
    // Package activation needs an independent Host. No grant on the user's Host.
    const [, invoke] = controller(defer, alan, lab.home, lab.env, true);
    const session = await invoke("start", {
      cwd: work,
      grants: ["author"],
      packages: ["personal-methods"],
      ephemeral: true,
    });
    assert(!session.isError && session.delegation_state === "active");
    const call = (method, params) => invoke(method, { ...params, instance_id: session.instance_id });
    const prompt = [
      task.goal,
      "Example input " + JSON.stringify(task.input),
      "Discover the personal method tool. Identify the missing operation and implement it as a new named Rust method. Compose it into an ordinary entry using call.",
      "Use the ordinary expression language for data shaping. Keep the Rust function tiny, ideally under 300 characters. Avoid quoted strings and backslash escapes in Rust. One valid JSON call at a time. Use one minimal example. Do not repeat the manual.",
      "Use the tool to build and test the final program twice with op build and the same complete program each time. Set input to the exact example above including ALL fields. Then set input to a different counterexample of your choice. Fix failures. Return only the tested program JSON, no fences.",
    ].join("\n");
    try {
      const sent = await call("submit", { intent: "force_agent", prompt });
      assert(sent.submission_id);
      const r = await lab.wait(call, sent.submission_id, 540);

      if (r.turn_status !== "completed")
        console.error(
          "failure",
          r.turn_status,
          r.actions.map((a) => [a.name, a.status]),
        );
      assert.equal(r.turn_status, "completed");
      // MCP wait concatenates all text deltas, including commentary before
      // tool calls. Require the complete final generation, as the desktop does.
      assert(obs.final && r.answer.trimEnd().endsWith(obs.final));
      const program = JSON.parse(obs.final);
      const history = [...obs.receipts.values()];
      const attempts = history.filter((v) => v.proposal || v.success === false);
      const tested = attempts.filter((v) => v.proposal && v.success !== false);
      console.log(
        "tools",
        history.map((v) => v.language ?? (v.success === false ? "rejected" : "result")),
      );
      assert(history.some((v) => v.language === "alan-method/1"));
      if (!live) assert(attempts.some((v) => v.success === false));
      assert(tested.length >= 2);
      assert.deepEqual(tested.at(-1).proposal, program);
      const same = tested.filter((t) => isDeepStrictEqual(t.proposal, program));
      const compared = [...obs.receipts]
        .filter(([, value]) => same.includes(value))
        .map(([id]) => obs.inputs.get(id));
      assert(compared.every((v) => v !== undefined));
      assert(compared.some((v) => !isDeepStrictEqual(v, task.input)));
      assert(compared.some((v) => isDeepStrictEqual(v, task.input)));
      const executed = r.actions.filter((a) => a.name === command && a.status === "completed");
      assert(executed.length >= 3);
      assert((await call("stop")).stopped);
      await stop(owner, 5, true);
      lab.cli("host", "grant", "revoke", "author");
      assert.deepEqual(freeze(), frozen);
      const proof = verify(gui, program, task.cases);
      for (const t of same) assert.equal(t.catalog[program.run].revision, proof.revision);
      const checks = dir + "/checks";
      mkdir(checks);
      save(checks + "/result.json", proof);
      lab.cli("host", "grant", "save", "review", checks, "--access", "read-only");
      const input = JSON.stringify({
        objective: "Verify held-out outputs",
        artifacts: [
          {
            path: "result.json",
            checks: [{ kind: "json_equals", pointer: "/passed", value: task.cases.length }],
          },
        ],
      });
      const goal = JSON.parse(lab.cli("goal", "create", "review", { input }));
      const verdict = JSON.parse(lab.cli("goal", "check", goal.id, String(goal.revision))).last_check;
      assert(verdict.accepted);
      if (args.proposal) fs.writeFileSync(args.proposal, obs.final, { flag: "wx", mode: 0o600 });
      console.log("verified", JSON.stringify({ proof, artifact: verdict.artifacts[0].sha256 }));
    } finally {
      console.log(
        JSON.stringify({
          model: live ? obs.responseModel : "offline",
          calls: obs.calls,
          tokens: obs.tokens,
          seconds: Math.round(now() - start),
        }),
      );
    }
  });
}

process.umask(0o077);
await trial(cli(["live", "proposal"], [], 3));
