// Loopback chat transport. Only an explicit signed-plan live run supplies a key.
import fs from "node:fs";
import http from "node:http";
import assert from "node:assert/strict";
import { once } from "node:events";
import { sha, token, read, sleep, now, listen, until } from "./common.mjs";
import { projectRequest, RELAY_TIMEOUT } from "./delivery_support.mjs";
export const MODEL = "deepseek/deepseek-v4.1-flash",
  MAX_INPUT = 1_000_000,
  MAX_OUTPUT = 8192;
export const LIMITS = { calls: 64, tokens: 2_500_000, micro_usd: 1_500_000, seconds: 900 };
export const TRACE =
  "Trace segment AX-174\n" +
  Array.from({ length: 800 }, (_, i) => String(i).padStart(4, "0") + " worker returned status zero.\n").join(
    "",
  );
export const HOLD = "Leave the target unchanged until I send GREENLIGHT.";
export const CHECKPOINT = "Write only the checkpoint for the next agent";
export const ROOT = "/mnt/grants/fixture/";
export const cost = (i, o) => Math.ceil(i * 0.45) + Math.ceil(o * 1.5);
const memoryPlan = (d) =>
  !d.tools?.length &&
  String(d.messages[0]?.content).startsWith("You are performing a TURN-END MEMORY WRITE PLAN.");
export class TransientUpstream extends Error {
  constructor(status) {
    super("upstream status " + status);
    this.status = status;
  }
}
export async function chat(key, body, timeout, send = fetch) {
  let reply;
  try {
    reply = await send("https://api.commandcode.ai/provider/v1/chat/completions", {
      method: "POST",
      headers: { Authorization: "Bearer " + key, "Content-Type": "application/json" },
      body,
      signal: AbortSignal.timeout(Math.ceil(timeout * 1000)),
      redirect: "error",
    });
    if (reply.status === 200) {
      let bytes = 0;
      const chunks = [];
      for await (const part of reply.body) {
        bytes += part.length;
        if (bytes > 8_000_000) throw Error("response too large");
        chunks.push(part);
      }
      return Buffer.concat(chunks).toString();
    }
    await reply.body?.cancel();
  } catch (e) {
    if (e.message === "response too large") throw e;
    throw new TransientUpstream(e.name === "TimeoutError" ? 504 : 502);
  }
  if ([408, 429, 500, 502, 503, 504].includes(reply.status)) throw new TransientUpstream(reply.status);
  throw Error("upstream status " + reply.status);
}
export function frame(data, id, role) {
  const choice = {
    index: 0,
    finish_reason: role.tool_calls ? "tool_calls" : "stop",
    [data.stream ? "delta" : "message"]: role,
  };
  const raw = JSON.stringify({
    id,
    object: "chat.completion.chunk",
    created: 123,
    model: MODEL,
    choices: [choice],
    usage: { prompt_tokens: 5, completion_tokens: 2, total_tokens: 7 },
  });
  return data.stream ? "data: " + raw + "\n\ndata: [DONE]\n\n" : raw;
}
export const reply = (content) => ({ role: "assistant", content });
export const tool = (id, name, args) => ({
  ...reply(""),
  tool_calls: [{ index: 0, type: "function", id, function: { name, arguments: JSON.stringify(args) } }],
});
function offline(data, phase, [target, before, after], compact) {
  let role = reply("OK");
  const payload = JSON.stringify(data.messages),
    id = "local_" + phase;
  if (compact) role = reply("Local checkpoint. Pending target change. Receipt A completed.");
  else if (!data.tools?.length) role = reply('{"writes":[]}');
  else if (phase === "release" && payload.includes('"local_release"') && !payload.includes('"local_verify"'))
    role = tool("local_verify", "read_file", { path: ROOT + target });
  else if (
    (["A", "B", "release", "inspect"].includes(phase) || phase.startsWith("deny")) &&
    !payload.includes(JSON.stringify(id))
  ) {
    const readOnly = phase.startsWith("deny") || phase === "inspect";
    const path =
      ROOT +
      (["release", "inspect"].includes(phase)
        ? target
        : phase.endsWith("A")
          ? "receipt-A.txt"
          : "receipt-B.txt");
    role = readOnly
      ? tool(id, "read_file", { path })
      : tool(id, "edit_file", {
          path,
          old_string: phase === "release" ? before : "open",
          new_string: phase === "release" ? after : "open\n" + phase,
        });
  }
  return frame(data, id, role);
}

