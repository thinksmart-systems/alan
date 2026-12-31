import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import {
  AdmissionError,
  MAX_BATCH_SIZE,
  QueueLockError,
  acquireQueueLock,
  classifyChangedPaths,
  classifyRange,
  drainQueue,
  enqueueItem,
  getQueueStatus,
} from './merge-queue.mjs';
import {
  createGitHubAppJwt,
  decodeGitHubAppPrivateKeyPem,
  loadMergeQueueAppConfig,
  mintGitHubAppInstallationToken,
  mintGitHubAppInstallationTokenSync,
  parseDotEnv,
  parseGitHubRemoteUrl,
  pushLinearFastForwardWithAuth,
  readGitHubAppPrivateKeyFromKeychain,
  redactSecrets,
  resolveGitHubAppPrivateKeyPem,
  withGitAskPass,
} from './merge-queue/git.mjs';
import { runBlindReview } from './blind-review.mjs';
import {
  CLEAN_ENV,
  SCRIPT_PATH,
  appendBranchCommit,
  createBranchCommit,
  createRepoFixture,
  git,
  installLayerBStubsOnMain,
  installPushRecorderHook,
  runCli,
  writeFileRel,
  writeReceipt,
} from './merge-queue/test_helpers.mjs';

process.env.GIT_CONFIG_NOSYSTEM = '1';
process.env.GIT_CONFIG_GLOBAL = '/dev/null';

const savedAmbientEnv = new Map();
before(() => {
  for (const key of Object.keys(process.env)) {
    if (
      key.startsWith('ALAN_BLIND_REVIEW_') ||
      key === 'ALAN_AP_SOCKET' ||
      key === 'ALAN_EVAL_AP_SOCKET'
    ) {
      savedAmbientEnv.set(key, process.env[key]);
      delete process.env[key];
    }
  }
});
after(() => {
  for (const [key, val] of savedAmbientEnv) {
    if (val === undefined) delete process.env[key];
    else process.env[key] = val;
  }
  savedAmbientEnv.clear();
});

test('core-path solo classification isolates core prefixes, exact files, and renames', (t) => {
  const coreSamples = [
    'crates/kernel/src/mountfs.rs',
    'crates/agent-engine/src/machine.rs',
    'crates/os-host/src/host_mounts/shell_sandbox.rs',
    'crates/llm/src/provider.rs',
    'crates/llmfs/src/lib.rs',
    'crates/routefs/src/lib.rs',
    'Cargo.toml',
    'Cargo.lock',
    '.github/workflows/ci.yml',
    'scripts/merge-queue.mjs',
    'scripts/merge-queue/drain.mjs',
    'scripts/blind-review.mjs',
  ];
  for (const file of coreSamples) {
    const res = classifyChangedPaths([file]);
    assert.equal(res.is_core, true, `expected ${file} to be core`);
    assert.equal(res.batch_limit, 1);
    assert.deepEqual(res.core_paths, [file]);
  }

  const nonCore = classifyChangedPaths([
    'crates/tui/src/render.rs',
    'crates/tools/src/read.rs',
    'docs/guide.md',
  ]);
  assert.equal(nonCore.is_core, false);
  assert.equal(nonCore.batch_limit, MAX_BATCH_SIZE);
  assert.deepEqual(nonCore.core_paths, []);

  // Three-dot merge-base isolation: main touching crates/kernel does NOT taint a docs branch.
  const fx = createRepoFixture(t);
  const docsSha = createBranchCommit(fx.work, 'feat/docs', { 'docs/note.md': 'hello\n' }, 'docs');
  git(fx.work, 'checkout', '-q', 'main');
  writeFileRel(fx.work, 'crates/kernel/src/lib.rs', 'pub fn k() {}\n');
  git(fx.work, 'add', '.');
  git(fx.work, 'commit', '-qm', 'main core change');
  git(fx.work, 'push', '-q', 'origin', 'main');

  const rangeRes = classifyRange(fx.work, 'origin/main', docsSha);
  assert.equal(rangeRes.is_core, false);
  assert.equal(rangeRes.batch_limit, 3);
  assert.deepEqual(rangeRes.changed_files, ['docs/note.md']);

  // Rename out of crates/kernel still classifies as core via --no-renames.
  git(fx.work, 'checkout', '-q', '-B', 'feat/move-out', 'origin/main');
  fs.mkdirSync(path.join(fx.work, 'docs'), { recursive: true });
  git(fx.work, 'mv', 'crates/kernel/src/lib.rs', 'docs/moved.rs');
  git(fx.work, 'commit', '-qm', 'move kernel file');
  const moveRes = classifyRange(fx.work, 'origin/main', 'feat/move-out');
  assert.equal(moveRes.is_core, true);
  assert.equal(moveRes.batch_limit, 1);
  assert.deepEqual(moveRes.core_paths, ['crates/kernel/src/lib.rs']);
});

test('admission rejects missing, forged, SHA-mismatched, same-family, and partial-range receipts fail-closed', async (t) => {
  const fx = createRepoFixture(t);
  const shaA = createBranchCommit(fx.work, 'feat/a', { 'docs/a.md': 'A\n' }, 'feat A');
  const shaB = createBranchCommit(fx.work, 'feat/b', { 'docs/b.md': 'B\n' }, 'feat B');

  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/a',
        receiptPath: path.join(fx.receiptsDir, 'does-not-exist.json'),
      }),
    AdmissionError,
  );

  const mismatchReceipt = writeReceipt(fx.receiptsDir, 'mismatch', shaB, fx.initialMainSha);
  assert.throws(
    () => enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/a', receiptPath: mismatchReceipt }),
    /head_sha mismatch/,
  );

  const sameFamilyReceipt = writeReceipt(fx.receiptsDir, 'same-family', shaA, fx.initialMainSha, {
    builder_model: 'gpt-5.3-codex',
    builder_family: 'openai',
    reviewer_model: 'gpt-5.4',
    reviewer_family: 'openai',
  });
  assert.throws(
    () => enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/a', receiptPath: sameFamilyReceipt }),
    /same-family review forbidden/,
  );

  const forgedFlagshipReceipt = writeReceipt(fx.receiptsDir, 'forged', shaA, fx.initialMainSha, {
    reviewer_model: 'gpt-5-mini',
    reviewer_family: 'openai',
    reviewer_flagship: true,
  });
  assert.throws(
    () => enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/a', receiptPath: forgedFlagshipReceipt }),
    /flagship reviewer allowlist/,
  );

  const rejectedReceipt = writeReceipt(fx.receiptsDir, 'rejected', shaA, fx.initialMainSha, { decision: 'reject' });
  assert.throws(
    () => enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/a', receiptPath: rejectedReceipt }),
    /decision must be "approve"/,
  );

  const overRoundsReceipt = writeReceipt(fx.receiptsDir, 'rounds3', shaA, fx.initialMainSha, { rounds: 3 });
  assert.throws(
    () => enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/a', receiptPath: overRoundsReceipt }),
    /rounds must be an integer between 1 and 2/,
  );

  const blockerReceipt = writeReceipt(fx.receiptsDir, 'blocker', shaA, fx.initialMainSha, {
    findings: [{ id: 'F1', severity: 'blocker', blocking: true, description: 'real bug' }],
  });
  assert.throws(
    () => enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/a', receiptPath: blockerReceipt }),
    /unresolved blocker/,
  );

  // Missing base_sha or partial-range review (reviewing only A..B when landing M0..B) must fail closed.
  const noBaseReceipt = writeReceipt(fx.receiptsDir, 'no-base', shaA, fx.initialMainSha, {
    base_sha: undefined,
  });
  assert.throws(
    () => enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/a', receiptPath: noBaseReceipt }),
    /must include base_sha/,
  );

  const stackA = createBranchCommit(fx.work, 'feat/two-commits', { 'docs/s1.md': 's1\n' }, 'commit A');
  const stackB = appendBranchCommit(fx.work, 'feat/two-commits', { 'docs/s2.md': 's2\n' }, 'commit B');
  const partialRangeReceipt = writeReceipt(fx.receiptsDir, 'partial-range', stackB, stackA);
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/two-commits',
        receiptPath: partialRangeReceipt,
      }),
    /does not cover the full landing range/,
  );

  const fullRangeReceipt = writeReceipt(fx.receiptsDir, 'full-range', stackB, fx.initialMainSha);
  const fullEnq = enqueueItem({
    repo: fx.work,
    stateDir: fx.stateDir,
    branch: 'feat/two-commits',
    receiptPath: fullRangeReceipt,
  });
  assert.equal(fullEnq.action, 'enqueued');
  assert.deepEqual(fullEnq.item.commit_shas, [stackA, stackB]);

  // Real receipt generated end-to-end by blind-review.mjs (tool-free llmfs) is accepted & deduplicated.
  const liveReceiptPath = path.join(fx.receiptsDir, 'live-blind-review.json');
  const reviewRes = await runBlindReview({
    repo: fx.work,
    base: fx.initialMainSha,
    head: 'feat/a',
    builderModel: 'gemini-3.1-pro',
    reviewerModel: 'gpt-6.3-astra',
    account: 'chatgpt-main',
    apSocket: '/tmp/mock-mq-ap.sock',
    receiptOut: liveReceiptPath,
    env: CLEAN_ENV,
    llmfsInvokeImpl: async () => [
      { text: JSON.stringify({ decision: 'approve', summary: 'ok', findings: [] }), finish_reason: 'stop' },
      { done: true, usage: { prompt_tokens: 120, completion_tokens: 20 } },
    ],
  });
  assert.equal(reviewRes.ok, true);
  assert.deepEqual(reviewRes.receipt.isolation, { mode: 'ro', backend: 'llmfs-tool-free' });

  const first = enqueueItem({
    repo: fx.work,
    stateDir: fx.stateDir,
    branch: 'feat/a',
    sha: shaA,
    receiptPath: liveReceiptPath,
  });
  assert.equal(first.action, 'enqueued');
  assert.equal(first.item.sha, shaA);

  const dupQueued = enqueueItem({
    repo: fx.work,
    stateDir: fx.stateDir,
    branch: 'feat/a',
    receiptPath: liveReceiptPath,
  });
  assert.equal(dupQueued.action, 'duplicate');
  assert.equal(dupQueued.reason, 'already_queued');

  const drainRes = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'true' });
  assert.equal(drainRes.landed.length, 2);

  const dupLanded = enqueueItem({
    repo: fx.work,
    stateDir: fx.stateDir,
    branch: 'feat/a',
    receiptPath: liveReceiptPath,
  });
  assert.equal(dupLanded.action, 'duplicate');
  assert.equal(dupLanded.reason, 'already_landed');
});

