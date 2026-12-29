import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  parseCommandSpec,
  parsePeakRssBytes,
  buildAbbaSchedule,
  computePairedStats,
  runAbbaBench,
} from './abba-bench.mjs';

const SCRIPT_PATH = path.join(path.dirname(fileURLToPath(import.meta.url)), 'abba-bench.mjs');

function makeTempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-abba-bench-test-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function runCli(args) {
  return spawnSync(process.execPath, [SCRIPT_PATH, ...args], {
    encoding: 'utf8',
  });
}

test('parsePeakRssBytes parses macOS bytes and Linux kbytes accurately and ignores app stderr noise', () => {
  const macStderr = [
    'some benchmark log line',
    '        0.12 real         0.08 user         0.02 sys',
    '            12582912  maximum resident set size',
    '             1065200  peak memory footprint',
  ].join('\n');
  assert.equal(parsePeakRssBytes(macStderr, 'darwin'), 12_582_912);

  const linuxStderr = [
    'warning: warmup noise',
    '\tCommand being timed: "alan --version"',
    '\tUser time (seconds): 0.05',
    '\tMaximum resident set size (kbytes): 8192',
    '\tExit status: 0',
  ].join('\n');
  assert.equal(parsePeakRssBytes(linuxStderr, 'linux'), 8192 * 1024);

  assert.equal(parsePeakRssBytes('no rss here', 'darwin'), null);
  assert.equal(parsePeakRssBytes('0 maximum resident set size', 'darwin'), null);
  assert.equal(parsePeakRssBytes(linuxStderr, 'win32'), null);
});

test('parseCommandSpec splits direct argv, extracts leading VAR=val env assignments, and routes shell syntax', () => {
  const direct = parseCommandSpec('./target/alan --flag "hello world"');
  assert.equal(direct.usesShell, false);
  assert.equal(direct.cmd, './target/alan');
  assert.deepEqual(direct.args, ['--flag', 'hello world']);
  assert.deepEqual(direct.env, {});

  const withEnv = parseCommandSpec(
    'FOO=1 ALAN_CONFIG_PATH="/tmp/a b.toml" EMPTY="" ./target/alan --setting model=gpt-5.4',
  );
  assert.equal(withEnv.usesShell, false);
  assert.equal(withEnv.cmd, './target/alan');
  assert.deepEqual(withEnv.args, ['--setting', 'model=gpt-5.4']);
  assert.deepEqual(withEnv.env, {
    FOO: '1',
    ALAN_CONFIG_PATH: '/tmp/a b.toml',
    EMPTY: '',
  });

  const piped = parseCommandSpec('FOO=1 echo hi | cat');
  assert.equal(piped.usesShell, true);
  assert.equal(piped.cmd, '/bin/sh');
  assert.deepEqual(piped.args, ['-c', 'FOO=1 echo hi | cat']);
  assert.deepEqual(piped.env, {});

  assert.throws(() => parseCommandSpec('FOO=1 BAR=2'), /no executable/);
  assert.throws(() => parseCommandSpec('echo "unterminated'), /unterminated/);
  assert.throws(() => parseCommandSpec('   '), /non-empty/);
});

