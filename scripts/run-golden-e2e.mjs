#!/usr/bin/env node
// Unified Golden User Journeys (J1-J6) deterministic E2E runner (`just e2e`).
// Builds `alan` (and `alan-gui` on macOS when J6 runs) ONCE against the warm Cargo target dir,
// runs curated real-binary journeys with zero-work guards, and emits a structured JSON receipt.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { hashFile } from './harness/common.mjs';

export const ROOT = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
export const DEFAULT_RECEIPT_PATH = path.join(ROOT, 'target/harness/e2e/receipt.json');

export const JOURNEY_IDS = ['J1', 'J2', 'J3', 'J4', 'J5', 'J6'];

export const JOURNEY_META = {
  J1: { name: 'Terminal boot & core tool loop', os_scope: 'cross-os' },
  J2: { name: 'OS sandbox & mount confinement', os_scope: 'cross-os' },
  J3: { name: 'Long-session compaction & recovery', os_scope: 'cross-os' },
  J4: { name: 'Multi-stream concurrency & write isolation', os_scope: 'cross-os' },
  J5: { name: 'Quartermaster (q) & /mnt/<app> mounts', os_scope: 'cross-os' },
  J6: { name: 'External control & companion GUI', os_scope: 'cross-os+macos-gui' },
};

export function parseJourneyFilter(rawValues) {
  if (!rawValues || rawValues.length === 0) return [...JOURNEY_IDS];
  const out = [];
  const seen = new Set();
  for (const raw of rawValues) {
    for (const part of String(raw).split(',')) {
      const id = part.trim().toUpperCase();
      if (!id) continue;
      if (!JOURNEY_IDS.includes(id)) {
        throw new Error(`unknown journey "${part.trim()}"; expected one of ${JOURNEY_IDS.join(', ')}`);
      }
      if (!seen.has(id)) {
        seen.add(id);
        out.push(id);
      }
    }
  }
  if (out.length === 0) {
    throw new Error(`--journey filter selected zero journeys; expected one of ${JOURNEY_IDS.join(', ')}`);
  }
  return out;
}

export function parseCliArgs(argv = process.argv.slice(2)) {
  const { values } = parseArgs({
    args: argv,
    allowPositionals: false,
    options: {
      journey: { type: 'string', multiple: true },
      'dry-run': { type: 'boolean' },
      receipt: { type: 'string' },
      platform: { type: 'string' },
      help: { type: 'boolean' },
    },
  });
  const journeys = parseJourneyFilter(values.journey);
  const platform = values.platform ?? process.platform;
  if (!['darwin', 'linux'].includes(platform)) {
    throw new Error(`unsupported platform "${platform}"; expected darwin or linux`);
  }
  return {
    journeys,
    dryRun: Boolean(values['dry-run']),
    receiptPath: values.receipt ? path.resolve(ROOT, values.receipt) : DEFAULT_RECEIPT_PATH,
    platform,
    help: Boolean(values.help),
  };
}

export function hasNextestOnPath(envPath = process.env.PATH || '') {
  return envPath.split(path.delimiter).some((dir) => {
    if (!dir) return false;
    try {
      fs.accessSync(path.join(dir, 'cargo-nextest'), fs.constants.X_OK);
      return true;
    } catch {
      return false;
    }
  });
}

