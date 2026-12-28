import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { scoped, temp, sha, hashFile, read, write, mkdir, run } from "./common.mjs";
import { prepare, validateSlots, changedFiles, inventory, fixture } from "./repeated_development_fixtures.mjs";
test("complete matrix and protected verifiers", () =>
  scoped((defer) => {
    const output = temp(defer) + "/prepared",
      m = prepare(output);
    assert.equal(m.slots.length, 30);
    assert(!m.qualified_completions && !m.runtime_readiness_frozen);
    for (const r of m.slots) {
      assert(!r.verifier.startsWith(r.project + "/") && !r.checker_scratch.startsWith(r.project + "/"));
      assert.deepEqual(inventory(r.project), r.baseline);
      assert.equal(hashFile(r.verifier), r.verifier_sha256);
      assert.deepEqual(inventory(path.dirname(r.verifier)), r.protected_baseline);
      assert.deepEqual(Object.keys(r.protected_baseline), ["verify.rs"]);
      assert.deepEqual(inventory(r.checker_scratch), r.checker_baseline);
      assert.deepEqual(Object.keys(r.checker_baseline), ["Cargo.lock", "Cargo.toml"]);
      const meta = JSON.parse(
        run("cargo", ["metadata", "--format-version=1", "--no-deps", "--locked", "--offline"], {
          cwd: r.checker_scratch,
        }),
      ).packages[0];
      assert.equal(meta.targets[0].src_path, r.verifier);
      assert.equal(meta.dependencies[0].path, r.project);
      assert.equal(sha(r.prompt), r.prompt_sha256);
      assert.equal(r.first_outcome, "NOT_RUN");
      if (r.family === 5 && r.repeat === 3)
        assert(
          r.initial_git_diff.initial_diff_bytes > 100000 && r.initial_git_diff.baseline_commit.length === 40,
        );
    }
    const before = read(output + "/manifest.json");
    assert.throws(() => prepare(output), /EEXIST/);
    assert.equal(read(output + "/manifest.json"), before);
  }));
test("matrix slot identity", () => {
  const rows = [];
  for (const host of ["macos", "linux"])
    for (let f = 1; f <= 5; f++) for (let r = 1; r <= 3; r++) rows.push({ slot: `${host}-f${f}-r${r}` });
  validateSlots(rows);
  for (const invalid of [rows.slice(1), rows.concat(rows[0]), rows.slice(1).concat({ slot: "other" })])
    assert.throws(() => validateSlots(invalid), /matrix slots/);
});
test("scope covers additions deletions and immutable files", () => {
  assert.deepEqual(
    changedFiles(
      { "src/lib.rs": "a", "tests/contract.rs": "b", "README.md": "c" },
      { "src/lib.rs": "fixed", "tests/contract.rs": "weakened", "extra.rs": "d" },
    ),
    ["README.md", "extra.rs", "src/lib.rs", "tests/contract.rs"],
  );
});
test("inventory rejects links", () =>
  scoped((defer) => {
    const d = temp(defer),
      root = d + "/project",
      link = root + "/link";
    mkdir(root);
    write(d + "/outside", "sample");
    for (const p of [d, d + "/outside"]) {
      fs.symlinkSync(p, link);
      assert.throws(() => inventory(root), /symlink/);
      fs.unlinkSync(link);
    }
  }));
test("lifecycle and long output need extra evidence", () => {
  for (let r = 1; r <= 3; r++) {
    const [f, a, , follow] = fixture(4, r, "slot");
    assert(
      f["tests/lifecycle.rs"].includes("Duration::from_secs(40)") &&
        !a.includes("effects/late.txt") &&
        follow.length === 2,
    );
    const [g, b, , , v] = fixture(5, r, "slot"),
      value = String(42000 + r * 137);
    assert.deepEqual(b, ["src/lib.rs"]);
    assert(v.includes(value));
    if (r < 3) assert(g["tests/output.rs"].includes("line == 2807"));
    else assert.equal(g["data/long.txt"].split("\n")[2806], "QVALUE=" + value);
  }
});
test("each seeded failure fails before its correction passes protected Rust checks", () =>
  scoped((defer) => {
    for (const row of prepare(temp(defer) + "/prepared").slots.filter((r) => r.platform === "macos")) {
      const { project: root, verifier, family: f, repeat: r } = row,
        d = path.dirname(verifier),
        lib = d + "/libqualification.rlib",
        bin = d + "/verify";
      const execute = (cmd, ...args) => spawnSync(cmd, args, { cwd: root, encoding: "utf8", timeout: 30000 });
      const compile = () =>
        execute(
          "rustc",
          "--edition=2024",
          "--crate-name",
          "qualification",
          "--crate-type",
          "rlib",
          "src/lib.rs",
          "-o",
          lib,
        );
      function verify(...args) {
        const result = execute(
          "rustc",
          "--edition=2024",
          ...args,
          "--extern",
          "qualification=" + lib,
          "-o",
          bin,
        );
        return result.status === 0 ? execute(bin) : result;
      }
      const initial = compile();
      if (f === 3) assert(initial.status !== 0 && initial.stderr.includes("error"));
      else {
        assert.equal(initial.status, 0, initial.stderr);
        assert.notEqual(verify("--test", verifier).status, 0);
      }
      let fixed;
      if (f === 1 || f === 4)
        fixed = `pub fn compute(x: i32, y: i32) -> i32 { ${["x + y", "(x - y).abs()", "x.clamp(-5, 5)"][f === 4 ? 0 : r - 1]} }\n`;
      if (f === 2) {
        fixed = `pub fn calculate_${r}(value: i32, adjustment: i32) -> i32 { ${["value + adjustment", "value * adjustment", "value.min(adjustment)"][r - 1]} }\n`;
        for (const [name, args] of [
          ["src/main.rs", "17, 3"],
          ["src/bin/report.rs", "-5, 4"],
        ])
          write(root + "/" + name, `fn main() { println!("{}", qualification::calculate_${r}(${args})); }\n`);
      }
      if (f === 3) {
        const src = read(root + "/src/lib.rs");
        fixed = [
          "use std::collections::BTreeSet;\n" + src,
          src.replaceAll("operation", "operations"),
          src.replace("value.parse::<i32>()", "value.parse::<i32>().unwrap_or(0)"),
        ][r - 1];
      }
      if (f === 5) fixed = `pub fn observed() -> i32 { ${42000 + r * 137} }\n`;
      write(root + "/src/lib.rs", fixed);
      const result = compile();
      assert.equal(result.status, 0, result.stderr);
      const verified = verify("--test", verifier);
      assert.equal(verified.status, 0, verified.stderr + verified.stdout);
      assert.deepEqual(
        changedFiles(row.baseline, inventory(root)),
        f === 2 ? row.allowed_changes.toSorted() : ["src/lib.rs"],
      );
      if (f === 2)
        for (const [i, name] of ["src/main.rs", "src/bin/report.rs"].entries()) {
          const res = verify(name);
          assert.equal(res.status, 0, res.stderr);
          assert.equal(
            Number(res.stdout.trim()),
            [
              [20, -1],
              [51, -20],
              [3, -5],
            ][r - 1][i],
          );
        }
    }
  }));