test('interleaved A-B-B-A ordering cancels linear thermal drift and writes structured receipt', (t) => {
  const dir = makeTempDir(t);
  const logFile = path.join(dir, 'order.jsonl');
  const receiptOut = path.join(dir, 'abba-receipt.json');
  const runner = path.join(dir, 'drift-runner.mjs');

  // Inject steep linear thermal/load drift (+20ms and +2 MiB per sequential invocation)
  // while A and B have identical intrinsic cost (100ms, 50 MiB).
  // A-B-B-A pair averages cancel linear drift exactly -> 0% delta!
  fs.writeFileSync(
    runner,
    `
import fs from 'node:fs';
const args = process.argv.slice(2);
const arm = args[args.indexOf('--arm') + 1];
const pair = Number(args[args.indexOf('--pair') + 1]);
const slot = Number(args[args.indexOf('--slot') + 1]);
const logPath = ${JSON.stringify(logFile)};
const existing = fs.existsSync(logPath)
  ? fs.readFileSync(logPath, 'utf8').trim().split('\\n').filter(Boolean)
  : [];
const step = existing.length;
fs.appendFileSync(logPath, JSON.stringify({ step, arm, pair, slot }) + '\\n');
const wall_ms = 100 + step * 20;
const peak_rss_bytes = 50 * 1024 * 1024 + step * 2 * 1024 * 1024;
process.stdout.write(JSON.stringify({ exit_code: 0, wall_ms, peak_rss_bytes }) + '\\n');
`,
    'utf8',
  );

  const res = runCli([
    '--base-cmd',
    'base-bin',
    '--head-cmd',
    'head-bin',
    '--pairs',
    '3',
    '--max-latency-regression-pct',
    '5',
    '--max-rss-regression-pct',
    '5',
    '--runner',
    runner,
    '--receipt-out',
    receiptOut,
  ]);

  assert.equal(res.status, 0, res.stdout + res.stderr);
  const receipt = JSON.parse(fs.readFileSync(receiptOut, 'utf8'));
  const expectedOrder = ['A', 'B', 'B', 'A', 'A', 'B', 'B', 'A', 'A', 'B', 'B', 'A'];
  assert.deepEqual(receipt.execution_order, expectedOrder);
  const loggedOrder = fs
    .readFileSync(logFile, 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line).arm);
  assert.deepEqual(loggedOrder, expectedOrder);
  assert.equal(receipt.passed, true);
  assert.equal(receipt.status, 'passed');
  assert.equal(receipt.sample_count, 12);
  assert.equal(receipt.summary.latency_delta_pct, 0);
  assert.equal(receipt.summary.rss_delta_pct, 0);
});

test('latency regression above threshold fails closed', (t) => {
  const dir = makeTempDir(t);
  const runner = path.join(dir, 'slow-head.mjs');
  fs.writeFileSync(
    runner,
    `
const args = process.argv.slice(2);
const arm = args[args.indexOf('--arm') + 1];
const wall_ms = arm === 'A' ? 100 : 125;
process.stdout.write(JSON.stringify({ exit_code: 0, wall_ms, peak_rss_bytes: 20_000_000 }) + '\\n');
`,
    'utf8',
  );

  const res = runCli([
    '--base-cmd',
    'base-bin',
    '--head-cmd',
    'head-bin',
    '--pairs',
    '3',
    '--max-latency-regression-pct',
    '10',
    '--max-rss-regression-pct',
    '10',
    '--runner',
    runner,
  ]);

  assert.equal(res.status, 1);
  const receipt = JSON.parse(res.stdout);
  assert.equal(receipt.passed, false);
  assert.equal(receipt.status, 'failed_latency_regression');
  assert.equal(receipt.summary.latency_delta_pct, 25);
  assert.equal(receipt.summary.rss_delta_pct, 0);
});

test('peak RSS regression above threshold fails closed', (t) => {
  const dir = makeTempDir(t);
  const runner = path.join(dir, 'heavy-head.mjs');
  fs.writeFileSync(
    runner,
    `
const args = process.argv.slice(2);
const arm = args[args.indexOf('--arm') + 1];
const peak_rss_bytes = arm === 'A' ? 100_000_000 : 118_000_000;
process.stdout.write(JSON.stringify({ exit_code: 0, wall_ms: 80, peak_rss_bytes }) + '\\n');
`,
    'utf8',
  );

  const res = runCli([
    '--base-cmd',
    'base-bin',
    '--head-cmd',
    'head-bin',
    '--pairs',
    '2',
    '--max-latency-regression-pct',
    '10',
    '--max-rss-regression-pct',
    '10',
    '--runner',
    runner,
  ]);

  assert.equal(res.status, 1);
  const receipt = JSON.parse(res.stdout);
  assert.equal(receipt.passed, false);
  assert.equal(receipt.status, 'failed_rss_regression');
  assert.equal(receipt.summary.rss_delta_pct, 18);
});

