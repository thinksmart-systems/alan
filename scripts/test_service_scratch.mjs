// Generated scratch stores in temporary fixtures only.
import { test, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { once } from 'node:events';
import { spawn, spawnSync } from 'node:child_process';
import { locked, identity } from './build_fs.mjs';
import { inspectScratch, scratchOutputs } from './service_scratch.mjs';

const deadPid = 2147483647;
const idle = () => [];
let parent, root, marker, receipt;
function fixture(name, pid = deadPid) {
  const dir = path.join(parent, 'alan-service-scratch-' + name);
  fs.mkdirSync(dir, { mode: 0o700 });
  const record = { version: 1, kind: 'connection', root: dir, pid, identity: identity(dir) };
  fs.writeFileSync(dir + '/.alan-scratch.json', JSON.stringify(record));
  fs.writeFileSync(dir + '/connections.toml', 'generated metadata');
  fs.writeFileSync(dir + '/connections.toml.lock', '');
  return dir;
}
beforeEach(() => {
  parent = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'alan-scratch-test-')));
  root = fixture('fixture');
  marker = root + '/.alan-scratch.json';
  receipt = JSON.parse(fs.readFileSync(marker));
});
afterEach(() => fs.rmSync(parent, { recursive: true, force: true }));

test('preview then apply requires full ownership and dead owner', () => {
  assert.equal(inspectScratch(root, false, idle).state, 'would-clean');
  assert(fs.existsSync(marker));
  assert.equal(inspectScratch(root, true, idle).state, 'cleaned');
  assert(!fs.existsSync(root));
});

test('live or reused PID and inherited lease are retained', async () => {
  assert.equal(inspectScratch(fixture('live', process.pid), true, idle).state, 'retained');
  const fd = locked(marker, { mode: 'shared', create: false });
  const child = spawn('cat', [], { stdio: ['pipe', 'ignore', 'inherit', fd] });
  fs.closeSync(fd);
  try {
    assert.equal(inspectScratch(root, true, idle).state, 'retained');
  } finally {
    child.stdin.end();
    await once(child, 'close');
  }
  assert(fs.existsSync(root));
});

test('missing marker, symlink and replaced root are retained', () => {
  fs.unlinkSync(marker);
  assert.equal(inspectScratch(root, true, idle).state, 'retained');
  fs.renameSync(root, parent + '/original');
  fs.symlinkSync(parent + '/original', root);
  assert.equal(inspectScratch(root, true, idle).state, 'retained');
  fs.unlinkSync(root);
  fs.mkdirSync(root);
  fs.writeFileSync(marker, JSON.stringify(receipt));
  assert.equal(inspectScratch(root, true, idle).state, 'retained');
  assert(fs.existsSync(parent + '/original/connections.toml'));
});

test('open consumers and unknown markers never authorize deletion', () => {
  assert.equal(inspectScratch(root, true, () => [root + '/connections.toml']).state, 'retained');
  for (const value of [
    null,
    {},
    { ...receipt, version: 2 },
    { ...receipt, pid: 0 },
    { ...receipt, pid: 2 ** 64 },
    { ...receipt, kind: 'durable' },
    { ...receipt, extra: true },
  ]) {
    fs.writeFileSync(marker, JSON.stringify(value));
    assert.equal(inspectScratch(root, true, idle).state, 'retained');
  }
  assert(fs.existsSync(root));
});

test('authored patch in marked root retained', () => {
  fs.writeFileSync(root + '/source.patch', 'authored');
  assert.equal(inspectScratch(root, true, idle).state, 'retained');
  assert(fs.existsSync(root));
});

test('abrupt exit leaves a marked root that can be retired', () => {
  const result = spawnSync(process.execPath, [
    '--input-type=module',
    '-e',
    `
    import {locked} from '${new URL('./build_fs.mjs', import.meta.url).href}';
    import fs from 'node:fs';
    const file=process.argv[1];
    locked(file,{mode:'shared'});
    fs.writeFileSync(file, JSON.stringify({...JSON.parse(fs.readFileSync(file)),pid:process.pid}));
    process.exit(9);`,
    marker,
  ]);
  assert.equal(result.status, 9, result.stderr.toString());
  assert.equal(inspectScratch(root, true, idle).state, 'cleaned');
});

test('sweep excludes unmarked historical roots', () => {
  const legacy = path.join(parent, 'alan/builtin-skill-packages/old/123');
  fs.mkdirSync(legacy, { recursive: true });
  fs.writeFileSync(legacy + '/source.patch', 'authored');
  assert.equal(scratchOutputs(true, idle, parent).length, 1);
  assert(fs.existsSync(legacy + '/source.patch'));
});

test('collects open paths once across multiple dead roots', () => {
  const other = [fixture('extra-1'), fixture('extra-2')];
  let scans = 0;
  const rows = scratchOutputs(
    true,
    () => {
      scans++;
      return [root + '/connections.toml'];
    },
    parent,
  );
  assert.equal(scans, 1);
  assert.equal(rows.find((row) => row.path === root).state, 'retained');
  assert(fs.existsSync(root));
  for (const file of other) {
    assert.equal(rows.find((row) => row.path === file).state, 'cleaned');
    assert(!fs.existsSync(file));
  }
});

test('skips open paths if no root is eligible', () => {
  fs.mkdirSync(parent + '/alan-service-scratch-unmarked');
  fs.writeFileSync(marker, JSON.stringify({ ...receipt, pid: process.pid }));
  let scans = 0;
  const rows = scratchOutputs(
    true,
    () => {
      scans++;
      return [];
    },
    parent,
  );
  assert.equal(scans, 0);
  assert.deepEqual(
    rows.map((row) => row.state),
    ['retained', 'retained'],
  );
});

test('caches open paths failure and fails closed', () => {
  const other = fixture('extra-fail');
  let scans = 0;
  const rows = scratchOutputs(
    true,
    () => {
      scans++;
      throw new Error('lsof failed');
    },
    parent,
  );
  assert.equal(scans, 1);
  assert.deepEqual(
    rows.map((row) => row.state),
    ['retained', 'retained'],
  );
  assert(fs.existsSync(root) && fs.existsSync(other));
});

test('identity rechecked after consumer scan', () => {
  const result = inspectScratch(root, true, () => {
    fs.renameSync(root, parent + '/original');
    fs.mkdirSync(root);
    fs.writeFileSync(root + '/authored.patch', 'keep');
    return [];
  });
  assert.equal(result.state, 'retained');
  assert(fs.existsSync(root + '/authored.patch'));
});
