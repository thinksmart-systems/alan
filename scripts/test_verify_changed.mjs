import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { classifyChangedFiles, resolveDiffBase, gitChangedFiles } from './verify-changed.mjs';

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
function expectPlan(files, affected, gui = false, ios = false, full = false) {
  const plan = classifyChangedFiles(files, graph);
  assert.deepEqual(plan.affected_crates, affected);
  assert.equal(plan.full_workspace, full);
  assert.equal(plan.check_gui, gui);
  assert.equal(plan.check_ios, ios);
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
test('docs-only changes skip Cargo checks', () => expectPlan(['docs/README.md'], []));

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
