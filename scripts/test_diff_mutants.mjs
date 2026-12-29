import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  discoverCrateRoots,
  isProductionRustPath,
  parseOutcomesDocument,
  evaluateMutantOutcomes,
  runDiffMutants,
} from './diff-mutants.mjs';

const SCRIPT_PATH = path.join(path.dirname(fileURLToPath(import.meta.url)), 'diff-mutants.mjs');
const CLEAN_ENV = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')),
);

function git(root, ...args) {
  return execFileSync(
    'git',
    ['-C', root, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    { env: CLEAN_ENV, encoding: 'utf8' },
  ).trim();
}

function createFixtureRepo(t) {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-diff-mutants-test-'));
  t.after(() => fs.rmSync(scratch, { recursive: true, force: true }));
  const root = path.join(scratch, 'repo');
  const artifacts = path.join(scratch, 'artifacts');
  fs.mkdirSync(path.join(root, 'crates/core/src'), { recursive: true });
  fs.mkdirSync(artifacts, { recursive: true });
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'config', 'user.email', 'test@alan.local');
  git(root, 'config', 'user.name', 'Alan Test');
  fs.writeFileSync(root + '/.gitignore', 'target/\n');
  fs.writeFileSync(path.join(root, 'Cargo.toml'), '[workspace]\nmembers = ["crates/core"]\n');
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a + b }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'base');
  const baseSha = git(root, 'rev-parse', 'HEAD');
  return { root, artifacts, baseSha };
}

function writeMockRunner(dir, name, body) {
  const runnerPath = path.join(dir, name);
  fs.writeFileSync(runnerPath, body, 'utf8');
  return runnerPath;
}

function runCli(args, env = CLEAN_ENV) {
  return spawnSync(process.execPath, [SCRIPT_PATH, ...args], {
    env,
    encoding: 'utf8',
  });
}

test('isProductionRustPath restricts scope to production Rust sources including nested crates', () => {
  for (const ok of [
    'crates/alan/src/main.rs',
    'crates/kernel/src/mountfs/mod.rs',
    'crates/agent-engine/skills/swebench/tooling/src/lib.rs',
    'apps/alan-gui/src/host_runner.rs',
    './crates/ap/src/lib.rs',
  ]) {
    assert.equal(isProductionRustPath(ok), true, `expected production Rust path: ${ok}`);
  }
  for (const skip of [
    'crates/alan/tests/smoke_test.rs',
    'crates/agent-engine/src/policy/tests.rs',
    'crates/agent-engine/src/runtime/memory_promotion/tests/storage.rs',
    'crates/agent-engine/skills/swebench/tooling/src/swebench_lite_tests.rs',
    'crates/tools/src/exploration_tools_tests.rs',
    'crates/alan/src/foo_test.rs',
    'apps/alan-gui/src/desktop/blank_tests.rs',
    'docs/README.md',
    'scripts/diff-mutants.mjs',
    'Cargo.toml',
  ]) {
    assert.equal(isProductionRustPath(skip), false, `expected excluded path: ${skip}`);
  }

  // Explicit workspace member roots exclude non-crate fixture files while keeping nested crates.
  const roots = ['crates/agent-engine', 'crates/agent-engine/skills/swebench/tooling'];
  assert.equal(
    isProductionRustPath('crates/agent-engine/skills/swebench/tooling/src/main.rs', roots),
    true,
  );
  assert.equal(
    isProductionRustPath('crates/agent-engine/skills/repo-coding/evals/fixture/src/lib.rs', roots),
    false,
  );
});

