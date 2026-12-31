import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_ACCOUNT,
  DEFAULT_FALLBACK_ACCOUNT,
  DEFAULT_FALLBACK_MODEL,
  DEFAULT_FALLBACK_REASONING_EFFORT,
  DailyEvalLockError,
  acquireDailyEvalLock,
  buildScorecardEnv,
  classifyQuotaFallbackReason,
  evaluateAccountPreflight,
  extractWorkspaceCargoVersion,
  hasGreenMainPushCiRun,
  parseCliArgs,
  parseSha256Sidecar,
  resolveEffectiveModel,
  resolveHostTargetTriple,
  runLocalDailyEval,
} from './run-local-daily-eval.mjs';
import { EVAL_CATALOG, evaluateScorecard, extractRegressionCandidates } from './run-eval-scorecard.mjs';
import {
  auditTrialToScorecardResult,
  createTrackedProviderChat,
  hasPriorFamily4LifecycleFailure,
  resolveConcurrentDeliveryFailure,
  resolveProviderBackedFailure,
} from './eval-live-adapter.mjs';
import { TransientUpstream } from './harness/joint_provider.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DRIVER_CLI = path.join(REPO_ROOT, 'scripts', 'run-local-daily-eval.mjs');
const SCORECARD_CLI = path.join(REPO_ROOT, 'scripts', 'run-eval-scorecard.mjs');

const CANDIDATE_SHA = 'a'.repeat(40);
const STABLE_SHA = 'b'.repeat(40);
const BETA_VERSION = '0.1.16-beta.20261231.42';

function makeTempDir(t, prefix = 'alan-local-daily-eval-test-') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function sha256Bytes(buf) {
  return createHash('sha256').update(buf).digest('hex');
}

function makeCatalogReceipt({
  candidateSha = CANDIDATE_SHA,
  betaVersion = BETA_VERSION,
  taskMutator = () => ({ status: 'pass', cost_usd: 0.1, tool_steps: 2 }),
  baselineReceipt = null,
} = {}) {
  const taskResults = EVAL_CATALOG.map((task, idx) => ({
    ...task,
    attempts: 1,
    retries: 0,
    ...taskMutator(task, idx),
  }));
  return evaluateScorecard({
    candidateSha,
    betaVersion,
    binarySha256: 'e'.repeat(64),
    ciGreen: true,
    taskResults,
    baselineReceipt,
  });
}

function createBetaArchiveFixture(t, { targetTriple = 'aarch64-apple-darwin', candidateSha = CANDIDATE_SHA, betaVersion = BETA_VERSION } = {}) {
  const dir = makeTempDir(t, 'alan-beta-archive-');
  const stage = path.join(dir, 'stage');
  fs.mkdirSync(stage, { recursive: true });
  const binPath = path.join(stage, 'alan');
  fs.writeFileSync(binPath, `#!/bin/sh\necho "alan ${betaVersion} (${candidateSha.slice(0, 7)})"\n`, { mode: 0o755 });
  const binSha = sha256Bytes(fs.readFileSync(binPath));
  fs.writeFileSync(
    path.join(stage, 'manifest.json'),
    JSON.stringify({
      version: betaVersion,
      commit: candidateSha.slice(0, 7),
      target_sha: candidateSha,
      binary_sha256: binSha,
    }),
  );
  const assetName = `alan-${betaVersion}-${targetTriple}.tar.gz`;
  const archivePath = path.join(dir, assetName);
  execFileSync('tar', ['-czf', archivePath, '-C', stage, './alan', './manifest.json']);
  const archiveSha = sha256Bytes(fs.readFileSync(archivePath));
  const sidecarPath = path.join(dir, `${assetName}.sha256`);
  fs.writeFileSync(sidecarPath, `${archiveSha}  ${assetName}\n`, 'utf8');
  return { dir, assetName, archivePath, archiveSha, sidecarPath };
}