export function buildExecutionPlan(journeys, { platform = process.platform, useNextest = true } = {}) {
  const rustTest = (id, pkg, tests) => ({
    id,
    kind: 'cargo-test',
    os_scope: 'cross-os',
    runnable: true,
    package: pkg,
    tests,
    command: 'cargo',
    args: useNextest
      ? [
          'nextest',
          'run',
          '--locked',
          '--color',
          'never',
          '--no-tests=fail',
          '-p',
          pkg,
          ...tests.flatMap((t) => ['--test', t]),
        ]
      : [
          'test',
          '--locked',
          '--color',
          'never',
          '-p',
          pkg,
          ...tests.flatMap((t) => ['--test', t]),
          '--',
          '--color',
          'never',
        ],
  });

  const definitions = {
    J1: [
      rustTest('j1-pty-and-tools', 'alan', [
        'golden_j1_pty_and_tools_e2e',
        'oneshot_grant_cwd_integration_test',
      ]),
    ],
    J2: [
      rustTest('j2-governed-sandbox', 'alan', ['golden_j2_sandbox_confinement_e2e']),
      rustTest('j2-security-differential', 'alan-os-host', ['security_differential_test']),
    ],
    J3: [
      rustTest('j3-compaction-resume', 'alan', ['golden_j3_compaction_recovery_e2e']),
      {
        id: 'j3-joint-recovery-offline',
        kind: 'node-script',
        os_scope: 'cross-os',
        runnable: true,
        script: 'scripts/harness/joint_recovery.mjs',
        min_expected_count: 1,
        command: process.execPath,
        args: ['scripts/harness/joint_recovery.mjs', '<PREBUILT_ALAN>', '<TMP_DIR>/j3-joint-recovery', 'release'],
      },
    ],
    J4: [
      rustTest('j4-concurrent-workstreams', 'alan', ['golden_j4_concurrent_workstreams_e2e']),
      rustTest('j4-cow-and-host-isolation', 'alan-os-host', [
        'cow_branch_arena_e2e',
        'single_instance_host',
      ]),
    ],
    J5: [
      rustTest('j5-quartermaster-cli', 'alan', ['golden_j5_quartermaster_grants_e2e']),
      rustTest('j5-fileserver-confinement', 'alan-service-manager', ['fileserver_package']),
    ],
    J6: [
      {
        id: 'j6-cross-os-mcp-serve',
        kind: 'node-script',
        os_scope: 'cross-os',
        runnable: true,
        script: 'scripts/harness/probe_cli_mcp.mjs',
        min_expected_count: 1,
        command: process.execPath,
        args: ['scripts/harness/probe_cli_mcp.mjs', '--verify', '--per-turn', '<PREBUILT_ALAN>'],
      },
      {
        id: 'j6-macos-companion-gui',
        kind: 'node-script',
        os_scope: 'darwin-only',
        runnable: platform === 'darwin',
        skip_reason: platform === 'darwin' ? null : `OS-scoped macOS companion GUI check skipped on ${platform}`,
        script: 'scripts/harness/product_gate.mjs',
        min_expected_count: 1,
        command: process.execPath,
        args: [
          'scripts/harness/product_gate.mjs',
          '--prebuilt-bin',
          '<PREBUILT_ALAN>',
          '--prebuilt-gui-bin',
          '<PREBUILT_ALAN_GUI>',
          '--prebuilt-gui-tests',
          '<PREBUILT_ALAN_GUI_TESTS>',
        ],
      },
    ],
  };

  const needsGuiBuild = platform === 'darwin' && journeys.includes('J6');
  return {
    platform,
    use_nextest: useNextest,
    builds: [
      {
        id: 'alan-bin',
        cwd: ROOT,
        command: 'cargo',
        args: ['build', '--locked', '-p', 'alan', '--bin', 'alan', '--message-format=json-render-diagnostics'],
      },
      ...(needsGuiBuild
        ? [
            {
              id: 'alan-gui-bin',
              cwd: path.join(ROOT, 'apps/alan-gui'),
              command: 'cargo',
              args: ['build', '--locked', '--bin', 'alan-gui', '--message-format=json-render-diagnostics'],
            },
            {
              id: 'alan-gui-tests',
              cwd: path.join(ROOT, 'apps/alan-gui'),
              command: 'cargo',
              args: ['test', '--locked', '--lib', '--no-run', '--message-format=json-render-diagnostics'],
            },
          ]
        : []),
    ],
    journeys: journeys.map((id) => ({
      journey: id,
      name: JOURNEY_META[id].name,
      os_scope: id === 'J6' && platform !== 'darwin' ? 'cross-os (darwin-only GUI skipped by OS)' : JOURNEY_META[id].os_scope,
      checks: definitions[id],
    })),
  };
}

export function parseExecutedTestCount(output, useNextest) {
  const plain = String(output || '').replace(/\x1b\[[0-9;]*[A-Za-z]/g, '');
  if (useNextest) {
    // Nextest emits: `Summary [   1.234s] 3 tests run: 3 passed, 0 skipped`
    let total = 0;
    let matched = false;
    for (const match of plain.matchAll(/Summary\s+\[[^\]]+\]\s+(\d+)\s+tests?\s+run:/g)) {
      total += Number(match[1]);
      matched = true;
    }
    return matched ? total : 0;
  }
  // Standard `cargo test` emits: `test result: ok. 2 passed; 0 failed; 0 ignored; ...`
  let total = 0;
  for (const match of plain.matchAll(/test result:\s+\w+\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;/g)) {
    total += Number(match[1]) + Number(match[2]);
  }
  return total;
}