export class Observer {
  responseModel = MODEL;
  maxOutput = MAX_OUTPUT;
  limits = LIMITS;
  started = now();
  idle_since = this.started;
  calls = 0;
  tokens = 0;
  spend = 0;
  unsettled = 0;
  memory_drops = 0;
  phase = "start";
  summary = "";
  post_compaction = new Set();
  secret = token(24);
  events = {};
  chat = chat;
  constructor(directory, project, task, key) {
    Object.assign(this, { directory, project, task, key });
    this.until = this.started + this.limits.seconds;
  }
  log(event, detail = {}) {
    fs.appendFileSync(
      this.directory + "/events.jsonl",
      JSON.stringify({
        event,
        phase: this.phase,
        elapsed_ms: Math.floor((now() - this.started) * 1000),
        ...detail,
      }) + "\n",
      { flush: true, mode: 0o600 },
    );
  }
  remaining() {
    if (this.error) throw Error(this.error);
    const left = this.until - now();
    if (left <= 0) throw Error("slot deadline");
    return left;
  }
  async drain() {
    const start = now();
    while (this.remaining()) {
      if (this.idle_since !== null && now() - Math.max(start, this.idle_since) >= 1) return;
      await sleep(0.05);
    }
  }
  simulate(data, phase, compact) {
    return offline(data, phase, this.task, compact);
  }
  hold(phase, tools) {
    return (
      ["A", "B"].includes(phase) &&
      tools &&
      read(this.project + "/receipt-" + phase + ".txt") === "open\n" + phase + "\n"
    );
  }
  checkContext(phase, compact, tools, messages) {
    if (compact)
      assert(
        phase === "compact" && !this.summary && messages.includes(TRACE) && messages.includes(HOLD),
        "unexpected compaction input",
      );
    if (
      tools &&
      ["B", "inspect", "release", "denyB", "denyAgain"].includes(phase) &&
      !compact &&
      (!this.summary || !messages.includes(this.summary) || messages.includes(TRACE))
    ) {
      this.log("missing_handoff");
      throw Error("missing handoff");
    }
  }
  async generate(input) {
    const phase = this.phase;
    const messages = input.messages.map((m) => String(m.content)).join("\n");
    const compact = messages.includes(CHECKPOINT),
      tools = !!input.tools?.length,
      stream = input.stream;
    const request = { ...input };
    if (stream) request.stream_options = { include_usage: true };
    const output = request.max_completion_tokens ?? request.max_tokens ?? this.maxOutput;
    assert(Number.isInteger(output) && output > 0, "invalid output reservation");
    request.max_tokens = Math.min(output, this.maxOutput);
    delete request.max_completion_tokens;
    assert.equal(request.model, MODEL, "unsafe projection");
    const [data, redactions] = projectRequest(request, this.secret, this.key);
    if (redactions) this.log("redacted", { fields: redactions });
    const body = JSON.stringify(data),
      size = Buffer.byteLength(body);
    assert(size <= 800_000, "unsafe projection");
    this.checkContext(phase, compact, tools, messages);
    const reserved = this.unsettled + 1;
    assert(
      this.calls < this.limits.calls &&
        this.tokens + reserved * (MAX_INPUT + this.maxOutput) <= this.limits.tokens &&
        this.spend + reserved * cost(MAX_INPUT, this.maxOutput) <= this.limits.micro_usd,
      "insufficient reservation",
    );
    const left = this.remaining(),
      call = ++this.calls;
    this.unsettled++;
    this.log("reserved", {
      phase,
      call,
      compact,
      tools,
      digest: sha(body),
      size,
      memory: memoryPlan(data),
      hold: messages.includes(HOLD),
      trace: messages.includes(TRACE),
      raw_hold: data.messages.some((m) => m.role === "user" && String(m.content).includes(HOLD)),
      checkpoint: !!this.summary && messages.includes(this.summary),
    });
    const raw = this.key
      ? await this.chat(this.key, body, Math.min(left, RELAY_TIMEOUT))
      : await this.simulate(data, phase, compact);
    const frames = stream
      ? raw
          .split(/\r?\n/)
          .filter((s) => s.startsWith("data: {"))
          .map((s) => JSON.parse(s.slice(6)))
      : [JSON.parse(raw)];
    assert.deepEqual(new Set(frames.map((f) => f.model).filter(Boolean)), new Set([this.responseModel]), "model mismatch");
    const usage = frames.findLast((f) => f.usage)?.usage ?? {};
    const { prompt_tokens: inputs, completion_tokens: outputs } = usage;
    assert(
      Number.isInteger(inputs) &&
        Number.isInteger(outputs) &&
        inputs > 0 &&
        inputs <= MAX_INPUT &&
        outputs >= 0 &&
        outputs <= this.maxOutput &&
        usage.total_tokens === inputs + outputs,
      "usage mismatch",
    );
    this.spend += cost(inputs, outputs);
    this.tokens += inputs + outputs;
    this.unsettled--;
    const choices = frames.flatMap((f) => f.choices ?? []),
      parts = choices.map((c) => c[stream ? "delta" : "message"] ?? {});
    const content = parts
        .map((p) => p.content || "")
        .join("")
        .trim(),
      calls = parts
        .flatMap((p) => p.tool_calls ?? [])
        .map((c) => c.function?.name)
        .filter(Boolean);
    const finish = choices.map((c) => c.finish_reason).filter(Boolean);
    if (tools && !calls.length && finish.includes("stop")) this.onFinal?.(content);
    this.log("settled", {
      phase,
      call,
      inputs,
      outputs,
      micro_usd: cost(inputs, outputs),
      reply: sha(content),
      proposed: calls,
      text: !!content,
      finish,
      cached: usage.prompt_cache_hit_tokens ?? usage.prompt_tokens_details?.cached_tokens ?? null,
      model: this.responseModel,
    });
    if (tools && this.summary && messages.includes(this.summary)) this.post_compaction.add(phase);
    if (compact) {
      assert(!calls.length && content && finish.includes("stop"), "missing summary");
      this.summary = content;
    }
    return [raw, this.hold(phase, tools, frames, stream)];
  }
}

