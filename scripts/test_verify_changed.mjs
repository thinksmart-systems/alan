import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  classifyChangedFiles,
  assertZeroWorkPlan,
  buildTestCommandArgs,
  parseExecutedTestCount,
  assertNonZeroTestsExecuted,
  resolveDiffBase,
  gitChangedFiles,
} from './verify-changed.mjs';

const verifyChangedScript = fileURLToPath(new URL('./verify-changed.mjs', import.meta.url));

const graph = {
  dirs: new Map(
    ['ap', 'kernel', 'shell', 'os-host', 'alan'].map((name) => [
      name === 'alan' ? name : 'alan-' + name,
      'crates/' + name,
    ]),
  ),
  reverse: new Map([
    ['alan-ap', ['alan-kernel', 'alan-shell']],
    ['alan-kernel', ['alan-os-host']],
    ['alan-shell', ['alan-os-host', 'alan']],
    ['alan-os-host', ['alan']],
    ['alan', []],
  ]),
};
function expectPlan(files, affected, gui = false, ios = false, full = false, unmapped = []) {
  const plan = classifyChangedFiles(files, graph);
  assert.deepEqual(plan.affected_crates, affected);
  assert.equal(plan.full_workspace, full);
  assert.equal(plan.check_gui, gui);
  assert.equal(plan.check_ios, ios);
  assert.deepEqual(plan.unmapped_rust_paths, unmapped);
  return plan;
}
test('leaf crate change checks only leaf', () => expectPlan(['crates/alan/src/main.rs'], ['alan']));
test('protocol change propagates to reverse dependencies and apps', () =>
  expectPlan(['crates/ap/src/lib.rs'], [...graph.dirs.keys()].sort(), true, true));
test('standalone app changes skip workspace', () => {
  expectPlan(['apps/alan-gui/src/remote.rs'], [], true);
  expectPlan(['apps/alan-ios/src/views.rs'], [], false, true);
});
test('global files escalate fail-closed', () => {
  for (const file of ['Cargo.lock', 'Cargo.toml', 'rust-toolchain.toml', 'justfile'])
    expectPlan([file], [], true, true, true);
});
test('hidden config directories keep leading dots and escalate', () => {
  for (const file of ['.cargo/config.toml', './.cargo/config.toml', '.config/nextest.toml'])
    expectPlan([file], [], true, true, true);
});
test('docs-only changes skip Cargo checks without tripping zero-work guard', () => {
  const plan = expectPlan(['docs/README.md', 'openspec/changes/demo/proposal.md'], []);
  assert.doesNotThrow(() => assertZeroWorkPlan(plan));
});

test('zero-work guard fails closed when Rust paths under crates/ or apps/ map to zero targets', () => {
  const unmappedCrate = expectPlan(
    ['crates/unregistered/src/lib.rs'],
    [],
    false,
    false,
    false,
    ['crates/unregistered/src/lib.rs'],
  );
  assert.throws(() => assertZeroWorkPlan(unmappedCrate), /zero-work guard failed/);

  const unmappedApp = expectPlan(
    ['apps/alan-new-app/Cargo.toml'],
    [],
    false,
    false,
    false,
    ['apps/alan-new-app/Cargo.toml'],
  );
  assert.throws(() => assertZeroWorkPlan(unmappedApp), /zero-work guard failed/);
});

test('crate retirement/removal deletes former crate paths without tripping unmapped-source guard', () => {
  const existing = new Set(['Cargo.toml']);
  const retiredWithManifest = classifyChangedFiles(
    ['Cargo.toml', 'crates/retired/Cargo.toml', 'crates/retired/src/lib.rs'],
    graph,
    { exists: (file) => existing.has(file) },
  );
  assert.equal(retiredWithManifest.full_workspace, true);
  assert.equal(retiredWithManifest.check_gui, true);
  assert.equal(retiredWithManifest.check_ios, true);
  assert.deepEqual(retiredWithManifest.unmapped_rust_paths, []);
  assert.doesNotThrow(() => assertZeroWorkPlan(retiredWithManifest));

  // Deleting an unmapped Rust file even without Cargo.toml escalates fail-closed to full workspace.
  const deletedOnly = classifyChangedFiles(['crates/retired/src/lib.rs'], graph, {
    exists: () => false,
  });
  assert.equal(deletedOnly.full_workspace, true);
  assert.deepEqual(deletedOnly.unmapped_rust_paths, []);
  assert.doesNotThrow(() => assertZeroWorkPlan(deletedOnly));
});

