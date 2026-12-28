// Native input collection. Only an explicit fixture receives the corpus, never a shell.
import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import {
  ROOT,
  cli,
  sha,
  hashFile,
  run,
  read,
  write,
  json,
  save,
  mkdir,
  sleep,
  now,
  bounded,
} from "./common.mjs";
import { PLAN } from "./score_routing_shadow.mjs";
const examples = ROOT + "/crates/alan/examples/";
export const hashes = () => ({
  fixture_source_sha256: hashFile(examples + "shadow_client_fixture.rs"),
  generation_native_sha256: hashFile(examples + "routing_generation/native.rs"),
  generation_operation_sha256: hashFile(examples + "routing_generation/operation.rs"),
});
export function validate(data, t, surface, baseline) {
  for (const [k, v] of Object.entries(hashes()))
    assert.equal(data[k], v, "executable built from different fixture source");
  const pending = t.pending_response ?? false;
  if (data.unsupported) {
    assert(
      pending &&
        surface === "redirected" &&
        data.client_error === "needs interactive input" &&
        data.request.kind === "structured_input" &&
        data.request.status === "pending",
      "invalid unsupported response evidence",
    );
    return data;
  }
  const body = /^[!:]/.test(t.input) ? t.input.slice(1) : t.input;
  if (baseline === "prefix") {
    const r = data.prefix_record,
      intent = t.input.startsWith("!") ? "command" : t.input.startsWith(":") ? "force_agent" : "agent";
    assert(
      r.body === body &&
        r.intent === intent &&
        data.completion.submission_ids.includes(r.submission_id) &&
        data.observation === null,
    );
    return data;
  }
  const {
    observation: { identity, outcome },
    completion,
  } = data;
  assert.notEqual(outcome.state, "started", "evaluation did not settle");
  let id = identity.submission_id;
  if (pending) {
    const r = data.response_request;
    assert(
      id === "response:" + r.request_id &&
        ["answered", "closed"].includes(r.status.trim()) &&
        outcome.state === "bypassed" &&
        outcome.reason === "request_response" &&
        outcome.evaluator_calls === 0,
    );
    assert.deepEqual(JSON.parse(r.body), { response: t.input });
    id = r.prelude_submission_id;
  }
  assert(completion?.type === "input_completed" && completion.submission_ids.includes(id));
  assert.equal(
    identity.input_sha256,
    sha(pending ? JSON.stringify([{ type: "structured", data: { response: t.input } }]) : body),
  );
  assert.equal(identity.surface, surface);
  return data;
}
export async function collect(binary, t, surface, report, baseline = "typed", timeout = 60) {
  const redirected = surface === "redirected",
    pending = t.pending_response ?? false,
    initial = pending ? ":Prepare qualification response" : t.input;
  const args = [surface, report];
  if (baseline !== "typed") args.push("--" + baseline);
  if (pending) args.push("--pending");
  const file = (ext) => report.replace(/\.json$/, "." + ext),
    fd = fs.openSync(file("terminal"), "w", 0o600);
  let child;
  if (redirected) child = spawn(binary, args, { stdio: ["pipe", fd, fd] });
  else {
    // BSD and util-linux script both allocate a real PTY. The static launcher
    // only sets terminal size and passes argv. Inputs are pasted after TUI init.
    const entry = 'stty rows 32 cols 100; exec "$@"';
    const env = { ...process.env, TERM: "xterm-256color" };
    const command =
      process.platform === "darwin"
        ? ["-q", "/dev/null", "/bin/sh", "-c", entry, "fixture", binary, ...args]
        : [
            "-q",
            "-e",
            "-c",
            'stty rows 32 cols 100; exec "$FIXTURE" "$SURFACE" "$REPORT"' +
              (baseline !== "typed" ? ' "$BASELINE"' : "") +
              (pending ? " --pending" : ""),
            "/dev/null",
          ];
    // Node provides sockets for stdio. BSD script requires a pipe or TTY on stdin.
    const [program, ...argv] =
      process.platform === "darwin"
        ? ["/bin/bash", "-c", 'exec /usr/bin/script "$@" < <(cat)', "script", ...command]
        : ["/usr/bin/script", ...command];
    child = spawn(program, argv, {
      detached: true,
      env: { ...env, FIXTURE: binary, SURFACE: surface, REPORT: report, BASELINE: "--" + baseline },
    });
  }
  let transcript = "",
    started,
    elapsed,
    queries = 0,
    responded = false,
    exited = false;
  const closed = once(child, "close");
  child.once("exit", () => (exited = true));
  child.stdin.on("error", (e) => {
    if (e.code !== "EPIPE") throw e;
  });
  const paste = (s) => child.stdin.write("\x1b[200~" + s + "\x1b[201~\r");
  if (!redirected) {
    child.stdout.on("data", (chunk) => {
      fs.writeSync(fd, chunk);
      transcript += chunk.toString();
    });
    child.stderr.on("data", (chunk) => fs.writeSync(fd, chunk));
  }
  try {
    const end = now() + timeout;
    while (now() < end && !exited) {
      if (!redirected) {
        const count = transcript.split("\x1b[6n").length - 1;
        if (count > queries) {
          child.stdin.write("\x1b[1;1R".repeat(count - queries));
          queries = count;
        }
      }
      if (
        started === undefined &&
        (redirected ? fs.existsSync(file("ready")) : transcript.includes("\x1b[?25h"))
      ) {
        started = now();
        if (redirected) child.stdin.end(initial);
        else paste(initial);
      }
      if (
        !redirected &&
        pending &&
        started !== undefined &&
        !responded &&
        fs.existsSync(file("pending.json")) &&
        transcript.includes("QUALIFICATION_RESPONSE")
      ) {
        started = now();
        paste(t.input);
        responded = true;
      }
      if (fs.existsSync(report) && elapsed === undefined && started !== undefined) {
        elapsed = (now() - started) * 1000;
        if (redirected) write(file("timing-ack"), "recorded");
        else child.stdin.write("\x04");
      }
      await sleep(redirected ? 0.01 : 0.02);
    }
    assert(exited, "native client did not settle");
    assert.equal(child.exitCode, 0, "fixture failed; inspect terminal artifact");
  } finally {
    if (!exited && child.pid) {
      if (redirected) child.kill("SIGKILL");
      else
        try {
          process.kill(-child.pid, "SIGKILL");
        } catch (e) {
          if (e.code !== "ESRCH") throw e;
        }
    }
    try {
      await bounded(closed, 5);
    } finally {
      fs.closeSync(fd);
    }
  }
  assert(elapsed !== undefined, "missing native admission timing");
  save(file("timing.json"), {
    version: 1,
    elapsed_ms: elapsed,
    clock: "performance.now",
    scope: "original input write/EOF through correlated Machine completion report",
    includes:
      "client parsing, admission, Machine transition, durability, fixed mock completion and observer polling",
    excludes: "Host boot, TUI initialization, process exit; not model component latency",
    baseline,
    pending_response: pending,
  });
  return validate(json(report), t, surface, baseline);
}
export async function matrix(a, drive = collect) {
  const baseline = a.baseline ?? "typed";
  assert(["typed", "generation", "prefix"].includes(baseline) && a.binary && a.output);
  if (baseline === "typed") assert(process.env.TYPESAFE_API_KEY, "TYPESAFE_API_KEY required");
  const c = read(PLAN + "/shadow-corpus.v1.json"),
    b = read(PLAN + "/shadow-budgets.v1.json"),
    budget = JSON.parse(b);
  const cases = JSON.parse(c).cases.filter((t) =>
    a.case ? t.id === a.case : t.pending_response === !!a.pending,
  );
  assert(cases.length);
  assert(
    baseline !== "prefix" || !cases.some((t) => t.pending_response),
    "no pending path for prefix baseline",
  );
  fs.mkdirSync(path.dirname(a.output), { recursive: true });
  mkdir(a.output);
  const manifest = {
    version: 1,
    kind: "native_client_shadow_matrix",
    baseline,
    corpus_sha256: sha(c),
    budgets_sha256: sha(b),
    binary_sha256: hashFile(a.binary),
    runtime_build_source_verified: false,
    checkout_commit_at_collection: run("git", ["rev-parse", "HEAD"], { cwd: ROOT }).trim(),
    checkout_diff_sha256_at_collection: sha(run("git", ["diff", "HEAD"], { cwd: ROOT, encoding: null })),
    collector_sha256: hashFile(import.meta.filename),
    fixture_source_sha256: hashes().fixture_source_sha256,
    pending_response: "redirected client lacks response admission; unsupported attempts retained",
    records: [],
  };
  const meta = a.output + "/manifest.json";
  for (let repeat = 0; repeat < (a.case ? 1 : budget.min_repeats); repeat++)
    for (const t of cases)
      for (const surface of budget.surfaces) {
        const artifact = `${t.id}-${surface}-${repeat}.json`;
        assert.equal(path.basename(artifact), artifact);
        const row = {
          case_id: t.id,
          surface,
          repeat,
          original_input_sha256: sha(t.input),
          artifact,
          collection_state: "attempted",
        };
        manifest.records.push(row);
        save(meta, manifest);
        try {
          const data = await drive(path.resolve(a.binary), t, surface, a.output + "/" + artifact, baseline);
          row.collection_state = data.unsupported ? "unsupported" : "collected";
          row.outcome = data.unsupported
            ? { state: "unavailable" }
            : baseline === "prefix"
              ? { state: "prefix", route: data.prefix_record.intent === "command" ? "command" : "agent" }
              : data.observation.outcome;
        } catch (e) {
          row.collection_state = "failed";
          row.error_type = e.name;
          throw e;
        } finally {
          save(meta, manifest);
        }
        console.log("collected", artifact);
      }
}
if (import.meta.main) await matrix(cli(["binary", "output", "case", "baseline"], ["pending"], 0));
