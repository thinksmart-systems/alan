import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { sha } from './harness/common.mjs';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  JOURNEY_IDS,
  buildExecutionPlan,
  evaluateZeroWorkGuard,
  extractCargoExecutable,
  parseCliArgs,
  parseExecutedTestCount,
  parseJourneyFilter,
  runGoldenE2e,
} from './run-golden-e2e.mjs';

test('parseJourneyFilter defaults to canonical J1-J6, supports comma/repeat filters, and fails closed', () => {
  assert.deepEqual(parseJourneyFilter(undefined), JOURNEY_IDS);
  assert.deepEqual(parseJourneyFilter(['j1,J3', 'j1', 'J6']), ['J1', 'J3', 'J6']);
  assert.throws(() => parseJourneyFilter(['J99']), /unknown journey/);
  assert.throws(() => parseJourneyFilter([' , ']), /selected zero journeys/);
});

test('buildExecutionPlan builds GUI only on darwin when J6 is selected and tags OS scope explicitly on linux', () => {
  const macAll = buildExecutionPlan(JOURNEY_IDS, { platform: 'darwin', useNextest: true });
  assert.deepEqual(
    macAll.builds.map((b) => b.id),
    ['alan-bin', 'alan-gui-bin', 'alan-gui-tests'],
  );
  const macJ6 = macAll.journeys.find((j) => j.journey === 'J6');
  assert.equal(macJ6.checks.every((c) => c.runnable), true);

  const macJ1Only = buildExecutionPlan(['J1', 'J2'], { platform: 'darwin', useNextest: true });
  assert.deepEqual(
    macJ1Only.builds.map((b) => b.id),
    ['alan-bin'],
  );

  const linuxAll = buildExecutionPlan(JOURNEY_IDS, { platform: 'linux', useNextest: true });
  assert.deepEqual(
    linuxAll.builds.map((b) => b.id),
    ['alan-bin'],
  );
  const linuxJ6 = linuxAll.journeys.find((j) => j.journey === 'J6');
  assert.equal(linuxJ6.checks.find((c) => c.id === 'j6-cross-os-mcp-serve').runnable, true);
  const linuxGui = linuxJ6.checks.find((c) => c.id === 'j6-macos-companion-gui');
  assert.equal(linuxGui.runnable, false);
  assert.equal(linuxGui.os_scope, 'darwin-only');
  assert.match(linuxGui.skip_reason, /OS-scoped/);

  const cargoTestPlan = buildExecutionPlan(['J1'], { platform: 'linux', useNextest: false });
  const j1Args = cargoTestPlan.journeys[0].checks[0].args;
  assert.equal(j1Args[0], 'test');
  assert.equal(j1Args.includes('--color'), true);
  assert.equal(j1Args[j1Args.indexOf('--color') + 1], 'never');
});

test('parseExecutedTestCount parses cargo-nextest and cargo test summaries accurately', () => {
  assert.equal(
    parseExecutedTestCount('Summary [ 2.104s] 3 tests run: 3 passed, 0 skipped\n', true),
    3,
  );
  assert.equal(
    parseExecutedTestCount('Summary [ 0.010s] 0 tests run: 0 passed, 0 skipped\n', true),
    0,
  );
  assert.equal(
    parseExecutedTestCount(
      'test result: ok. 2 passed; 0 failed; 0 ignored;\ntest result: ok. 4 passed; 0 failed; 1 ignored;\n',
      false,
    ),
    6,
  );
  assert.equal(parseExecutedTestCount('test result: ok. 0 passed; 0 failed; 0 ignored;\n', false), 0);
  // ANSI-colored output (e.g., under CI CARGO_TERM_COLOR=always) must still parse accurately.
  assert.equal(
    parseExecutedTestCount('test result: \x1b[32mok\x1b[0m. 2 passed; 0 failed; 0 ignored;\n', false),
    2,
  );
  assert.equal(
    parseExecutedTestCount('\x1b[32mSummary\x1b[0m [ 1.0s] 3 tests run: 3 passed, 0 skipped\n', true),
    3,
  );
});

test('evaluateZeroWorkGuard fails closed if any runnable check executes 0 tests', () => {
  const zeroCheck = evaluateZeroWorkGuard({
    journey: 'J1',
    status: 'passed',
    executed_count: 2,
    duration_ms: 100,
    os_scope: 'cross-os',
    checks: [
      { id: 'c1', status: 'passed', executed_count: 2 },
      { id: 'c2', status: 'passed', executed_count: 0 },
    ],
  });
  assert.equal(zeroCheck.status, 'failed');
  assert.match(zeroCheck.error, /zero-work guard/);

  const valid = evaluateZeroWorkGuard({
    journey: 'J6',
    status: 'passed',
    executed_count: 1,
    duration_ms: 100,
    os_scope: 'cross-os (darwin-only GUI skipped by OS)',
    checks: [
      { id: 'j6-cross-os-mcp-serve', status: 'passed', executed_count: 1 },
      { id: 'j6-macos-companion-gui', status: 'os_scoped_skip', executed_count: 0 },
    ],
  });
  assert.equal(valid.status, 'passed');
});