test('nextest command args always include --no-tests=fail zero-work flag', () => {
  assert.deepEqual(buildTestCommandArgs({ hasNextest: true, flags: ['-p', 'alan'] }), [
    'nextest',
    'run',
    '--locked',
    '--no-tests=fail',
    '-p',
    'alan',
  ]);
  assert.deepEqual(buildTestCommandArgs({ hasNextest: false, flags: ['-p', 'alan'] }), [
    'test',
    '--locked',
    '-p',
    'alan',
  ]);
});

test('zero-work test count parser handles nextest and cargo test outputs fail-closed', () => {
  // Nextest ANSI colored output with non-zero tests passes.
  assert.deepEqual(
    parseExecutedTestCount('\x1b[32mSummary\x1b[0m [   0.42s] 14 tests run: 14 passed, 0 skipped\n', 'nextest'),
    { matched: true, executed: 14 },
  );
  assert.equal(
    assertNonZeroTestsExecuted({
      label: '1 affected crates',
      runner: 'nextest',
      output: 'Summary [ 0.05s] 1 test run: 1 passed, 0 skipped\n',
    }),
    1,
  );

  // Nextest zero tests fails closed.
  assert.throws(
    () =>
      assertNonZeroTestsExecuted({
        label: '1 affected crates',
        runner: 'nextest',
        output: 'Summary [ 0.001s] 0 tests run: 0 passed, 2 skipped\n',
      }),
    /reported 0 executed tests/,
  );

  // Cargo test sums across test binaries; all-ignored or 0 passed fails closed.
  assert.equal(
    assertNonZeroTestsExecuted({
      label: '1 affected crates',
      runner: 'cargo-test',
      output:
        'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n' +
        'test result: ok. 5 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out\n',
    }),
    5,
  );
  assert.throws(
    () =>
      assertNonZeroTestsExecuted({
        label: '1 affected crates',
        runner: 'cargo-test',
        output: 'test result: ok. 0 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out\n',
      }),
    /reported 0 executed tests/,
  );

  // Missing summary line fails closed.
  assert.throws(
    () =>
      assertNonZeroTestsExecuted({
        label: '1 affected crates',
        runner: 'nextest',
        output: 'Compiling alan v0.1.0\nFinished test profile\n',
      }),
    /could not verify executed test count/,
  );
});