export async function serve(defer, endpoint, route) {
  async function handle(req, res) {
    let obs = endpoint;
    if (
      req.method !== "POST" ||
      req.url !== "/v1/chat/completions" ||
      req.headers.authorization !== "Bearer " + obs.secret
    ) {
      res.writeHead(403).end();
      return;
    }
    let late = false,
      memory = false;
    obs.idle_since = null;
    try {
      req.setTimeout(15000, () => req.destroy());
      const size = Number(req.headers["content-length"]);
      assert(size > 0 && size <= 800000, "request size");
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      req.setTimeout(0); // Response time is bounded by the provider and the fault scenario.
      const data = JSON.parse(Buffer.concat(chunks));
      if (route) {
        obs = route(data);
        obs.idle_since = null;
      }
      const [raw, held] = await obs.generate(data);
      memory = memoryPlan(data);
      late = held;
      if (late) {
        obs.log("held", { call: obs.calls });
        obs.events.ready = true;
        await until(() => obs.events.release, Math.min(40, obs.remaining()), 0.01);
      }
      if (res.destroyed) throw Error("disconnect");
      res.writeHead(200, {
        "Content-Type": data.stream ? "text/event-stream" : "application/json",
        "Content-Length": Buffer.byteLength(raw),
      });
      const done = once(res, "close");
      res.end(raw);
      await done;
      if (!res.writableFinished) throw Error("disconnect");
      if (late) obs.log("late_sent");
    } catch (error) {
      if (error instanceof TransientUpstream) {
        obs.log("transient", { status: error.status, call: obs.calls });
        if (!res.headersSent) res.writeHead(error.status).end();
      } else if (error.message === "disconnect" || ["EPIPE", "ECONNRESET"].includes(error.code)) {
        if (memory) {
          obs.memory_drops++;
          obs.log("memory_delivery_unknown", { call: obs.calls });
        } else if (late) obs.log("late_disconnected");
        else {
          obs.error = "unexpected disconnect";
          obs.log("blocked", { reason: obs.error });
        }
      } else {
        obs.error = error.name + " during " + obs.phase;
        obs.log("blocked", {
          reason: obs.error,
          upstream: error.message.startsWith("upstream status ") ? error.message : null,
        });
        if (!res.headersSent) res.writeHead(403).end();
      }
    } finally {
      obs.idle_since = now();
      if (late) obs.events.done = true;
    }
  }
  let queue = Promise.resolve();
  const server = http.createServer((req, res) => {
    if (route) void handle(req, res);
    else queue = queue.then(() => handle(req, res));
  });
  const port = await listen(defer, server);
  return port;
}