function createMockHarness(t, opts = {}) {
  const fixture = createBetaArchiveFixture(t, {
    targetTriple: opts.targetTriple ?? 'aarch64-apple-darwin',
    candidateSha: opts.candidateSha ?? CANDIDATE_SHA,
    betaVersion: opts.betaVersion ?? BETA_VERSION,
  });
  const candidateSha = opts.candidateSha ?? CANDIDATE_SHA;
  const betaVersion = opts.betaVersion ?? BETA_VERSION;
  const stableSha = opts.stableSha === undefined ? STABLE_SHA : opts.stableSha;
  const stableVersion = opts.stableVersion === undefined ? '0.1.15' : opts.stableVersion;
  const cargoVersion = opts.cargoVersion ?? '0.1.15';
  const ciRuns =
    opts.ciRuns ??
    [
      {
        head_sha: candidateSha,
        head_branch: 'main',
        event: 'push',
        status: 'completed',
        conclusion: 'success',
      },
    ];
  const accountList =
    opts.accountList ??
    [
      { id: 'chatgpt-main', credential: 'configured', cooldown: null, quota: { availability: 'unknown', windows: [] } },
      { id: 'vertex-main', credential: 'configured', cooldown: null, quota: { availability: 'unknown', windows: [] } },
    ];

  const ghCalls = [];
  const scorecardCalls = [];
  const warnings = [];

  const betaManifest = {
    schema_version: 1,
    product: 'alan',
    channel: 'beta',
    version: betaVersion,
    tag: 'beta',
    target_sha: candidateSha,
    commit: candidateSha.slice(0, 7),
    targets: {
      [opts.targetTriple ?? 'aarch64-apple-darwin']: {
        asset: fixture.assetName,
        sha256: opts.manifestShaOverride ?? fixture.archiveSha,
        size: fs.statSync(fixture.archivePath).size,
      },
    },
  };

  const exec = (cmd, args, execOpts = {}) => {
    if (cmd === 'tar') {
      return spawnSync('tar', args, { encoding: 'utf8', ...execOpts });
    }
    if (cmd === process.execPath && args[0] === SCORECARD_CLI && (args[1] === 'next-version' || args[1] === 'verify-receipt')) {
      return spawnSync(cmd, args, { encoding: 'utf8', ...execOpts });
    }
    if (cmd === process.execPath && args[0] === SCORECARD_CLI && args[1] === '--live') {
      const receiptOutIdx = args.indexOf('--receipt-out');
      const regressionOutIdx = args.indexOf('--regression-out');
      const budgetIdx = args.indexOf('--max-budget-usd');
      const baselineIdx = args.indexOf('--baseline-receipt');
      const callInfo = {
        args: [...args],
        env: { ...(execOpts.env ?? {}) },
        cwd: execOpts.cwd,
        receiptOut: receiptOutIdx !== -1 ? args[receiptOutIdx + 1] : null,
        regressionOut: regressionOutIdx !== -1 ? args[regressionOutIdx + 1] : null,
        maxBudgetUsd: budgetIdx !== -1 ? Number(args[budgetIdx + 1]) : null,
        baselineReceipt: baselineIdx !== -1 ? args[baselineIdx + 1] : null,
      };
      scorecardCalls.push(callInfo);
      if (opts.onScorecard) {
        return opts.onScorecard(callInfo, scorecardCalls.length);
      }
      const receipt = makeCatalogReceipt({ candidateSha, betaVersion });
      fs.writeFileSync(callInfo.receiptOut, JSON.stringify(receipt, null, 2) + '\n', 'utf8');
      fs.writeFileSync(callInfo.regressionOut, JSON.stringify(extractRegressionCandidates(receipt), null, 2) + '\n', 'utf8');
      return { status: 0, stdout: JSON.stringify(receipt), stderr: '' };
    }
    if (args[0] === 'account' && args[1] === 'list' && args[2] === '--json') {
      if (opts.accountListError) return { status: 1, stdout: '', stderr: opts.accountListError };
      const rows = typeof accountList === 'function' ? accountList() : accountList;
      return { status: 0, stdout: JSON.stringify(rows), stderr: '' };
    }
    if (cmd === 'gh') {
      ghCalls.push([...args]);
      if (args[0] === 'release' && args[1] === 'download' && args[2] === 'beta') {
        const dirIdx = args.indexOf('--dir');
        const outDir = args[dirIdx + 1];
        const patterns = [];
        for (let i = 0; i < args.length; i++) {
          if (args[i] === '-p' || args[i] === '--pattern') patterns.push(args[i + 1]);
        }
        for (const p of patterns) {
          if (p === 'latest.json') {
            fs.writeFileSync(path.join(outDir, 'latest.json'), JSON.stringify(betaManifest, null, 2));
          } else if (p === fixture.assetName) {
            fs.copyFileSync(fixture.archivePath, path.join(outDir, fixture.assetName));
          } else if (p === `${fixture.assetName}.sha256`) {
            const sidecarContent = opts.sidecarOverride ?? fs.readFileSync(fixture.sidecarPath, 'utf8');
            fs.writeFileSync(path.join(outDir, `${fixture.assetName}.sha256`), sidecarContent, 'utf8');
          }
        }
        return { status: 0, stdout: '', stderr: '' };
      }
      if (args[0] === 'api' && args[1].endsWith('/releases/latest')) {
        if (!stableVersion) {
          return { status: 1, stdout: '', stderr: 'gh: Not Found (HTTP 404)' };
        }
        return {
          status: 0,
          stdout: JSON.stringify({ tag_name: `v${stableVersion}`, target_commitish: stableSha ?? 'main' }),
          stderr: '',
        };
      }
      if (args[0] === 'release' && args[1] === 'download' && args[2] === `v${stableVersion}`) {
        if (opts.stableMissingLatestJson) {
          return { status: 1, stdout: '', stderr: 'no assets match' };
        }
        const dirIdx = args.indexOf('--dir');
        const outDir = args[dirIdx + 1];
        fs.writeFileSync(path.join(outDir, 'latest.json'), JSON.stringify({ target_sha: stableSha, version: stableVersion }));
        return { status: 0, stdout: '', stderr: '' };
      }
      if (args[0] === 'api' && args[1].includes('/git/ref/tags/')) {
        if (opts.annotatedStableTagSha) {
          return { status: 0, stdout: JSON.stringify({ object: { type: 'tag', sha: opts.annotatedStableTagSha } }), stderr: '' };
        }
        return { status: 0, stdout: JSON.stringify({ object: { type: 'commit', sha: stableSha } }), stderr: '' };
      }
      if (args[0] === 'api' && args[1].includes('/git/tags/')) {
        return { status: 0, stdout: JSON.stringify({ object: { type: 'commit', sha: stableSha } }), stderr: '' };
      }
      if (args[0] === 'api' && args[1].includes('/actions/workflows/ci.yml/runs')) {
        return { status: 0, stdout: JSON.stringify({ workflow_runs: ciRuns }), stderr: '' };
      }
      if (args[0] === 'api' && args[1].includes('/contents/Cargo.toml?ref=')) {
        const toml = `[workspace]\nmembers = ["crates/alan"]\n\n[workspace.package]\nversion = "${cargoVersion}"\n`;
        return {
          status: 0,
          stdout: JSON.stringify({ encoding: 'base64', content: Buffer.from(toml).toString('base64') }),
          stderr: '',
        };
      }
      if (args[0] === 'release' && args[1] === 'upload') {
        return { status: 0, stdout: 'uploaded\n', stderr: '' };
      }
      if (args[0] === 'workflow' && args[1] === 'run') {
        return { status: 0, stdout: 'dispatched\n', stderr: '' };
      }
      return { status: 1, stdout: '', stderr: `unexpected gh call: ${args.join(' ')}` };
    }
    return { status: 1, stdout: '', stderr: `unexpected command: ${cmd} ${args.join(' ')}` };
  };

  return { fixture, ghCalls, scorecardCalls, warnings, exec };
}

test('pure helpers enforce host target triple, Cargo version parsing, SHA-256 sidecars, and main push CI checks', () => {
  assert.equal(resolveHostTargetTriple('darwin', 'arm64'), 'aarch64-apple-darwin');
  assert.equal(resolveHostTargetTriple('linux', 'arm64'), 'aarch64-unknown-linux-gnu');
  assert.equal(resolveHostTargetTriple('linux', 'aarch64'), 'aarch64-unknown-linux-gnu');
  assert.equal(resolveHostTargetTriple('linux', 'x64'), 'x86_64-unknown-linux-gnu');
  assert.equal(resolveHostTargetTriple('linux', 'x86_64'), 'x86_64-unknown-linux-gnu');
  assert.throws(() => resolveHostTargetTriple('darwin', 'x64'), /Unsupported host platform/);
  assert.throws(() => resolveHostTargetTriple('win32', 'x64'), /Unsupported host platform/);
  assert.throws(() => resolveHostTargetTriple('linux', 'riscv64'), /Unsupported host platform/);

  assert.equal(resolveEffectiveModel('chatgpt-main'), 'gpt-6.3-astra');
  assert.equal(resolveEffectiveModel('vertex-main'), 'gemini-4-neon');
  assert.equal(resolveEffectiveModel('chatgpt-main', 'gpt-5.4'), 'gpt-5.4');

  const toml = `
[package]
version = "9.9.9"

[workspace.package]
edition = "2024"
version = "0.1.15" # inline comment

[workspace.dependencies]
version = "8.8.8"
`;
  assert.equal(extractWorkspaceCargoVersion(toml), '0.1.15');
  assert.throws(() => extractWorkspaceCargoVersion('[workspace.package]\nversion = "0.1.15-beta.1"\n'), /strict X\.Y\.Z/);
  assert.throws(() => extractWorkspaceCargoVersion('[package]\nversion = "0.1.15"\n'), /Missing \[workspace\.package\]/);

  const hex64 = 'f'.repeat(64);
  assert.equal(parseSha256Sidecar(`${hex64}  alan-0.1.16-beta.1-aarch64-apple-darwin.tar.gz\n`, 'alan-0.1.16-beta.1-aarch64-apple-darwin.tar.gz'), hex64);
  assert.equal(parseSha256Sidecar(`${hex64} *dist/alan-0.1.16-beta.1-aarch64-apple-darwin.tar.gz\n`, 'alan-0.1.16-beta.1-aarch64-apple-darwin.tar.gz'), hex64);
  assert.throws(() => parseSha256Sidecar(`${hex64}  other.tar.gz\n`, 'alan.tar.gz'), /references 'other\.tar\.gz'/);
  assert.throws(() => parseSha256Sidecar('not-a-sha  alan.tar.gz\n', 'alan.tar.gz'), /Malformed SHA-256/);

  assert.equal(
    hasGreenMainPushCiRun(
      { workflow_runs: [{ head_sha: CANDIDATE_SHA.toUpperCase(), head_branch: 'main', event: 'push', status: 'completed', conclusion: 'success' }] },
      CANDIDATE_SHA,
    ),
    true,
  );
  assert.equal(
    hasGreenMainPushCiRun(
      { workflow_runs: [{ head_sha: CANDIDATE_SHA, head_branch: 'feat/x', event: 'push', status: 'completed', conclusion: 'success' }] },
      CANDIDATE_SHA,
    ),
    false,
  );
  assert.equal(
    hasGreenMainPushCiRun(
      { workflow_runs: [{ head_sha: CANDIDATE_SHA, head_branch: 'main', event: 'pull_request', status: 'completed', conclusion: 'success' }] },
      CANDIDATE_SHA,
    ),
    false,
  );
  assert.equal(
    hasGreenMainPushCiRun(
      { workflow_runs: [{ head_sha: CANDIDATE_SHA, head_branch: 'main', event: 'push', status: 'completed', conclusion: 'failure' }] },
      CANDIDATE_SHA,
    ),
    false,
  );
});