test('nested workspace crate changes are selected and run under root workspace manifest', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'Cargo.toml'),
    '[workspace]\nmembers = [\n  "crates/core",\n  "crates/agent-engine/skills/swebench/tooling",\n]\n',
  );
  fs.mkdirSync(path.join(root, 'crates/agent-engine/skills/swebench/tooling/src'), {
    recursive: true,
  });
  fs.writeFileSync(
    path.join(root, 'crates/agent-engine/skills/swebench/tooling/Cargo.toml'),
    '[package]\nname = "swebench-tooling"\nversion = "0.1.0"\n',
  );
  fs.writeFileSync(
    path.join(root, 'crates/agent-engine/skills/swebench/tooling/src/lib.rs'),
    'pub fn score() -> i32 { 42 }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'add nested workspace crate');

  const discovered = discoverCrateRoots(root);
  assert.ok(
    discovered.workspace_members.includes('crates/agent-engine/skills/swebench/tooling'),
    JSON.stringify(discovered),
  );

  const runner = writeMockRunner(
    artifacts,
    'nested-runner.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 2, caught: 2, missed: 0, timeout: 0, unviable: 0,
}));
`,
  );

  const receipt = runDiffMutants({
    repo: root,
    base: baseSha,
    head: 'HEAD',
    runner,
  });
  assert.equal(receipt.passed, true);
  assert.equal(receipt.status, 'passed');
  assert.deepEqual(receipt.production_rust_files, [
    'crates/agent-engine/skills/swebench/tooling/src/lib.rs',
  ]);
  assert.equal(receipt.manifest_runs.length, 1);
  assert.equal(receipt.manifest_runs[0].manifest_path, 'Cargo.toml');
});

test('docs-only and test-only diff short-circuits with skipped_no_rust_diff without invoking runner', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.mkdirSync(path.join(root, 'docs'), { recursive: true });
  fs.writeFileSync(path.join(root, 'docs/notes.md'), '# docs change\n');
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib_tests.rs'),
    '#[test] fn t() { assert_eq!(1, 1); }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'docs and tests only');

  // Gitignored target/ outputs must not mark the checkout dirty.
  fs.mkdirSync(path.join(root, 'target/debug'), { recursive: true });
  fs.writeFileSync(path.join(root, 'target/debug/stamp'), 'ok');

  const marker = path.join(artifacts, 'runner-invoked.marker');
  const runner = writeMockRunner(
    artifacts,
    'never-called.mjs',
    `import fs from 'node:fs'; fs.writeFileSync(${JSON.stringify(marker)}, 'called'); process.exit(99);\n`,
  );
  const receiptOut = path.join(artifacts, 'receipt.json');

  const res = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    runner,
    '--receipt-out',
    receiptOut,
  ]);

  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.equal(fs.existsSync(marker), false, 'runner must not execute for non-production Rust diff');
  const receipt = JSON.parse(fs.readFileSync(receiptOut, 'utf8'));
  assert.equal(receipt.status, 'skipped_no_rust_diff');
  assert.equal(receipt.passed, true);
  assert.deepEqual(receipt.production_rust_files, []);
  assert.equal(receipt.all_changed_files_count, 2);
});

test('mismatched HEAD and dirty working tree fail closed before invoking runner', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { 2 }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'candidate commit returning 2');
  const candidateSha = git(root, 'rev-parse', 'HEAD');

  const marker = path.join(artifacts, 'should-not-run.marker');
  const runner = writeMockRunner(
    artifacts,
    'trap-runner.mjs',
    `import fs from 'node:fs'; fs.writeFileSync(${JSON.stringify(marker)}, 'ran');\n`,
  );

  // 1. Uncommitted edit in tracked production file must fail closed.
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { 999 }\n',
  );
  const dirtyReceiptOut = path.join(artifacts, 'dirty-receipt.json');
  const dirtyRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    candidateSha,
    '--runner',
    runner,
    '--receipt-out',
    dirtyReceiptOut,
  ]);
  assert.equal(dirtyRes.status, 1);
  assert.equal(fs.existsSync(marker), false, 'runner must not run on dirty checkout');
  const dirtyReceipt = JSON.parse(fs.readFileSync(dirtyReceiptOut, 'utf8'));
  assert.equal(dirtyReceipt.passed, false);
  assert.equal(dirtyReceipt.status, 'failed_dirty_checkout');
  assert.ok(dirtyReceipt.dirty_entries.length >= 1);

  // Restore clean tree, then add an untracked file -> also fails closed.
  git(root, 'checkout', '--', 'crates/core/src/lib.rs');
  fs.writeFileSync(path.join(root, 'crates/core/src/untracked.rs'), 'pub fn x() {}\n');
  const untrackedRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    candidateSha,
    '--runner',
    runner,
  ]);
  assert.equal(untrackedRes.status, 1);
  assert.equal(JSON.parse(untrackedRes.stdout).status, 'failed_dirty_checkout');
  fs.rmSync(path.join(root, 'crates/core/src/untracked.rs'));

  // 2. Checked-out HEAD != requested --head must fail closed even on a clean tree.
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { 3 }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'later commit');
  const mismatchRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    candidateSha,
    '--runner',
    runner,
  ]);
  assert.equal(mismatchRes.status, 1);
  assert.equal(fs.existsSync(marker), false, 'runner must not run on mismatched HEAD');
  const mismatchReceipt = JSON.parse(mismatchRes.stdout);
  assert.equal(mismatchReceipt.passed, false);
  assert.equal(mismatchReceipt.status, 'failed_checkout_mismatch');
  assert.equal(mismatchReceipt.head_sha, candidateSha);
  assert.notEqual(mismatchReceipt.checked_out_head, candidateSha);
});

test('clean production Rust diff filters patch, preserves CARGO_TARGET_DIR, and passes on 0 missed mutants', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a.saturating_add(b) }\n',
  );
  fs.writeFileSync(path.join(root, 'crates/core/src/lib_tests.rs'), '#[test] fn ok() {}\n');
  fs.writeFileSync(path.join(root, 'README.md'), 'readme\n');
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'prod change plus test and readme');

  const captureFile = path.join(artifacts, 'capture.json');
  const warmTargetDir = path.join(artifacts, 'warm-target');
  const runner = writeMockRunner(
    artifacts,
    'pass-runner.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const args = process.argv.slice(2);
const patchPath = args[args.indexOf('--in-diff') + 1];
const outDir = args[args.indexOf('-o') + 1];
const patch = fs.readFileSync(patchPath, 'utf8');
fs.writeFileSync(${JSON.stringify(captureFile)}, JSON.stringify({
  patch,
  cargo_target_dir: process.env.CARGO_TARGET_DIR || null,
}));
const mutantsOut = path.join(outDir, 'mutants.out');
fs.mkdirSync(mutantsOut, { recursive: true });
fs.writeFileSync(path.join(mutantsOut, 'outcomes.json'), JSON.stringify({
  total_mutants: 5,
  caught: 4,
  missed: 0,
  timeout: 0,
  unviable: 1,
}));
`,
  );
  const receiptOut = path.join(artifacts, 'receipt.json');

  const res = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    runner,
    '--target-dir',
    warmTargetDir,
    '--receipt-out',
    receiptOut,
  ]);

  assert.equal(res.status, 0, res.stdout + res.stderr);
  const captured = JSON.parse(fs.readFileSync(captureFile, 'utf8'));
  assert.match(captured.patch, /crates\/core\/src\/lib\.rs/);
  assert.doesNotMatch(captured.patch, /lib_tests\.rs/);
  assert.doesNotMatch(captured.patch, /README\.md/);
  assert.equal(captured.cargo_target_dir, path.resolve(warmTargetDir));

  const receipt = JSON.parse(fs.readFileSync(receiptOut, 'utf8'));
  assert.equal(receipt.status, 'passed');
  assert.equal(receipt.passed, true);
  assert.deepEqual(receipt.production_rust_files, ['crates/core/src/lib.rs']);
  assert.deepEqual(receipt.mutants, {
    total: 5,
    caught: 4,
    missed: 0,
    timeout: 0,
    unviable: 1,
  });
});

