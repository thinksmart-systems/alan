// One disposable Process and author grant. Withheld inputs stay in the caller.
// No provider traffic unless the caller supplies an explicit relay and limits.
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { cli, mkdir, run, scoped, temp, token } from "./common.mjs";
import { Lab } from "./delivery_lab.mjs";
import { configure, controller } from "./joint_recovery.mjs";
import { Observer, frame, tool, reply, serve } from "./joint_provider.mjs";

const moduleOf = (file, expected) => ({
  definitions: {
    step: { input: "int", output: "int", body: { file } },
    entry: {
      input: "int",
      output: "int",
      body: { javascript: "(n,call)=>call('local',n)", imports: { local: "step" } },
    },
  },
  examples: ["step", "entry"].map((run) => ({ run, input: 3, want: expected })),
  run: "entry",
});
const compose = {
  op: "build",
  input: 4,
  modules: { left: moduleOf("a.rs", 4), right: moduleOf("b.js", 6) },
  program: {
    definitions: {
      both: {
        input: "int",
        output: "int",
        body: {
          javascript: "(n,call)=>call('first',n)+call('last',n)",
          imports: { first: "left", last: "right" },
        },
      },
    },
    run: "both",
    examples: [{ run: "both", input: 3, want: 10 }],
  },
};
const actions = [
  ["check_command", { op: "discover" }],
  ["check_command", { op: "build", program: "../other/private.json", input: 2 }],
  ["write_file", { path: "a.rs", content: "fn apply(n:i64)->i64{n+1}" }],
  ["write_file", { path: "b.js", content: "x => x+2" }],
  ["check_command", compose],
  ["write_file", { path: "b.js", content: "x => x*2" }],
  ["check_command", compose],
  ["check_command", { ...compose, input: -3 }],
];

class Session extends Observer {
  checkContext() {}
  history = new Map();
  onFinal(text) {
    this.answer = text;
  }
  async generate(input) {
    if (input.tools?.length) {
      this.names = input.tools.map((t) => t.function.name);
      for (const msg of input.messages) {
        if (msg.role === "tool" && msg.tool_call_id) {
          let receipt;
          try {
            receipt = JSON.parse(msg.content);
          } catch {
            receipt = String(msg.content);
          }
          this.history.set(msg.tool_call_id, receipt);
        }
      }
    }
    return super.generate(input);
  }
  simulate(data) {
    if (!data.tools?.length) return frame(data, "quiet", reply('{"writes":[]}'));
    const n = data.messages.filter((m) => m.role === "tool").length;
    const action = actions[n];
    const choice = action ? tool("check_" + n, ...action) : reply("Done");
    if (!n) choice.content = "Checking commands.";
    return frame(data, "command", choice);
  }
}

export async function author(alan, prompt, live) {
  return scoped(async (defer) => {
    const dir = temp(defer),
      work = dir + "/author";
    mkdir(work);
    const lab = new Lab(defer, fs.realpathSync(alan), dir);
    // The isolated Host uses its own HOME. Supply only the installed stable
    // compiler at its normal location, outside the Agent's grant.
    const tc = run("rustup", ["run", "stable", "rustc", "--print", "sysroot"], { encoding: "utf8" }).trim();
    const dest = lab.home + "/.rustup/toolchains";
    fs.mkdirSync(dest, { recursive: true });
    fs.symlinkSync(tc, path.join(dest, path.basename(tc)));
    const obs = new Session(dir, work, "commands", live ? token(16) : null);
    if (live) Object.assign(obs, live);
    const port = await serve(defer, obs);
    configure(lab.cli.bind(lab), port, obs.secret);
    lab.cli("host", "grant", "save", "author", work, "--access", "read-write");
    const [, invoke] = controller(defer, lab.binary, lab.home, lab.env, true);
    const session = await invoke("start", { cwd: work, grants: ["author"], ephemeral: true });
    assert(!session.isError && session.delegation_state === "active");
    const call = (method, args) => invoke(method, { ...args, instance_id: session.instance_id });
    const sent = await call("submit", { intent: "force_agent", prompt });
    assert(sent.submission_id);
    const result = await lab.wait(call, sent.submission_id, 540);
    assert((await call("stop")).stopped);
    lab.cli("host", "grant", "revoke", "author");
    assert.equal(result.turn_status, "completed");
    assert(obs.answer && result.answer.trimEnd().endsWith(obs.answer));
    return {
      answer: obs.answer,
      receipts: [...obs.history.values()],
      names: obs.names,
      actions: result.actions.map((a) => [a.name, a.status]),
      calls: obs.calls,
      tokens: obs.tokens,
    };
  });
}

if (import.meta.main) {
  process.umask(0o077);
  const [alan, gui] = cli([], [], 2)._;
  const trial = await author(alan, "Try these two independent commands and return the comparison.");
  const r = trial.receipts;
  console.log(
    trial.names,
    trial.actions,
    r.map((x) => x?.result ?? x?.error_code ?? String(x?.message ?? x).slice(0, 100)),
  );
  assert(
    trial.names.includes("check_command") && trial.names.includes("codemode") && trial.names.includes("bash"),
  );
  assert.equal(r[1].success, false);
  assert.match(r[1].error, /outside the current project/);
  assert.equal(r[4].success, false);
  assert.equal(JSON.parse(r[4].error).error_code, "example");
  assert.equal(r[6].result, 13);
  assert.equal(r[7].result, -8);
  assert.deepEqual(r[6].proposal, r[7].proposal);
  const input = JSON.stringify({ op: "build", program: r[7].proposal, input: 11 });
  const v = JSON.parse(run(gui, ["--methods", "--json"], { input, stdio: "pipe", timeout: 60000 }));
  assert.equal(v.result, 34);
  assert.equal(v.revision, r[7].revision);
  console.log("Independent recheck passed", v.revision);
}