export function extractCargoExecutable(jsonLines, expectedTargetName, { expectTest = false } = {}) {
  const candidates = [];
  for (const rawLine of jsonLines.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line.startsWith('{')) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      continue;
    }
    if (msg.reason === 'compiler-artifact' && msg.executable) {
      if (expectTest && !msg.profile?.test) continue;
      candidates.push({ name: msg.target?.name ?? '', executable: msg.executable });
    }
  }
  const exact = expectedTargetName
    ? candidates.filter((c) => c.name === expectedTargetName)
    : candidates;
  const match = exact.at(-1) ?? candidates.at(-1);
  if (!match) {
    throw new Error(`cargo build produced no executable artifact (expected "${expectedTargetName || 'any'}")`);
  }
  return fs.realpathSync(match.executable);
}

export function evaluateZeroWorkGuard(journeyResult) {
  if (journeyResult.status !== 'passed') return journeyResult;
  const runnableChecks = journeyResult.checks.filter((c) => c.status !== 'os_scoped_skip');
  if (runnableChecks.length === 0) {
    return {
      ...journeyResult,
      status: 'failed',
      error: `zero-work guard: journey ${journeyResult.journey} had zero runnable checks`,
    };
  }
  const zeroCheck = runnableChecks.find((c) => !Number.isInteger(c.executed_count) || c.executed_count < 1);
  if (zeroCheck) {
    return {
      ...journeyResult,
      status: 'failed',
      error: `zero-work guard: check "${zeroCheck.id}" executed 0 tests/checks`,
    };
  }
  if (!Number.isInteger(journeyResult.executed_count) || journeyResult.executed_count < 1) {
    return {
      ...journeyResult,
      status: 'failed',
      error: `zero-work guard: journey ${journeyResult.journey} executed 0 tests/checks`,
    };
  }
  return journeyResult;
}

function defaultSpawn(command, args, options) {
  const res = spawnSync(command, args, {
    encoding: 'utf8',
    maxBuffer: 128 * 1024 * 1024,
    ...options,
  });
  if (res.error) throw res.error;
  return {
    status: res.status ?? 1,
    stdout: res.stdout ?? '',
    stderr: res.stderr ?? '',
  };
}

function gitRevision(invoke) {
  try {
    const res = invoke('git', ['rev-parse', 'HEAD'], { cwd: ROOT });
    return res.status === 0 ? res.stdout.trim() : 'unknown';
  } catch {
    return 'unknown';
  }
}