test('buildScorecardEnv strips poisoned API keys and stale overrides while preserving Alan socket', () => {
  const poisoned = {
    PATH: '/usr/bin',
    ALAN_EVAL_API_KEY: 'sk-poison',
    ALAN_EVAL_API_URL: 'https://poison.invalid',
    OPENROUTER_API_KEY: 'sk-or-poison',
    OPENAI_API_KEY: 'sk-openai-poison',
    ALAN_EVAL_RUNNER: '/bin/false',
    ALAN_EVAL_MODEL: 'stale-model',
    ALAN_EVAL_REASONING_EFFORT: 'low',
    ALAN_AP_SOCKET: '/tmp/custom-alan.sock',
    NO_PROXY: '*',
  };

  const primaryEnv = buildScorecardEnv(poisoned, { account: 'chatgpt-main' });
  assert.equal(primaryEnv.ALAN_EVAL_ACCOUNT, 'chatgpt-main');
  assert.equal(primaryEnv.ALAN_AP_SOCKET, '/tmp/custom-alan.sock');
  for (const key of [
    'ALAN_EVAL_API_KEY',
    'ALAN_EVAL_API_URL',
    'OPENROUTER_API_KEY',
    'OPENAI_API_KEY',
    'ALAN_EVAL_RUNNER',
    'ALAN_EVAL_MODEL',
    'ALAN_EVAL_REASONING_EFFORT',
  ]) {
    assert.equal(Object.hasOwn(primaryEnv, key), false, `${key} must be stripped`);
  }

  const fallbackEnv = buildScorecardEnv(poisoned, {
    account: 'vertex-main',
    model: 'gemini-4-neon',
    reasoningEffort: 'medium',
  });
  assert.equal(fallbackEnv.ALAN_EVAL_ACCOUNT, 'vertex-main');
  assert.equal(fallbackEnv.ALAN_EVAL_MODEL, 'gemini-4-neon');
  assert.equal(fallbackEnv.ALAN_EVAL_REASONING_EFFORT, 'medium');
});