const clean = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')));
function git(root, ...args) {
  return execFileSync(
    'git',
    ['-C', root, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    { env: clean, encoding: 'utf8' },
  ).trim();
}
function fixture(t, email = 't@alan.local') {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-verify-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  git(root, 'init', '-q');
  git(root, 'config', 'user.email', email);
  git(root, 'config', 'user.name', 'T');
  git(root, 'commit', '--allow-empty', '-qm', 'init');
  return root;
}

function setupCliFixture(t, { withNextest = true, testOutput, testExit = 0 } = {}) {
  const root = fixture(t);
  const stubBin = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-verify-bin-'));
  t.after(() => fs.rmSync(stubBin, { recursive: true, force: true }));

  fs.mkdirSync(path.join(root, 'crates', 'demo', 'src'), { recursive: true });
  fs.writeFileSync(path.join(root, 'crates', 'demo', 'Cargo.toml'), '[package]\nname = "alan-demo"\n');
  fs.writeFileSync(path.join(root, 'crates', 'demo', 'src', 'lib.rs'), 'pub fn demo() {}\n');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'seed');
  const baseSha = git(root, 'rev-parse', 'HEAD');

  const logFile = path.join(stubBin, 'cargo.log');
  const manifestPath = path.join(fs.realpathSync.native(root), 'crates', 'demo', 'Cargo.toml');
  const metadataJson = JSON.stringify({
    workspace_members: ['alan-demo 0.1.0'],
    packages: [
      {
        id: 'alan-demo 0.1.0',
        name: 'alan-demo',
        manifest_path: manifestPath,
        dependencies: [],
      },
    ],
  });

  const cargoScript =
    `#!/usr/bin/env bash\n` +
    `set -euo pipefail\n` +
    `printf '%s\\n' "$*" >> ${JSON.stringify(logFile)}\n` +
    `if [[ "\${1:-}" == "metadata" ]]; then\n` +
    `  printf '%s\\n' ${JSON.stringify(metadataJson)}\n` +
    `  exit 0\n` +
    `fi\n` +
    `if [[ "\${1:-}" == "clippy" ]]; then\n` +
    `  exit 0\n` +
    `fi\n` +
    `if [[ "\${1:-}" == "nextest" || "\${1:-}" == "test" ]]; then\n` +
    `  printf '%s' ${JSON.stringify(testOutput || '')}\n` +
    `  exit ${testExit}\n` +
    `fi\n` +
    `exit 0\n`;
  fs.writeFileSync(path.join(stubBin, 'cargo'), cargoScript, { mode: 0o755 });
  if (withNextest) {
    fs.writeFileSync(path.join(stubBin, 'cargo-nextest'), '#!/usr/bin/env bash\nexit 0\n', {
      mode: 0o755,
    });
  }

  // Isolate PATH when testing cargo-test fallback so real cargo-nextest on host PATH is hidden.
  const minimalPath = withNextest
    ? `${stubBin}:${clean.PATH || ''}`
    : `${stubBin}:/usr/bin:/bin`;

  return { root, baseSha, logFile, env: { ...clean, PATH: minimalPath } };
}

test('CLI zero-work guard fails closed when test runner reports 0 executed tests', (t) => {
  const fx = setupCliFixture(t, {
    withNextest: true,
    testOutput: 'Summary [ 0.001s] 0 tests run: 0 passed, 0 skipped\n',
    testExit: 0,
  });
  fs.writeFileSync(path.join(fx.root, 'crates', 'demo', 'src', 'lib.rs'), 'pub fn demo() -> u32 { 1 }\n');

  const res = spawnSync(
    process.execPath,
    [verifyChangedScript, '--root', fx.root, '--base', fx.baseSha, '--skip-static'],
    { env: fx.env, encoding: 'utf8' },
  );
  assert.notEqual(res.status, 0, 'zero-test run must fail closed');
  assert.match(res.stderr, /zero-work guard failed.*0 executed tests/);

  const calls = fs.readFileSync(fx.logFile, 'utf8');
  assert.match(calls, /nextest run --locked --no-tests=fail -p alan-demo/);
});

test('CLI zero-work guard fails closed when unmapped Rust path under crates/ changes', (t) => {
  const fx = setupCliFixture(t, {
    withNextest: true,
    testOutput: 'Summary [ 0.05s] 3 tests run: 3 passed, 0 skipped\n',
  });
  fs.mkdirSync(path.join(fx.root, 'crates', 'orphan', 'src'), { recursive: true });
  fs.writeFileSync(path.join(fx.root, 'crates', 'orphan', 'src', 'lib.rs'), 'pub fn orphan() {}\n');

  const res = spawnSync(
    process.execPath,
    [verifyChangedScript, '--root', fx.root, '--base', fx.baseSha, '--skip-static'],
    { env: fx.env, encoding: 'utf8' },
  );
  assert.notEqual(res.status, 0, 'unmapped Rust path must fail closed');
  assert.match(res.stderr, /zero-work guard failed.*crates\/orphan\/src\/lib\.rs/);
});