test('combined latency and RSS regressions report both reasons and fail closed', async () => {
  const receipt = await runAbbaBench({
    baseCmd: 'a',
    headCmd: 'b',
    pairs: 2,
    maxLatencyRegressionPct: 5,
    maxRssRegressionPct: 5,
    sampleFn: ({ arm, pair, slot }) => ({
      arm,
      pair,
      slot,
      exit_code: 0,
      wall_ms: arm === 'A' ? 100 : 115,
      peak_rss_bytes: arm === 'A' ? 10_000_000 : 12_000_000,
      error: null,
    }),
  });
  assert.equal(receipt.passed, false);
  assert.equal(receipt.status, 'failed_latency_and_rss_regression');
  assert.equal(receipt.reasons.length, 2);
});

test('non-zero command exit, invalid pairs, zero samples, and missing RSS fail closed', async (t) => {
  const dir = makeTempDir(t);
  const failMidRun = path.join(dir, 'fail-mid.mjs');
  fs.writeFileSync(
    failMidRun,
    `
const args = process.argv.slice(2);
const pair = Number(args[args.indexOf('--pair') + 1]);
const slot = Number(args[args.indexOf('--slot') + 1]);
if (pair === 0 && slot === 2) {
  process.stdout.write(JSON.stringify({ exit_code: 2, error: 'boom' }) + '\\n');
} else {
  process.stdout.write(JSON.stringify({ exit_code: 0, wall_ms: 50, peak_rss_bytes: 10_000_000 }) + '\\n');
}
`,
    'utf8',
  );

  const failRes = runCli([
    '--base-cmd',
    'base-bin',
    '--head-cmd',
    'head-bin',
    '--pairs',
    '2',
    '--runner',
    failMidRun,
  ]);
  assert.equal(failRes.status, 1);
  const failReceipt = JSON.parse(failRes.stdout);
  assert.equal(failReceipt.passed, false);
  assert.equal(failReceipt.status, 'failed_command');
  assert.deepEqual(failReceipt.execution_order, ['A', 'B', 'B']);

  // Zero pairs rejected
  const zeroPairsRes = runCli([
    '--base-cmd',
    'base-bin',
    '--head-cmd',
    'head-bin',
    '--pairs',
    '0',
  ]);
  assert.equal(zeroPairsRes.status, 1);
  assert.equal(JSON.parse(zeroPairsRes.stdout).passed, false);

  // Zero samples rejected
  assert.equal(computePairedStats([], 3).valid, false);
  assert.throws(() => buildAbbaSchedule(0), /integer >= 1/);

  // Missing RSS fails closed
  const missingRss = await runAbbaBench({
    baseCmd: 'a',
    headCmd: 'b',
    pairs: 1,
    sampleFn: ({ arm, pair, slot }) => ({
      arm,
      pair,
      slot,
      exit_code: 0,
      wall_ms: 10,
      peak_rss_bytes: null,
      error: null,
    }),
  });
  assert.equal(missingRss.passed, false);
  assert.equal(missingRss.status, 'failed_zero_work');
});

test('warmup runs before timed A-B-B-A samples, is excluded from stats, and fails closed on warmup error', async () => {
  const calls = [];
  const receipt = await runAbbaBench({
    baseCmd: 'a',
    headCmd: 'b',
    pairs: 1,
    warmup: 1,
    sampleFn: ({ arm, pair, slot }) => {
      calls.push({ arm, pair, slot });
      return {
        arm,
        pair,
        slot,
        exit_code: 0,
        wall_ms: pair < 0 ? 9999 : 50,
        peak_rss_bytes: pair < 0 ? 999_999_999 : 20_000_000,
        error: null,
      };
    },
  });
  assert.equal(receipt.passed, true);
  assert.equal(calls.length, 6);
  assert.deepEqual(
    calls.slice(0, 2).map((c) => [c.pair, c.arm]),
    [
      [-1, 'A'],
      [-1, 'B'],
    ],
  );
  assert.deepEqual(receipt.execution_order, ['A', 'B', 'B', 'A']);
  assert.equal(receipt.summary.base_median_ms, 50);

  const failedWarmup = await runAbbaBench({
    baseCmd: 'a',
    headCmd: 'b',
    pairs: 1,
    warmup: 1,
    sampleFn: ({ arm, pair, slot }) => ({
      arm,
      pair,
      slot,
      exit_code: arm === 'B' ? 1 : 0,
      wall_ms: 10,
      peak_rss_bytes: 10_000_000,
      error: arm === 'B' ? 'warmup crashed' : null,
    }),
  });
  assert.equal(failedWarmup.passed, false);
  assert.equal(failedWarmup.status, 'failed_command');
  assert.equal(failedWarmup.sample_count, 0);
});