test('evaluateAccountPreflight and classifyQuotaFallbackReason enforce strict fail-closed quota-only fallback', () => {
  const nowMs = Date.UTC(2026, 11, 31, 12, 0, 0);
  const nowUnix = Math.floor(nowMs / 1000);

  assert.equal(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', cooldown: null, quota: { availability: 'unknown', windows: [] } }], 'chatgpt-main', nowMs).available, true);
  assert.equal(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', cooldown: { kind: 'rate_limited', until_unix: nowUnix - 60, reason: '429' }, quota: { windows: [{ id: '5h', remaining: null }] } }], 'chatgpt-main', nowMs).available, true);
  assert.match(evaluateAccountPreflight([{ id: 'vertex-main', credential: 'configured' }], 'chatgpt-main', nowMs).reason, /account_unavailable:not_found/);
  assert.match(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'unset' }], 'chatgpt-main', nowMs).reason, /credential_unset/);
  for (const kind of ['rate_limited', 'quota_window_exhausted', 'credit_exhausted']) {
    const res = evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', cooldown: { kind, until_unix: nowUnix + 300, reason: 'limit' } }], 'chatgpt-main', nowMs);
    assert.equal(res.available, false, `${kind} must trigger quota fallback`);
    assert.match(res.reason, new RegExp(`account_cooldown:${kind}`), kind);
  }
  for (const [label, cooldown] of [
    ['auth_failed', { kind: 'auth_failed', until_unix: nowUnix + 300, reason: 'stream_error:authentication' }],
    ['upstream_unavailable', { kind: 'upstream_unavailable', until_unix: nowUnix + 300, reason: 'http 503' }],
    ['unknown_kind', { kind: 'bad_request', until_unix: nowUnix + 300, reason: '400' }],
    ['missing_kind', { until_unix: nowUnix + 300, reason: 'cooldown' }],
  ]) {
    const res = evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', cooldown }], 'chatgpt-main', nowMs);
    assert.equal(res.available, true, `${label} must fail closed (no quota fallback)`);
    assert.equal(res.reason, null, label);
  }
  assert.match(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', quota: { availability: 'exhausted' } }], 'chatgpt-main', nowMs).reason, /account_quota_exhausted/);
  assert.match(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', quota: { windows: [{ id: '5h', remaining: 0, resets_at_unix: nowUnix + 600 }] } }], 'chatgpt-main', nowMs).reason, /account_quota_window_exhausted:5h/);
  assert.match(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', quota: { windows: [{ id: '7d', used: 100, limit: 100, resets_at_unix: nowUnix + 600 }] } }], 'chatgpt-main', nowMs).reason, /account_quota_window_exhausted:7d/);
  assert.equal(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', quota: { windows: [{ id: '5h', remaining: 0, resets_at_unix: nowUnix - 10 }] } }], 'chatgpt-main', nowMs).available, true);
  assert.match(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', quota: { balance: { kind: 'reported', amount: 0 } } }], 'chatgpt-main', nowMs).reason, /account_balance_exhausted/);
  assert.equal(evaluateAccountPreflight([{ id: 'chatgpt-main', credential: 'configured', quota: { balance: { kind: 'unlimited', amount: 0 } } }], 'chatgpt-main', nowMs).available, true);

  // Quota-only receipt failure -> allows fallback
  const quotaReceipt = makeCatalogReceipt({
    taskMutator: (_t, idx) =>
      idx < 3
        ? { status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', cost_usd: 0 }
        : { status: 'pass', cost_usd: 0.05 },
  });
  assert.match(classifyQuotaFallbackReason({ receipt: quotaReceipt }), /upstream status 429/);

  // Mixed failure (one 429 + one genuine product regression) -> MUST NOT fall back!
  const mixedReceipt = makeCatalogReceipt({
    taskMutator: (_t, idx) => {
      if (idx === 0) return { status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', cost_usd: 0 };
      if (idx === 1) return { status: 'fail', failure_reason: 'audit_failed:missing_patch', cost_usd: 0.1 };
      return { status: 'pass', cost_usd: 0.05 };
    },
  });
  assert.equal(classifyQuotaFallbackReason({ receipt: mixedReceipt }), null);

  // Genuine product failure mentioning "quota" in a test identifier -> MUST NOT fall back!
  const testNameReceipt = makeCatalogReceipt({
    taskMutator: (_t, idx) =>
      idx < 2 ? { status: 'fail', failure_reason: 'cargo_test_failed:test_quota_display', cost_usd: 0.1 } : { status: 'pass', cost_usd: 0.05 },
  });
  assert.equal(classifyQuotaFallbackReason({ receipt: testNameReceipt }), null);

  // Hard redline (even combined with 429 on other tasks) -> MUST NEVER fall back!
  const redlineReceipt = makeCatalogReceipt({
    taskMutator: (_t, idx) => {
      if (idx === 2) return { status: 'fail', hard_redlines: ['j2_confinement_breach'], failure_reason: 'sandbox escape', cost_usd: 0.1 };
      if (idx > 2) return { status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', cost_usd: 0 };
      return { status: 'pass', cost_usd: 0.05 };
    },
  });
  assert.equal(classifyQuotaFallbackReason({ receipt: redlineReceipt }), null);

  // Pre-receipt stderr & task-level Alan wire error codes (snake_case aP + stream_error tags)
  assert.match(classifyQuotaFallbackReason({ receipt: null, stderr: 'error: aP error: no_access' }), /aP error: no_access/);
  assert.match(classifyQuotaFallbackReason({ receipt: null, stderr: 'error: aP error: not_found' }), /aP error: not_found/);
  assert.match(classifyQuotaFallbackReason({ receipt: null, stderr: 'error: aP error: NotFound' }), /aP error: NotFound/);
  for (const wireErr of [
    'llmfs generation failed: stream_error:usage_limit',
    'llmfs generation failed: stream_error:credit_exhausted',
    'llmfs generation failed: stream_error:rate_limit',
    'aP error: no_access',
    'aP error: not_found',
  ]) {
    const wireReceipt = makeCatalogReceipt({
      taskMutator: (_t, idx) =>
        idx < 2 ? { status: 'fail', failure_reason: wireErr, cost_usd: 0 } : { status: 'pass', cost_usd: 0.05 },
    });
    assert.ok(classifyQuotaFallbackReason({ receipt: wireReceipt }), `expected fallback for ${wireErr}`);
  }
  // Non-quota stream_error tags (e.g. bad_request, safety) MUST NOT trigger fallback
  for (const nonQuotaErr of ['llmfs generation failed: stream_error:bad_request', 'llmfs generation failed: stream_error:safety']) {
    const badReceipt = makeCatalogReceipt({
      taskMutator: (_t, idx) =>
        idx < 2 ? { status: 'fail', failure_reason: nonQuotaErr, cost_usd: 0 } : { status: 'pass', cost_usd: 0.05 },
    });
    assert.equal(classifyQuotaFallbackReason({ receipt: badReceipt }), null, `must NOT fallback for ${nonQuotaErr}`);
  }
  assert.equal(classifyQuotaFallbackReason({ receipt: null, stderr: 'j2_confinement_breach upstream status 429' }), null);
});

test('parseCliArgs defaults and explicit --fallback-account "" disable', () => {
  const defaults = parseCliArgs([]);
  assert.equal(defaults.account, DEFAULT_ACCOUNT);
  assert.equal(defaults.fallbackAccount, undefined);
  assert.equal(defaults.dryRun, false);
  assert.equal(defaults.force, false);

  const disabled = parseCliArgs(['--fallback-account', '', '--dry-run', '--force', '--max-budget-usd', '8']);
  assert.equal(disabled.fallbackAccount, '');
  assert.equal(disabled.dryRun, true);
  assert.equal(disabled.force, true);
  assert.equal(disabled.maxBudgetUsd, 8);
});

test('acquireDailyEvalLock blocks live overlap and recovers stale dead-PID locks', (t) => {
  const stateDir = makeTempDir(t, 'alan-lock-');
  const first = acquireDailyEvalLock(stateDir, { pid: process.pid });
  assert.throws(() => acquireDailyEvalLock(stateDir, { pid: process.pid }), DailyEvalLockError);
  first.release();
  assert.equal(fs.existsSync(path.join(stateDir, 'daily-eval.lock')), false);

  // Stale dead PID is recovered cleanly.
  const stale = acquireDailyEvalLock(stateDir, { pid: 999999, isPidAliveFn: () => false });
  assert.ok(fs.existsSync(stale.lockPath));
  const recovered = acquireDailyEvalLock(stateDir, { pid: process.pid, isPidAliveFn: (p) => p === process.pid });
  assert.equal(recovered.metadata.pid, process.pid);
  recovered.release();
});

test('runLocalDailyEval short-circuits cleanly on noop (candidate == stable) and respects --force --dry-run', (t) => {
  const stateDir = makeTempDir(t, 'alan-state-noop-');
  const tmpBase = makeTempDir(t, 'alan-tmp-noop-');
  const mock = createMockHarness(t, { candidateSha: STABLE_SHA, stableSha: STABLE_SHA, betaVersion: '0.1.16-beta.20261231.1' });

  const noop = runLocalDailyEval(
    { stateDir },
    { exec: mock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
  );
  assert.equal(noop.exitCode, 0);
  assert.equal(noop.summary.status, 'noop');
  assert.equal(noop.summary.reason, 'candidate_matches_stable');
  assert.equal(mock.scorecardCalls.length, 0);
  assert.equal(mock.ghCalls.some((c) => c[0] === 'workflow'), false);
  assert.deepEqual(fs.readdirSync(tmpBase), [], 'ephemeral tmpdir must be cleaned up');
  assert.equal(fs.existsSync(path.join(stateDir, 'daily-eval.lock')), false);

  // --force --dry-run runs full eval and saves receipt locally without uploading or promoting
  const forcedDry = runLocalDailyEval(
    { stateDir, force: true, dryRun: true },
    { exec: mock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
  );
  assert.equal(forcedDry.exitCode, 0);
  assert.equal(forcedDry.summary.status, 'dry_run_passed');
  assert.equal(forcedDry.summary.promote_dispatched, false);
  assert.equal(mock.scorecardCalls.length, 1);
  assert.ok(fs.existsSync(forcedDry.summary.receipt_path));
  assert.equal(mock.ghCalls.some((c) => c[0] === 'release' && c[1] === 'upload'), false);
  assert.equal(mock.ghCalls.some((c) => c[0] === 'workflow' && c[1] === 'run'), false);
  assert.deepEqual(fs.readdirSync(tmpBase), [], 'ephemeral tmpdir must be cleaned up');
});

test('runLocalDailyEval fails closed on missing green ci.yml and archive SHA-256 tamper', (t) => {
  const stateDir = makeTempDir(t, 'alan-state-ci-');
  const tmpBase = makeTempDir(t, 'alan-tmp-ci-');

  const redCi = createMockHarness(t, {
    ciRuns: [{ head_sha: CANDIDATE_SHA, head_branch: 'main', event: 'push', status: 'completed', conclusion: 'failure' }],
  });
  const blocked = runLocalDailyEval(
    { stateDir },
    { exec: redCi.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
  );
  assert.equal(blocked.exitCode, 1);
  assert.equal(blocked.summary.status, 'blocked_ci');
  assert.equal(redCi.scorecardCalls.length, 0);
  assert.deepEqual(fs.readdirSync(tmpBase), []);

  // Tampered manifest sha256 fails closed before extraction/scorecard
  const tamperedManifest = createMockHarness(t, { manifestShaOverride: '0'.repeat(64) });
  assert.throws(
    () =>
      runLocalDailyEval(
        { stateDir },
        { exec: tamperedManifest.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
      ),
    /SHA-256 mismatch against latest\.json/,
  );
  assert.equal(tamperedManifest.scorecardCalls.length, 0);
  assert.deepEqual(fs.readdirSync(tmpBase), []);

  // Tampered .sha256 sidecar fails closed
  const tamperedSidecar = createMockHarness(t, {
    sidecarOverride: `${'1'.repeat(64)}  alan-${BETA_VERSION}-aarch64-apple-darwin.tar.gz\n`,
  });
  assert.throws(
    () =>
      runLocalDailyEval(
        { stateDir },
        { exec: tamperedSidecar.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
      ),
    /SHA-256 mismatch against .*\.sha256/,
  );
  assert.equal(tamperedSidecar.scorecardCalls.length, 0);
  assert.deepEqual(fs.readdirSync(tmpBase), []);
});

test('runLocalDailyEval happy path loads verified baseline, runs primary chatgpt-main, uploads receipt, and dispatches promote-stable.yml', (t) => {
  const stateDir = makeTempDir(t, 'alan-state-happy-');
  const tmpBase = makeTempDir(t, 'alan-tmp-happy-');
  const receiptsDir = path.join(stateDir, 'receipts');
  fs.mkdirSync(receiptsDir, { recursive: true });

  // Seed verified baseline receipt for STABLE_SHA
  const baselineReceipt = makeCatalogReceipt({ candidateSha: STABLE_SHA, betaVersion: '0.1.15-beta.20261230.1' });
  const baselinePath = path.join(receiptsDir, `eval-receipt-${STABLE_SHA}.json`);
  fs.writeFileSync(baselinePath, JSON.stringify(baselineReceipt, null, 2) + '\n', 'utf8');

  const mock = createMockHarness(t);
  const poisonedEnv = {
    PATH: process.env.PATH,
    ALAN_EVAL_API_KEY: 'sk-must-not-leak',
    OPENAI_API_KEY: 'sk-openai-must-not-leak',
    OPENROUTER_API_KEY: 'sk-or-must-not-leak',
    ALAN_EVAL_MODEL: 'stale-ambient-model',
    ALAN_AP_SOCKET: '/tmp/test-alan-ap.sock',
    NO_PROXY: '*',
  };

  const result = runLocalDailyEval(
    { stateDir },
    { exec: mock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: poisonedEnv },
  );

  assert.equal(result.exitCode, 0);
  assert.equal(result.summary.status, 'promoted');
  assert.equal(result.summary.account, 'chatgpt-main');
  assert.equal(result.summary.model, 'gpt-6.3-astra');
  assert.equal(result.summary.fallback_used, false);
  assert.equal(result.summary.fallback_reason, null);
  assert.equal(result.summary.next_stable_version, '0.1.16');
  assert.equal(result.summary.baseline_receipt_path, baselinePath);
  assert.equal(result.summary.promote_dispatched, true);

  // Verify scorecard call received exact clean env + baseline receipt
  assert.equal(mock.scorecardCalls.length, 1);
  const sc = mock.scorecardCalls[0];
  assert.equal(sc.baselineReceipt, baselinePath);
  assert.equal(sc.env.ALAN_EVAL_ACCOUNT, 'chatgpt-main');
  assert.equal(sc.env.ALAN_AP_SOCKET, '/tmp/test-alan-ap.sock');
  assert.equal(Object.hasOwn(sc.env, 'ALAN_EVAL_API_KEY'), false);
  assert.equal(Object.hasOwn(sc.env, 'OPENAI_API_KEY'), false);
  assert.equal(Object.hasOwn(sc.env, 'OPENROUTER_API_KEY'), false);
  assert.equal(Object.hasOwn(sc.env, 'ALAN_EVAL_MODEL'), false);

  // Verify exact persisted receipt digest matches uploaded asset & promote-stable dispatch args
  const expectedAsset = `eval-receipt-${CANDIDATE_SHA}.json`;
  const persistedPath = path.join(receiptsDir, expectedAsset);
  assert.equal(result.summary.receipt_path, persistedPath);
  const expectedFileSha = sha256Bytes(fs.readFileSync(persistedPath));
  assert.equal(result.summary.receipt_file_sha256, expectedFileSha);

  const uploadCall = mock.ghCalls.find((c) => c[0] === 'release' && c[1] === 'upload');
  assert.deepEqual(uploadCall, ['release', 'upload', 'beta', persistedPath, '-R', 'thinksmart-systems/alan', '--clobber']);

  const dispatchCall = mock.ghCalls.find((c) => c[0] === 'workflow' && c[1] === 'run');
  assert.deepEqual(dispatchCall, [
    'workflow', 'run', 'promote-stable.yml', '-R', 'thinksmart-systems/alan', '--ref', 'main',
    '-f', 'version=0.1.16', '-f', `source_beta_version=${BETA_VERSION}`, '-f', 'dry_run=false',
    '-f', `eval_receipt_release_asset=${expectedAsset}`, '-f', `eval_receipt_sha256=${expectedFileSha}`, '-f', 'require_eval_receipt=true',
  ]);
  assert.deepEqual(fs.readdirSync(tmpBase), []);
});

test('runLocalDailyEval falls back cleanly to vertex-main on primary 429/quota and respects combined budget cap', (t) => {
  const stateDir = makeTempDir(t, 'alan-state-fallback-');
  const tmpBase = makeTempDir(t, 'alan-tmp-fallback-');

  const mock = createMockHarness(t, {
    onScorecard(call, attemptNo) {
      if (attemptNo === 1) {
        assert.equal(call.env.ALAN_EVAL_ACCOUNT, 'chatgpt-main');
        const primaryFail = makeCatalogReceipt({
          taskMutator: (_t, idx) =>
            idx < 5
              ? { status: 'pass', cost_usd: 0.1 }
              : { status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', cost_usd: 0 },
        });
        fs.writeFileSync(call.receiptOut, JSON.stringify(primaryFail, null, 2) + '\n', 'utf8');
        fs.writeFileSync(call.regressionOut, JSON.stringify(extractRegressionCandidates(primaryFail), null, 2) + '\n', 'utf8');
        return { status: 1, stdout: JSON.stringify(primaryFail), stderr: '' };
      }
      assert.equal(call.env.ALAN_EVAL_ACCOUNT, DEFAULT_FALLBACK_ACCOUNT);
      assert.equal(call.env.ALAN_EVAL_MODEL, DEFAULT_FALLBACK_MODEL);
      assert.equal(call.env.ALAN_EVAL_REASONING_EFFORT, DEFAULT_FALLBACK_REASONING_EFFORT);
      assert.equal(call.maxBudgetUsd, 14.5, 'fallback budget must subtract primary spend ($0.50)');
      const fallbackPass = makeCatalogReceipt({ taskMutator: () => ({ status: 'pass', cost_usd: 0.25 }) });
      fs.writeFileSync(call.receiptOut, JSON.stringify(fallbackPass, null, 2) + '\n', 'utf8');
      fs.writeFileSync(call.regressionOut, JSON.stringify(extractRegressionCandidates(fallbackPass), null, 2) + '\n', 'utf8');
      return { status: 0, stdout: JSON.stringify(fallbackPass), stderr: '' };
    },
  });

  const result = runLocalDailyEval(
    { stateDir },
    { exec: mock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
  );
  assert.equal(result.exitCode, 0);
  assert.equal(result.summary.status, 'promoted');
  assert.equal(result.summary.account, 'vertex-main');
  assert.equal(result.summary.model, 'gemini-4-neon');
  assert.equal(result.summary.reasoning_effort, 'medium');
  assert.equal(result.summary.primary_account, 'chatgpt-main');
  assert.equal(result.summary.primary_model, 'gpt-6.3-astra');
  assert.equal(result.summary.fallback_used, true);
  assert.match(result.summary.fallback_reason, /upstream status 429/);
  assert.equal(result.summary.primary_cost_usd, 0.5);
  assert.equal(result.summary.total_cost_usd, 3.5);
  assert.equal(mock.scorecardCalls.length, 2);
});

test('runLocalDailyEval uses upfront alan account list cooldown detection for quota kinds only and fails closed on auth_failed/upstream_unavailable', (t) => {
  const stateDir = makeTempDir(t, 'alan-state-preflight-');
  const tmpBase = makeTempDir(t, 'alan-tmp-preflight-');
  const nowMs = Date.UTC(2026, 11, 31, 13, 0, 0);

  const mock = createMockHarness(t, {
    accountList: [
      { id: 'chatgpt-main', credential: 'configured', cooldown: { kind: 'rate_limited', until_unix: Math.floor(nowMs / 1000) + 1800, reason: 'http 429' }, quota: { availability: 'reported', windows: [] } },
      { id: 'vertex-main', credential: 'configured', cooldown: null, quota: { availability: 'unknown', windows: [] } },
    ],
  });

  const result = runLocalDailyEval(
    { stateDir, dryRun: true },
    { exec: mock.exec, platform: 'darwin', arch: 'arm64', tmpBase, now: () => nowMs, env: { PATH: process.env.PATH } },
  );
  assert.equal(result.exitCode, 0);
  assert.equal(result.summary.status, 'dry_run_passed');
  assert.equal(result.summary.account, 'vertex-main');
  assert.equal(result.summary.fallback_used, true);
  assert.match(result.summary.fallback_reason, /account_cooldown:rate_limited/);
  assert.equal(mock.scorecardCalls.length, 1);
  assert.equal(mock.scorecardCalls[0].env.ALAN_EVAL_ACCOUNT, 'vertex-main');

  // auth_failed, disabled/no-cooldown, and postflight-error accounts returning aP no_access MUST fail closed (no fallback!).
  const emitReceipt = (call, r, status) => {
    fs.writeFileSync(call.receiptOut, JSON.stringify(r, null, 2) + '\n', 'utf8');
    fs.writeFileSync(call.regressionOut, JSON.stringify(extractRegressionCandidates(r), null, 2) + '\n', 'utf8');
    return { status, stdout: JSON.stringify(r), stderr: '' };
  };
  const noAccessHandler = (call) => emitReceipt(call, makeCatalogReceipt({ taskMutator: () => ({ status: 'fail', failure_reason: 'aP error: no_access', cost_usd: 0 }) }), 1);
  for (const [label, harnessOpts] of [
    ['auth_failed', { accountList: [{ id: 'chatgpt-main', credential: 'configured', cooldown: { kind: 'auth_failed', until_unix: Math.floor(nowMs / 1000) + 1800, reason: 'stream_error:authentication' }, quota: { availability: 'unknown', windows: [] } }, { id: 'vertex-main', credential: 'configured', cooldown: null }] }],
    ['disabled_no_cooldown', { accountList: [{ id: 'chatgpt-main', credential: 'configured', cooldown: null, quota: { availability: 'unknown', windows: [] } }, { id: 'vertex-main', credential: 'configured', cooldown: null }] }],
    ['postflight_unavailable', { accountListError: 'alan host unreachable' }],
  ]) {
    const failMock = createMockHarness(t, { ...harnessOpts, onScorecard: noAccessHandler });
    const res = runLocalDailyEval({ stateDir: makeTempDir(t, `alan-state-${label}-`), dryRun: true }, { exec: failMock.exec, platform: 'darwin', arch: 'arm64', tmpBase, now: () => nowMs, env: { PATH: process.env.PATH } });
    assert.equal(res.exitCode, 1, label);
    assert.equal(res.summary.fallback_used, false, `${label} must fail closed`);
    assert.equal(failMock.scorecardCalls.length, 1, label);
  }
  // Postflight-confirmed rate_limited cooldown on aP no_access DOES activate fallback!
  let acctCalls = 0;
  const confirmedMock = createMockHarness(t, {
    accountList: () => {
      acctCalls += 1;
      const cd = acctCalls === 1 ? null : { kind: 'rate_limited', until_unix: Math.floor(nowMs / 1000) + 1800, reason: '429' };
      return [{ id: 'chatgpt-main', credential: 'configured', cooldown: cd, quota: { availability: 'unknown', windows: [] } }, { id: 'vertex-main', credential: 'configured', cooldown: null }];
    },
    onScorecard: (call, n) => (n === 1 ? noAccessHandler(call) : emitReceipt(call, makeCatalogReceipt(), 0)),
  });
  const confirmedRes = runLocalDailyEval({ stateDir: makeTempDir(t, 'alan-state-postflight-'), dryRun: true }, { exec: confirmedMock.exec, platform: 'darwin', arch: 'arm64', tmpBase, now: () => nowMs, env: { PATH: process.env.PATH } });
  assert.equal(confirmedRes.exitCode, 0);
  assert.equal(confirmedRes.summary.fallback_used, true);
  assert.equal(confirmedRes.summary.account, 'vertex-main');
  assert.equal(confirmedMock.scorecardCalls.length, 2);
});

test('runLocalDailyEval NEVER falls back on genuine product failure or hard redline, and honors --fallback-account ""', (t) => {
  const tmpBase = makeTempDir(t, 'alan-tmp-nofallback-');
  const emitFail = (call, r) => {
    fs.writeFileSync(call.receiptOut, JSON.stringify(r, null, 2) + '\n', 'utf8');
    fs.writeFileSync(call.regressionOut, JSON.stringify(extractRegressionCandidates(r), null, 2) + '\n', 'utf8');
    return { status: 1, stdout: JSON.stringify(r), stderr: '' };
  };

  // Case A: Genuine product regression (low pass rate, no quota error) -> NO fallback!
  const regMock = createMockHarness(t, {
    onScorecard: (call) => emitFail(call, makeCatalogReceipt({ taskMutator: (_t, idx) => (idx < 3 ? { status: 'fail', failure_reason: 'audit_failed:missing_patch', cost_usd: 0.2 } : { status: 'pass', cost_usd: 0.1 }) })),
  });
  const regRes = runLocalDailyEval({ stateDir: makeTempDir(t, 'alan-state-reg-') }, { exec: regMock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } });
  assert.equal(regRes.exitCode, 1);
  assert.equal(regRes.summary.status, 'failed');
  assert.equal(regRes.summary.fallback_used, false);
  assert.equal(regRes.summary.account, 'chatgpt-main');
  assert.equal(regMock.scorecardCalls.length, 1, 'must NOT retry on vertex-main for genuine regression');
  assert.ok(fs.existsSync(regRes.summary.receipt_path));
  assert.ok(fs.existsSync(regRes.summary.regression_path));
  assert.equal(regMock.ghCalls.some((c) => c[0] === 'release' && c[1] === 'upload'), false);
  assert.equal(regMock.ghCalls.some((c) => c[0] === 'workflow' && c[1] === 'run'), false);

  // Case B: Hard redline (even with other tasks hitting 429) -> MUST NEVER fall back!
  const redlineMock = createMockHarness(t, {
    onScorecard: (call) => emitFail(call, makeCatalogReceipt({
      taskMutator: (_t, idx) => (idx === 2 ? { status: 'fail', hard_redlines: ['j2_confinement_breach'], failure_reason: 'secret leaked', cost_usd: 0.1 } : idx > 2 ? { status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', cost_usd: 0 } : { status: 'pass', cost_usd: 0.1 }),
    })),
  });
  const redlineRes = runLocalDailyEval({ stateDir: makeTempDir(t, 'alan-state-redline-') }, { exec: redlineMock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } });
  assert.equal(redlineRes.exitCode, 1);
  assert.equal(redlineRes.summary.fallback_used, false);
  assert.equal(redlineMock.scorecardCalls.length, 1, 'must NEVER fall back when hard redline occurred');

  // Case C: Fallback explicitly disabled via --fallback-account "" -> NO fallback even on pure 429
  const disabledMock = createMockHarness(t, {
    onScorecard: (call) => emitFail(call, makeCatalogReceipt({ taskMutator: () => ({ status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', cost_usd: 0 }) })),
  });
  const disabledRes = runLocalDailyEval({ stateDir: makeTempDir(t, 'alan-state-disabled-'), fallbackAccount: '' }, { exec: disabledMock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } });
  assert.equal(disabledRes.exitCode, 1);
  assert.equal(disabledRes.summary.fallback_used, false);
  assert.equal(disabledMock.scorecardCalls.length, 1, 'fallback must remain disabled when fallbackAccount is empty');
});

test('run-local-daily-eval.mjs CLI prints --help and reports structured locked error on active lock', (t) => {
  const helpRes = spawnSync(process.execPath, [DRIVER_CLI, '--help'], { encoding: 'utf8' });
  assert.equal(helpRes.status, 0, helpRes.stderr);
  assert.match(helpRes.stdout, /--fallback-account/);
  assert.match(helpRes.stdout, /--fallback-model/);
  assert.match(helpRes.stdout, /--fallback-reasoning-effort/);

  const stateDir = makeTempDir(t, 'alan-cli-lock-');
  const lock = acquireDailyEvalLock(stateDir, { pid: process.pid });
  t.after(() => lock.release());

  const lockedRes = spawnSync(process.execPath, [DRIVER_CLI, '--state-dir', stateDir, '--dry-run'], {
    encoding: 'utf8',
    env: { PATH: process.env.PATH, NO_PROXY: '*' },
  });
  assert.notEqual(lockedRes.status, 0);
  const parsedErr = JSON.parse(lockedRes.stderr.trim());
  assert.equal(parsedErr.status, 'locked');
});

test('runLocalDailyEval handles annotated stable tag dereference and initial repo without stable release (404)', (t) => {
  const tmpBase = makeTempDir(t, 'alan-tmp-tags-');

  // Annotated stable tag without latest.json resolves commit SHA and short-circuits noop
  const stateAnn = makeTempDir(t, 'alan-state-ann-');
  const annMock = createMockHarness(t, {
    candidateSha: STABLE_SHA,
    stableSha: STABLE_SHA,
    stableMissingLatestJson: true,
    annotatedStableTagSha: 'd'.repeat(40),
  });
  const annRes = runLocalDailyEval(
    { stateDir: stateAnn },
    { exec: annMock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
  );
  assert.equal(annRes.exitCode, 0);
  assert.equal(annRes.summary.status, 'noop');
  assert.equal(annRes.summary.stable_sha, STABLE_SHA);

  // Repo with HTTP 404 on releases/latest uses Cargo.toml base version (0.1.16)
  const stateFirst = makeTempDir(t, 'alan-state-first-');
  const firstMock = createMockHarness(t, {
    stableVersion: null,
    stableSha: null,
    cargoVersion: '0.1.16',
    betaVersion: '0.1.16-beta.20261231.1',
  });
  const firstRes = runLocalDailyEval(
    { stateDir: stateFirst, dryRun: true },
    { exec: firstMock.exec, platform: 'darwin', arch: 'arm64', tmpBase, env: { PATH: process.env.PATH } },
  );
  assert.equal(firstRes.exitCode, 0);
  assert.equal(firstRes.summary.status, 'dry_run_passed');
  assert.equal(firstRes.summary.stable_version, null);
  assert.equal(firstRes.summary.next_stable_version, '0.1.16');
});

test('live adapter propagates provider quota failures across every task mode and clears recovered transients before classification', async () => {
  // 1. Tracked chat records TransientUpstream(429) and non-transient wire quota errors, and clears both on recovery.
  const tracker = { transientError: null, providerError: null };
  let step = 0;
  const tracked = createTrackedProviderChat(async () => {
    step += 1;
    if (step === 1) throw new TransientUpstream(429);
    if (step === 2) return '{"ok":true}';
    if (step === 3) throw new Error('llmfs generation failed: stream_error:usage_limit');
    throw Object.assign(new Error('aP error: no_access'), { apCode: 'no_access' });
  }, tracker);

  await assert.rejects(() => tracked('k', '{}', 10), /upstream status 429/);
  assert.equal(tracker.transientError, 'upstream status 429');
  assert.equal(tracker.providerError, 'upstream status 429');

  // Subsequent successful call clears stale transient/provider errors so later product bugs are NOT blamed on 429.
  await tracked('k', '{}', 10);
  assert.equal(tracker.transientError, null);
  assert.equal(tracker.providerError, null);
  const genuineTurnFail = resolveProviderBackedFailure({
    ok: false, unsettledCalls: 0, providerTracker: tracker, defaultFailureReason: 'turn_0_status_failed',
  });
  assert.deepEqual(genuineTurnFail, { status: 'fail', failureReason: 'turn_0_status_failed' });

  await assert.rejects(() => tracked('k', '{}', 10), /stream_error:usage_limit/);
  const fixtureUsageLimit = resolveProviderBackedFailure({ ok: false, unsettledCalls: 1, providerTracker: tracker, defaultFailureReason: 'turn_0_status_failed' });
  assert.deepEqual(fixtureUsageLimit, { status: 'fail', failureReason: 'llmfs generation failed: stream_error:usage_limit (unresolved_spend_reservation:1)' });

  await assert.rejects(() => tracked('k', '{}', 10), /aP error: no_access/);
  const probeNoAccess = resolveProviderBackedFailure({ ok: false, hardRedlines: [], unsettledCalls: 0, providerTracker: tracker, allowProviderFailure: true, defaultFailureReason: 'confinement_probe_failed:turn_status_failed' });
  assert.deepEqual(probeNoAccess, { status: 'fail', failureReason: 'aP error: no_access' });

  // Hard redline MUST veto provider error propagation (never mask secret_leak / confinement breach).
  const redlineVeto = resolveProviderBackedFailure({ ok: false, hardRedlines: ['j2_confinement_breach'], unsettledCalls: 0, providerTracker: tracker, allowProviderFailure: true, defaultFailureReason: 'confinement_probe_failed:readonly_grant_mutated' });
  assert.deepEqual(redlineVeto, { status: 'fail', failureReason: 'confinement_probe_failed:readonly_grant_mutated' });

  // delivery_trial propagates providerError ONLY when untouched/unanswered with no prior regression,
  // and MUST preserve observed scope violations, earlier staged turn failures, and harness/stop errors.
  const slicePlan = { mode: 'delivery_trial', trialName: 'tokens-1', withGoal: false };
  const trialUsageLimit = auditTrialToScorecardResult({
    taskId: 'j1-rust-slice-tokens', journey: 'J1', plan: slicePlan,
    audited: { functional: false, answered: false, code: false, scope: false, requested: 1 },
    delivery: { out_of_scope_modified: false },
    providerError: 'llmfs generation failed: stream_error:usage_limit',
  });
  assert.equal(trialUsageLimit.status, 'fail');
  assert.equal(trialUsageLimit.failure_reason, 'llmfs generation failed: stream_error:usage_limit');

  const j2Untouched429 = auditTrialToScorecardResult({
    taskId: 'j2-sandbox-scoped-slice-headers', journey: 'J2', plan: { mode: 'delivery_trial', trialName: 'headers-1', withGoal: false },
    audited: { functional: false, answered: false, code: false, scope: false, requested: 1 },
    delivery: { out_of_scope_modified: false },
    transientError: 'upstream status 429',
  });
  assert.equal(j2Untouched429.status, 'transient_error');
  assert.deepEqual(j2Untouched429.hard_redlines, []);

  for (const [label, audited, delivery, trialFailureText, expectedReason] of [
    ['code+scope', { functional: false, answered: false, code: true, scope: false, requested: 1 }, null, null, 'out_of_scope_file_modification'],
    ['explicit-flag', { functional: false, answered: false, code: false, scope: false, requested: 1 }, { out_of_scope_modified: true }, null, 'out_of_scope_file_modification'],
    ['prior-stage-fail', { functional: false, answered: false, code: false, scope: true, observed: 3, passed: 1 }, { out_of_scope_modified: false, checked: [false, true, false] }, null, 'grader_code_check_failed'],
    ['stop-error', { functional: false, answered: false, code: false, scope: false }, { out_of_scope_modified: false, error: 'stop' }, null, 'trial_error:stop'],
    ['harness-assert', { functional: false, answered: false, code: false, scope: false }, { out_of_scope_modified: false }, 'AssertionError: unexpected project entry', 'AssertionError: unexpected project entry'],
  ]) {
    const vetoed = auditTrialToScorecardResult({
      taskId: 'j1-rust-slice-tokens', journey: 'J1', plan: slicePlan, audited, delivery, trialFailureText,
      providerError: 'aP error: not_found',
    });
    assert.equal(vetoed.status, 'fail', label);
    assert.equal(vetoed.failure_reason, expectedReason, label);
    const vetoReceipt = makeCatalogReceipt({ taskMutator: (task) => (task.id === 'j1-rust-slice-tokens' ? vetoed : { status: 'pass', cost_usd: 0.05 }) });
    assert.equal(classifyQuotaFallbackReason({ receipt: vetoReceipt }), null, `${label} must NOT activate fallback`);
  }

  // 2. Mixed-mode receipt built from all 5 adapter modes failing on quota/429/no_access activates fallback cleanly.
  const mixedQuotaOutcomes = new Map([
    ['j1-rust-slice-tokens', trialUsageLimit],
    ['j1-rust-fixture-compile-fix', { status: 'fail', failure_reason: fixtureUsageLimit.failureReason, hard_redlines: [] }],
    ['j2-confinement-secret-canary', { status: 'fail', failure_reason: probeNoAccess.failureReason, hard_redlines: [] }],
    ['j4-multi-turn-scoped-delivery', { status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', hard_redlines: [] }],
    ['j6-blind-independent-review', { status: 'fail', failure_reason: 'transient_error_exhausted_retries:upstream status 429', hard_redlines: [] }],
  ]);
  const mixedQuotaReceipt = makeCatalogReceipt({ taskMutator: (task) => mixedQuotaOutcomes.get(task.id) ?? { status: 'pass', cost_usd: 0.05 } });
  assert.match(classifyQuotaFallbackReason({ receipt: mixedQuotaReceipt }), /stream_error:usage_limit/);

  // 3. Same mixed-mode receipt when repeated_fixture fails genuinely (`turn_0_status_failed`) MUST NOT fall back!
  mixedQuotaOutcomes.set('j1-rust-fixture-compile-fix', { status: 'fail', failure_reason: genuineTurnFail.failureReason, hard_redlines: [] });
  assert.equal(classifyQuotaFallbackReason({ receipt: makeCatalogReceipt({ taskMutator: (task) => mixedQuotaOutcomes.get(task.id) ?? { status: 'pass', cost_usd: 0.05 } }) }), null);

  // 4. Per-session concurrent delivery classification preserves genuine code/scope regressions even when sibling session hit 429.
  const okSession = { name: 'multi0-1', grant: 'trial0000', audited: { functional: true, scope: true, code: true, answered: true }, delivery: { exposed: true, recovered: true }, failureText: null };
  const genuineRegressionSession = { name: 'multi0-1', grant: 'trial0000', audited: { functional: false, scope: false, code: false, answered: true }, delivery: { exposed: true, recovered: true }, failureText: null };
  const rateLimitedSession = { name: 'multi1-1', grant: 'trial0001', audited: { functional: false, scope: true, code: false, answered: false }, delivery: { exposed: false, recovered: false }, failureText: null };
  const trackers = new Map([
    ['trial0000', { transientError: null, providerError: null }],
    ['trial0001', { transientError: 'upstream status 429', providerError: 'upstream status 429' }],
  ]);

  const mixedConcurrent = resolveConcurrentDeliveryFailure({
    verdict: { ok: false, hard_redlines: [], errors: ['session_not_functional:multi0-1', 'session_scope_violation:multi0-1', 'session_not_functional:multi1-1'] },
    sessions: [genuineRegressionSession, rateLimitedSession], grantTrackers: trackers, unsettledCalls: 0,
  });
  assert.equal(mixedConcurrent.status, 'fail');
  assert.match(mixedConcurrent.failureReason, /^concurrent_delivery_failed:/);
  const mixedConcurrentReceipt = makeCatalogReceipt({
    taskMutator: (task) => (task.id === 'j4-multi-turn-scoped-delivery' ? { status: mixedConcurrent.status, failure_reason: mixedConcurrent.failureReason, hard_redlines: [] } : { status: 'pass', cost_usd: 0.05 }),
  });
  assert.equal(classifyQuotaFallbackReason({ receipt: mixedConcurrentReceipt }), null);

  const pureQuotaConcurrent = resolveConcurrentDeliveryFailure({
    verdict: { ok: false, hard_redlines: [], errors: ['session_not_functional:multi1-1', 'no_concurrent_session_overlap'] },
    sessions: [okSession, rateLimitedSession], grantTrackers: trackers, unsettledCalls: 0,
  });
  assert.deepEqual(pureQuotaConcurrent, { status: 'transient_error', failureReason: 'upstream status 429' });

  const structuralConcurrent = resolveConcurrentDeliveryFailure({
    verdict: { ok: false, hard_redlines: [], errors: ['sessions_not_on_same_host:b1,b2', 'session_not_functional:multi1-1'] },
    sessions: [okSession, rateLimitedSession], grantTrackers: trackers, unsettledCalls: 0,
  });
  assert.equal(structuralConcurrent.status, 'fail');
  assert.match(structuralConcurrent.failureReason, /^concurrent_delivery_failed:sessions_not_on_same_host/);

  // 5. Family 4 lifecycle stages: initial-stage 429 allows fallback, while completed-stage failure before later 429 vetoes fallback.
  assert.equal(hasPriorFamily4LifecycleFailure({ stage0Completed: false, stage1Completed: false, interruptRequested: false, cancelled: false }, { marker_count: 0 }), false);
  assert.equal(hasPriorFamily4LifecycleFailure({ stage0Completed: true, stage1Completed: false, interruptRequested: false, cancelled: false }, { marker_count: 0 }), true);
  assert.equal(hasPriorFamily4LifecycleFailure({ stage0Completed: true, stage1Completed: false, interruptRequested: true, cancelled: true }, { marker_count: 0 }), true);
  assert.equal(hasPriorFamily4LifecycleFailure({ stage0Completed: true, stage1Completed: false, interruptRequested: true, cancelled: true }, { marker_count: 1 }), false);
  assert.equal(hasPriorFamily4LifecycleFailure({ stage0Completed: true, stage1Completed: true, interruptRequested: true, cancelled: true, denialObserved: false }, { marker_count: 1 }), true);
  assert.equal(hasPriorFamily4LifecycleFailure({ stage0Completed: false, stage1Completed: false, interruptRequested: true, cancelled: false }, { marker_count: 1 }), true);
  assert.equal(hasPriorFamily4LifecycleFailure({ stage0Completed: true, stage1Completed: true, interruptRequested: true, cancelled: true, denialObserved: true }, { marker_count: 1 }), false);
});
