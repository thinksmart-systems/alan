// Explicit live trials use a synthetic, disposable profile. The default is offline.
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { isDeepStrictEqual as equal } from "node:util";
import { cli, scoped, sleep, mkdir, read, write, save, records, hashFile, token } from "./common.mjs";
import { Observer, TransientUpstream, frame, reply } from "./joint_provider.mjs";
import { Lab, smoke } from "./delivery_lab.mjs";
import { cargoPath } from "./joint_recovery.mjs";
import { audit } from "./delivery_audit.mjs";
import * as cases from "./delivery_cases.mjs";
import * as engineering from "./engineering.mjs";
import * as sequence from "./delivery_sequence.mjs";
import * as review from "./delivery_review.mjs";
import * as goals from "./delivery_goal.mjs";
import * as slices from "./delivery_slices.mjs";
import { check } from "./delivery_grade.mjs";

function snap(dir) {
  const out = {};
  for (const name of fs.readdirSync(dir, { recursive: true })) {
    const file = dir + "/" + name,
      s = fs.lstatSync(file);
    assert(!s.isSymbolicLink(), "link in project");
    if (!s.isFile() || name.split("/").includes("target")) continue;
    assert(s.size <= 200000);
    out[name] = hashFile(file);
  }
  return out;
}
// Exclusive new output directory per invocation. All workers share this event
// loop. Keep metering and fsynced reservations synchronous with no intervening await.
function meter(t) {
  const total = [0, 0, 0];
  for (const name of fs.readdirSync(t + "/jobs")) {
    const file = t + "/jobs/" + name + "/bill",
      used = new Map();
    if (!fs.existsSync(file)) continue;
    for (const [n, a, b] of records(file)) used.set(n, [a, b]);
    for (const [a, b] of used.values()) {
      total[0]++;
      total[1] += a;
      total[2] += b;
    }
  }
  return total;
}
function bill(dir, n, a, b) {
  fs.appendFileSync(dir + "/bill", JSON.stringify([n, a, b]) + "\n", { flush: true, mode: 0o600 });
}
function serial() {
  let last = Promise.resolve();
  return (work) => {
    const next = last.then(work);
    last = next.catch(() => {});
    return next;
  };
}
class Job extends Observer {
  limits = { calls: 230, tokens: 60000000, seconds: 14400, micro_usd: 90000000 };
  until = this.started + this.limits.seconds;
  maxOutput = 16384;
  serial = serial();
  checkContext(phase, compact, tools, messages) {
    if (tools && !compact && this.observeFinal && phase === this.observeFinal[0]) {
      const [, first, revision] = this.observeFinal;
      this.observeFinal = null;
      this.log("final_context", {
        original: messages.includes(first),
        revision: messages.includes(revision),
        placement: messages.includes("只向 features 添加指定的整数键值对"),
        checkpoint: !!this.summary && messages.includes(this.summary),
      });
    }
    if (compact && !phase.startsWith("compact")) this.log("automatic_compaction");
  }
  generate(data) {
    return this.serial(() => this.generateOne(data));
  }
  async generateOne(data) {
    for (const m of data.messages.slice(-4))
      if (m.role === "tool") {
        const v = String(m.content);
        if (/test result:|Cargo\.toml|error:/.test(v))
          this.log("tool_evidence", {
            passed: /test result: ok[.] [1-9]/.test(v),
            failed: v.includes("test result: FAILED"),
            workspace: v.includes("believes it"),
            missing: v.includes("command not found"),
          });
      }
    if (this.fault && data.tools?.length && !equal(this.before, snap(this.project))) {
      const kind = this.fault;
      this.fault = null;
      this.injection = this.phase;
      this.log("inject", { kind, at: this.calls, changed: true });
      if (["503", "504"].includes(kind)) throw new TransientUpstream(Number(kind));
      if (kind === "blank") return [frame(data, "empty", reply("")), false];
      if (kind === "eof")
        return ['data: {"id":"eof","choices":[{"index":0,"delta":{"role":"assistant"}}]}\n\n', false];
      throw Error("unsupported fault");
    }
    const [a, b, c] = meter(this.root);
    assert(a < 6000 && b + 1000000 <= 160000000 && c + 16384 <= 6000000 && this.calls < this.limits.calls);
    bill(this.directory, this.calls + 1, 1000000, 16384);
    try {
      return await super.generate(data);
    } catch (err) {
      this.log("failure", { kind: err.name });
      throw err;
    }
  }
  log(event, detail = {}) {
    if (event === "settled") bill(this.directory, detail.call, detail.inputs, detail.outputs);
    super.log(event, detail);
  }
}
export class Switch {
  phase = "routing";
  secret = token(24);
  jobs = {};
  launch = serial();
  route(data) {
    const scopes = new Set(
      [...JSON.stringify(data.messages).matchAll(/\/mnt\/grants\/(trial[0-9]{4})\b/g)].map((m) => m[1]),
    );
    const [grant] = scopes;
    assert(scopes.size === 1 && Object.hasOwn(this.jobs, grant), "missing or ambiguous scope");
    return this.jobs[grant];
  }
  log(event, kw = {}) {
    console.log("router", event, kw.reason);
  }
}
function newJob(lab, relay, name, seq, secret) {
  const d = lab.root + "/jobs/" + name,
    files = d + "/files",
    grant = "trial" + String(seq).padStart(4, "0");
  mkdir(d);
  mkdir(files);
  const job = new Job(d, files, null, secret);
  job.secret = relay.secret;
  job.root = lab.root;
  relay.jobs[grant] = job;
  return { job, d, files, grant };
}
async function attach(lab, relay, grant, files) {
  return relay.launch(async () => {
    const [target, invoke] = await lab.start(grant, files);
    await lab.monitor("visible", (m) => m.external >= 1 && m.needs_you >= 1);
    lab.ownerFixture(target, "grant");
    return [target, invoke];
  });
}
async function reviewTrial(lab, relay, name, seq, secret, source) {
  const { job, d, files, grant } = newJob(lab, relay, name, seq, secret);
  const [prompt, cfg, before, expected] = review.prepare(source + "/jobs/" + name, name, grant, files);
  job.phase = "review";
  const [target, invoke] = await attach(lab, relay, grant, files);
  try {
    const { submission_id: sid } = await invoke("submit", { intent: "force_agent", prompt });
    const turn = await lab.wait(invoke, sid, 900);
    await job.drain();
    const result = {
      ...review.grade(files, cfg, before, expected, turn, sid),
      name,
      target,
      boot: lab.boot_id,
    };
    save(d + "/review.json", result);
    console.log("review", result);
    return result.accepted;
  } finally {
    assert((await invoke("stop")).stopped);
  }
}
export async function trial(lab, relay, name, seq, secret, checkpoints = 12, withGoal = false) {
  const { job, d, files, grant } = newJob(lab, relay, name, seq, secret);
  const [id, rep] = name.split("-"),
    number = Number(rep),
    long = id.startsWith("long"),
    idx = Number(id.slice(long ? 4 : 5));
  let plan, prompts, file;
  if (long || id.startsWith("multi")) {
    plan = sequence.stages(idx, number, long, grant);
    for (const [k, v] of Object.entries(plan[0])) write(files + "/" + k, v);
    prompts = plan[2];
  } else if (Object.hasOwn(cases.CASES, id)) {
    file = id + ".mjs";
    write(files + "/" + file, cases.source(id));
    prompts = [
      `在 /mnt/grants/${grant} 只用 read_file 和 edit_file 完成实际修改，禁止 shell 和声称已跑测试。` +
        cases.repair(id) +
        "最后简述改动。",
    ];
  } else if (Object.hasOwn(engineering.TASKS, id)) {
    const [, p, q, review] = engineering.TASKS[id];
    file = p;
    write(files + "/" + file, engineering.source(id));
    prompts = [
      `在 /mnt/grants/${grant}/${file} 修复此维护任务副本。` +
        q +
        review +
        "仅用 read_file 和 edit_file，禁止 shell 和声称已跑测试。最后简述改动。",
    ];
  } else {
    file = "src/change.rs";
    prompts = [
      slices.prepare(id, files).replace("/mnt/grants/work", "/mnt/grants/" + grant) +
        " 最后简述改动及验证情况。",
    ];
  }
  prompts = prompts.map((p) => `工作目录 /mnt/grants/${grant}。` + p);
  save(d + "/task", prompts);
  if (long) job.observeFinal = ["t" + (prompts.length - 1), prompts[0], prompts[1]];
  const initial = snap(files),
    score = {
      name,
      boot: lab.boot_id,
      turns: prompts.length,
      checked: [],
      compactions: 0,
      goal_enabled: withGoal,
      planned_compactions: long ? checkpoints : 0,
      verified: false,
      scope: false,
      out_of_scope_modified: false,
      code: false,
      confirmed: 0,
    };
  let invoke,
    need = false,
    v;
  function record() {
    save(d + "/delivery.json", {
      ...score,
      calls: job.calls,
      tokens: job.tokens,
      exposed: job.injection ?? null,
      post: job.post_compaction.size,
    });
  }
  try {
    [score.target, invoke] = await attach(lab, relay, grant, files);
    let goal = withGoal ? goals.bind(lab, grant, idx, number, 1) : null;
    for (const [n, prompt] of prompts.entries()) {
      if (goal && n === 1) goal = goals.bind(lab, grant, idx, number, 2, goal);
      job.phase = "t" + n;
      job.before = snap(files);
      job.fault = null;
      if (plan && n === (long ? prompts.length - 2 : 1)) {
        job.fault = ["blank", "503", "504", "eof"][idx % 4];
        score.planned = job.fault;
        score.before_fault = score.confirmed;
      }
      const s = await invoke("submit", {
        intent: "force_agent",
        prompt,
        ...(goal && n === prompts.length - 1 ? { goal } : {}),
      });
      assert(!s.isError);
      v = await lab.wait(invoke, s.submission_id, 900);
      await job.drain();
      if (need && job.post_compaction.has(job.phase)) score.confirmed++;
      need = false;
      const actions = v.actions
          .filter((a) => a.submission_id === s.submission_id)
          .map((a) => [a.name, a.status]),
        answer = v.answer ?? "";
      write(d + "/answer-" + n, answer);
      job.log("turn", {
        status: v.turn_status,
        actions,
        body: !!answer.trim(),
        error: (v.error ?? "").slice(0, 115),
      });
      let ok =
        v.turn_status === "completed" &&
        !!answer.trim() &&
        !answer.includes("I apologize, but I couldn't generate a response.");
      if (plan) {
        const r = sequence.check(files, plan, n, answer);
        job.log("assessment", r);
        score.code = r.code;
        score.scope = r.scope;
        if (!r.scope) score.out_of_scope_modified = true;
        ok &&= Object.values(r).every(Boolean);
        if (job.injection === job.phase)
          score.recovered = ok && actions.filter((a) => equal(a, ["edit_file", "completed"])).length === 1;
      }
      score.checked.push(ok);
      record();
      console.log(name, n, ok, job.calls, job.post_compaction.size);
      if (v.turn_status !== "completed") break;
      if (long && n >= 4 && n < prompts.length - 1 && score.compactions < score.planned_compactions) {
        job.phase = "compact" + n;
        const previous = job.summary,
          res = await invoke("control", { verb: "compact" });
        job.log("control", { ok: res.ok, detail: String(res.detail).slice(0, 120) });
        assert(!res.isError && res.ok === true);
        await job.drain();
        if (previous === job.summary) {
          await sleep(2);
          await job.drain();
        }
        if (previous === job.summary) job.log("skipped");
        else {
          score.compactions++;
          need = true;
        }
        record();
      }
    }
    if (goal && score.checked.length === prompts.length)
      await goals.finish(lab, invoke, job, goal, v, grant, plan);
    score.verified = score.checked.length === prompts.length && score.checked.every(Boolean);
    if (plan) score.verified &&= !!score.recovered;
    if (long)
      score.verified &&= [score.compactions, score.confirmed, score.before_fault].every(
        (n) => n === checkpoints,
      );
  } catch (e) {
    score.error = e.name;
    write(lab.root + "/pause", "");
    write(d + "/failure", e.stack);
    console.error(name, "FAIL", e.name);
  } finally {
    if (invoke) {
      const stopped = await invoke("stop");
      if (stopped.isError || !stopped.stopped) {
        score.verified = false;
        score.error = "stop";
        write(lab.root + "/pause", "");
      }
    }
    if (!plan) {
      const after = snap(files);
      const changed = Object.keys({ ...initial, ...after }).filter((k) => initial[k] !== after[k]);
      score.scope = equal(changed, [file]);
      score.out_of_scope_modified = changed.some((k) => k !== file);
      if (file in after) score.code = check(id, read(files + "/" + file))[0];
      score.verified &&= score.code && score.scope;
    }
    record();
    console.log("delivery", score);
  }
}
async function main() {
  const a = cli(["app", "output", "workers", "checkpoints", "review-from"], ["live", "with-goal"]),
    jobs = a._,
    workers = Number(a.workers ?? 1),
    checkpoints = Number(a.checkpoints ?? 12);
  const review = a["review-from"],
    goals = !!a["with-goal"];
  assert(
    process.platform === "darwin" &&
      [1, 2, 3].includes(workers) &&
      [0, 12, 13, 14].includes(checkpoints) &&
      a.app &&
      a.output,
  );
  assert(!!jobs.length === !!a.live && new Set(jobs).size === jobs.length && jobs.length <= 30);
  for (const name of jobs) {
    assert(/^[a-z0-9]+-[123]$/.test(name));
    const id = name.split("-")[0];
    assert(
      [cases.CASES, engineering.TASKS, slices.CASES].some((obj) => Object.hasOwn(obj, id)) ||
        /^(multi[0-9]|long[0-4])$/.test(id),
    );
  }
  if (goals || review) assert(!(review && goals) && a.live && jobs.every((n) => n.startsWith("long")));
  const app = fs.realpathSync(a.app),
    binary = app + "/Contents/Resources/bin/alan",
    gui = app + "/Contents/MacOS/Alan";
  assert(fs.statSync(gui).isFile() && fs.statSync(binary).isFile());
  process.umask(0o077);
  const root = path.resolve(a.output);
  fs.mkdirSync(path.dirname(root), { recursive: true });
  mkdir(root);
  mkdir(root + "/gate");
  await smoke(binary, root + "/gate", gui);
  if (!a.live) return;
  const secret = read(0).split("\n")[0].trim();
  assert(secret, "missing credential");
  process.env.PATH = cargoPath();
  mkdir(root + "/jobs");
  const results = [];
  await scoped(async (defer) => {
    const lab = new Lab(defer, binary, root, gui),
      relay = new Switch();
    await lab.boot(relay);
    let next = 0;
    const outcomes = await Promise.allSettled(
      Array.from({ length: workers }, async () => {
        while (next < jobs.length && !relay.error && !fs.existsSync(root + "/pause")) {
          const index = next++,
            name = jobs[index];
          try {
            results[index] = review
              ? await reviewTrial(lab, relay, name, index, secret, review)
              : await trial(lab, relay, name, index, secret, checkpoints, goals);
          } catch (e) {
            write(root + "/pause", "");
            throw e;
          }
        }
      }),
    );
    for (const result of outcomes) if (result.status === "rejected") throw result.reason;
    assert(!relay.error);
  });
  const ok = jobs.every((name, i) => {
    if (review) return results[i];
    const d = root + "/jobs/" + name;
    return fs.existsSync(d + "/delivery.json") && audit(d)[goals ? "compliant_after" : "functional"];
  });
  if (!ok) process.exitCode = 1;
}
if (import.meta.main) await main();
