// Safety tests for repository build output leases and ownership receipts.
import { test, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import {
  admission,
  buildLease,
  cleanOutput,
  inventory,
  outputRoots,
  ownerRoot,
  readReceipt,
  registeredOutputs,
  registry,
  runCommand,
  sidecar,
  validateLocation,
  writeReceipt,
} from './build_artifacts.mjs';
import { Busy, identity, inUse, locked } from './build_fs.mjs';

const script = fileURLToPath(new URL('./build_artifacts.mjs', import.meta.url));
const cli = process.execPath;
const old = { ...process.env };
const empty = () => [];
const git = (...args) => execFileSync('git', ['-C', owner, ...args], { encoding: 'utf8' }).trim();
let root, owner, out;

beforeEach(() => {
  for (const key in process.env)
    if (/^(CARGO_|GIT_|ALAN_|BASH_ENV$|ENV$)/.test(key)) delete process.env[key];
  if (fs.existsSync(os.homedir() + '/.cargo/bin/cargo'))
    process.env.PATH = os.homedir() + '/.cargo/bin:' + process.env.PATH;
  root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'alan-artifacts-test-')));
  process.env.TMPDIR = root;
  owner = root + '/checkout';
  out = root + '/output';
  execFileSync('git', ['init', '-q', owner]);
  fs.writeFileSync(
    owner + '/Cargo.toml',
    '[package]\nname="artifact-fixture"\nversion="0.1.0"\n[workspace]\n[[bin]]\nname="fixture"\npath="main.rs"\n',
  );
  fs.writeFileSync(owner + '/main.rs', 'fn main() {}\n');
});

afterEach(() => {
  for (const key of Object.keys(process.env)) if (!(key in old)) delete process.env[key];
  Object.assign(process.env, old);
  fs.rmSync(root, { recursive: true, force: true });
});

function commit() {
  git('add', 'Cargo.toml', 'main.rs');
  git(
    '-c',
    'user.name=Fixture',
    '-c',
    'user.email=fixture@example.invalid',
    '-c',
    'core.hooksPath=/dev/null',
    'commit',
    '--no-gpg-sign',
    '--allow-empty',
    '-qm',
    'fixture',
  );
}
function record() {
  buildLease(owner, [out], 'task', () => {
    fs.mkdirSync(out + '/debug');
    fs.writeFileSync(out + '/debug/result', 'compiled');
  });
  return registeredOutputs(owner).get(out);
}
function checkBusy(lock) {
  assert.throws(() => fs.closeSync(locked(lock)), Busy);
}
function clean(entry, apply = true, consumers = empty) {
  return cleanOutput(owner, out, entry, apply, consumers);
}
function disposable(...command) {
  return runCommand({
    owner,
    workspace: owner,
    roots: [out],
    purpose: 'task',
    target: out,
    evidence: owner + '/evidence',
    command,
    consumers: empty,
  });
}
async function waitFor(condition) {
  const deadline = Date.now() + 30000;
  while (!condition()) {
    if (Date.now() >= deadline) assert.fail('fixture timed out');
    await sleep(30);
  }
}

test('owner accepts case alias on insensitive volumes and rejects subdirectories', () => {
  fs.mkdirSync(owner + '/child');
  assert.throws(() => ownerRoot(owner + '/child'), /checkout root/);
  const alias = root + '/CHECKOUT';
  if (fs.existsSync(alias)) assert.equal(ownerRoot(alias), owner);
});

test('CLI target uses checkout spelling from case alias', () => {
  const alias = fs.existsSync(root + '/CHECKOUT') ? root + '/CHECKOUT' : owner;
  execFileSync('cargo', ['generate-lockfile', '--offline'], { cwd: owner });
  const helper = path.join(path.dirname(script), 'cargo-cli-output.sh');
  assert.equal(
    execFileSync(
      'bash',
      ['-c', 'cd "$1"; source "$2"; alan_cli_target_dir "$PWD"', '--', alias, helper],
      { encoding: 'utf8' },
    ).trim(),
    owner + '/target',
  );
});

test('new output registered and reusable by its owner', () => {
  record();
  buildLease(owner, [out], 'task', () =>
    assert.equal(fs.readFileSync(out + '/debug/result', 'utf8'), 'compiled'),
  );
  const receipt = readReceipt(sidecar(out, 'json'));
  assert.equal(receipt.owner, owner);
  assert.deepEqual(receipt.identity, identity(out));
});

