// Usage and pinned tokenizer revision: tokenizer/README.md.
import fs from "node:fs";
import assert from "node:assert/strict";
import { ROOT, hashFile, read, json, save, scoped, temp, run, lines } from "./common.mjs";
export function stats(estimates, counts) {
  assert(
    estimates.length === counts.length && counts.length && counts.every((k) => Number.isInteger(k) && k > 0),
  );
  const errors = estimates.map((n, i) => (n - counts[i]) / counts[i]),
    absolute = errors.map(Math.abs).sort((a, b) => a - b);
  return {
    samples: errors.length,
    mape: absolute.reduce((n, e) => n + e, 0) / absolute.length,
    p95_absolute: absolute[Math.ceil(0.95 * errors.length) - 1],
    underestimates: errors.filter((e) => e < 0).length,
    worst_signed: Math.min(...errors),
  };
}
export function corpus() {
  const root = ROOT + "/openspec",
    texts = new Set();
  for (const f of fs
    .readdirSync(root, { recursive: true })
    .filter((f) => f.endsWith(".md"))
    .sort()) {
    for (const p of read(root + "/" + f).split(/\n\s*\n/))
      if ((p.match(/[一-鿿]/g) ?? []).length > Math.max(20, Array.from(p).length * 0.3)) texts.add(p);
  }
  return [...texts];
}
export function report(results, counts, n) {
  assert.equal(results.length, counts.deepseek.length, "unmatched corpus results");
  const all = results.map(([a, b], i) => [a, b, counts.deepseek[i]]),
    base = all.slice(0, n),
    report = {};
  for (const [key, rows] of [
    ["all", base],
    ["adjusted", base.filter(([a, b]) => a !== b)],
  ]) {
    const col = (i) => rows.map((r) => r[i]);
    report[key] = { original: stats(col(0), col(2)), deepseek_soft: stats(col(1), col(2)) };
  }
  for (const enc of ["o200k_base", "cl100k_base"])
    report[enc] = stats(
      base.map((r) => r[0]),
      counts[enc],
    );
  report.extra_original_soft_actual = all.slice(n);
  return report;
}
if (import.meta.main) {
  const [path, ...extra] = process.argv.slice(2);
  assert(
    path && hashFile(path) === "c90dfa01249db1be4245780a052ede752e1361c612ac6d08e2bdada7d599476b",
    "unexpected DeepSeek tokenizer revision",
  );
  const { counts } = await import("./tokenizer/encoders.mjs");
  const texts = corpus(),
    n = texts.length;
  texts.push(...extra.map((p) => read(p).trim()));
  const values = counts(json(path), texts, n);
  await scoped((defer) => {
    const file = temp(defer) + "/corpus.json";
    save(file, texts);
    const output = run(
      process.execPath,
      [
        "scripts/build_artifacts.mjs",
        "run",
        "--",
        "cargo",
        "test",
        "--locked",
        "-p",
        "alan-agent-engine",
        "--lib",
        "chinese_token_corpus",
        "--",
        "--ignored",
        "--nocapture",
      ],
      { cwd: ROOT, env: { ...process.env, ALAN_TOKEN_CORPUS: file } },
    );
    const results = lines(output)
      .filter((s) => s.startsWith("ESTIMATE "))
      .map((s) => s.split(/\s+/).slice(1).map(Number));
    assert(results.every((r) => r.length === 2 && r.every(Number.isSafeInteger)));
    console.log(JSON.stringify(report(results, values, n), null, 2));
  });
}