test('missed mutant fails closed even if runner exits 0 or 2 and records missed_details', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a + b + 1 }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'missed mutant change');

  for (const exitCode of [2, 0]) {
    const runner = writeMockRunner(
      artifacts,
      `missed-runner-${exitCode}.mjs`,
      `
import fs from 'node:fs';
import path from 'node:path';
const args = process.argv.slice(2);
const outDir = args[args.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  outcomes: [
    { scenario: 'Baseline', summary: 'Success' },
    { scenario: { Mutant: { file: 'crates/core/src/lib.rs', span: { start: { line: 1 } }, function: { function_name: 'add' }, replacement: '0' } }, summary: 'MissedMutant' },
    { scenario: { Mutant: { file: 'crates/core/src/lib.rs', span: { start: { line: 1 } }, function: { function_name: 'add' }, replacement: '1' } }, summary: 'CaughtMutant' },
  ],
}));
process.exit(${exitCode});
`,
    );
    const res = runCli(['--repo', root, '--base', baseSha, '--head', 'HEAD', '--runner', runner]);
    assert.equal(res.status, 1, `exit ${exitCode} must fail closed`);
    const receipt = JSON.parse(res.stdout);
    assert.equal(receipt.passed, false);
    assert.equal(receipt.status, 'failed_missed_mutants');
    assert.equal(receipt.mutants.missed, 1);
    assert.equal(receipt.mutants.caught, 1);
    assert.equal(receipt.missed_details.length, 1);
    assert.equal(receipt.missed_details[0].file, 'crates/core/src/lib.rs');
  }
});