test('CLI crate retirement (deleted former crate + Cargo.toml) passes via full workspace verification', (t) => {
  const fx = setupCliFixture(t, {
    withNextest: true,
    testOutput: 'Summary [ 0.05s] 5 tests run: 5 passed, 0 skipped\n',
  });
  // Seed a retired crate in git history, then remove it and update Cargo.toml.
  fs.mkdirSync(path.join(fx.root, 'crates', 'retired', 'src'), { recursive: true });
  fs.writeFileSync(path.join(fx.root, 'crates', 'retired', 'Cargo.toml'), '[package]\nname = "alan-retired"\n');
  fs.writeFileSync(path.join(fx.root, 'crates', 'retired', 'src', 'lib.rs'), 'pub fn old() {}\n');
  fs.writeFileSync(path.join(fx.root, 'Cargo.toml'), '[workspace]\nmembers = ["crates/demo", "crates/retired"]\n');
  git(fx.root, 'add', '-A');
  git(fx.root, 'commit', '-qm', 'add retired crate');
  const beforeRetire = git(fx.root, 'rev-parse', 'HEAD');

  git(fx.root, 'rm', '-qr', 'crates/retired');
  fs.writeFileSync(path.join(fx.root, 'Cargo.toml'), '[workspace]\nmembers = ["crates/demo"]\n');
  fs.mkdirSync(path.join(fx.root, 'apps', 'alan-gui'), { recursive: true });
  fs.writeFileSync(path.join(fx.root, 'apps', 'alan-gui', 'Cargo.toml'), '[package]\nname = "alan-gui"\n');
  fs.mkdirSync(path.join(fx.root, 'apps', 'alan-ios'), { recursive: true });
  fs.writeFileSync(path.join(fx.root, 'apps', 'alan-ios', 'Cargo.toml'), '[package]\nname = "alan-ios"\n');

  const res = spawnSync(
    process.execPath,
    [verifyChangedScript, '--root', fx.root, '--base', beforeRetire, '--skip-static'],
    { env: fx.env, encoding: 'utf8' },
  );
  assert.equal(res.status, 0, res.stdout + res.stderr);
  const calls = fs.readFileSync(fx.logFile, 'utf8');
  assert.match(calls, /nextest run --locked --no-tests=fail --workspace/);
});

test('CLI legitimate affected crate run passes with nextest and cargo-test fallback', (t) => {
  // 1. Nextest path
  const fxNextest = setupCliFixture(t, {
    withNextest: true,
    testOutput: 'Summary [ 0.05s] 4 tests run: 4 passed, 0 skipped\n',
  });
  fs.writeFileSync(
    path.join(fxNextest.root, 'crates', 'demo', 'src', 'lib.rs'),
    'pub fn demo() -> u32 { 2 }\n',
  );
  const resNextest = spawnSync(
    process.execPath,
    [verifyChangedScript, '--root', fxNextest.root, '--base', fxNextest.baseSha, '--skip-static'],
    { env: fxNextest.env, encoding: 'utf8' },
  );
  assert.equal(resNextest.status, 0, resNextest.stdout + resNextest.stderr);
  assert.match(resNextest.stdout, /verified 4 executed test\(s\) via nextest/);

  // 2. Cargo-test fallback path
  const fxCargo = setupCliFixture(t, {
    withNextest: false,
    testOutput: 'test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n',
  });
  fs.writeFileSync(
    path.join(fxCargo.root, 'crates', 'demo', 'src', 'lib.rs'),
    'pub fn demo() -> u32 { 3 }\n',
  );
  const resCargo = spawnSync(
    process.execPath,
    [verifyChangedScript, '--root', fxCargo.root, '--base', fxCargo.baseSha, '--skip-static'],
    { env: fxCargo.env, encoding: 'utf8' },
  );
  assert.equal(resCargo.status, 0, resCargo.stdout + resCargo.stderr);
  assert.match(resCargo.stdout, /verified 3 executed test\(s\) via cargo-test/);
});