test('extractCargoExecutable picks the requested compiler artifact', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-e2e-artifact-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const bin = path.join(dir, 'alan');
  fs.writeFileSync(bin, '#!/bin/sh\n');
  const lines = [
    JSON.stringify({ reason: 'compiler-artifact', target: { name: 'other' }, executable: null }),
    JSON.stringify({ reason: 'compiler-artifact', target: { name: 'alan' }, executable: bin }),
  ].join('\n');
  assert.equal(extractCargoExecutable(lines, 'alan'), fs.realpathSync(bin));
  assert.throws(() => extractCargoExecutable('{"reason":"build-finished"}\n', 'alan'), /no executable/);
});

test('runGoldenE2e builds once, emits receipt schema, and enforces zero-work guard on zero-test exit 0', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-e2e-runner-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const fakeAlan = path.join(dir, 'alan');
  fs.writeFileSync(fakeAlan, '#!/bin/sh\n');
  const receiptPath = path.join(dir, 'receipt.json');

  // 1. Happy path on Linux for J1 + J6 (builds alan ONCE, skips darwin GUI explicitly).
  let buildCalls = 0;
  let snapshot;
  const happyReceipt = runGoldenE2e(
    { journeys: ['J1', 'J6'], dryRun: false, receiptPath, platform: 'linux' },
    {
      useNextest: true,
      invoke: (cmd, args) => {
        if (cmd === 'git') return { status: 0, stdout: 'deadbeef\n', stderr: '' };
        if (cmd === 'cargo' && args[0] === 'build') {
          buildCalls++;
          return {
            status: 0,
            stdout: JSON.stringify({
              reason: 'compiler-artifact',
              target: { name: 'alan' },
              executable: fakeAlan,
            }),
            stderr: '',
          };
        }
        if (cmd === 'cargo' && args[0] === 'nextest') {
          assert(args.includes('--no-tests=fail'));
          // A later Cargo test can relink the same target with dev dependencies.
          fs.writeFileSync(fakeAlan, 'test build');
          return {
            status: 0,
            stdout: 'Summary [ 0.500s] 3 tests run: 3 passed, 0 skipped\n',
            stderr: '',
          };
        }
        if (cmd === process.execPath && args[0] === 'scripts/harness/probe_cli_mcp.mjs') {
          snapshot = args.at(-1);
          assert.equal(fs.readFileSync(snapshot, 'utf8'), '#!/bin/sh\n');
          return { status: 0, stdout: '{"ok":true}\n', stderr: '' };
        }
        throw new Error(`unexpected command: ${cmd} ${args.join(' ')}`);
      },
    },
  );
  assert.equal(buildCalls, 1, 'must build alan exactly once');
  assert.equal(happyReceipt.passed, true);
  assert.equal(fs.existsSync(snapshot), false);
  assert.equal(happyReceipt.artifact_sha256['alan-bin'], sha('#!/bin/sh\n'));
  assert.equal(happyReceipt.journeys.length, 2);
  for (const row of happyReceipt.journeys) {
    for (const field of ['journey', 'status', 'executed_count', 'duration_ms', 'os_scope']) {
      assert(Object.hasOwn(row, field), `receipt row missing ${field}`);
    }
    assert.equal(row.status, 'passed');
    assert(row.executed_count >= 1);
  }
  const j6GuiCheck = happyReceipt.journeys[1].checks.find((c) => c.id === 'j6-macos-companion-gui');
  assert.equal(j6GuiCheck.status, 'os_scoped_skip');
  assert.equal(JSON.parse(fs.readFileSync(receiptPath, 'utf8')).passed, true);

  // 2. Zero-work guard fails closed when cargo nextest exits 0 but ran 0 tests.
  const zeroReceipt = runGoldenE2e(
    { journeys: ['J1'], dryRun: false, receiptPath, platform: 'linux' },
    {
      useNextest: true,
      invoke: (cmd, args) => {
        if (cmd === 'git') return { status: 0, stdout: 'deadbeef\n', stderr: '' };
        if (cmd === 'cargo' && args[0] === 'build') {
          return {
            status: 0,
            stdout: JSON.stringify({
              reason: 'compiler-artifact',
              target: { name: 'alan' },
              executable: fakeAlan,
            }),
            stderr: '',
          };
        }
        return { status: 0, stdout: 'Summary [ 0.001s] 0 tests run: 0 passed, 0 skipped\n', stderr: '' };
      },
    },
  );
  assert.equal(zeroReceipt.passed, false);
  assert.equal(zeroReceipt.journeys[0].status, 'failed');
  assert.match(zeroReceipt.journeys[0].error, /zero-work guard/);
});

test('CLI --dry-run prints valid JSON execution plan without executing builds', () => {
  const script = fileURLToPath(new URL('./run-golden-e2e.mjs', import.meta.url));
  const res = spawnSync(process.execPath, [script, '--dry-run', '--journey', 'J1,J6', '--platform', 'linux'], {
    encoding: 'utf8',
  });
  assert.equal(res.status, 0, res.stderr);
  const idx = res.stdout.indexOf('{');
  const parsed = JSON.parse(res.stdout.slice(idx));
  assert.equal(parsed.dry_run, true);
  assert.deepEqual(
    parsed.plan.journeys.map((j) => j.journey),
    ['J1', 'J6'],
  );
  assert.deepEqual(parseCliArgs(['--journey', 'J2']).journeys, ['J2']);
});
