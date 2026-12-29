import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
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
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-diff-mutants-test-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  git(root, 'init', '-q', '-b', 'main');
  git(root, 'config', 'user.email', 'test@alan.local');
  git(root, 'config', 'user.name', 'Alan Test');
  fs.mkdirSync(path.join(root, 'crates/core/src'), { recursive: true });
  fs.writeFileSync(path.join(root, 'Cargo.toml'), '[workspace]\nmembers = ["crates/core"]\n');
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a + b }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'base');
  const baseSha = git(root, 'rev-parse', 'HEAD');
  return { root, baseSha };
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

test('isProductionRustPath restricts scope to production Rust sources only', () => {
  for (const ok of [
    'crates/alan/src/main.rs',
    'crates/kernel/src/mountfs/mod.rs',
    'apps/alan-gui/src/host_runner.rs',
    './crates/ap/src/lib.rs',
  ]) {
    assert.equal(isProductionRustPath(ok), true, `expected production Rust path: ${ok}`);
  }
  for (const skip of [
    'crates/alan/tests/smoke_test.rs',
    'crates/agent-engine/src/policy/tests.rs',
    'crates/agent-engine/src/runtime/memory_promotion/tests/storage.rs',
    'crates/tools/src/exploration_tools_tests.rs',
    'crates/alan/src/foo_test.rs',
    'apps/alan-gui/src/desktop/blank_tests.rs',
    'docs/README.md',
    'scripts/diff-mutants.mjs',
    'Cargo.toml',
  ]) {
    assert.equal(isProductionRustPath(skip), false, `expected excluded path: ${skip}`);
  }
});

test('docs-only and test-only diff short-circuits with skipped_no_rust_diff without invoking runner', (t) => {
  const { root, baseSha } = createFixtureRepo(t);
  fs.mkdirSync(path.join(root, 'docs'), { recursive: true });
  fs.writeFileSync(path.join(root, 'docs/notes.md'), '# docs change\n');
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib_tests.rs'),
    '#[test] fn t() { assert_eq!(1, 1); }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'docs and tests only');

  const marker = path.join(root, 'runner-invoked.marker');
  const runner = writeMockRunner(
    root,
    'never-called.mjs',
    `import fs from 'node:fs'; fs.writeFileSync(${JSON.stringify(marker)}, 'called'); process.exit(99);\n`,
  );
  const receiptOut = path.join(root, 'artifacts/receipt.json');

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

test('clean production Rust diff filters patch, preserves CARGO_TARGET_DIR, and passes on 0 missed mutants', (t) => {
  const { root, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a.saturating_add(b) }\n',
  );
  fs.writeFileSync(path.join(root, 'crates/core/src/lib_tests.rs'), '#[test] fn ok() {}\n');
  fs.writeFileSync(path.join(root, 'README.md'), 'readme\n');
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'prod change plus test and readme');

  const captureFile = path.join(root, 'capture.json');
  const warmTargetDir = path.join(root, 'warm-target');
  const runner = writeMockRunner(
    root,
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
  const receiptOut = path.join(root, 'receipt.json');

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
  const { root, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a + b + 1 }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'missed mutant change');

  for (const exitCode of [2, 0]) {
    const runner = writeMockRunner(
      root,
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

test('timeout and unviable policy violations fail closed', (t) => {
  const { root, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a * b }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'policy check');

  const timeoutRunner = writeMockRunner(
    root,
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
  const timeoutRes = runCli([
    '--repo',
    root,
    '--base',
    baseSha,
    '--head',
    'HEAD',
    '--runner',
    timeoutRunner,
  ]);
  assert.equal(timeoutRes.status, 1);
  assert.equal(JSON.parse(timeoutRes.stdout).status, 'failed_timeout_policy');

  const allUnviableRunner = writeMockRunner(
    root,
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
    root,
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
  const { root, baseSha } = createFixtureRepo(t);
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a - b }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'zero work check');

  // Silent exit 0 with no outcomes.json
  const silentRunner = writeMockRunner(root, 'silent.mjs', 'process.exit(0);\n');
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
    root,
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
  const baselineFailRunner = writeMockRunner(root, 'baseline-fail.mjs', 'process.exit(4);\n');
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
  const { root, baseSha } = createFixtureRepo(t);
  fs.mkdirSync(path.join(root, 'apps/alan-gui/src'), { recursive: true });
  fs.writeFileSync(path.join(root, 'apps/alan-gui/Cargo.toml'), '[package]\nname = "alan-gui"\n');
  fs.writeFileSync(path.join(root, 'apps/alan-gui/src/lib.rs'), 'pub fn gui() -> i32 { 1 }\n');
  fs.writeFileSync(
    path.join(root, 'crates/core/src/lib.rs'),
    'pub fn add(a: i32, b: i32) -> i32 { a + b + 2 }\n',
  );
  git(root, 'add', '.');
  git(root, 'commit', '-qm', 'touch workspace crate and standalone gui app');

  const seenPatches = path.join(root, 'seen-patches.jsonl');
  const runner = writeMockRunner(
    root,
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
});

test('unresolved base ref, baseline failure in outcomes.json, and poisoned GIT_DIR fail closed safely', (t) => {
  const { root, baseSha } = createFixtureRepo(t);
  const receiptOut = path.join(root, 'err-receipt.json');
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