test('sample timeout terminates and reaps child workload process group before returning', {
  skip: process.platform === 'win32',
}, async (t) => {
  const dir = makeTempDir(t);
  const leakedFile = path.join(dir, 'leaked.txt');
  const fakeTime = path.join(dir, 'fake-time.sh');
  const workload = path.join(dir, 'slow-workload.mjs');

  // Workload ignores SIGTERM to also verify SIGKILL escalation on the entire process group.
  fs.writeFileSync(
    workload,
    `
import fs from 'node:fs';
process.on('SIGTERM', () => {});
setTimeout(() => {
  fs.writeFileSync(${JSON.stringify(leakedFile)}, 'leaked-after-timeout');
}, 400);
`,
    'utf8',
  );

  // Timing wrapper mimics /usr/bin/time spawning a child workload and waiting on it.
  fs.writeFileSync(
    fakeTime,
    `#!/bin/sh
shift
"$@" &
child=$!
wait "$child"
`,
    { mode: 0o755 },
  );

  const cmd = `${process.execPath} ${workload}`;
  const res = runCli([
    '--base-cmd',
    cmd,
    '--head-cmd',
    cmd,
    '--pairs',
    '1',
    '--timeout-ms',
    '80',
    '--time-bin',
    fakeTime,
  ]);
  assert.equal(res.status, 1);
  const receipt = JSON.parse(res.stdout);
  assert.equal(receipt.passed, false);
  assert.equal(receipt.status, 'failed_command');
  assert.match(receipt.reasons[0], /timed out/i);

  // Wait past the workload's 400ms write timer and confirm the child never wrote the file.
  await new Promise((resolve) => setTimeout(resolve, 600));
  assert.equal(
    fs.existsSync(leakedFile),
    false,
    'descendant workload survived timeout and wrote leaked.txt',
  );
});

test('real /usr/bin/time end-to-end execution works for direct argv, leading VAR=val env, and shell commands', {
  skip: !['darwin', 'linux'].includes(process.platform) || !fs.existsSync('/usr/bin/time'),
}, (t) => {
  const dir = makeTempDir(t);
  const checkEnvScript = path.join(dir, 'check-env.mjs');
  fs.writeFileSync(
    checkEnvScript,
    `
import assert from 'node:assert/strict';
assert.equal(process.env.FOO, process.argv[2]);
assert.equal(process.env.BAR, 'hello world');
`,
    'utf8',
  );

  for (const [baseCmd, headCmd] of [
    [`${process.execPath} --version`, `${process.execPath} --version`],
    ['FOO=1 true', 'FOO=2 true'],
    [
      `FOO=alpha BAR="hello world" ${process.execPath} ${checkEnvScript} alpha`,
      `FOO=beta BAR="hello world" ${process.execPath} ${checkEnvScript} beta`,
    ],
    [
      `${process.execPath} -e "let s=0;for(let i=0;i<50000;i++)s+=i;"`,
      `${process.execPath} -e "let s=0;for(let i=0;i<50000;i++)s+=i;"`,
    ],
  ]) {
    const res = runCli([
      '--base-cmd',
      baseCmd,
      '--head-cmd',
      headCmd,
      '--pairs',
      '1',
      '--max-latency-regression-pct',
      '500',
      '--max-rss-regression-pct',
      '500',
    ]);
    assert.equal(res.status, 0, res.stdout + res.stderr);
    const receipt = JSON.parse(res.stdout);
    assert.equal(receipt.passed, true);
    assert.deepEqual(receipt.execution_order, ['A', 'B', 'B', 'A']);
    assert.equal(receipt.samples.length, 4);
    for (const sample of receipt.samples) {
      assert.equal(sample.exit_code, 0);
      assert.ok(sample.wall_ms > 0, `expected positive wall_ms, got ${sample.wall_ms}`);
      assert.ok(
        sample.peak_rss_bytes > 0,
        `expected positive peak_rss_bytes, got ${sample.peak_rss_bytes}`,
      );
    }
  }
});