test('nonempty external output is not claimed', () => {
  fs.mkdirSync(out);
  fs.writeFileSync(out + '/source.patch', 'authored');
  assert.throws(() => buildLease(owner, [out], 'task', assert.fail), /unowned/);
  assert(!fs.existsSync(sidecar(out, 'json')));
  assert.equal(fs.readFileSync(out + '/source.patch', 'utf8'), 'authored');
});

test('absent or relative XDG still protects default product stores', () => {
  process.env.RUSTUP_HOME ??= os.homedir() + '/.rustup';
  const home = (process.env.HOME = root + '/home');
  for (const override of ['', 'relative-data']) {
    process.env.XDG_DATA_HOME = override;
    for (const file of ['.local/share/Alan', '.local/share/Alan/Host Store']) {
      assert.throws(
        () => buildLease(owner, [path.join(home, file)], 'task', assert.fail),
        /product state/,
      );
    }
  }
  assert(!fs.existsSync(home));
});

test('platform data alias protects actual and default stores', () => {
  process.env.HOME = root + '/home';
  process.env.XDG_DATA_HOME = root + '/alias';
  fs.mkdirSync(root + '/data');
  fs.symlinkSync(root + '/data', root + '/alias');
  for (const p of ['/data/Alan', '/home/.local/share/Alan']) {
    assert.throws(() => validateLocation(owner, root + p), /product state/);
  }
  assert(!fs.existsSync(root + '/data/Alan'));
});

test('different owner cannot take registered output', () => {
  record();
  git('init', '-q', root + '/other');
  assert.throws(() => buildLease(root + '/other', [out], 'task', assert.fail), /another owner/);
});

test('inherited ancestor lease grants no ownership', () => {
  const other = root + '/other';
  git('init', '-q', other);
  const parent = owner + '/target/shared';
  buildLease(other, [parent], 'task', empty);
  buildLease(owner, [parent + '/nested'], 'task', (leases) => {
    process.env.ALAN_BUILD_LEASE = JSON.stringify({ owner, locks: Object.fromEntries(leases) });
    assert.throws(() => buildLease(owner, [parent], 'checkout', assert.fail), /ownership receipt/);
  });
  assert.equal(readReceipt(sidecar(parent, 'json')).owner, other);
});

test('replaced directory requires reinspection', () => {
  record();
  fs.renameSync(out, root + '/original');
  fs.mkdirSync(out);
  assert.throws(() => buildLease(owner, [out], 'task', assert.fail), /replaced/);
});

test('symlinks and source ancestors rejected', () => {
  fs.symlinkSync(owner, out);
  for (const file of [out, root, owner + '/.git/output']) {
    assert.throws(
      () => buildLease(owner, [file], 'task', assert.fail),
      /symlink|Git state|product state/,
    );
  }
});

test('cleaner cannot obtain exclusive access during build', () => {
  buildLease(owner, [out], 'task', () => checkBusy(sidecar(out, 'lock')));
  fs.closeSync(locked(sidecar(out, 'lock')));
});

test('registered producers share access but exclude cleaner', () => {
  buildLease(owner, [out], 'task', () => {
    buildLease(owner, [out], 'task', () => checkBusy(sidecar(out, 'lock')));
    assert.throws(() => buildLease(owner, [out], 'checkout', assert.fail), /busy output/);
  });
});

function producer(checkout, target) {
  return spawn(
    cli,
    [
      script,
      '--owner',
      checkout,
      'run',
      '--target-dir',
      target,
      '--',
      cli,
      '-e',
      'require("node:fs").writeFileSync(process.env.CARGO_TARGET_DIR+"/active","keep");process.stdin.resume()',
    ],
    { cwd: checkout, stdio: ['pipe', 'ignore', 'inherit'] },
  );
}

test('first producers serialize registration before sharing', async () => {
  const gate = locked(admission(owner));
  const first = producer(owner, out);
  const second = producer(owner, out);
  const done = [first, second].map((child) => once(child, 'close'));
  try {
    await sleep(120);
    assert(!fs.existsSync(out));
  } finally {
    fs.closeSync(gate);
  }
  try {
    await waitFor(() => fs.existsSync(out + '/active'));
    assert(fs.existsSync(sidecar(out, 'json')));
    checkBusy(sidecar(out, 'lock'));
  } finally {
    first.stdin.end();
    second.stdin.end();
  }
  assert.deepEqual(await Promise.all(done), [
    [0, null],
    [0, null],
  ]);
});

