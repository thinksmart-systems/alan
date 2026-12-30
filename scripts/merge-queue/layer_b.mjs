#!/usr/bin/env node
// Default Layer B Merge Queue gate orchestrator:
//   1. scripts/check-quality.sh + scripts/verify-changed.mjs --skip-static
//   2. scripts/diff-mutants.mjs (diff-scoped mutation testing)
//   3. scripts/run-golden-e2e.mjs (deterministic J1-J6 Golden User Journeys)
//   4. scripts/abba-bench.mjs (interleaved A-B-B-A perf/RSS benchmark on core solo batches)
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { cleanGitEnv, runGit } from './git.mjs';

export const DEFAULT_CORE_ABBA_PACKAGE = 'alan';
export const DEFAULT_CORE_ABBA_TEST_TARGET = 'smoke_test';
export const DEFAULT_CORE_ABBA_WORKLOAD_ARGS = '--test-threads=1 --quiet';

function runStage(label, cmd, args, { cwd, env }) {
  const start = performance.now();
  console.log(`==> [layer-b] ${label}`);
  const result = spawnSync(cmd, args, {
    cwd,
    env,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  const secs = ((performance.now() - start) / 1000).toFixed(2);
  if (result.error) {
    throw new Error(`${label} failed to start: ${result.error.message}`);
  }
  if (result.status !== 0 || result.signal) {
    const detail = [result.stdout, result.stderr].filter(Boolean).join('\n').trim();
    throw new Error(
      `${label} failed (${result.signal ? `signal ${result.signal}` : `exit ${result.status}`}, ${secs}s)` +
        (detail ? `\n${detail}` : ''),
    );
  }
  console.log(`    ok (${secs}s)`);
  return result.stdout ?? '';
}

function buildCoreWorkloadBinaryTo(worktreeDir, targetDir, destPath, env) {
  const pkg = env.ALAN_MQ_ABBA_PACKAGE?.trim() || DEFAULT_CORE_ABBA_PACKAGE;
  const testTarget = env.ALAN_MQ_ABBA_TEST_TARGET?.trim() || DEFAULT_CORE_ABBA_TEST_TARGET;
  const res = spawnSync(
    'cargo',
    [
      'test',
      '--no-run',
      '--manifest-path',
      path.join(worktreeDir, 'Cargo.toml'),
      '--locked',
      '-p',
      pkg,
      '--test',
      testTarget,
      '--target-dir',
      targetDir,
      '--message-format=json-render-diagnostics',
    ],
    {
      cwd: worktreeDir,
      env: { ...env, CARGO_TARGET_DIR: targetDir },
      encoding: 'utf8',
      maxBuffer: 64 * 1024 ** 2,
    },
  );
  if (res.error) throw new Error(`cargo test --no-run ${pkg}::${testTarget} failed to start: ${res.error.message}`);
  if (res.status !== 0) {
    const detail = [res.stderr, res.stdout].filter(Boolean).join('\n').trim();
    throw new Error(`cargo test --no-run ${pkg}::${testTarget} failed (exit ${res.status}):\n${detail}`);
  }

  let exePath = null;
  for (const line of (res.stdout || '').split('\n')) {
    if (!line.trim().startsWith('{')) continue;
    try {
      const msg = JSON.parse(line);
      if (
        msg.reason === 'compiler-artifact' &&
        msg.target?.name === testTarget &&
        msg.profile?.test === true &&
        typeof msg.executable === 'string'
      ) {
        exePath = msg.executable;
      }
    } catch {
      // ignore non-JSON diagnostic lines
    }
  }
  if (!exePath || !fs.existsSync(exePath)) {
    throw new Error(
      `cargo test --no-run did not report an existing ${pkg}::${testTarget} executable for ${worktreeDir}`,
    );
  }
  fs.mkdirSync(path.dirname(destPath), { recursive: true });
  fs.copyFileSync(exePath, destPath);
  fs.chmodSync(destPath, 0o755);
  return destPath;
}

function runCoreAbbaStage({ cwd, env, baseSha, targetDir }) {
  const abbaScript = path.join(cwd, 'scripts', 'abba-bench.mjs');
  if (!fs.existsSync(abbaScript)) {
    throw new Error(`core ABBA benchmark script missing at ${abbaScript}`);
  }

  const customBaseCmd = env.ALAN_MQ_ABBA_BASE_CMD?.trim();
  const customHeadCmd = env.ALAN_MQ_ABBA_HEAD_CMD?.trim();
  if (customBaseCmd || customHeadCmd) {
    if (!customBaseCmd || !customHeadCmd) {
      throw new Error('both ALAN_MQ_ABBA_BASE_CMD and ALAN_MQ_ABBA_HEAD_CMD must be set together');
    }
    runStage(
      'abba-bench (core solo)',
      process.execPath,
      [
        abbaScript,
        '--base-cmd',
        customBaseCmd,
        '--head-cmd',
        customHeadCmd,
        '--cwd',
        cwd,
      ],
      { cwd, env },
    );
    return;
  }

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-mq-abba-'));
  const baseWorktree = path.join(tmpRoot, 'base-wt');
  let baseWtCreated = false;
  try {
    runGit(cwd, ['worktree', 'add', '--detach', baseWorktree, baseSha]);
    baseWtCreated = true;

    const baseBin = buildCoreWorkloadBinaryTo(
      baseWorktree,
      targetDir,
      path.join(tmpRoot, 'bin', 'alan-core-bench-base'),
      env,
    );
    const headBin = buildCoreWorkloadBinaryTo(
      cwd,
      targetDir,
      path.join(tmpRoot, 'bin', 'alan-core-bench-head'),
      env,
    );
    const workloadArgs = (env.ALAN_MQ_ABBA_WORKLOAD_ARGS || DEFAULT_CORE_ABBA_WORKLOAD_ARGS).trim();
    const baseCmd = `${JSON.stringify(baseBin)} ${workloadArgs}`;
    const headCmd = `${JSON.stringify(headBin)} ${workloadArgs}`;

    runStage(
      'abba-bench (core solo)',
      process.execPath,
      [
        abbaScript,
        '--base-cmd',
        baseCmd,
        '--head-cmd',
        headCmd,
        '--warmup',
        '1',
        '--pairs',
        '3',
        '--cwd',
        cwd,
      ],
      { cwd, env },
    );
  } finally {
    if (baseWtCreated) {
      runGit(cwd, ['worktree', 'remove', '--force', baseWorktree], { allowFail: true });
    }
    fs.rmSync(tmpRoot, { recursive: true, force: true });
    runGit(cwd, ['worktree', 'prune'], { allowFail: true });
  }
}

export function runDefaultLayerBGate({ cwd = process.cwd(), env = process.env } = {}) {
  const cleanEnv = cleanGitEnv(env);
  const baseSha = cleanEnv.ALAN_MQ_BASE_SHA;
  const candidateSha = cleanEnv.ALAN_MQ_CANDIDATE_SHA || 'HEAD';
  const isCore = cleanEnv.ALAN_MQ_IS_CORE === '1';
  const targetDir = cleanEnv.CARGO_TARGET_DIR || path.join(cwd, 'target');
  if (!baseSha) {
    throw new Error('ALAN_MQ_BASE_SHA is required for Layer B gate execution');
  }

  // Stage 1: Repository quality gate + zero-work change-aware verification.
  runStage('quality gate', 'bash', [path.join(cwd, 'scripts', 'check-quality.sh')], {
    cwd,
    env: cleanEnv,
  });
  runStage(
    'verify-changed (zero-work guards)',
    process.execPath,
    [path.join(cwd, 'scripts', 'verify-changed.mjs'), '--skip-static', '--base', baseSha],
    { cwd, env: cleanEnv },
  );

  // Stage 2: Diff-scoped mutation testing.
  runStage(
    'diff-mutants',
    process.execPath,
    [
      path.join(cwd, 'scripts', 'diff-mutants.mjs'),
      '--base',
      baseSha,
      '--head',
      candidateSha,
      '--repo',
      cwd,
      '--target-dir',
      targetDir,
    ],
    { cwd, env: cleanEnv },
  );

  // Stage 3: Deterministic Golden User Journeys E2E (J1-J6).
  runStage('golden-e2e (J1-J6)', process.execPath, [path.join(cwd, 'scripts', 'run-golden-e2e.mjs')], {
    cwd,
    env: cleanEnv,
  });

  // Stage 4: Interleaved ABBA latency & peak-RSS benchmark on core solo batches only.
  if (isCore) {
    runCoreAbbaStage({ cwd, env: cleanEnv, baseSha, targetDir });
  } else {
    console.log('==> [layer-b] abba-bench skipped (non-core batch)');
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    runDefaultLayerBGate();
  } catch (err) {
    console.error('layer-b gate error:', err.message);
    process.exitCode = 1;
  }
}