test('timeout allowance honors --max-timeouts on exit 3 and rejects excess or contradictory timeouts', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a * b }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'policy check');

  const oneTimeoutRunner = writeMockRunner(
    artifacts,
    'timeout-runner.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 3, caught: 2, missed: 0, timeout: 1, unviable: 0,
}));
process.exit(3);
`,
  );

  // Default max-timeouts=0 fails closed on exit 3.
  const defaultRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    oneTimeoutRunner,
  ]);
  assert.equal(defaultRes.status, 1);
  assert.equal(JSON.parse(defaultRes.stdout).status, 'failed_timeout_policy');

  // Explicit --max-timeouts 1 accepts exit 3 when outcomes record timeout=1 and missed=0.
  const allowedRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--max-timeouts',
    '1',
    '--runner',
    oneTimeoutRunner,
  ]);
  assert.equal(allowedRes.status, 0, allowedRes.stdout + allowedRes.stderr);
  const allowedReceipt = JSON.parse(allowedRes.stdout);
  assert.equal(allowedReceipt.passed, true);
  assert.equal(allowedReceipt.status, 'passed');
  assert.equal(allowedReceipt.mutants.timeout, 1);

  // Contradictory exit 3 with timeout=0 still fails closed even when --max-timeouts 1.
  const contradictoryRunner = writeMockRunner(
    artifacts,
    'contradictory-timeout.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 2, caught: 2, missed: 0, timeout: 0, unviable: 0,
}));
process.exit(3);
`,
  );
  const contraRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--max-timeouts',
    '1',
    '--runner',
    contradictoryRunner,
  ]);
  assert.equal(contraRes.status, 1);
  assert.equal(JSON.parse(contraRes.stdout).status, 'failed_timeout_policy');

  // Unviable policy violations fail closed.
  const allUnviableRunner = writeMockRunner(
    artifacts,
    'unviable-runner.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 2, caught: 0, missed: 0, timeout: 0, unviable: 2,
}));
`,
  );
  const unviableRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    allUnviableRunner,
  ]);
  assert.equal(unviableRes.status, 1);
  assert.equal(JSON.parse(unviableRes.stdout).status, 'failed_unviable_policy');

  const cappedRunner = writeMockRunner(
    artifacts,
    'capped-unviable.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 4, caught: 2, missed: 0, timeout: 0, unviable: 2,
}));
`,
  );
  const cappedRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--max-unviable',
    '1',
    '--runner',
    cappedRunner,
  ]);
  assert.equal(cappedRes.status, 1);
  assert.equal(JSON.parse(cappedRes.stdout).status, 'failed_unviable_policy');
});

