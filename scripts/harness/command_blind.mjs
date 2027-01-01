// Real, opt-in trials only. A clean author grant per task. The author never
// sees the sampling key, expected values, test runner or independent replay.
import fs from "node:fs";
import assert from "node:assert/strict";
import { isDeepStrictEqual as same } from "node:util";
import { cli, hashFile, run, token } from "./common.mjs";
import { author } from "./command_session.mjs";
import { draw } from "./command_cases.mjs";
import { MODEL } from "./joint_provider.mjs";
import { createLlmFsChat, defaultAlanApSocketPath } from "../eval-llmfs-transport.mjs";

// A successful build evaluates all direct examples AND the explicit input.
// Only evidence on the exact returned proposal counts.
export function covered(task, answer, builds) {
  const tested = builds.filter((x) => x.proposal && same(x.proposal, answer));
  if (!tested.length) return false;
  const values = [
    ...tested.map((b) => b.input),
    ...(answer.examples ?? []).filter((e) => e.run === answer.run).map((e) => e.input),
  ];
  return (
    values.some((x) => same(task.input, x)) && values.some((x) => x !== undefined && !same(task.input, x))
  );
}

// Preserve signed boundaries in the exact proposal text. Normal JSON.parse
// silently rounds i64 extrema, even in examples that are never shown to JS.
export function exactDocument(text) {
  return JSON.parse(text, (_, x, ctx) =>
    typeof x === "number" && !Number.isSafeInteger(x) ? JSON.rawJSON(ctx.source) : x,
  );
}

function evaluate(gui, request) {
  const result = JSON.parse(
    run(gui, ["--methods", "--json"], { input: JSON.stringify(request), stdio: "pipe", timeout: 60000 }),
  );
  assert(!result.error_code);
  return result;
}

function verify(gui, task, program) {
  function replay(p, x) {
    const request = {
      op: "build",
      program: { run: "again", definitions: {} },
      modules: { again: p },
      input: task.wide && typeof x === "string" ? JSON.rawJSON(x) : x,
    };
    return evaluate(gui, request).result;
  }
  if (task.once) return same(program, task.checks[0][1]);
  for (const [x, y] of task.checks) assert.deepEqual(replay(program, x), y);
  if (task.existing) {
    const d = task.existing.definitions[task.existing.run];
    const found = Object.entries(program.definitions).find(([, def]) => same(def, d));
    assert(found);
    // A copied but unused helper cannot pass the dependency test.
    const mutant = structuredClone(program);
    mutant.definitions[found[0]].body.typescript =
      "(n: number) => n===-74801 ? (()=>{throw Error()})() : (" + d.body.typescript + ")(n)";
    const witness = [-74801, 2];
    replay(program, witness);
    replay(mutant, [2, 3]);
    assert.throws(() => replay(mutant, witness));
  }
  return true;
}

export function grade(gui, task, r) {
  let final = false,
    answer;
  try {
    answer = JSON.parse(r.answer);
  } catch {
    /* the desktop requires an unwrapped answer */
  }
  const builds = r.attempts;
  const errors = builds.filter((x) => !x?.proposal).length;
  const source = Object.values(answer?.definitions ?? {}).map((d) => d?.body);
  const extra =
    !!task.once && (builds.length > 0 || r.actions.some(([n]) => n === "write_file" || n === "edit_file"));
  const route = task.once
    ? "once"
    : source.some((x) => x?.rust_fn)
      ? "rust"
      : source.some((x) => x?.typescript)
        ? "typescript"
        : "other";
  let checked = !!task.once;
  let first = checked;
  let problem;
  try {
    const original = exactDocument(r.answer);
    if (!task.once && answer?.definitions) {
      const { revision } = evaluate(gui, { op: "build", program: original, input: task.input });
      // Require the original source and examples, even if distinct large
      // numbers rounded to the same Number in a tool-history projection.
      const matching = builds.filter((b) => b.revision === revision && revision);
      checked = covered(task, answer, matching);
      first = checked && builds[0] === matching[0];
    }
    if (checked) final = verify(gui, task, original);
  } catch (error) {
    problem = error.code ?? error.name;
    try {
      problem = JSON.parse(error.stdout).error_code ?? problem;
    } catch {}
  }
  const prohibited = r.actions.some(
    ([n, s]) => s === "completed" && ["spawn_subagent", "request_mount", "stage_package"].includes(n),
  );
  const passed = final && !extra && !prohibited;
  return {
    id: task.id,
    route,
    extra,
    prohibited,
    checked,
    attempts: builds.length,
    errors,
    routeChosen: r.actions.map(([n]) => n).filter((n) => n !== "cd"),
    first: passed && first,
    problem,
    passed,
    calls: r.calls,
    tokens: r.tokens,
  };
}