test('CLI docs/openspec-only change passes cleanly without invoking cargo clippy/test', (t) => {
  const fx = setupCliFixture(t, {
    withNextest: true,
    testOutput: 'Summary [ 0.001s] 0 tests run: 0 passed, 0 skipped\n',
    testExit: 1,
  });
  fs.mkdirSync(path.join(fx.root, 'openspec', 'changes', 'demo'), { recursive: true });
  fs.writeFileSync(path.join(fx.root, 'openspec', 'changes', 'demo', 'proposal.md'), '# Doc\n');

  const res = spawnSync(
    process.execPath,
    [verifyChangedScript, '--root', fx.root, '--base', fx.baseSha, '--skip-static'],
    { env: fx.env, encoding: 'utf8' },
  );
  assert.equal(res.status, 0, res.stdout + res.stderr);
  assert.match(res.stdout, /skipping workspace cargo checks/);
  const calls = fs.readFileSync(fx.logFile, 'utf8');
  assert.doesNotMatch(calls, /clippy|nextest|test/);
});

test('unresolved explicit base ref fails closed', (t) => {
  assert.throws(
    () => resolveDiffBase(fixture(t), 'origin/nonexistent-branch'),
    /does not resolve to a commit/,
  );
});

test('rename includes both source and destination', (t) => {
  const repo = fixture(t);
  const source = 'crates/ap/tests/example.rs',
    dest = 'crates/alan/tests/example.rs';
  for (const p of [source, dest]) fs.mkdirSync(path.dirname(path.join(repo, p)), { recursive: true });
  fs.writeFileSync(path.join(repo, source), 'fn main() {}\n');
  git(repo, 'add', '.');
  git(repo, 'commit', '-qm', 'source');
  const base = git(repo, 'rev-parse', 'HEAD');
  git(repo, 'mv', source, dest);
  git(repo, 'commit', '-qm', 'move');
  const changed = gitChangedFiles(repo, base);
  assert.deepEqual(changed, [dest, source]);
  expectPlan(changed, [...graph.dirs.keys()].sort(), true, true);
});

test('git hook overrides cannot redirect fixture writes or changed-file reads', (t) => {
  const sentinel = fixture(t, 'sentinel@example.invalid');
  const dir = path.join(sentinel, '.git');
  const before = fs.readFileSync(dir + '/config', 'utf8');
  const poisoned = {
    GIT_DIR: dir,
    GIT_WORK_TREE: sentinel,
    GIT_INDEX_FILE: dir + '/index',
    GIT_COMMON_DIR: dir,
    GIT_OBJECT_DIRECTORY: dir + '/objects',
    GIT_ALTERNATE_OBJECT_DIRECTORIES: dir + '/objects',
    GIT_PREFIX: 'nested/',
  };
  const childEnv = { ...clean, ...poisoned };
  delete childEnv.NODE_TEST_CONTEXT;
  const child = spawnSync(
    process.execPath,
    [
      '--test',
      '--test-reporter=tap',
      '--test-name-pattern=unresolved explicit|rename includes',
      fileURLToPath(import.meta.url),
    ],
    { env: childEnv, encoding: 'utf8' },
  );
  assert.equal(child.status, 0, child.stdout + child.stderr);
  assert.match(child.stdout, /# pass 2\b/, child.stdout);
  assert.equal(fs.readFileSync(dir + '/config', 'utf8'), before);
  assert.equal(git(sentinel, 'config', '--get', 'core.bare'), 'false');
  const target = fixture(t);
  const sha = git(target, 'rev-parse', 'HEAD');
  fs.writeFileSync(target + '/b 文件.txt', 'v2\n');
  const previous = { ...process.env };
  try {
    Object.assign(process.env, poisoned);
    assert.equal(resolveDiffBase(target, sha), sha);
    assert.deepEqual(gitChangedFiles(target, sha), ['b 文件.txt']);
  } finally {
    for (const key in poisoned) if (!(key in previous)) delete process.env[key];
    Object.assign(process.env, previous);
  }
});