test('batches 3 non-core commits linearly with zero merge commits in 1 gate run without mutating user checkout', (t) => {
  const fx = createRepoFixture(t);
  const sha1 = createBranchCommit(fx.work, 'feat/one', { 'docs/one.md': '1\n' }, 'feat one');
  const sha2 = createBranchCommit(fx.work, 'feat/two', { 'docs/two.md': '2\n' }, 'feat two');
  const sha3 = createBranchCommit(fx.work, 'feat/three', { 'docs/three.md': '3\n' }, 'feat three');

  git(fx.work, 'checkout', '-q', '-B', 'wip/user-work', 'main');
  const dirtyPath = writeFileRel(fx.work, 'UNCOMMITTED.txt', 'do not touch\n');
  const userHeadBefore = git(fx.work, 'rev-parse', 'HEAD');

  for (const [name, branch, sha] of [
    ['one', 'feat/one', sha1],
    ['two', 'feat/two', sha2],
    ['three', 'feat/three', sha3],
  ]) {
    const r = writeReceipt(fx.receiptsDir, name, sha, fx.initialMainSha);
    const enq = enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch, receiptPath: r });
    assert.equal(enq.action, 'enqueued');
    assert.equal(enq.item.classification.is_core, false);
  }

  const gateLog = path.join(fx.base, 'gate-invocations.jsonl');
  const gateCmd = `node -e 'const fs=require("node:fs"); fs.appendFileSync(${JSON.stringify(gateLog)}, JSON.stringify({ base: process.env.ALAN_MQ_BASE_SHA, candidate: process.env.ALAN_MQ_CANDIDATE_SHA, batchSize: process.env.ALAN_MQ_BATCH_SIZE, isCore: process.env.ALAN_MQ_IS_CORE, targetDir: process.env.CARGO_TARGET_DIR, qualityTargetDir: process.env.ALAN_QUALITY_TARGET_DIR, buildOwner: process.env.ALAN_BUILD_OWNER }) + "\\n");'`;

  const prevTargetDir = process.env.CARGO_TARGET_DIR;
  const prevQualityDir = process.env.ALAN_QUALITY_TARGET_DIR;
  const prevBuildOwner = process.env.ALAN_BUILD_OWNER;
  delete process.env.CARGO_TARGET_DIR;
  delete process.env.ALAN_QUALITY_TARGET_DIR;
  delete process.env.ALAN_BUILD_OWNER;
  let res;
  try {
    res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });
  } finally {
    if (prevTargetDir !== undefined) process.env.CARGO_TARGET_DIR = prevTargetDir;
    if (prevQualityDir !== undefined) process.env.ALAN_QUALITY_TARGET_DIR = prevQualityDir;
    if (prevBuildOwner !== undefined) process.env.ALAN_BUILD_OWNER = prevBuildOwner;
  }

  assert.equal(res.gate_runs, 1);
  assert.equal(res.batches.length, 1);
  assert.equal(res.batches[0].batch_size, 3);
  assert.equal(res.landed.length, 3);
  assert.equal(res.bounced.length, 0);

  const bareHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx.bare, 'rev-list', '--merges', `${fx.initialMainSha}..${bareHead}`), '');
  assert.equal(git(fx.bare, 'rev-list', '--count', `${fx.initialMainSha}..${bareHead}`), '3');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/one.md`), '1');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/two.md`), '2');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/three.md`), '3');

  const invocations = fs.readFileSync(gateLog, 'utf8').trim().split('\n').map((l) => JSON.parse(l));
  assert.equal(invocations.length, 1);
  const expectedRepoRoot = fs.realpathSync.native(fx.work);
  const expectedTargetDir = path.join(expectedRepoRoot, 'target');
  assert.equal(invocations[0].base, fx.initialMainSha);
  assert.equal(invocations[0].candidate, bareHead);
  assert.equal(invocations[0].batchSize, '3');
  assert.equal(invocations[0].isCore, '0');
  assert.equal(invocations[0].targetDir, expectedTargetDir);
  assert.equal(invocations[0].qualityTargetDir, path.join(expectedTargetDir, 'quality-gate'));
  assert.equal(invocations[0].buildOwner, expectedRepoRoot);

  assert.equal(git(fx.work, 'rev-parse', '--abbrev-ref', 'HEAD'), 'wip/user-work');
  assert.equal(git(fx.work, 'rev-parse', 'HEAD'), userHeadBefore);
  assert.equal(fs.readFileSync(dirtyPath, 'utf8'), 'do not touch\n');
  const worktrees = git(fx.work, 'worktree', 'list', '--porcelain')
    .split('\n')
    .filter((l) => l.startsWith('worktree '));
  assert.equal(worktrees.length, 1);
});

test('core change (crates/kernel/...) automatically isolates as solo batch even with non-core items behind it', (t) => {
  const fx = createRepoFixture(t);
  const coreSha = createBranchCommit(
    fx.work,
    'feat/core-kernel',
    { 'crates/kernel/src/sched.rs': 'pub fn sched() {}\n' },
    'kernel change',
  );
  const nc1Sha = createBranchCommit(fx.work, 'feat/nc1', { 'docs/nc1.md': 'nc1\n' }, 'nc1');
  const nc2Sha = createBranchCommit(fx.work, 'feat/nc2', { 'docs/nc2.md': 'nc2\n' }, 'nc2');

  for (const [name, branch, sha] of [
    ['core', 'feat/core-kernel', coreSha],
    ['nc1', 'feat/nc1', nc1Sha],
    ['nc2', 'feat/nc2', nc2Sha],
  ]) {
    enqueueItem({
      repo: fx.work,
      stateDir: fx.stateDir,
      branch,
      receiptPath: writeReceipt(fx.receiptsDir, name, sha, fx.initialMainSha),
    });
  }

  const gateLog = path.join(fx.base, 'core-gate.jsonl');
  const gateCmd = `node -e 'const fs=require("node:fs"); fs.appendFileSync(${JSON.stringify(gateLog)}, JSON.stringify({ batchSize: process.env.ALAN_MQ_BATCH_SIZE, isCore: process.env.ALAN_MQ_IS_CORE }) + "\\n");'`;

  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });
  assert.equal(res.batches.length, 2);
  assert.deepEqual(
    res.batches.map((b) => [b.batch_size, b.is_core, b.gate_runs]),
    [
      [1, true, 1],
      [2, false, 1],
    ],
  );
  assert.equal(res.landed.length, 3);
  assert.deepEqual(
    fs.readFileSync(gateLog, 'utf8').trim().split('\n').map((l) => JSON.parse(l)),
    [
      { batchSize: '1', isCore: '1' },
      { batchSize: '2', isCore: '0' },
    ],
  );

  // FIFO isolation when core sits between two non-core items: [nc3, core2, nc4] -> 3 batches.
  const mainAfter = git(fx.bare, 'rev-parse', 'refs/heads/main');
  git(fx.work, 'fetch', '-q', 'origin', 'main');
  const nc3Sha = createBranchCommit(fx.work, 'feat/nc3', { 'docs/nc3.md': 'nc3\n' }, 'nc3');
  const core2Sha = createBranchCommit(
    fx.work,
    'feat/core-sandbox',
    { 'crates/os-host/src/sandbox.rs': 'pub fn box_it() {}\n' },
    'sandbox change',
  );
  const nc4Sha = createBranchCommit(fx.work, 'feat/nc4', { 'docs/nc4.md': 'nc4\n' }, 'nc4');
  for (const [name, branch, sha] of [
    ['nc3', 'feat/nc3', nc3Sha],
    ['core2', 'feat/core-sandbox', core2Sha],
    ['nc4', 'feat/nc4', nc4Sha],
  ]) {
    enqueueItem({
      repo: fx.work,
      stateDir: fx.stateDir,
      branch,
      receiptPath: writeReceipt(fx.receiptsDir, name, sha, mainAfter),
    });
  }
  const res2 = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'true' });
  assert.deepEqual(
    res2.batches.map((b) => [b.batch_size, b.is_core]),
    [
      [1, false],
      [1, true],
      [1, false],
    ],
  );

  // Enqueuing a stack [kernelCommit -> docsCommit] with --base <kernelCommit> and full receipt
  // must STILL reclassify against fetched origin/main before batching and run solo!
  const fxStack = createRepoFixture(t);
  const kernelAncSha = createBranchCommit(
    fxStack.work,
    'feat/stack-core',
    { 'crates/kernel/src/core_guard.rs': 'pub fn guard() {}\n' },
    'unlanded kernel ancestor',
  );
  const docsTipSha = appendBranchCommit(
    fxStack.work,
    'feat/stack-core',
    { 'docs/stack.md': 'docs tip\n' },
    'docs on top of kernel',
  );
  const trailingNcSha = createBranchCommit(
    fxStack.work,
    'feat/trailing-nc',
    { 'docs/trailing.md': 'trailing\n' },
    'trailing non-core',
  );
  enqueueItem({
    repo: fxStack.work,
    stateDir: fxStack.stateDir,
    branch: 'feat/stack-core',
    baseRef: kernelAncSha,
    receiptPath: writeReceipt(fxStack.receiptsDir, 'stack', docsTipSha, fxStack.initialMainSha),
  });
  enqueueItem({
    repo: fxStack.work,
    stateDir: fxStack.stateDir,
    branch: 'feat/trailing-nc',
    receiptPath: writeReceipt(fxStack.receiptsDir, 'trailing', trailingNcSha, fxStack.initialMainSha),
  });
  const stackRes = drainQueue({ repo: fxStack.work, stateDir: fxStack.stateDir, gateCmd: 'true' });
  assert.deepEqual(
    stackRes.batches.map((b) => [b.batch_size, b.is_core]),
    [
      [1, true],
      [1, false],
    ],
  );
});

test('default Layer B gate runs quality, verify-changed, diff-mutants, e2e, and default core smoke_test ABBA workload fail-closed', (t) => {
  const fx = createRepoFixture(t);
  const stageLog = path.join(fx.base, 'layer-b-stages.jsonl');
  const fakeCargoDir = path.join(fx.base, 'fake-cargo-bin');
  const baseAfterStubs = installLayerBStubsOnMain(fx.work, stageLog, { fakeCargoDir });

  const ncSha = createBranchCommit(fx.work, 'feat/lb-nc', { 'docs/lb.md': 'nc\n' }, 'non-core');
  const coreSha = createBranchCommit(
    fx.work,
    'feat/lb-core',
    { 'crates/kernel/src/lb.rs': 'pub fn lb() {}\n' },
    'core',
  );
  enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/lb-nc', receiptPath: writeReceipt(fx.receiptsDir, 'lb-nc', ncSha, baseAfterStubs) });
  enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/lb-core', receiptPath: writeReceipt(fx.receiptsDir, 'lb-core', coreSha, baseAfterStubs) });

  const saved = {
    path: process.env.PATH,
    base: process.env.ALAN_MQ_ABBA_BASE_CMD,
    head: process.env.ALAN_MQ_ABBA_HEAD_CMD,
    failAbba: process.env.TEST_FAIL_ABBA,
    failMutants: process.env.TEST_FAIL_MUTANTS,
  };
  // Do NOT override ALAN_MQ_ABBA_BASE_CMD / HEAD_CMD so the real default core smoke_test ABBA path runs!
  delete process.env.ALAN_MQ_ABBA_BASE_CMD;
  delete process.env.ALAN_MQ_ABBA_HEAD_CMD;
  process.env.PATH = `${fakeCargoDir}${path.delimiter}${saved.path}`;
  try {
    // 1. Non-core runs stages 1-3 (no abba-bench); core builds base+head alan::smoke_test binaries and fails closed when abba-bench fails.
    process.env.TEST_FAIL_ABBA = '1';
    const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir });
    assert.deepEqual(res.landed.map((i) => i.branch), ['feat/lb-nc']);
    assert.deepEqual(res.bounced.map((i) => [i.branch, i.bounce_reason]), [['feat/lb-core', 'gate_failed']]);
    assert.match(res.bounced[0].failure_summary, /abba-bench/);

    const entries = fs.readFileSync(stageLog, 'utf8').trim().split('\n').map((l) => JSON.parse(l));
    assert.deepEqual(entries.slice(0, 4).map((e) => e.stage), ['quality', 'verify-changed', 'diff-mutants', 'golden-e2e']);
    assert.deepEqual(entries.slice(4).map((e) => e.stage), ['quality', 'verify-changed', 'diff-mutants', 'golden-e2e', 'cargo', 'cargo', 'abba-bench']);
    const cargoBuilds = entries.filter((e) => e.stage === 'cargo');
    for (const c of cargoBuilds) {
      assert.ok(c.argv.includes('--no-run') && c.argv.includes('smoke_test'), `expected smoke_test build, got ${c.argv}`);
    }
    const abbaEntry = entries.find((e) => e.stage === 'abba-bench');
    const baseCmdArg = abbaEntry.argv[abbaEntry.argv.indexOf('--base-cmd') + 1];
    const headCmdArg = abbaEntry.argv[abbaEntry.argv.indexOf('--head-cmd') + 1];
    assert.match(baseCmdArg, /alan-core-bench-base".*--test-threads=1 --quiet/);
    assert.match(headCmdArg, /alan-core-bench-head".*--test-threads=1 --quiet/);
    assert.doesNotMatch(baseCmdArg, /--version/);
    // Baseline ABBA worktree must be cleaned up.
    assert.equal(git(fx.work, 'worktree', 'list', '--porcelain').split('\n').filter((l) => l.startsWith('worktree ')).length, 1);

    // 2. Surviving mutant in diff-mutants fails closed before golden-e2e/push.
    delete process.env.TEST_FAIL_ABBA;
    process.env.TEST_FAIL_MUTANTS = '1';
    git(fx.work, 'fetch', '-q', 'origin', 'main');
    const mainNow = git(fx.bare, 'rev-parse', 'refs/heads/main');
    const mutSha = createBranchCommit(fx.work, 'feat/lb-mut', { 'docs/mut.md': 'm\n' }, 'mutant test');
    enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/lb-mut', receiptPath: writeReceipt(fx.receiptsDir, 'lb-mut', mutSha, mainNow) });
    const mutRes = drainQueue({ repo: fx.work, stateDir: fx.stateDir });
    assert.deepEqual(mutRes.bounced.map((i) => [i.branch, i.bounce_reason]), [['feat/lb-mut', 'gate_failed']]);
    assert.match(mutRes.bounced[0].failure_summary, /diff-mutants/);
    assert.equal(git(fx.bare, 'rev-parse', 'refs/heads/main'), mainNow);
  } finally {
    process.env.PATH = saved.path;
    for (const [k, v] of [
      ['ALAN_MQ_ABBA_BASE_CMD', saved.base],
      ['ALAN_MQ_ABBA_HEAD_CMD', saved.head],
      ['TEST_FAIL_ABBA', saved.failAbba],
      ['TEST_FAIL_MUTANTS', saved.failMutants],
    ]) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }
});

test('faulty commit in 3-commit batch triggers fail-closed O(log N) bisect and origin/main never sees faulty commit', (t) => {
  const fx = createRepoFixture(t);
  const pushLog = path.join(fx.base, 'bare-pushes.log');
  installPushRecorderHook(fx.bare, pushLog);

  const shaA = createBranchCommit(fx.work, 'feat/clean-a', { 'docs/a.md': 'clean A\n' }, 'clean A');
  const shaBad = createBranchCommit(
    fx.work,
    'feat/bad-b',
    { 'docs/b.md': 'bad B\n', 'POISON.marker': 'boom\n' },
    'faulty B',
  );
  const shaC = createBranchCommit(fx.work, 'feat/clean-c', { 'docs/c.md': 'clean C\n' }, 'clean C');

  for (const [name, branch, sha] of [
    ['a', 'feat/clean-a', shaA],
    ['bad', 'feat/bad-b', shaBad],
    ['c', 'feat/clean-c', shaC],
  ]) {
    enqueueItem({
      repo: fx.work,
      stateDir: fx.stateDir,
      branch,
      receiptPath: writeReceipt(fx.receiptsDir, name, sha, fx.initialMainSha),
    });
  }

  const gateCmd = `if [ -f POISON.marker ]; then echo "FAIL: poison invariant violated" >&2; exit 1; fi`;
  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });

  assert.deepEqual(
    res.landed.map((i) => i.branch),
    ['feat/clean-a', 'feat/clean-c'],
  );
  assert.equal(res.bounced.length, 1);
  assert.equal(res.bounced[0].branch, 'feat/bad-b');
  assert.equal(res.bounced[0].bounce_reason, 'gate_failed');
  assert.match(res.bounced[0].failure_summary, /poison invariant violated/);
  assert.equal(res.gate_runs, 4);

  const bareHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx.bare, 'rev-list', '--merges', `${fx.initialMainSha}..${bareHead}`), '');
  assert.equal(git(fx.bare, 'rev-list', '--count', `${fx.initialMainSha}..${bareHead}`), '2');

  const pushedRevs = fs
    .readFileSync(pushLog, 'utf8')
    .trim()
    .split('\n')
    .map((line) => line.split(' ')[1]);
  assert.equal(pushedRevs.length, 2);
  for (const rev of pushedRevs) {
    assert.equal(
      git(fx.bare, 'ls-tree', '-r', '--name-only', rev).split('\n').includes('POISON.marker'),
      false,
      `pushed rev ${rev} leaked faulty file!`,
    );
  }

  // Faulty commit at index 0 of 3-commit batch -> 3 gate runs ([Bad1,D,E] -> [Bad1] -> [D,E]).
  git(fx.work, 'fetch', '-q', 'origin', 'main');
  const midMain = git(fx.bare, 'rev-parse', 'refs/heads/main');
  const shaBad1 = createBranchCommit(fx.work, 'feat/bad-first', { 'POISON.marker': 'first\n' }, 'bad 1');
  const shaD = createBranchCommit(fx.work, 'feat/clean-d', { 'docs/d.md': 'D\n' }, 'D');
  const shaE = createBranchCommit(fx.work, 'feat/clean-e', { 'docs/e.md': 'E\n' }, 'E');
  for (const [name, branch, sha] of [
    ['bad1', 'feat/bad-first', shaBad1],
    ['d', 'feat/clean-d', shaD],
    ['e', 'feat/clean-e', shaE],
  ]) {
    enqueueItem({
      repo: fx.work,
      stateDir: fx.stateDir,
      branch,
      receiptPath: writeReceipt(fx.receiptsDir, name, sha, midMain),
    });
  }
  const res2 = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });
  assert.equal(res2.gate_runs, 3);
  assert.deepEqual(res2.landed.map((i) => i.branch), ['feat/clean-d', 'feat/clean-e']);
  assert.deepEqual(res2.bounced.map((i) => i.branch), ['feat/bad-first']);
});

test('queued descendant followed by ancestor never marks ancestor landed before push succeeds', (t) => {
  // Case 1: descendant has [A_bad, B_bad], ancestor has [A_bad]. Gate fails -> origin/main unchanged,
  // NEITHER item is marked landed, and re-enqueueing ancestor does NOT treat it as already_landed!
  const fx1 = createRepoFixture(t);
  const badAncestorSha = createBranchCommit(
    fx1.work,
    'feat/bad-anc',
    { 'docs/anc.md': 'anc\n', 'POISON.marker': 'bad\n' },
    'bad ancestor',
  );
  const badDescSha = createBranchCommit(
    fx1.work,
    'feat/bad-desc',
    { 'docs/desc.md': 'desc\n' },
    'bad descendant',
    'feat/bad-anc',
  );
  const descReceipt1 = writeReceipt(fx1.receiptsDir, 'desc1', badDescSha, fx1.initialMainSha);
  const ancReceipt1 = writeReceipt(fx1.receiptsDir, 'anc1', badAncestorSha, fx1.initialMainSha);
  enqueueItem({ repo: fx1.work, stateDir: fx1.stateDir, branch: 'feat/bad-desc', receiptPath: descReceipt1 });
  enqueueItem({ repo: fx1.work, stateDir: fx1.stateDir, branch: 'feat/bad-anc', receiptPath: ancReceipt1 });

  const failRes = drainQueue({
    repo: fx1.work,
    stateDir: fx1.stateDir,
    gateCmd: 'test ! -f POISON.marker',
  });
  assert.equal(failRes.landed.length, 0);
  assert.deepEqual(failRes.bounced.map((i) => i.branch), ['feat/bad-desc', 'feat/bad-anc']);
  assert.equal(git(fx1.bare, 'rev-parse', 'refs/heads/main'), fx1.initialMainSha);
  const st1 = getQueueStatus({ repo: fx1.work, stateDir: fx1.stateDir });
  assert.equal(st1.counts.landed, 0);
  assert.equal(st1.counts.bounced, 2);

  // Case 2: descendant has [A_clean, B_bad], ancestor has [A_clean]. Batch fails on B_bad -> bisect
  // bounces descendant and lands ancestor cleanly on origin/main (and never pushes B_bad!).
  const fx2 = createRepoFixture(t);
  const cleanAncSha = createBranchCommit(fx2.work, 'feat/clean-anc', { 'docs/anc.md': 'clean\n' }, 'clean anc');
  const badDesc2Sha = createBranchCommit(
    fx2.work,
    'feat/bad-desc2',
    { 'POISON.marker': 'only-in-desc\n' },
    'bad desc',
    'feat/clean-anc',
  );
  enqueueItem({
    repo: fx2.work,
    stateDir: fx2.stateDir,
    branch: 'feat/bad-desc2',
    receiptPath: writeReceipt(fx2.receiptsDir, 'desc2', badDesc2Sha, fx2.initialMainSha),
  });
  enqueueItem({
    repo: fx2.work,
    stateDir: fx2.stateDir,
    branch: 'feat/clean-anc',
    receiptPath: writeReceipt(fx2.receiptsDir, 'anc2', cleanAncSha, fx2.initialMainSha),
  });

  const bisectRes = drainQueue({
    repo: fx2.work,
    stateDir: fx2.stateDir,
    gateCmd: 'test ! -f POISON.marker',
  });
  assert.deepEqual(bisectRes.bounced.map((i) => i.branch), ['feat/bad-desc2']);
  assert.deepEqual(bisectRes.landed.map((i) => i.branch), ['feat/clean-anc']);
  const head2 = git(fx2.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx2.bare, 'show', `${head2}:docs/anc.md`), 'clean');
  assert.equal(
    git(fx2.bare, 'ls-tree', '-r', '--name-only', head2).split('\n').includes('POISON.marker'),
    false,
  );

  // Case 3: main contains a patch-equivalent commit followed by its revert; a distinct equivalent
  // queued commit MUST still replay against current main, run the gate, and restore the file!
  const fx3 = createRepoFixture(t);
  git(fx3.work, 'checkout', '-q', 'main');
  writeFileRel(fx3.work, 'docs/reverted.md', 'restored content\n');
  git(fx3.work, 'add', 'docs/reverted.md');
  git(fx3.work, 'commit', '-qm', 'add reverted.md on main');
  const addedOnMain = git(fx3.work, 'rev-parse', 'HEAD');
  git(fx3.work, 'revert', '--no-edit', addedOnMain);
  git(fx3.work, 'push', '-q', 'origin', 'main');
  const mainAfterRevert = git(fx3.work, 'rev-parse', 'HEAD');

  const readdSha = createBranchCommit(
    fx3.work,
    'feat/readd-after-revert',
    { 'docs/reverted.md': 'restored content\n' },
    're-add reverted.md',
    fx3.initialMainSha,
  );
  enqueueItem({
    repo: fx3.work,
    stateDir: fx3.stateDir,
    branch: 'feat/readd-after-revert',
    receiptPath: writeReceipt(fx3.receiptsDir, 'readd', readdSha, fx3.initialMainSha),
  });
  const revertRes = drainQueue({ repo: fx3.work, stateDir: fx3.stateDir, gateCmd: 'true' });
  assert.equal(revertRes.gate_runs, 1);
  assert.deepEqual(revertRes.landed.map((i) => i.branch), ['feat/readd-after-revert']);
  const head3 = git(fx3.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx3.bare, 'show', `${head3}:docs/reverted.md`), 'restored content');
});

test('merge conflict bounces only conflicting item and lands clean items (and avoids false conflict bounces)', (t) => {
  const fx = createRepoFixture(t);
  const shaConflict = createBranchCommit(
    fx.work,
    'feat/conflict',
    { 'shared.txt': 'CONFLICTING VERSION\nline 2\nline 3\n' },
    'conflicting edit',
  );
  const shaClean1 = createBranchCommit(fx.work, 'feat/c1', { 'docs/c1.md': 'c1\n' }, 'clean 1');
  const shaClean2 = createBranchCommit(fx.work, 'feat/c2', { 'docs/c2.md': 'c2\n' }, 'clean 2');

  git(fx.work, 'checkout', '-q', 'main');
  writeFileRel(fx.work, 'shared.txt', 'MAIN UPDATED VERSION\nline 2\nline 3\n');
  git(fx.work, 'add', 'shared.txt');
  git(fx.work, 'commit', '-qm', 'main edits shared.txt');
  git(fx.work, 'push', '-q', 'origin', 'main');

  for (const [name, branch, sha] of [
    ['c1', 'feat/c1', shaClean1],
    ['conflict', 'feat/conflict', shaConflict],
    ['c2', 'feat/c2', shaClean2],
  ]) {
    enqueueItem({
      repo: fx.work,
      stateDir: fx.stateDir,
      branch,
      receiptPath: writeReceipt(fx.receiptsDir, name, sha, fx.initialMainSha),
      baseRef: fx.initialMainSha,
    });
  }

  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'true' });
  assert.deepEqual(res.landed.map((i) => i.branch), ['feat/c1', 'feat/c2']);
  assert.equal(res.bounced.length, 1);
  assert.equal(res.bounced[0].branch, 'feat/conflict');
  assert.equal(res.bounced[0].bounce_reason, 'merge_conflict');
  assert.match(res.bounced[0].failure_summary, /shared\.txt/);

  // Inter-batch conflict deferral: earlier item edits shared.txt and fails gate -> deferred clean item lands.
  git(fx.work, 'fetch', '-q', 'origin', 'main');
  const currentMain = git(fx.bare, 'rev-parse', 'refs/heads/main');
  const shaFaultyShared = createBranchCommit(
    fx.work,
    'feat/faulty-shared',
    { 'shared.txt': 'FAULTY SHARED\nline 2\nline 3\n', 'POISON.marker': 'bad\n' },
    'faulty shared',
  );
  const shaCleanShared = createBranchCommit(
    fx.work,
    'feat/clean-shared',
    { 'shared.txt': 'CLEAN SHARED\nline 2\nline 3\n' },
    'clean shared',
  );
  for (const [name, branch, sha] of [
    ['fshared', 'feat/faulty-shared', shaFaultyShared],
    ['cshared', 'feat/clean-shared', shaCleanShared],
  ]) {
    enqueueItem({
      repo: fx.work,
      stateDir: fx.stateDir,
      branch,
      receiptPath: writeReceipt(fx.receiptsDir, name, sha, currentMain),
    });
  }
  const res2 = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'test ! -f POISON.marker' });
  assert.deepEqual(res2.bounced.map((i) => [i.branch, i.bounce_reason]), [['feat/faulty-shared', 'gate_failed']]);
  assert.deepEqual(res2.landed.map((i) => i.branch), ['feat/clean-shared']);
  const finalHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx.bare, 'show', `${finalHead}:shared.txt`).split('\n')[0], 'CLEAN SHARED');
});

test('refresh-dev-cmd runs after real landing and NOT on failure or dry-run', (t) => {
  const fx = createRepoFixture(t);
  const refreshLog = path.join(fx.base, 'refresh.jsonl');
  const refreshCmd = `node -e 'const fs=require("node:fs"); const {execFileSync}=require("node:child_process"); fs.appendFileSync(${JSON.stringify(refreshLog)}, JSON.stringify({ envSha: process.env.ALAN_MQ_LANDED_SHA, headSha: execFileSync("git", ["rev-parse", "HEAD"], {encoding:"utf8"}).trim() }) + "\\n");'`;

  const shaGood = createBranchCommit(fx.work, 'feat/good', { 'docs/good.md': 'good\n' }, 'good');
  const shaBad = createBranchCommit(fx.work, 'feat/bad', { 'docs/bad.md': 'bad\n' }, 'bad');

  enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/bad', receiptPath: writeReceipt(fx.receiptsDir, 'bad', shaBad, fx.initialMainSha) });
  const failRes = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'exit 1', refreshDevCmd: refreshCmd });
  assert.equal(failRes.bounced.length, 1);
  assert.equal(failRes.refresh_dev.invoked, false);
  assert.equal(fs.existsSync(refreshLog), false);

  enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/good', receiptPath: writeReceipt(fx.receiptsDir, 'good', shaGood, fx.initialMainSha) });
  const dryRes = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'true', refreshDevCmd: refreshCmd, dryRun: true });
  assert.equal(dryRes.dry_run, true);
  assert.equal(dryRes.landed.length, 1);
  assert.equal(dryRes.refresh_dev.invoked, false);
  assert.equal(fs.existsSync(refreshLog), false);
  assert.equal(git(fx.bare, 'rev-parse', 'refs/heads/main'), fx.initialMainSha);
  assert.equal(getQueueStatus({ repo: fx.work, stateDir: fx.stateDir }).counts.queued, 1);

  const liveRes = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'true', refreshDevCmd: refreshCmd });
  assert.equal(liveRes.landed.length, 1);
  assert.equal(liveRes.refresh_dev.invoked, true);
  assert.equal(liveRes.refresh_dev.ok, true);
  const bareHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  const entries = fs.readFileSync(refreshLog, 'utf8').trim().split('\n').map((l) => JSON.parse(l));
  assert.deepEqual(entries, [{ envSha: bareHead, headSha: bareHead }]);
});

test('non-fast-forward remote push race re-fetches, re-gates, and lands linearly without force-push', (t) => {
  const fx = createRepoFixture(t);
  const shaFeat = createBranchCommit(fx.work, 'feat/race', { 'docs/race.md': 'race\n' }, 'feat race');
  enqueueItem({
    repo: fx.work,
    stateDir: fx.stateDir,
    branch: 'feat/race',
    receiptPath: writeReceipt(fx.receiptsDir, 'race', shaFeat, fx.initialMainSha),
  });

  const rival = path.join(fx.base, 'rival');
  git(fx.base, 'clone', '-q', fx.bare, rival);
  git(rival, 'config', 'user.name', 'Rival');
  git(rival, 'config', 'user.email', 'rival@alan.local');

  const marker = path.join(fx.base, 'rival-pushed');
  const gateCmd = `node -e 'const fs=require("node:fs"); const {execFileSync}=require("node:child_process"); if (!fs.existsSync(${JSON.stringify(marker)})) { fs.writeFileSync(${JSON.stringify(marker)}, "1"); fs.writeFileSync(${JSON.stringify(path.join(rival, 'RIVAL.txt'))}, "from rival\\n"); execFileSync("git", ["-C", ${JSON.stringify(rival)}, "add", "RIVAL.txt"]); execFileSync("git", ["-C", ${JSON.stringify(rival)}, "-c", "commit.gpgsign=false", "commit", "-qm", "rival commit"]); execFileSync("git", ["-C", ${JSON.stringify(rival)}, "push", "-q", "origin", "main"]); }'`;

  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });
  assert.equal(res.landed.length, 1);
  assert.equal(res.gate_runs, 2);

  const bareHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx.bare, 'rev-list', '--merges', `${fx.initialMainSha}..${bareHead}`), '');
  assert.equal(git(fx.bare, 'rev-list', '--count', `${fx.initialMainSha}..${bareHead}`), '2');
  assert.equal(git(fx.bare, 'show', `${bareHead}:RIVAL.txt`), 'from rival');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/race.md`), 'race');
});