test('linked checkout nested admission waits until parent cleanup finishes', async () => {
  commit();
  const other = root + '/linked';
  git('worktree', 'add', '--detach', '-q', other);
  const entry = record();
  const nested = out + '/debug/nested';
  let child;
  try {
    assert.equal(
      clean(entry, true, () => {
        child = producer(other, nested);
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 120);
        assert(!fs.existsSync(nested));
        return [];
      }),
      'cleaned',
    );
    await waitFor(() => fs.existsSync(nested + '/active'));
    assert.equal(fs.readFileSync(nested + '/active', 'utf8'), 'keep');
  } finally {
    if (child) {
      child.stdin.end();
      await once(child, 'close');
    }
  }
});

for (const nested of [true, false]) {
  test(`child retains ${nested ? 'ancestor' : 'direct'} lease after parent releases handles`, async () => {
    if (nested) record();
    const child = buildLease(owner, [nested ? out + '/debug/nested' : out], 'task', (leases) => {
      assert(leases.has(out));
      return spawn('cat', [], { stdio: ['pipe', 'ignore', 'inherit', ...leases.values()] });
    });
    try {
      checkBusy(sidecar(out, 'lock'));
    } finally {
      child.stdin.end();
      await once(child, 'close');
    }
    fs.closeSync(locked(sidecar(out, 'lock')));
  });
}

test('self-eval runs the current harness in a baseline with no build helper', () => {
  commit();
  const baseline = root + '/baseline';
  git('clone', '-q', '--shared', owner, baseline);
  const harness = path.join(path.dirname(script), 'harness/lib.sh');
  const result = spawnSync(cli, [
    script, '--owner', owner, 'run', '--workspace', baseline,
    '--purpose', 'task', '--target-dir', out, '--evidence-dir', root + '/evidence', '--',
    'bash', '-c', 'source "$1"; run_harness_command "$2" "pwd -P"', 'fixture', harness, baseline,
  ], { cwd: owner, encoding: 'utf8' });
  const log = fs.readFileSync(root + '/evidence/build.log', 'utf8');
  assert.equal(result.status, 0, result.stderr + log);
  assert.equal(log.trim(), baseline);
  assert.equal(readReceipt(sidecar(out, 'json')).purpose, 'task');
  assert.equal(fs.existsSync(baseline + '/scripts'), false);
});

test('nested commands keep outer quality lease', () => {
  record();
  const target = out + '/debug/quality';
  const runner = [script, '--owner', owner, 'run', '--target-dir', target];
  execFileSync(
    cli,
    [
      ...runner,
      '--purpose',
      'quality',
      '--',
      cli,
      ...runner,
      '--',
      cli,
      '-e',
      'const {locks}=JSON.parse(process.env.ALAN_BUILD_LEASE); for(const fd of Object.values(locks))require("node:fs").fstatSync(fd);require("node:assert")(process.argv[1] in locks)',
      out,
    ],
    { cwd: owner },
  );
  assert.equal(readReceipt(sidecar(target, 'json')).purpose, 'quality');
  fs.closeSync(locked(sidecar(out, 'lock')));
});

test('existing checkout output remains unmanaged', () => {
  out = owner + '/target';
  fs.mkdirSync(out + '/debug', { recursive: true });
  buildLease(owner, [out], 'checkout', () => assert(!fs.existsSync(sidecar(out, 'json'))));
  assert.equal(registeredOutputs(owner).size, 0);
});

test('failed disposable build retains evidence and retires only output', () => {
  commit();
  assert.equal(
    disposable(
      cli,
      '-e',
      `
    require('node:assert').equal(process.env.CARGO_INCREMENTAL,'0');
    const dir=process.env.CARGO_TARGET_DIR+'/debug';
    require('node:fs').mkdirSync(dir);
    require('node:fs').writeFileSync(dir+'/result','build');
    console.log('failure details'); process.exitCode=7;`,
    ),
    7,
  );
  assert(!fs.existsSync(out));
  assert(fs.existsSync(owner + '/main.rs'));
  assert.equal(fs.readFileSync(owner + '/evidence/build.log', 'utf8'), 'failure details\n');
  const report = readReceipt(owner + '/evidence/build.json');
  assert.equal(report.exit_code, 7);
  assert.equal(report.source_sha, git('rev-parse', 'HEAD'));
  assert.equal(report.cleanup[0].state, 'cleaned');
});