export function runGoldenE2e(opts, { invoke = defaultSpawn, useNextest = hasNextestOnPath() } = {}) {
  const plan = buildExecutionPlan(opts.journeys, { platform: opts.platform, useNextest });
  if (opts.dryRun) {
    return { dry_run: true, plan };
  }

  const totalStart = performance.now();
  const buildStart = performance.now();
  const artifacts = {};
  const expectedTargetNames = {
    'alan-bin': { name: 'alan', expectTest: false },
    'alan-gui-bin': { name: 'alan-gui', expectTest: false },
    'alan-gui-tests': { name: 'alan-gui', expectTest: true },
  };

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-golden-e2e-'));
  const journeyResults = [];
  const digests = {};
  let buildDurationMs;
  try {
    for (const step of plan.builds) {
      console.log(`==> build [${step.id}]: ${step.command} ${step.args.join(' ')}`);
      const res = invoke(step.command, step.args, {
        cwd: step.cwd,
        env: process.env,
        stdio: ['ignore', 'pipe', 'inherit'],
      });
      if (res.status !== 0) {
        throw new Error(`build step "${step.id}" failed (exit ${res.status})`);
      }
      const targetSpec = expectedTargetNames[step.id] ?? { name: '', expectTest: false };
      const executable = extractCargoExecutable(res.stdout, targetSpec.name, {
        expectTest: targetSpec.expectTest,
      });
      // Cargo tests can replace the top-level executable in the warm target.
      // Keep the exact prebuilt bytes for every later product check.
      const snapshot = path.join(tmpRoot, path.basename(executable));
      fs.copyFileSync(executable, snapshot, fs.constants.COPYFILE_FICLONE | fs.constants.COPYFILE_EXCL);
      artifacts[step.id] = snapshot;
      digests[step.id] = hashFile(snapshot);
      console.log(`    built: ${executable} (sha256 ${digests[step.id]})`);
    }
    buildDurationMs = Math.round(performance.now() - buildStart);

    for (const j of plan.journeys) {
      const jStart = performance.now();
      const checkResults = [];
      let journeyFailed = false;
      let journeyError = null;
      let totalExecuted = 0;

      console.log(`\n==> Journey ${j.journey}: ${j.name} (${j.os_scope})`);
      for (const check of j.checks) {
        if (!check.runnable) {
          console.log(`    [os-scoped-skip] ${check.id}: ${check.skip_reason}`);
          checkResults.push({
            id: check.id,
            status: 'os_scoped_skip',
            executed_count: 0,
            duration_ms: 0,
            os_scope: check.os_scope,
            reason: check.skip_reason,
          });
          continue;
        }

        const resolvedArgs = check.args.map((arg) =>
          arg
            .replaceAll('<PREBUILT_ALAN>', artifacts['alan-bin'] ?? '')
            .replaceAll('<PREBUILT_ALAN_GUI>', artifacts['alan-gui-bin'] ?? '')
            .replaceAll('<PREBUILT_ALAN_GUI_TESTS>', artifacts['alan-gui-tests'] ?? '')
            .replaceAll('<TMP_DIR>', tmpRoot),
        );

        const cStart = performance.now();
        console.log(`    -> ${check.id}: ${check.command} ${resolvedArgs.join(' ')}`);
        const res = invoke(check.command, resolvedArgs, {
          cwd: ROOT,
          env: { ...process.env, NEXTEST_HIDE_PROGRESS_BAR: '1' },
          stdio: ['ignore', 'pipe', 'pipe'],
        });
        const cDurationMs = Math.round(performance.now() - cStart);
        const combined = (res.stdout || '') + '\n' + (res.stderr || '');

        let executedCount = 0;
        if (check.kind === 'cargo-test') {
          executedCount = parseExecutedTestCount(combined, useNextest);
        } else if (res.status === 0) {
          executedCount = check.min_expected_count ?? 1;
        }

        if (res.status !== 0) {
          process.stderr.write(combined);
          journeyFailed = true;
          journeyError = `check "${check.id}" exited with status ${res.status}`;
          checkResults.push({
            id: check.id,
            status: 'failed',
            executed_count: executedCount,
            duration_ms: cDurationMs,
            os_scope: check.os_scope,
            error: journeyError,
          });
          console.error(`    FAIL ${check.id} (exit ${res.status}, ${cDurationMs}ms)`);
          break;
        }

        if (executedCount < 1) {
          process.stderr.write(combined);
          journeyFailed = true;
          journeyError = `zero-work guard: check "${check.id}" executed 0 tests/checks`;
          checkResults.push({
            id: check.id,
            status: 'failed',
            executed_count: 0,
            duration_ms: cDurationMs,
            os_scope: check.os_scope,
            error: journeyError,
          });
          console.error(`    FAIL ${check.id}: zero tests/checks executed`);
          break;
        }

        totalExecuted += executedCount;
        checkResults.push({
          id: check.id,
          status: 'passed',
          executed_count: executedCount,
          duration_ms: cDurationMs,
          os_scope: check.os_scope,
        });
        console.log(`    ok ${check.id} (${executedCount} executed, ${(cDurationMs / 1000).toFixed(2)}s)`);
      }

      const rawJourney = {
        journey: j.journey,
        name: j.name,
        status: journeyFailed ? 'failed' : 'passed',
        executed_count: totalExecuted,
        duration_ms: Math.round(performance.now() - jStart),
        os_scope: j.os_scope,
        ...(journeyError ? { error: journeyError } : {}),
        checks: checkResults,
      };
      journeyResults.push(evaluateZeroWorkGuard(rawJourney));
    }
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }

  const passed = journeyResults.length > 0 && journeyResults.every((r) => r.status === 'passed');
  const receipt = {
    schema_version: 1,
    revision: gitRevision(invoke),
    platform: opts.platform,
    arch: process.arch,
    passed,
    artifact_sha256: digests,
    build_duration_ms: buildDurationMs,
    total_duration_ms: Math.round(performance.now() - totalStart),
    journeys: journeyResults,
  };

  fs.mkdirSync(path.dirname(opts.receiptPath), { recursive: true });
  fs.writeFileSync(opts.receiptPath, JSON.stringify(receipt, null, 2) + '\n');
  return receipt;
}

function main() {
  const opts = parseCliArgs();
  if (opts.help) {
    console.log(
      'run-golden-e2e.mjs [--journey J1,J2,...] [--dry-run] [--receipt PATH] [--platform darwin|linux]',
    );
    return;
  }
  const result = runGoldenE2e(opts);
  console.log('\n=== Golden E2E Receipt ===');
  console.log(JSON.stringify(result, null, 2));
  if (!opts.dryRun && !result.passed) {
    process.exitCode = 1;
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    main();
  } catch (err) {
    console.error('error:', err.message);
    process.exitCode = 1;
  }
}