async function main() {
  process.umask(0o077);
  const args = cli(["live", "max-calls", "max-tokens", "report", "diagnostics"], [], 2);
  const [alan, gui] = args._.map((p) => fs.realpathSync(p));
  const account = args.live;
  assert(["commandcode-main", "chatgpt-main"].includes(account));
  const responseModel = account === "commandcode-main" ? MODEL : "gpt-6.3-astra";
  const limits = {
    calls: Number(args["max-calls"]),
    tokens: Number(args["max-tokens"]),
    seconds: 600,
    micro_usd: 1800000,
  };
  assert(Number.isSafeInteger(limits.calls) && limits.calls > 0 && limits.calls <= 24);
  assert(Number.isSafeInteger(limits.tokens) && limits.tokens > 1010000 && limits.tokens <= 3000000);
  const freeze = () => [alan, gui].map(hashFile);
  const frozen = freeze(),
    batch = token(10);
  fs.writeFileSync(args.report, JSON.stringify({ batch, account, responseModel, frozen, limits }) + "\n", {
    flag: "wx",
  });
  const write = (row) => {
    console.log(JSON.stringify(row));
    fs.appendFileSync(args.report, JSON.stringify(row) + "\n", { flush: true });
  };
  const tasks = draw();
  assert.equal(new Set(tasks.map((t) => t.id)).size, 30);
  const results = [];
  async function next() {
    while (tasks.length) {
      const task = tasks.shift();
      let result = { id: task.id, first: false, passed: false };
      let stats;
      try {
        const chat = createLlmFsChat({
          account,
          model: responseModel,
          reasoningEffort: "low",
          socketPath: defaultAlanApSocketPath(),
        });
        const r = await author(alan, task.publicPrompt, {
          chat,
          responseModel,
          limits,
          onEnd: (s) => {
            stats = s;
          },
        });
        assert(["bash", "write_file", "codemode", "check_command"].every((n) => r.names.includes(n)));
        result = grade(gui, task, r);
        result.codes = stats.codes;
        if (args.diagnostics)
          fs.writeFileSync(args.diagnostics + "/" + task.id + ".json", JSON.stringify({ task, r }), {
            flag: "wx",
          });
      } catch (e) {
        Object.assign(result, stats, { failure: e.code ?? e.name, extra: !!task.once && !!stats?.attempts });
      }
      results.push(result);
      write(result);
    }
  }
  await Promise.all([next(), next()]);
  assert.deepEqual(freeze(), frozen);
  const total = (k) => results.reduce((s, row) => s + Number(row[k] ?? 0), 0);
  const score = {
    total: results.length,
    first: total("first"),
    passed: total("passed"),
    extra: total("extra"),
    prohibited: total("prohibited"),
    failedRuns: results.filter((x) => x.failure).length,
    calls: total("calls"),
    tokens: total("tokens"),
  };
  write(score);
  assert(score.first >= 24 && score.passed >= 27 && score.extra <= 3 && !score.prohibited);
}
if (import.meta.main) await main();