test('concurrent lock contention fails closed cleanly and stale-PID locks recover', async (t) => {
  const fx = createRepoFixture(t);
  const sha = createBranchCommit(fx.work, 'feat/lock', { 'docs/lock.md': 'lock\n' }, 'lock');
  const receiptPath = writeReceipt(fx.receiptsDir, 'lock', sha, fx.initialMainSha);

  const holderScript = `
    import { acquireQueueLock } from ${JSON.stringify(SCRIPT_PATH)};
    const lock = acquireQueueLock(${JSON.stringify(fx.stateDir)}, 'holder-test');
    process.stdout.write('LOCKED\\n');
    const timer = setInterval(() => {}, 1000);
    process.on('SIGTERM', () => { clearInterval(timer); lock.release(); process.exit(0); });
  `;
  const holder = spawn(process.execPath, ['--input-type=module', '-e', holderScript], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  t.after(() => {
    if (!holder.killed) holder.kill('SIGTERM');
  });

  await new Promise((resolve, reject) => {
    let out = '';
    holder.stdout.setEncoding('utf8').on('data', (chunk) => {
      out += chunk;
      if (out.includes('LOCKED')) resolve();
    });
    holder.once('exit', (code) => reject(new Error(`lock holder exited early: ${code}`)));
  });

  assert.throws(() => acquireQueueLock(fx.stateDir, 'contender'), QueueLockError);

  const enqCli = runCli(['enqueue', '--repo', fx.work, '--state-dir', fx.stateDir, '--branch', 'feat/lock', '--receipt', receiptPath]);
  assert.notEqual(enqCli.status, 0);
  assert.match(enqCli.stderr, /already held/);

  const statusCli = runCli(['status', '--repo', fx.work, '--state-dir', fx.stateDir, '--json']);
  assert.equal(statusCli.status, 0, statusCli.stderr);
  const statusJson = JSON.parse(statusCli.stdout);
  assert.equal(statusJson.locked, true);
  assert.equal(statusJson.lock.pid, holder.pid);

  holder.kill('SIGTERM');
  await new Promise((resolve) => holder.once('exit', resolve));

  const deadPid = spawnSync(process.execPath, ['-e', 'process.exit(0)']).pid;
  fs.mkdirSync(fx.stateDir, { recursive: true });
  fs.writeFileSync(
    path.join(fx.stateDir, 'queue.lock'),
    JSON.stringify({ pid: deadPid, hostname: os.hostname(), token: 'stale-token', command: 'crashed-drain', acquired_at: new Date().toISOString() }) + '\n',
  );

  const recoveredEnq = runCli(['enqueue', '--repo', fx.work, '--state-dir', fx.stateDir, '--branch', 'feat/lock', '--receipt', receiptPath, '--json']);
  assert.equal(recoveredEnq.status, 0, recoveredEnq.stderr);
  assert.equal(JSON.parse(recoveredEnq.stdout).action, 'enqueued');

  const drainCli = runCli(['drain', '--repo', fx.work, '--state-dir', fx.stateDir, '--gate-cmd', 'true', '--json']);
  assert.equal(drainCli.status, 0, drainCli.stderr);
  assert.equal(JSON.parse(drainCli.stdout).landed.length, 1);

  const humanStatus = runCli(['status', '--repo', fx.work, '--state-dir', fx.stateDir]);
  assert.equal(humanStatus.status, 0, humanStatus.stderr);
  assert.match(humanStatus.stdout, /1 landed/);
});

test('git hook environment overrides, merge commits, and just merge-queue positional args', (t) => {
  const fx = createRepoFixture(t);
  const sha = createBranchCommit(fx.work, 'feat/env', { 'docs/env.md': 'ok\n' }, 'env test');
  const receiptPath = writeReceipt(fx.receiptsDir, 'env', sha, fx.initialMainSha);

  const decoy = path.join(fx.base, 'decoy');
  fs.mkdirSync(decoy, { recursive: true });
  git(decoy, 'init', '-q');
  git(decoy, 'config', 'user.name', 'Decoy');
  git(decoy, 'config', 'user.email', 'decoy@alan.local');
  git(decoy, 'commit', '--allow-empty', '-qm', 'decoy init');

  const poisonedEnv = {
    ...CLEAN_ENV,
    GIT_DIR: path.join(decoy, '.git'),
    GIT_WORK_TREE: decoy,
    GIT_INDEX_FILE: path.join(decoy, '.git', 'index'),
    GIT_COMMON_DIR: path.join(decoy, '.git'),
    GIT_PREFIX: 'nested/',
  };

  const cls = runCli(['classify', '--repo', fx.work, '--base', 'origin/main', '--head', 'feat/env'], {
    env: poisonedEnv,
  });
  assert.equal(cls.status, 0, cls.stderr);
  assert.deepEqual(JSON.parse(cls.stdout).changed_files, ['docs/env.md']);

  const enq = runCli(
    ['enqueue', '--repo', fx.work, '--state-dir', fx.stateDir, '--branch', 'feat/env', '--receipt', receiptPath],
    { env: poisonedEnv },
  );
  assert.equal(enq.status, 0, enq.stderr);

  const drn = runCli(
    ['drain', '--repo', fx.work, '--state-dir', fx.stateDir, '--gate-cmd', 'true', '--json'],
    { env: poisonedEnv },
  );
  assert.equal(drn.status, 0, drn.stderr);
  assert.equal(JSON.parse(drn.stdout).landed.length, 1);

  // Merge commits rejected fail-closed at enqueue.
  const sideSha = createBranchCommit(fx.work, 'feat/side', { 'docs/side.md': 'side\n' }, 'side');
  git(fx.work, 'checkout', '-q', '-B', 'feat/with-merge', fx.initialMainSha);
  writeFileRel(fx.work, 'docs/base-side.md', 'base\n');
  git(fx.work, 'add', '.');
  git(fx.work, 'commit', '-qm', 'base commit');
  git(fx.work, 'merge', '--no-ff', '-qm', 'merge side', sideSha);
  const mergeSha = git(fx.work, 'rev-parse', 'HEAD');
  git(fx.work, 'checkout', '-q', 'main');
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/with-merge',
        receiptPath: writeReceipt(fx.receiptsDir, 'merge', mergeSha, fx.initialMainSha),
      }),
    /merge commit/,
  );

  // `just merge-queue` preserves multiword argument boundaries (e.g., --gate-cmd).
  const justCheck = spawnSync('just', ['--version'], { encoding: 'utf8' });
  if (justCheck.error || justCheck.status !== 0) return;

  const cleanSha = createBranchCommit(fx.work, 'feat/just-args', { 'docs/just.md': 'ok\n' }, 'ok');
  const cleanReceipt = writeReceipt(fx.receiptsDir, 'just', cleanSha, fx.initialMainSha);
  const repoRoot = path.dirname(path.dirname(SCRIPT_PATH));
  const enqJust = spawnSync(
    'just',
    ['merge-queue', 'enqueue', '--repo', fx.work, '--state-dir', fx.stateDir, '--branch', 'feat/just-args', '--receipt', cleanReceipt, '--json'],
    { cwd: repoRoot, env: CLEAN_ENV, encoding: 'utf8' },
  );
  assert.equal(enqJust.status, 0, enqJust.stdout + enqJust.stderr);
  assert.equal(JSON.parse(enqJust.stdout).action, 'enqueued');

  const markerFile = path.join(fx.base, 'just-multiword.txt');
  const drnJust = spawnSync(
    'just',
    ['merge-queue', 'drain', '--repo', fx.work, '--state-dir', fx.stateDir, '--gate-cmd', `printf '%s' 'multi word arg' > ${JSON.stringify(markerFile)}`, '--dry-run', '--json'],
    { cwd: repoRoot, env: CLEAN_ENV, encoding: 'utf8' },
  );
  assert.equal(drnJust.status, 0, drnJust.stdout + drnJust.stderr);
  assert.equal(JSON.parse(drnJust.stdout).landed.length, 1);
  assert.equal(fs.readFileSync(markerFile, 'utf8'), 'multi word arg');
});