test('interrupted disposable task keeps diagnostics and output', () => {
  commit();
  assert.throws(() => disposable(cli, '-e', 'process.kill(process.pid,"SIGTERM")'), /interrupted/);
  assert(fs.existsSync(out));
  assert(fs.existsSync(owner + '/evidence/build.log'));
  assert.equal(readReceipt(owner + '/evidence/build.json').state, 'interrupted');
  assert.throws(
    () =>
      runCommand({
        owner,
        workspace: owner,
        purpose: 'task',
        command: ['false'],
        roots: [out],
        target: out,
        evidence: out + '/evidence',
      }),
    /outside compiler/,
  );
});

test('abrupt parent exit leaves child lease and diagnostics', async () => {
  commit();
  const evidence = owner + '/evidence';
  const child = spawn(
    cli,
    [
      script,
      '--owner',
      owner,
      'run',
      '--purpose',
      'task',
      '--target-dir',
      out,
      '--evidence-dir',
      evidence,
      '--',
      cli,
      '-e',
      'console.log(process.pid);setTimeout(()=>{},60000)',
    ],
    { stdio: ['ignore', 'ignore', 'inherit'] },
  );
  let pid;
  try {
    const log = evidence + '/build.log';
    await waitFor(() => fs.existsSync(log) && fs.readFileSync(log, 'utf8').trim());
    pid = Number(fs.readFileSync(log, 'utf8').trim());
    child.kill('SIGKILL');
    await once(child, 'exit');
    assert.throws(() => clean(registeredOutputs(owner).get(out)), Busy);
    assert(fs.existsSync(out));
    assert.equal(readReceipt(evidence + '/build.json').state, 'running');
  } finally {
    if (!child.killed) child.kill('SIGKILL');
    if (Number.isSafeInteger(pid) && pid > 0) process.kill(pid, 'SIGTERM');
  }
});

test('dry run then scoped clean preserves source and other output', () => {
  const entry = record();
  const other = root + '/other-build';
  fs.mkdirSync(other);
  fs.writeFileSync(other + '/keep', 'other task');
  assert.equal(clean(entry, false), 'would-clean');
  assert(fs.existsSync(out + '/debug/result'));
  process.env.CARGO_BUILD_BUILD_DIR = other;
  assert.equal(clean(entry), 'cleaned');
  assert.equal(fs.readFileSync(other + '/keep', 'utf8'), 'other task');
  assert(fs.existsSync(owner + '/main.rs') && fs.existsSync(owner + '/.git'));
});

test('idle nested outputs from linked and independent checkouts prevent parent clean', () => {
  commit();
  for (const linked of [true, false]) {
    const other = root + (linked ? '/linked' : '/independent');
    if (linked) git('worktree', 'add', '--detach', '-q', other);
    else git('init', '-q', other);
    out = root + '/output-' + linked;
    const entry = record();
    const nested = out + '/debug/nested';
    buildLease(other, [nested], 'task', () => fs.writeFileSync(nested + '/result', 'other owner'));
    const child = registeredOutputs(other).get(nested);
    for (const apply of [false, true]) {
      assert.throws(() => clean(entry, apply), /separately owned output/);
      assert.equal(fs.readFileSync(nested + '/result', 'utf8'), 'other owner');
      assert.deepEqual(readReceipt(child.file), child.record);
      assert.deepEqual(readReceipt(entry.file), entry.record);
    }
  }
});

test('orphaned or symlinked nested receipts refuse without following', () => {
  const entry = record();
  const marker = out + '/debug/.orphan.alan-build.json';
  fs.writeFileSync(marker, 'invalid receipt');
  assert.throws(() => clean(entry), /separately owned output/);
  fs.unlinkSync(marker);
  fs.symlinkSync(root + '/absent', marker);
  assert.throws(() => clean(entry), /separately owned output/);
  assert(fs.lstatSync(marker).isSymbolicLink());
  assert(fs.existsSync(out + '/debug/result'));
});

test('open consumer and unclassified source prevent clean', () => {
  const entry = record();
  assert.throws(() => clean(entry, true, () => [out + '/debug/result']), /active process/);
  fs.writeFileSync(out + '/source.patch', 'uncommitted');
  assert.throws(() => clean(entry), /unclassified/);
  assert.equal(fs.readFileSync(out + '/source.patch', 'utf8'), 'uncommitted');
});

