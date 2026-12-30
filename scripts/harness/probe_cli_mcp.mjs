// Exercise a trusted CLI using only disposable homes and a loopback Responses fixture.
import fs from "node:fs";
import os from "node:os";
import http from "node:http";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { promisify, isDeepStrictEqual as equal } from "node:util";
import { execFile } from "node:child_process";
import assert from "node:assert/strict";
import {
  cli,
  hashFile,
  read,
  write,
  mkdir,
  lines,
  sleep,
  temp,
  scoped,
  listen,
  until,
  bounded,
  stop,
} from "./common.mjs";
const args = cli([], ["per-turn", "verify"], 1),
  binary = fs.realpathSync(args._[0]);
const report = { os: os.version(), machine: os.machine(), binary_sha256: hashFile(binary) };
const answers = [],
  handoffCalls = [];
let running = false,
  release = false;
const fixture = http.createServer(async (req, res) => {
  if (req.method !== "POST") return res.writeHead(405).end();
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const data = Buffer.concat(chunks).toString();
  let text = "AUDIT_OK";
  if (data.includes("TURN-END MEMORY WRITE PLAN")) text = '{"writes":[]}';
  else if (data.includes("HANDOFF_NEXT")) {
    handoffCalls.push("next");
    text = "NEXT_DONE";
  } else if (data.includes("HANDOFF_FIRST")) {
    handoffCalls.push("first");
    running = true;
    await until(() => release, 25, 0.01).catch(() => {});
    text = "FIRST_DONE";
  } else if (data.includes("QUESTION_TWO")) text = "ANSWER_TWO";
  else if (data.includes("QUESTION_ONE")) text = "ANSWER_ONE";
  if (text.startsWith("ANSWER_")) answers.push(text);
  if (text === "ANSWER_ONE") await sleep(0.6);
  const events = [
    { type: "response.output_text.delta", delta: text },
    {
      type: "response.completed",
      response: {
        id: "resp_local",
        output: [],
        usage: { input_tokens: 1, output_tokens: 1, total_tokens: 2 },
      },
    },
  ];
  const payload = events.map((e) => "data: " + JSON.stringify(e) + "\n\n").join("");
  res
    .writeHead(200, { "Content-Type": "text/event-stream", "Content-Length": Buffer.byteLength(payload) })
    .end(payload);
});
async function check(home, port) {
  const repo = home + "/project";
  mkdir(repo);
  const env = {
    HOME: home,
    XDG_DATA_HOME: home + "/xdg",
    TMPDIR: home,
    PATH: "/usr/bin:/bin:/usr/sbin:/sbin",
    LANG: "en_US.UTF-8",
    ALAN_NO_UPDATE_CHECK: "1",
  };
  const options = { cwd: repo, env };
  async function cmd(...argv) {
    const strict = argv.at(-1) !== false;
    if (!strict) argv.pop();
    try {
      const exec = promisify(execFile)(binary, argv, {
        ...options,
        timeout: 25000,
        maxBuffer: 16 * 1024 * 1024,
      });
      exec.child.stdin.end();
      return { ...(await exec), code: 0 };
    } catch (e) {
      if (strict || e.killed) throw Error("CLI failed: " + argv[0] + " " + e.code);
      return e;
    }
  }
  const result = {};
  if (port) {
    await cmd(
      "connection",
      "add",
      "openai_responses",
      "--profile",
      "local",
      "--setting",
      `base_url=http://127.0.0.1:${port}/v1`,
      "--setting",
      "model=gpt-5.4",
      "--credential",
      "sk-test",
    );
    await cmd("connection", "set-secret", "local", "--value", "sk-test");
    await cmd("connection", "default", "set", "local");
  }
  const doctor = JSON.parse((await cmd("doctor", "--json", false)).stdout);
  result.doctor_healthy = doctor.healthy;
  report.reported_version = doctor.version?.long_version;
  const task = await cmd("--ephemeral", "--no-auto-mount", "-p", "reply OK", "--json", false);
  result.cli_exit = task.code;
  result.cli_turn = lines(task.stdout)
    .map((s) => JSON.parse(s))
    .filter((x) => x.type === "turn_finished")
    .map((x) => x.status);
  // These cases explicitly test ownership, revocation and teardown of independent hosts.
  const proc = spawn(binary, ["mcp-serve", "--isolated"], { ...options, stdio: ["pipe", "pipe", "ignore"] });
  const rows = createInterface({ input: proc.stdout })[Symbol.asyncIterator]();
  let seq = 0;
  async function send(method, params = {}, notification = false) {
    const msg = { jsonrpc: "2.0", method, params };
    if (!notification) msg.id = ++seq;
    proc.stdin.write(JSON.stringify(msg) + "\n");
    if (notification) return;
    const next = await bounded(rows.next(), 30, method);
    assert(!next.done, method);
    const obj = JSON.parse(next.value);
    assert(obj.id === seq && !obj.error, method);
    return obj.result;
  }
  async function call(name, params = {}) {
    const obj = await send("tools/call", { name: "alan_" + name, arguments: params });
    return { ...JSON.parse(obj.content[0].text), isError: !!obj.isError };
  }
  async function wait(key, timeout_ms = 9000, selector = {}) {
    const { status, turn_status, answer, isError, submission_id } = await call("wait", {
      ...key,
      timeout_ms,
      ...selector,
    });
    return { status, turn_status, answer, isError, submission_id };
  }
  async function handoff() {
    const owner = await call("start", { ephemeral: true }),
      key = { instance_id: owner.instance_id };
    const peer = await call("start", { attach_runtime_dir: owner.runtime_dir });
    assert((await call("submit", { instance_id: peer.instance_id, prompt: "observer" })).isError);
    await call("stop", { instance_id: peer.instance_id });
    const ns = (...a) => cmd("ns", "--runtime-dir", owner.runtime_dir, ...a);
    const grant = async (expected) => {
      const [status, rev] = (await ns("cat", "/agent/root/machine/delegation")).stdout.trim().split(/\s+/);
      assert.equal(status, expected);
      return rev;
    };
    let second;
    const paused = (active) =>
      until(
        async () => {
          const q = JSON.parse((await ns("cat", "/agent/root/machine/ui/queue")).stdout);
          if (!q.paused || !equal(q.active_submission_ids, active)) return false;
          assert.deepEqual(q.pending_submission_ids, [second]);
          return true;
        },
        4,
        0.1,
      );
    const writable = async () => (await call("inspect", { ...key, path: "/agent/root/machine/ctl" })).writable;
    const rev = await grant("active");
    assert(await writable());
    const first = (await call("submit", { ...key, prompt: "HANDOFF_FIRST" })).submission_id;
    await until(() => running, 8, 0.05);
    try {
      second = (await call("submit", { ...key, prompt: "HANDOFF_NEXT" })).submission_id;
      await ns("ctl", "takeover", rev);
      await paused([first]);
      assert(!(await writable()));
      assert((await call("submit", { ...key, prompt: "blocked" })).isError);
      assert((await call("control", { ...key, verb: "continue_queue" })).isError);
    } finally {
      release = true;
    }
    let done = await wait(key, 9000, { until: "turn_finished" });
    assert(done.submission_id === first && done.answer === "FIRST_DONE");
    await paused([]);
    await ns("ctl", "handback", await grant("held"));
    assert.notEqual((await ns("ctl", "takeover", rev, false)).code, 0);
    await paused([]);
    assert(await writable());
    assert.deepEqual(handoffCalls, ["first"]);
    await ns("ctl", "queue-v1", "continue");
    done = await wait(key, 9000, { until: "turn_finished" });
    assert(done.submission_id === second && done.answer === "NEXT_DONE");
    assert.deepEqual(handoffCalls, ["first", "next"]);
    const tape = lines((await ns("cat", "/agent/root/machine/tape")).stdout).map((s) => JSON.parse(s));
    const inputs = tape
      .filter((r) => r.kind === "message" && r.role === "user")
      .map((r) => [r.submission_id, r.input_source]);
    assert.deepEqual(inputs, [
      [first, "external_agent"],
      [second, "external_agent"],
    ]);
    assert((await call("stop", key)).stopped);
    result.handoff = {
      boot: owner.boot_id,
      pid: owner.root_pid,
      first,
      pending: second,
      calls: handoffCalls,
      inputs,
    };
  }
  async function commands() {
    const source = read(import.meta.dirname + "/common.mjs");
    write(repo + "/sample.mjs", source);
    const start = { ephemeral: true, cwd: repo, grants: ["sample"] };
    assert((await call("start", { ephemeral: true, cwd: repo })).isError);
    await cmd("host", "grant", "save", "sample", repo, "--access", "read-only");
    assert((await call("start", { ...start, cwd: home })).isError);
    let current = await call("start", start);
    let key = { instance_id: current.instance_id };
    const uri = `alan://${current.instance_id}/agent/root/namespace`;
    assert((await send("resources/list")).resources.some((r) => r.uri === uri));
    assert((await send("resources/read", { uri })).contents[0].text.includes("/mnt/grants/sample ro"));
    assert((await call("inspect", { ...key, path: "/mnt/grants/sample/sample.mjs" })).isError);
    const submit = async (prompt) =>
      (await call("submit", { ...key, intent: "command", prompt })).submission_id;
    async function action(sid) {
      let v = await call("wait", { ...key, timeout_ms: 10000 });
      if (process.platform !== "darwin" && v.status === "yield") {
        // Non-Seatbelt OS backends safely degrade opaque bash commands to human confirmation.
        // Delegated MCP sessions cannot self-approve tool escalations; approve via Host `ns`.
        assert.equal(v.pending_yields?.length, 1, JSON.stringify(v));
        const [req] = v.pending_yields;
        assert.equal(req.kind, "tool_escalation_confirmation", JSON.stringify(v));
        assert(Array.isArray(req.options) && req.options.includes("approve"), JSON.stringify(v));
        const selfApprove = await call("respond_yield", {
          ...key,
          request_id: req.request_id,
          response: "approve",
        });
        assert.equal(selfApprove.isError, true, JSON.stringify(selfApprove));
        assert.equal(selfApprove.error_code, "PERMISSION_DENIED", JSON.stringify(selfApprove));
        await cmd("ns", "--runtime-dir", current.runtime_dir, "respond", req.request_id, "approve");
        v = await call("wait", { ...key, timeout_ms: 10000 });
      }
      assert.equal(v.submission_id, sid, JSON.stringify(v));
      assert(
        v.actions.filter((a) => a.name === "bash").every((a) => a.call_id === sid),
        JSON.stringify(v),
      );
      const a = v.actions.find((a) => a.call_id === sid);
      assert(a, JSON.stringify(v));
      assert.equal(v.isError, a.status !== "completed", JSON.stringify(v));
      return a;
    }
    const refused = await action(await submit("printf denied > blocked"));
    assert(refused.status === "failed" && refused.exit_code === null && !fs.existsSync(repo + "/blocked"));
    assert((await call("stop", key)).stopped);
    await cmd("host", "grant", "revoke", "sample");
    assert((await call("start", start)).isError);
    await cmd("host", "grant", "save", "sample", repo, "--access", "read-write");
    current = await call("start", start);
    key = { instance_id: current.instance_id };
    const ok = await action(await submit("head -n 5 sample.mjs"));
    assert(ok.exit_code === 0 && !ok.presentation_truncated);
    const raw = await call("inspect", { ...key, path: ok.action_path + "/output" });
    assert.equal(JSON.parse(raw.content).stdout, source.split("\n").slice(0, 5).join("\n") + "\n");
    assert((await call("stop", key)).stopped);
    current = await call("start", start);
    key = { instance_id: current.instance_id };
    const id1 = await submit("printf '%020000d' 7; exit 7"),
      id2 = await submit("printf done");
    const failed = await action(id1);
    assert.equal((await action(id2)).exit_code, 0);
    assert(
      failed.exit_code === 7 &&
        failed.status === "failed" &&
        failed.preview_truncated &&
        failed.presentation_truncated,
    );
    const p = failed.action_path;
    assert.equal(
      JSON.parse((await call("inspect", { ...key, path: p + "/result" })).content).call_id,
      failed.call_id,
    );
    const first = await call("inspect", { ...key, path: p + "/output", max_bytes: 60 });
    assert(first.truncated && first.next_offset === 60);
    const rest = await call("inspect", { ...key, path: p + "/output", offset: first.next_offset }),
      output = JSON.parse(first.content + rest.content);
    assert(output.exit_code === 7 && output.stdout === "7".padStart(20000, "0"));
    assert((await call("stop", key)).stopped);
    await cmd("host", "grant", "revoke", "sample");
    assert((await call("start", start)).isError);
    result.commands = { refused, source_match: true, reused: true, revoked: true, failed };
  }
  try {
    const init = await send("initialize", {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: { name: "alan_audit", version: "1" },
    });
    await send("notifications/initialized", {}, true);
    const { tools } = await send("tools/list");
    report.mcp_protocol = init.protocolVersion;
    report.tool_inputs = Object.fromEntries(
      tools.map((t) => [t.name, Object.keys(t.inputSchema.properties).sort()]),
    );
    const owner = await call("start", { ephemeral: true });
    assert(!owner.isError, "owner start");
    const key = { instance_id: owner.instance_id },
      peer = await call("start", { attach_runtime_dir: owner.runtime_dir });
    result.same_boot_and_pid = ["boot_id", "root_pid"].every((k) => peer[k] === owner[k]);
    await call("stop", { instance_id: peer.instance_id });
    result.proc_after_detach = (await call("inspect", { ...key, path: "/proc" })).kind;
    result.submit_accepted = !!(await call("submit", { ...key, prompt: "reply OK" })).submission_id;
    result.wait = await wait(key);
    if (port) {
      result.metrics_readable = !!(await call("inspect", { ...key, path: "/mnt/metrics/summary.json" }))
        .content;
      const a = await call("submit", { ...key, prompt: "QUESTION_ONE" }),
        b = await call("submit", { ...key, prompt: "QUESTION_TWO" });
      result.distinct_ids = a.submission_id !== b.submission_id;
      const selector = args["per-turn"] ? { until: "turn_finished" } : {};
      if (selector.until) result.pair_until = selector.until;
      if (args.verify) {
        result.short_wait = await wait(key, 1);
        assert.equal(result.short_wait.status, "timeout");
      }
      result.pair = [await wait(key, 10000, selector), await wait(key, 4000, selector)];
      result.separate_answers = equal(
        result.pair.map((r) => r.answer),
        ["ANSWER_ONE", "ANSWER_TWO"],
      );
      if (args.verify) {
        assert(result.distinct_ids && result.separate_answers);
        assert.deepEqual(
          result.pair.map((r) => r.submission_id),
          [a.submission_id, b.submission_id],
        );
        assert.deepEqual(answers, ["ANSWER_ONE", "ANSWER_TWO"]);
        await handoff();
      }
    }
    result.stop = (await call("stop", key)).stopped;
    if (args.verify && !port) await commands();
  } finally {
    await stop(proc, 10);
  }
  result.mcp_exit = proc.exitCode;
  return result;
}
const tmp = process.platform === "darwin" ? "/private/tmp" : "/tmp";
await scoped(async (defer) => {
  report.no_profile = await check(temp(defer, "audit", tmp));
});
await scoped(async (defer) => {
  report.mock = await check(temp(defer, "audit", tmp), await listen(defer, fixture));
});
console.log(JSON.stringify(report, null, 2));