test('GitHub App push auth: env loading, remote parsing, RS256 JWT, token minting, GIT_ASKPASS, and secret redaction', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-mq-ghapp-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const { privateKey, publicKey } = crypto.generateKeyPairSync('rsa', {
    modulusLength: 2048,
    privateKeyEncoding: { type: 'pkcs8', format: 'pem' },
    publicKeyEncoding: { type: 'spki', format: 'pem' },
  });
  const keyPath = path.join(dir, 'merge-queue.pem');
  fs.writeFileSync(keyPath, privateKey, { mode: 0o600 });

  // 1. parseDotEnv & loadMergeQueueAppConfig precedence + fail-closed partial config
  assert.deepEqual(
    parseDotEnv('# comment\nexport MERGE_QUEUE_APP_ID="12345"\nMERGE_QUEUE_APP_PRIVATE_KEY_PATH=\'~/key.pem\'\n'),
    { MERGE_QUEUE_APP_ID: '12345', MERGE_QUEUE_APP_PRIVATE_KEY_PATH: '~/key.pem' },
  );

  const envFile = path.join(dir, '.config', 'thinksmart', 'merge-queue.env');
  fs.mkdirSync(path.dirname(envFile), { recursive: true });
  fs.writeFileSync(
    envFile,
    `MERGE_QUEUE_APP_ID=12345\nMERGE_QUEUE_APP_PRIVATE_KEY_PATH=${JSON.stringify(keyPath)}\n`,
    'utf8',
  );
  const fromFile = loadMergeQueueAppConfig({ HOME: dir });
  assert.equal(fromFile.appId, '12345');
  assert.equal(fromFile.privateKeyPath, path.resolve(keyPath));
  assert.equal(fromFile.installationId, null);

  // Explicit process env overrides file values; MERGE_QUEUE_APP_AUTH=0 disables cleanly
  const fromEnvOverride = loadMergeQueueAppConfig({
    HOME: dir,
    MERGE_QUEUE_APP_ID: '67890',
    MERGE_QUEUE_APP_INSTALLATION_ID: '999',
  });
  assert.equal(fromEnvOverride.appId, '67890');
  assert.equal(fromEnvOverride.installationId, '999');
  assert.equal(loadMergeQueueAppConfig({ HOME: dir, MERGE_QUEUE_APP_AUTH: '0' }), null);
  assert.equal(loadMergeQueueAppConfig({ HOME: dir, MERGE_QUEUE_ENV_FILE: '' }), null);
  assert.equal(loadMergeQueueAppConfig({ HOME: dir, MERGE_QUEUE_APP_ENV_FILE: '' }), null);
  assert.equal(loadMergeQueueAppConfig({ HOME: dir, MERGE_QUEUE_APP_ENV_FILE: envFile }).appId, '12345');
  assert.equal(loadMergeQueueAppConfig({}, { envFile: null }), null);

  assert.throws(
    () => loadMergeQueueAppConfig({ MERGE_QUEUE_APP_ID: '12345' }, { envFile: null }),
    /incomplete GitHub App merge-queue config/,
  );
  assert.throws(
    () =>
      loadMergeQueueAppConfig(
        { MERGE_QUEUE_APP_ID: '12345', MERGE_QUEUE_APP_PRIVATE_KEY_PATH: path.join(dir, 'missing.pem') },
        { envFile: null },
      ),
    /does not exist/,
  );

  // 2. parseGitHubRemoteUrl accepts GitHub SSH/HTTPS (stripping userinfo) and rejects local/non-GitHub remotes
  assert.deepEqual(parseGitHubRemoteUrl('git@github.com:thinksmart-systems/alan.git'), {
    host: 'github.com',
    owner: 'thinksmart-systems',
    repo: 'alan',
    httpsUrl: 'https://github.com/thinksmart-systems/alan.git',
  });
  assert.deepEqual(parseGitHubRemoteUrl('ssh://git@github.com:22/thinksmart-systems/alan'), {
    host: 'github.com',
    owner: 'thinksmart-systems',
    repo: 'alan',
    httpsUrl: 'https://github.com/thinksmart-systems/alan.git',
  });
  assert.deepEqual(parseGitHubRemoteUrl('https://old-user@github.com/thinksmart-systems/alan.git'), {
    host: 'github.com',
    owner: 'thinksmart-systems',
    repo: 'alan',
    httpsUrl: 'https://github.com/thinksmart-systems/alan.git',
  });
  assert.equal(parseGitHubRemoteUrl('/tmp/local-bare-repo.git'), null);
  assert.equal(parseGitHubRemoteUrl('https://gitlab.com/thinksmart-systems/alan.git'), null);

  // 3. createGitHubAppJwt produces a valid RS256 JWT verifiable against the public key
  const nowSec = 1_800_000_000;
  const jwt = createGitHubAppJwt({ appId: '12345', privateKeyPem: privateKey, nowSeconds: nowSec });
  const [hB64, pB64, sB64] = jwt.split('.');
  assert.deepEqual(JSON.parse(Buffer.from(hB64, 'base64url').toString('utf8')), { alg: 'RS256', typ: 'JWT' });
  assert.deepEqual(JSON.parse(Buffer.from(pB64, 'base64url').toString('utf8')), {
    iat: nowSec - 60,
    exp: nowSec + 540,
    iss: '12345',
  });
  const verified = crypto
    .createVerify('RSA-SHA256')
    .update(`${hB64}.${pB64}`)
    .end()
    .verify(publicKey, Buffer.from(sB64, 'base64url'));
  assert.equal(verified, true);

  // 4. mintGitHubAppInstallationToken exchanges JWT via /repos/.../installation + /app/installations/.../access_tokens
  const calls = [];
  const secretToken = 'ghs_SuperSecretInstallToken_9876543210';
  const mockFetch = async (url, init) => {
    calls.push({ url, method: init.method, headers: init.headers, body: init.body ? JSON.parse(init.body) : null });
    assert.match(init.headers.Authorization, /^Bearer [A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/);
    if (url.endsWith('/repos/thinksmart-systems/alan/installation')) {
      return { ok: true, status: 200, text: async () => JSON.stringify({ id: 424242 }) };
    }
    if (url.endsWith('/app/installations/424242/access_tokens')) {
      return {
        ok: true,
        status: 201,
        text: async () => JSON.stringify({ token: secretToken, expires_at: '2026-12-31T10:00:00Z' }),
      };
    }
    return { ok: false, status: 404, text: async () => 'not found' };
  };

  const mintedContentsOnly = await mintGitHubAppInstallationToken({
    appId: '12345',
    privateKeyPem: privateKey,
    owner: 'thinksmart-systems',
    repo: 'alan',
    needsWorkflowsPermission: false,
    apiUrl: 'https://api.github.test',
    fetchImpl: mockFetch,
    nowSeconds: nowSec,
  });
  assert.equal(mintedContentsOnly.token, secretToken);
  assert.equal(mintedContentsOnly.installation_id, '424242');
  assert.equal(calls.length, 2);
  assert.deepEqual(calls[1].body, { repositories: ['alan'], permissions: { contents: 'write' } });

  const mintedWithWorkflows = await mintGitHubAppInstallationToken({
    appId: '12345',
    privateKeyPem: privateKey,
    owner: 'thinksmart-systems',
    repo: 'alan',
    installationId: '424242',
    needsWorkflowsPermission: true,
    apiUrl: 'https://api.github.test',
    fetchImpl: mockFetch,
    nowSeconds: nowSec,
  });
  assert.equal(mintedWithWorkflows.token, secretToken);
  assert.equal(calls.length, 3);
  assert.deepEqual(calls[2].body, {
    repositories: ['alan'],
    permissions: { contents: 'write', workflows: 'write' },
  });

  // Failed API error redacts any echoed JWT
  await assert.rejects(
    () =>
      mintGitHubAppInstallationToken({
        appId: '12345',
        privateKeyPem: privateKey,
        owner: 'thinksmart-systems',
        repo: 'alan',
        fetchImpl: async () => ({ ok: false, status: 401, text: async () => `bad jwt ${jwt}` }),
        nowSeconds: nowSec,
      }),
    (err) => !err.message.includes(jwt) && err.message.includes('[REDACTED]'),
  );

  // 5. withGitAskPass uses 0700/0600 temp files, replies x-access-token / token, and cleans up on return & throw
  let capturedDir = null;
  let capturedTokenFile = null;
  withGitAskPass(secretToken, ({ dir: askDir, askpassPath, tokenFilePath, env: askEnv }) => {
    capturedDir = askDir;
    capturedTokenFile = tokenFilePath;
    assert.equal(fs.statSync(askDir).mode & 0o777, 0o700);
    assert.equal(fs.statSync(tokenFilePath).mode & 0o777, 0o600);
    assert.equal(fs.statSync(askpassPath).mode & 0o777, 0o700);
    assert.equal(Object.values(askEnv).some((v) => String(v).includes(secretToken)), false);

    const userPrompt = spawnSync(askpassPath, ["Username for 'https://github.com': "], {
      env: { ...CLEAN_ENV, ...askEnv },
      encoding: 'utf8',
    });
    assert.equal(userPrompt.status, 0, userPrompt.stderr);
    assert.equal(userPrompt.stdout.trim(), 'x-access-token');

    const passPrompt = spawnSync(askpassPath, ["Password for 'https://x-access-token@github.com': "], {
      env: { ...CLEAN_ENV, ...askEnv },
      encoding: 'utf8',
    });
    assert.equal(passPrompt.status, 0, passPrompt.stderr);
    assert.equal(passPrompt.stdout.trim(), secretToken);

    const unknownPrompt = spawnSync(askpassPath, ['Passphrase for key:'], {
      env: { ...CLEAN_ENV, ...askEnv },
      encoding: 'utf8',
    });
    assert.notEqual(unknownPrompt.status, 0);
  });
  assert.equal(fs.existsSync(capturedDir), false);
  assert.equal(fs.existsSync(capturedTokenFile), false);

  let thrownDir = null;
  assert.throws(() => {
    withGitAskPass(secretToken, ({ dir: askDir }) => {
      thrownDir = askDir;
      throw new Error('simulated push failure');
    });
  }, /simulated push failure/);
  assert.equal(fs.existsSync(thrownDir), false);

  // 6. redactSecrets scrubs both raw and URL-encoded tokens; pushLinearFastForwardWithAuth skips App auth on local bare repo
  const specialToken = 'ghs_abc/def+ghi=123';
  const redacted = redactSecrets(
    `push failed with ${specialToken} and ${encodeURIComponent(specialToken)}`,
    [specialToken],
  );
  assert.equal(redacted, 'push failed with [REDACTED] and [REDACTED]');

  const fx = createRepoFixture(t);
  const shaLocal = createBranchCommit(fx.work, 'feat/local-auth-skip', { 'docs/local.md': 'ok\n' }, 'local commit');
  let mintCalled = false;
  const localPush = pushLinearFastForwardWithAuth({
    worktreeDir: fx.work,
    remote: 'origin',
    mainBranch: 'main',
    baseSha: fx.initialMainSha,
    candidateSha: shaLocal,
    env: { ...CLEAN_ENV, HOME: dir },
    mintTokenSync: () => {
      mintCalled = true;
      return { token: secretToken };
    },
  });
  assert.equal(localPush.ok, true);
  assert.equal(localPush.authMode, 'default');
  assert.equal(mintCalled, false);

  // 7. Real subprocess mintGitHubAppInstallationTokenSync against an out-of-process local HTTP GitHub API mock
  const reqLogPath = path.join(dir, 'gh-api-requests.jsonl');
  const mockApiScript = `
    import fs from 'node:fs';
    import http from 'node:http';
    const logPath = ${JSON.stringify(reqLogPath)};
    const secretToken = ${JSON.stringify(secretToken)};
    const server = http.createServer((req, res) => {
      let body = '';
      req.setEncoding('utf8');
      req.on('data', (chunk) => { body += chunk; });
      req.on('end', () => {
        fs.appendFileSync(logPath, JSON.stringify({
          method: req.method,
          url: req.url,
          auth: req.headers.authorization,
          body: body ? JSON.parse(body) : null,
        }) + '\\n');
        if (req.method === 'GET' && req.url === '/repos/thinksmart-systems/alan/installation') {
          res.writeHead(200, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ id: 777001 }));
          return;
        }
        if (req.method === 'POST' && req.url === '/app/installations/777001/access_tokens') {
          res.writeHead(201, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ token: secretToken, expires_at: '2026-12-31T11:00:00Z' }));
          return;
        }
        res.writeHead(404);
        res.end('not found');
      });
    });
    server.listen(0, '127.0.0.1', () => {
      process.stdout.write(String(server.address().port) + '\\n');
    });
    process.on('SIGTERM', () => server.close(() => process.exit(0)));
  `;
  const apiChild = spawn(process.execPath, ['--input-type=module', '-e', mockApiScript], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  t.after(() => {
    if (!apiChild.killed) apiChild.kill('SIGTERM');
  });
  const port = await new Promise((resolve, reject) => {
    let out = '';
    apiChild.stdout.setEncoding('utf8').on('data', (chunk) => {
      out += chunk;
      const line = out.split('\n')[0].trim();
      if (out.includes('\n') && /^\d+$/.test(line)) resolve(Number(line));
    });
    apiChild.once('exit', (code) => reject(new Error(`mock GitHub API exited early: ${code}`)));
  });

  const syncedToken = mintGitHubAppInstallationTokenSync({
    appId: '12345',
    privateKeyPath: keyPath,
    owner: 'thinksmart-systems',
    repo: 'alan',
    needsWorkflowsPermission: true,
    apiUrl: `http://127.0.0.1:${port}`,
  });
  apiChild.kill('SIGTERM');
  await new Promise((resolve) => apiChild.once('exit', resolve));

  const serverRequests = fs
    .readFileSync(reqLogPath, 'utf8')
    .trim()
    .split('\n')
    .map((l) => JSON.parse(l));
  assert.equal(syncedToken.token, secretToken);
  assert.equal(syncedToken.installation_id, '777001');
  assert.equal(serverRequests.length, 2);
  assert.deepEqual(serverRequests[1].body, {
    repositories: ['alan'],
    permissions: { contents: 'write', workflows: 'write' },
  });

  // 8. GitHub SSH remote triggers App auth, detects `.github/workflows/` diff, never mutates `.git/config`, and redacts token on push error
  const shaWf = createBranchCommit(
    fx.work,
    'feat/wf-touch',
    { '.github/workflows/ci.yml': 'name: CI\n' },
    'touch workflow',
  );
  git(fx.work, 'remote', 'add', 'gh-origin', 'git@github.com:thinksmart-systems/alan.git');
  const seenMintParams = [];
  const fakePush = pushLinearFastForwardWithAuth({
    worktreeDir: fx.work,
    remote: 'gh-origin',
    mainBranch: 'main',
    baseSha: fx.initialMainSha,
    candidateSha: shaWf,
    env: {
      ...CLEAN_ENV,
      HOME: dir,
      // Point HTTPS proxy to a closed loopback port (and clear NO_PROXY/ALL_PROXY) so git fails
      // immediately offline without external network access.
      HTTPS_PROXY: 'http://127.0.0.1:1',
      https_proxy: 'http://127.0.0.1:1',
      ALL_PROXY: '',
      all_proxy: '',
      NO_PROXY: '',
      no_proxy: '',
    },
    mintTokenSync: (params) => {
      seenMintParams.push(params);
      return { token: secretToken };
    },
  });
  assert.equal(fakePush.authMode, 'github-app');
  assert.equal(fakePush.ok, false);
  assert.equal(fakePush.stderr.includes(secretToken), false);
  assert.equal(seenMintParams.length, 1);
  assert.equal(seenMintParams[0].owner, 'thinksmart-systems');
  assert.equal(seenMintParams[0].repo, 'alan');
  assert.equal(seenMintParams[0].needsWorkflowsPermission, true);
  // `.git/config` must still hold the untouched SSH URL with zero tokens.
  const gitConfigText = fs.readFileSync(path.join(fx.work, '.git', 'config'), 'utf8');
  assert.match(gitConfigText, /git@github\.com:thinksmart-systems\/alan\.git/);
  assert.equal(gitConfigText.includes(secretToken), false);
});

test('GitHub App macOS Keychain auth: config precedence, base64/raw PEM decode, stub security lookup, fail-closed guards, and secret redaction', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-mq-keychain-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const { privateKey: rsaPem, publicKey: rsaPub } = crypto.generateKeyPairSync('rsa', {
    modulusLength: 2048,
    privateKeyEncoding: { type: 'pkcs8', format: 'pem' },
    publicKeyEncoding: { type: 'spki', format: 'pem' },
  });
  const { privateKey: ecPem } = crypto.generateKeyPairSync('ec', {
    namedCurve: 'prime256v1',
    privateKeyEncoding: { type: 'pkcs8', format: 'pem' },
    publicKeyEncoding: { type: 'spki', format: 'pem' },
  });
  const rsaBase64 = Buffer.from(rsaPem, 'utf8').toString('base64');
  const keyFile = path.join(dir, 'explicit.pem');
  fs.writeFileSync(keyFile, rsaPem, { mode: 0o600 });

  // 1. Config loading: Keychain service + default account=appId, explicit account, file > keychain precedence, non-darwin fail-closed
  const envFile = path.join(dir, '.config', 'thinksmart', 'merge-queue.env');
  fs.mkdirSync(path.dirname(envFile), { recursive: true });
  fs.writeFileSync(
    envFile,
    'MERGE_QUEUE_APP_ID=6476349\nMERGE_QUEUE_APP_KEYCHAIN_SERVICE=thinksmart-merge-queue-app\n',
    'utf8',
  );
  const kcDefaultAcct = loadMergeQueueAppConfig({ HOME: dir }, { platform: 'darwin' });
  assert.equal(kcDefaultAcct.keySource, 'keychain');
  assert.equal(kcDefaultAcct.privateKeyPath, null);
  assert.equal(kcDefaultAcct.keychainService, 'thinksmart-merge-queue-app');
  assert.equal(kcDefaultAcct.keychainAccount, '6476349');

  const kcCustomAcct = loadMergeQueueAppConfig(
    { HOME: dir, MERGE_QUEUE_APP_KEYCHAIN_ACCOUNT: 'custom-acct' },
    { platform: 'darwin' },
  );
  assert.equal(kcCustomAcct.keychainAccount, 'custom-acct');

  // Explicit MERGE_QUEUE_APP_PRIVATE_KEY_PATH takes precedence over MERGE_QUEUE_APP_KEYCHAIN_SERVICE
  const fileOverridesKc = loadMergeQueueAppConfig(
    { HOME: dir, MERGE_QUEUE_APP_PRIVATE_KEY_PATH: keyFile },
    { platform: 'linux' },
  );
  assert.equal(fileOverridesKc.keySource, 'file');
  assert.equal(fileOverridesKc.privateKeyPath, path.resolve(keyFile));
  assert.equal(fileOverridesKc.keychainService, null);

  // Non-macOS platform fails closed when only MERGE_QUEUE_APP_KEYCHAIN_SERVICE is configured
  assert.throws(
    () => loadMergeQueueAppConfig({ HOME: dir }, { platform: 'linux' }),
    /only supported on macOS/,
  );

  // Partial config (keychain service without APP_ID, or flag-like service name) fails closed
  assert.throws(
    () => loadMergeQueueAppConfig({ MERGE_QUEUE_APP_KEYCHAIN_SERVICE: 'svc' }, { envFile: null, platform: 'darwin' }),
    /MERGE_QUEUE_APP_ID must be set/,
  );
  assert.throws(
    () =>
      loadMergeQueueAppConfig(
        { MERGE_QUEUE_APP_ID: '6476349', MERGE_QUEUE_APP_KEYCHAIN_SERVICE: '-evil' },
        { envFile: null, platform: 'darwin' },
      ),
    /invalid MERGE_QUEUE_APP_KEYCHAIN_SERVICE/,
  );

  // 2. decodeGitHubAppPrivateKeyPem accepts single-line base64 PEM and raw PEM, rejects non-RSA/garbage without echoing secrets
  assert.equal(decodeGitHubAppPrivateKeyPem(rsaBase64).trim(), rsaPem.trim());
  assert.equal(decodeGitHubAppPrivateKeyPem(rsaPem).trim(), rsaPem.trim());
  assert.throws(() => decodeGitHubAppPrivateKeyPem(ecPem), /expected RSA private key/);
  const fakeGarbage = 'SUPER_SECRET_INVALID_BLOB_XYZ123';
  assert.throws(
    () => decodeGitHubAppPrivateKeyPem(fakeGarbage),
    (err) => !err.message.includes(fakeGarbage),
  );
  const fakeBase64NonPem = Buffer.from('SECRET_NON_PEM_PAYLOAD_999', 'utf8').toString('base64');
  assert.throws(
    () => decodeGitHubAppPrivateKeyPem(fakeBase64NonPem),
    (err) => !err.message.includes(fakeBase64NonPem) && !err.message.includes('SECRET_NON_PEM_PAYLOAD_999'),
  );

  // 3. Stub `security` binary on PATH exercises readGitHubAppPrivateKeyFromKeychain + subprocess minting without touching host Keychain
  const stubBinDir = path.join(dir, 'bin');
  fs.mkdirSync(stubBinDir, { recursive: true });
  const stubSecurityPath = path.join(stubBinDir, 'security');
  const stubPayloadFile = path.join(dir, 'stub-kc-secret.txt');
  fs.writeFileSync(stubPayloadFile, `${rsaBase64}\n`, { mode: 0o600 });
  fs.writeFileSync(
    stubSecurityPath,
    [
      '#!/bin/sh',
      'if [ "$1" = "find-generic-password" ] && [ "$2" = "-s" ] && [ "$3" = "thinksmart-merge-queue-app" ] && [ "$4" = "-a" ] && [ "$5" = "6476349" ] && [ "$6" = "-w" ]; then',
      '  if [ "${STUB_KC_FAIL:-0}" = "1" ]; then',
      '    echo "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain." >&2',
      '    exit 44',
      '  fi',
      '  cat "$STUB_KC_PAYLOAD_FILE"',
      '  exit 0',
      'fi',
      'echo "unexpected security args: $*" >&2',
      'exit 2',
      '',
    ].join('\n'),
    { mode: 0o755 },
  );

  const stubEnv = {
    ...CLEAN_ENV,
    PATH: `${stubBinDir}:${CLEAN_ENV.PATH ?? '/usr/bin:/bin'}`,
    STUB_KC_PAYLOAD_FILE: stubPayloadFile,
  };

  // Base64 Keychain item decodes to valid RSA PEM and signs verifiable JWT
  const loadedPem = readGitHubAppPrivateKeyFromKeychain({
    service: 'thinksmart-merge-queue-app',
    account: '6476349',
    platform: 'darwin',
    env: stubEnv,
  });
  const jwt = createGitHubAppJwt({ appId: '6476349', privateKeyPem: loadedPem, nowSeconds: 1_800_000_000 });
  const [hB64, pB64, sB64] = jwt.split('.');
  assert.equal(
    crypto.createVerify('RSA-SHA256').update(`${hB64}.${pB64}`).end().verify(rsaPub, Buffer.from(sB64, 'base64url')),
    true,
  );

  // Missing Keychain item fails closed; non-darwin fails closed; corrupted Keychain payload fails closed without leaking secret
  assert.throws(
    () =>
      readGitHubAppPrivateKeyFromKeychain({
        service: 'thinksmart-merge-queue-app',
        account: '6476349',
        platform: 'darwin',
        env: { ...stubEnv, STUB_KC_FAIL: '1' },
      }),
    /Keychain item not found or inaccessible/,
  );
  assert.throws(
    () =>
      readGitHubAppPrivateKeyFromKeychain({
        service: 'thinksmart-merge-queue-app',
        account: '6476349',
        platform: 'linux',
        env: stubEnv,
      }),
    /unsupported on platform linux/,
  );

  const corruptFile = path.join(dir, 'corrupt-kc.txt');
  const corruptSecret = 'LEAK_CHECK_SECRET_BLOB_424242';
  fs.writeFileSync(corruptFile, `${corruptSecret}\n`, { mode: 0o600 });
  assert.throws(
    () =>
      readGitHubAppPrivateKeyFromKeychain({
        service: 'thinksmart-merge-queue-app',
        account: '6476349',
        platform: 'darwin',
        env: { ...stubEnv, STUB_KC_PAYLOAD_FILE: corruptFile },
      }),
    (err) => err.message.includes('invalid private key stored in macOS Keychain') && !err.message.includes(corruptSecret),
  );

  // resolveGitHubAppPrivateKeyPem handles both file and keychain, and fails closed when neither provided
  assert.equal(
    resolveGitHubAppPrivateKeyPem({ keychainService: 'thinksmart-merge-queue-app', keychainAccount: '6476349', platform: 'darwin', env: stubEnv }).trim(),
    rsaPem.trim(),
  );
  assert.throws(() => resolveGitHubAppPrivateKeyPem({}), /missing GitHub App private key source/);

  // 4. End-to-end subprocess mintGitHubAppInstallationTokenSync with remoteUrl + Keychain stub on PATH
  const secretToken = 'ghs_KeychainMintedToken_123456';
  const mockApiScript = `
    import http from 'node:http';
    const token = ${JSON.stringify(secretToken)};
    const server = http.createServer((req, res) => {
      if (req.method === 'GET' && req.url === '/repos/thinksmart-systems/alan/installation') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ id: 888999 }));
        return;
      }
      if (req.method === 'POST' && req.url === '/app/installations/888999/access_tokens') {
        res.writeHead(201, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ token, expires_at: '2026-12-31T12:00:00Z' }));
        return;
      }
      res.writeHead(404);
      res.end('not found');
    });
    server.listen(0, '127.0.0.1', () => process.stdout.write(String(server.address().port) + '\\n'));
    process.on('SIGTERM', () => server.close(() => process.exit(0)));
  `;
  const apiChild = spawn(process.execPath, ['--input-type=module', '-e', mockApiScript], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  t.after(() => {
    if (!apiChild.killed) apiChild.kill('SIGTERM');
  });
  const port = await new Promise((resolve, reject) => {
    let out = '';
    apiChild.stdout.setEncoding('utf8').on('data', (chunk) => {
      out += chunk;
      const line = out.split('\n')[0].trim();
      if (out.includes('\n') && /^\d+$/.test(line)) resolve(Number(line));
    });
    apiChild.once('exit', (code) => reject(new Error(`mock API exited early: ${code}`)));
  });

  const kcMinted = mintGitHubAppInstallationTokenSync(
    {
      ...kcDefaultAcct,
      platform: 'darwin',
      remoteUrl: 'https://github.com/thinksmart-systems/alan.git',
      apiUrl: `http://127.0.0.1:${port}`,
    },
    { env: stubEnv },
  );
  apiChild.kill('SIGTERM');
  await new Promise((resolve) => apiChild.once('exit', resolve));
  assert.equal(kcMinted.token, secretToken);
  assert.equal(kcMinted.installation_id, '888999');
});