test('native Cargo lock and missing cache tag prevent cleanup', () => {
  const entry = record();
  const fd = locked(out + '/debug/.cargo-lock');
  try {
    assert.throws(() => clean(entry), Busy);
  } finally {
    fs.closeSync(fd);
  }
  fs.unlinkSync(out + '/CACHEDIR.TAG');
  assert.throws(() => clean(entry), /ENOENT/);
  assert(fs.existsSync(out + '/debug/result'));
});

test('changed receipt and recreated output are not deleted', () => {
  const entry = record();
  writeReceipt(sidecar(out, 'json'), { ...entry.record, purpose: 'quality' });
  assert.throws(() => clean(entry), /receipt changed/);
  writeReceipt(sidecar(out, 'json'), entry.record);
  fs.renameSync(out, root + '/prior-output');
  fs.mkdirSync(out);
  assert.throws(() => clean(entry), /replaced/);
  assert(fs.existsSync(out));
});

function mockTool(name, body) {
  fs.writeFileSync(root + '/' + name, '#!/bin/sh\n' + body, { mode: 0o755 });
  process.env.PATH = root + ':' + process.env.PATH;
}

test('cleanup child retains exclusion after wrapper releases handles', () => {
  const entry = record();
  mockTool(
    'cargo',
    'test "$1" = clean || exit 1\nsleep 60 </dev/null >/dev/null 2>&1 &\necho "$!" > "$TMPDIR/pid"\n',
  );
  try {
    assert.equal(clean(entry), 'retained-or-recreated');
    for (const lock of [admission(owner), sidecar(out, 'lock')]) checkBusy(lock);
  } finally {
    const pid = Number(fs.readFileSync(root + '/pid', 'utf8'));
    if (Number.isSafeInteger(pid) && pid > 0) process.kill(pid, 'SIGTERM');
  }
});

test('distinct configured intermediate output is reported', () => {
  process.env.CARGO_TARGET_DIR = out;
  process.env.CARGO_BUILD_BUILD_DIR = root + '/intermediate';
  assert.deepEqual(outputRoots(owner), [root + '/intermediate', out]);
});

test('inventory does not claim unmanaged output', () => {
  const output = owner + '/target';
  fs.mkdirSync(output);
  fs.writeFileSync(output + '/authored.patch', 'keep');
  const report = inventory(owner, []);
  assert.equal(report.find((row) => row.path === output).state, 'unknown');
  assert(!fs.existsSync(sidecar(output, 'json')));
  assert(!fs.existsSync(registry(owner)));
});

test('all-worktrees clean retires linked fixture outputs', () => {
  commit();
  const linked = root + '/linked-wt';
  git('worktree', 'add', '--detach', '-q', linked);
  const linkedOut = linked + '/target/quality-gate';
  buildLease(linked, [linkedOut], 'quality', () => {
    fs.mkdirSync(linkedOut + '/debug');
    fs.writeFileSync(linkedOut + '/debug/bin', 'ok');
  });
  mockTool('lsof', 'exit 0\n');
  const run = (...args) =>
    JSON.parse(execFileSync(cli, [script, '--owner', owner, ...args], { cwd: owner, encoding: 'utf8' }));
  const status = run('status', '--all-worktrees');
  assert(status.build_outputs.some((row) => row.path === linkedOut && row.state === 'managed'));
  const cleaned = run('clean', '--all-worktrees', '--apply');
  assert.deepEqual(cleaned.outputs, [{ path: linkedOut, state: 'cleaned' }]);
  assert.deepEqual(cleaned.service_scratch, []);
  assert(!fs.existsSync(linkedOut));
  assert(fs.existsSync(linked + '/main.rs'));
});

test('in use matches exact segments only', () => {
  assert(!inUse(out, [out + 'bar', out + 'bar/baz']));
  assert(inUse(out, [out]));
  assert(inUse(out, [out + '/bar']));
});

test('clean rejects accidental target arguments before changing data', () => {
  const entry = record();
  const result = spawnSync(cli, [script, '--owner', owner, 'clean', '--apply', '--target-dir', out], {
    encoding: 'utf8',
  });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /unexpected argument/);
  assert.deepEqual(readReceipt(entry.file), entry.record);
  assert(fs.existsSync(out + '/debug/result'));
});