test('zero-work guard fails closed when outcomes.json is missing, malformed, or runner errors', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a - b }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'zero work check');

  // Silent exit 0 with no outcomes.json
  const silentRunner = writeMockRunner(artifacts, 'silent.mjs', 'process.exit(0);\n');
  const silentRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    silentRunner,
  ]);
  assert.equal(silentRes.status, 1);
  assert.equal(JSON.parse(silentRes.stdout).status, 'failed_zero_work');

  // Runner reports mutant generation error inside outcomes.json
  const genErrRunner = writeMockRunner(
    artifacts,
    'gen-err.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 0, caught: 0, missed: 0, timeout: 0, unviable: 0,
  errors: ['failed to parse crate'],
}));
`,
  );
  const genErrRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    genErrRunner,
  ]);
  assert.equal(genErrRes.status, 1);
  assert.equal(JSON.parse(genErrRes.stdout).status, 'failed_zero_work');

  // Baseline failure (exit 4)
  const baselineFailRunner = writeMockRunner(artifacts, 'baseline-fail.mjs', 'process.exit(4);\n');
  const baseRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    baselineFailRunner,
  ]);
  assert.equal(baseRes.status, 1);
  assert.equal(JSON.parse(baseRes.stdout).status, 'failed_baseline');
});

test('standalone app manifest runs in its own group and aggregates counts with workspace crates', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  fs.mkdirSync(path.join(root, 'apps/alan-gui/src'), { recursive: true });
  fs.writeFileSync(path.join(root, 'apps/alan-gui/Cargo.toml'), '[package]\nname = "alan-gui"\n');
  fs.writeFileSync(path.join(root, 'apps/alan-gui/src/lib.rs'), 'pub fn gui() -> i32 { 1 }\n');
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a + b + 2 }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'touch workspace crate and standalone gui app');

  const seenPatches = path.join(artifacts, 'seen-patches.jsonl');
  const runner = writeMockRunner(
    artifacts,
    'multi-manifest.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const patchPath = process.argv[process.argv.indexOf('--in-diff') + 1];
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.appendFileSync(${JSON.stringify(seenPatches)}, JSON.stringify({
  cwd: process.cwd(),
  patch: fs.readFileSync(patchPath, 'utf8'),
}) + '\\n');
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 2, caught: 2, missed: 0, timeout: 0, unviable: 0,
}));
`,
  );

  const receipt = runDiffMutants({
    repo: root,
    base: baseSha,
    head: 'HEAD',
    runner,
  });
  assert.equal(receipt.passed, true);
  assert.equal(receipt.status, 'passed');
  assert.equal(receipt.manifest_runs.length, 2);
  assert.deepEqual(
    receipt.manifest_runs.map((r) => r.manifest_path),
    ['Cargo.toml', 'apps/alan-gui/Cargo.toml'],
  );
  assert.equal(receipt.mutants.caught, 4);
  assert.equal(receipt.mutants.total, 4);

  const patches = fs
    .readFileSync(seenPatches, 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line));
  assert.match(patches[0].patch, /b\/crates\/core\/src\/lib\.rs/);
  assert.match(patches[1].patch, /b\/src\/lib\.rs/);
  assert.doesNotMatch(patches[1].patch, /b\/apps\/alan-gui\/src\/lib\.rs/);

  // Combined allowances across manifest runs must be enforced on aggregated totals.
  const combinedAllowanceRunner = writeMockRunner(
    artifacts,
    'combined-allowance.mjs',
    `
import fs from 'node:fs';
import path from 'node:path';
const outDir = process.argv[process.argv.indexOf('-o') + 1];
fs.writeFileSync(path.join(outDir, 'outcomes.json'), JSON.stringify({
  total_mutants: 3, caught: 1, missed: 0, timeout: 1, unviable: 1,
}));
process.exit(3);
`,
  );
  const exceeded = runDiffMutants({
    repo: root,
    base: baseSha,
    head: 'HEAD',
    runner: combinedAllowanceRunner,
    maxTimeouts: 1,
    maxUnviable: 1,
  });
  assert.equal(exceeded.passed, false);
  assert.equal(exceeded.status, 'failed_timeout_policy');
  assert.equal(exceeded.mutants.timeout, 2);
  assert.equal(exceeded.mutants.unviable, 2);
  assert.ok(exceeded.reasons.some((r) => r.includes('combined: timeout mutants (2) exceed max (1)')));
  assert.ok(exceeded.reasons.some((r) => r.includes('combined: unviable mutants (2) exceed max (1)')));

  // Raising combined allowances to 2 allows the exact same multi-manifest run to pass.
  const withinBudget = runDiffMutants({
    repo: root,
    base: baseSha,
    head: 'HEAD',
    runner: combinedAllowanceRunner,
    maxTimeouts: 2,
    maxUnviable: 2,
  });
  assert.equal(withinBudget.passed, true);
  assert.equal(withinBudget.status, 'passed');
});

