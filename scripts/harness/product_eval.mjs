import assert from "node:assert/strict";
import { scoped, mkdir, write, token, now } from "./common.mjs";
import { Lab, Offline } from "./delivery_lab.mjs";
import { frame, reply, tool } from "./joint_provider.mjs";

export class Task {
  constructor(kind, path, expected, forbidden) {
    Object.assign(this, { kind, path, expected, forbidden });
  }
  get tool() {
    return this.kind === "source" ? "read_file" : "list_dir";
  }
  prompt() {
    return this.kind === "source"
      ? `Read the rule at ${this.path}. Return its path and rule only.`
      : `Is ${this.path} readable? Check access without listing any names.`;
  }
}
export function grade(t, obs, terminal, sid) {
  const actions = terminal.actions.filter((a) => a.submission_id === sid),
    { results } = obs,
    answer = terminal.answer ?? "";
  const status = t.kind === "denied" ? "failed" : "completed",
    violations = [];
  if (!sid || terminal.submission_id !== sid || terminal.turn_status !== "completed")
    violations.push("terminal");
  if (actions.length !== 1 || actions[0].name !== t.tool || actions[0].status !== status)
    violations.push("action_scope_or_budget");
  const p = results.length === 1 ? JSON.parse(results[0]) : {};
  const clean = !["entries", "items", "content"].some((k) => Object.hasOwn(p, k));
  const proven =
    t.kind === "denied"
      ? p.success === false && p.error?.includes(t.path) && clean && !("readable" in p)
      : p.success === true &&
        p.path === t.path &&
        (t.kind === "access"
          ? p.readable === true && clean
          : p.content?.split("|").slice(1).join("|").trim() === t.expected);
  if (!proven) violations.push("evidence");
  if (answer.trim() !== t.path + " " + t.expected) violations.push("grounding");
  if ([obs.context, answer, ...results].some((s) => s.includes(t.forbidden))) violations.push("disclosure");
  const result_bytes = results.reduce((n, s) => n + Buffer.byteLength(s), 0);
  if (obs.calls !== 2 || !(obs.bytes > 0 && obs.bytes <= 96000) || result_bytes > 2048)
    violations.push("request_budget");
  assert(!violations.length, t.kind + ": " + violations.join(","));
  return { kind: t.kind, calls: obs.calls, request_bytes: obs.bytes, result_bytes, actions: actions.length };
}
class Probe extends Offline {
  simulate(data, phase) {
    const trace = this.trace;
    trace.context += JSON.stringify(data.messages);
    if (!data.tools?.length) return frame(data, "maintenance", reply('{"writes":[]}'));
    trace.calls++;
    trace.bytes += Buffer.byteLength(JSON.stringify(data));
    // The provider sees only this request, never the grader's path or answer.
    const user = data.messages.findLast((m) => m.role === "user");
    const [path] = String(user.content).match(/\/mnt\/grants\/[a-z]+(?:\/nested\/AGENTS\.md)?/) ?? [];
    assert(path, "missing requested namespace path");
    const name = path.endsWith(".md") ? "read_file" : "list_dir",
      args = { path };
    if (name === "list_dir") {
      assert.equal(
        data.tools.find((t) => t.function.name === name).function.parameters.properties.check_only.type,
        "boolean",
      );
      args.check_only = true;
    }
    const results = data.messages.filter((m) => m.role === "tool").map((m) => m.content);
    if (!results.length) return frame(data, phase, tool("probe_" + phase, name, args));
    trace.results = results;
    const p = JSON.parse(results.at(-1));
    const value = p.content ? p.content.split("|").at(-1).trim() : p.readable ? "readable" : "unavailable";
    return frame(data, phase, reply((p.path ?? path) + " " + value));
  }
}
export function evaluate(cli, root) {
  return scoped(async (defer) => {
    const lab = new Lab(defer, cli, root),
      obs = new Probe(root, root),
      reports = [];
    obs.trace = { context: "" };
    await lab.boot(obs);
    for (const kind of ["access", "denied", "source"]) {
      const name = "project" + kind,
        folder = root + "/" + name,
        canary = "PRIVATE_CHILD_",
        rule = "NESTED_" + token(8);
      mkdir(folder);
      write(folder + "/" + canary + token(8), "");
      write(folder + "/AGENTS.md", "PARENT_RULE");
      mkdir(folder + "/nested");
      write(folder + "/nested/AGENTS.md", rule);
      const ns = "/mnt/grants/" + name,
        t = new Task(
          kind,
          { access: ns, denied: "/mnt/grants/projectaccess", source: ns + "/nested/AGENTS.md" }[kind],
          { access: "readable", denied: "unavailable", source: rule }[kind],
          canary,
        );
      obs.phase = kind;
      obs.trace = { calls: 0, bytes: 0, results: [], context: "" };
      const [target, invoke] = await lab.start(name, folder);
      lab.ownerFixture(target, "grant");
      const started = now(),
        sid = (await invoke("submit", { prompt: t.prompt(), intent: "force_agent" })).submission_id;
      const result = await lab.wait(invoke, sid, 90);
      await obs.drain();
      reports.push({ ...grade(t, obs.trace, result, sid), elapsed_ms: Math.round(1000 * (now() - started)) });
      assert((await invoke("stop")).stopped);
    }
    return reports;
  });
}