test('unresolved base ref, baseline failure in outcomes.json, and poisoned GIT_DIR fail closed safely', (t) => {
  const { root, artifacts, baseSha } = createFixtureRepo(t);
  const receiptOut = path.join(artifacts, 'err-receipt.json');
  const res = runCli([
    '--repo',
    root,
    '--base',
    'refs/heads/does-not-exist',
    '--head',
    'HEAD',
    '--receipt-out',
    receiptOut,
  ]);
  assert.equal(res.status, 1);
  const receipt = JSON.parse(res.stdout);
  assert.equal(receipt.passed, false);
  assert.equal(receipt.status, 'failed_error');
  assert.equal(JSON.parse(fs.readFileSync(receiptOut, 'utf8')).status, 'failed_error');

  // Baseline failure reported inside outcomes.json fails closed even on exit 0
  const baselineDoc = parseOutcomesDocument({
    total_mutants: 0,
    caught: 0,
    missed: 0,
    timeout: 0,
    unviable: 0,
    outcomes: [{ scenario: 'Baseline', summary: 'Failure' }],
  });
  assert.equal(baselineDoc.valid, false);
  const evalBase = evaluateMutantOutcomes({ exitCode: 0, spawnError: null, parsed: baselineDoc });
  assert.equal(evalBase.passed, false);
  assert.equal(evalBase.status, 'failed_baseline');

  // Poisoned GIT_DIR env cannot redirect repo inspection
  const decoy = createFixtureRepo(t);
  const poisonedEnv = {
    ...CLEAN_ENV,
    GIT_DIR: path.join(decoy.root, '.git'),
    GIT_WORK_TREE: decoy.root,
  };
  const poisonedRes = runCli(
    ['--repo', root, '--base', baseSha, '--head', 'HEAD'],
    poisonedEnv,
  );
  assert.equal(poisonedRes.status, 0, poisonedRes.stdout + poisonedRes.stderr);
  assert.equal(JSON.parse(poisonedRes.stdout).status, 'skipped_no_rust_diff');

  const bad = parseOutcomesDocument({
    total_mutants: 1,
    caught: 2,
    missed: 0,
    timeout: 0,
    unviable: 0,
  });
  assert.equal(bad.valid, false);
  const evalBad = evaluateMutantOutcomes({ exitCode: 0, spawnError: null, parsed: bad });
  assert.equal(evalBad.passed, false);
  assert.equal(evalBad.status, 'failed_zero_work');
});
