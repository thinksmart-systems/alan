import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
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
import { runBlindReview } from './blind-review.mjs';

const SCRIPT_PATH = fileURLToPath(new URL('./merge-queue.mjs', import.meta.url));
const CLEAN_ENV = {
  ...Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_'))),
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_CONFIG_GLOBAL: '/dev/null',
};
process.env.GIT_CONFIG_NOSYSTEM = '1';
process.env.GIT_CONFIG_GLOBAL = '/dev/null';

function git(cwd, ...args) {
  return execFileSync(
    'git',
    ['-C', cwd, '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false', ...args],
    { env: CLEAN_ENV, encoding: 'utf8' },
  ).trim();
}

function runCli(args, { cwd = process.cwd(), env = CLEAN_ENV } = {}) {
  return spawnSync(process.execPath, [SCRIPT_PATH, ...args], {
    cwd,
    env,
    encoding: 'utf8',
    maxBuffer: 16 * 1024 ** 2,
  });
}

function writeFileRel(root, relPath, content) {
  const full = path.join(root, relPath);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content, 'utf8');
  return full;
}

function createRepoFixture(t) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-mq-test-'));
  t.after(() => fs.rmSync(base, { recursive: true, force: true }));

  const bare = path.join(base, 'origin.git');
  const work = path.join(base, 'checkout');
  const stateDir = path.join(base, 'state');
  const receiptsDir = path.join(base, 'receipts');
  fs.mkdirSync(bare, { recursive: true });
  fs.mkdirSync(work, { recursive: true });
  fs.mkdirSync(receiptsDir, { recursive: true });

  git(bare, 'init', '--bare', '-q', '--initial-branch=main');
  git(work, 'init', '-q', '--initial-branch=main');
  git(work, 'config', 'user.name', 'Test Author');
  git(work, 'config', 'user.email', 'author@alan.local');
  git(work, 'remote', 'add', 'origin', bare);

  writeFileRel(work, 'README.md', '# Alan Test Repo\n');
  writeFileRel(work, 'shared.txt', 'line 1\nline 2\nline 3\n');
  git(work, 'add', '.');
  git(work, 'commit', '-qm', 'initial commit');
  git(work, 'push', '-q', '-u', 'origin', 'main');

  const initialMainSha = git(work, 'rev-parse', 'HEAD');
  return { base, bare, work, stateDir, receiptsDir, initialMainSha };
}

function createBranchCommit(work, branchName, files, message, baseRef = 'origin/main') {
  git(work, 'checkout', '-q', '-B', branchName, baseRef);
  for (const [rel, content] of Object.entries(files)) {
    writeFileRel(work, rel, content);
  }
  git(work, 'add', '.');
  git(work, 'commit', '-qm', message);
  const sha = git(work, 'rev-parse', 'HEAD');
  git(work, 'checkout', '-q', 'main');
  return sha;
}

function writeReceipt(receiptsDir, name, headSha, baseSha, overrides = {}) {
  const receipt = {
    schema_version: 1,
    head_sha: headSha,
    base_sha: baseSha,
    builder_model: 'gemini-3.1-pro',
    builder_family: 'gemini',
    reviewer_model: 'gpt-5.4',
    reviewer_family: 'openai',
    reviewer_flagship: true,
    rounds: 1,
    max_rounds: 2,
    decision: 'approve',
    findings: [],
    created_at: new Date().toISOString(),
    ...overrides,
  };
  const filePath = path.join(receiptsDir, `${name}.json`);
  fs.writeFileSync(filePath, JSON.stringify(receipt, null, 2) + '\n', 'utf8');
  return filePath;
}

function installPushRecorderHook(bare, logFile) {
  const hookPath = path.join(bare, 'hooks', 'pre-receive');
  fs.writeFileSync(
    hookPath,
    `#!/bin/sh\nwhile read oldrev newrev refname; do\n  printf '%s %s %s\\n' "$oldrev" "$newrev" "$refname" >> ${JSON.stringify(logFile)}\ndone\n`,
    { mode: 0o755 },
  );
}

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

  // Verify three-dot merge-base isolation: main touching crates/kernel does NOT taint a docs branch.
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

  // Verify rename out of crates/kernel still classifies as core via --no-renames.
  git(fx.work, 'checkout', '-q', '-B', 'feat/move-out', 'origin/main');
  fs.mkdirSync(path.join(fx.work, 'docs'), { recursive: true });
  git(fx.work, 'mv', 'crates/kernel/src/lib.rs', 'docs/moved.rs');
  git(fx.work, 'commit', '-qm', 'move kernel file');
  const moveRes = classifyRange(fx.work, 'origin/main', 'feat/move-out');
  assert.equal(moveRes.is_core, true);
  assert.equal(moveRes.batch_limit, 1);
  assert.deepEqual(moveRes.core_paths, ['crates/kernel/src/lib.rs']);
});

test('admission rejects missing, forged, SHA-mismatched, and same-family receipts fail-closed', (t) => {
  const fx = createRepoFixture(t);
  const shaA = createBranchCommit(fx.work, 'feat/a', { 'docs/a.md': 'A\n' }, 'feat A');
  const shaB = createBranchCommit(fx.work, 'feat/b', { 'docs/b.md': 'B\n' }, 'feat B');

  // 1. Missing receipt file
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

  // 2. SHA-mismatched receipt (receipt for shaB presented for feat/a)
  const mismatchReceipt = writeReceipt(fx.receiptsDir, 'mismatch', shaB, fx.initialMainSha);
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/a',
        receiptPath: mismatchReceipt,
      }),
    /head_sha mismatch/,
  );

  // 3. Same-family review rejected (openai builder + openai reviewer)
  const sameFamilyReceipt = writeReceipt(fx.receiptsDir, 'same-family', shaA, fx.initialMainSha, {
    builder_model: 'gpt-5.3-codex',
    builder_family: 'openai',
    reviewer_model: 'gpt-5.4',
    reviewer_family: 'openai',
  });
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/a',
        receiptPath: sameFamilyReceipt,
      }),
    /same-family review forbidden/,
  );

  // 4. Forged non-flagship reviewer claiming reviewer_flagship: true
  const forgedFlagshipReceipt = writeReceipt(fx.receiptsDir, 'forged', shaA, fx.initialMainSha, {
    reviewer_model: 'gpt-5-mini',
    reviewer_family: 'openai',
    reviewer_flagship: true,
  });
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/a',
        receiptPath: forgedFlagshipReceipt,
      }),
    /flagship reviewer allowlist/,
  );

  // 5. Rejected decision, >2 rounds, or unresolved blocker
  const rejectedReceipt = writeReceipt(fx.receiptsDir, 'rejected', shaA, fx.initialMainSha, {
    decision: 'reject',
  });
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/a',
        receiptPath: rejectedReceipt,
      }),
    /decision must be "approve"/,
  );

  const overRoundsReceipt = writeReceipt(fx.receiptsDir, 'rounds3', shaA, fx.initialMainSha, {
    rounds: 3,
  });
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/a',
        receiptPath: overRoundsReceipt,
      }),
    /rounds must be an integer between 1 and 2/,
  );

  const blockerReceipt = writeReceipt(fx.receiptsDir, 'blocker', shaA, fx.initialMainSha, {
    findings: [{ id: 'F1', severity: 'blocker', blocking: true, description: 'real bug' }],
  });
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/a',
        receiptPath: blockerReceipt,
      }),
    /unresolved blocker/,
  );

  // 6. Real receipt generated end-to-end by blind-review.mjs is accepted & deduplicated
  const liveReceiptPath = path.join(fx.receiptsDir, 'live-blind-review.json');
  const stubRunnerPath = path.join(fx.base, 'stub-blind-reviewer.mjs');
  fs.writeFileSync(
    stubRunnerPath,
    'process.stdout.write(JSON.stringify({ decision: "approve", summary: "ok", findings: [] }));\n',
    { encoding: 'utf8', mode: 0o755 },
  );
  const reviewRes = runBlindReview({
    repo: fx.work,
    base: fx.initialMainSha,
    head: 'feat/a',
    builderModel: 'gemini-3.1-pro',
    reviewerModel: 'gpt-5.4',
    runner: `${JSON.stringify(process.execPath)} ${JSON.stringify(stubRunnerPath)}`,
    receiptOut: liveReceiptPath,
  });
  assert.equal(reviewRes.ok, true);
  assert.equal(reviewRes.receipt.isolation?.mode, 'ro');

  const first = enqueueItem({
    repo: fx.work,
    stateDir: fx.stateDir,
    branch: 'feat/a',
    sha: shaA,
    receiptPath: liveReceiptPath,
  });
  assert.equal(first.action, 'enqueued');
  assert.equal(first.item.sha, shaA);

  // Deduplicates already-queued SHA
  const dupQueued = enqueueItem({
    repo: fx.work,
    stateDir: fx.stateDir,
    branch: 'feat/a',
    receiptPath: liveReceiptPath,
  });
  assert.equal(dupQueued.action, 'duplicate');
  assert.equal(dupQueued.reason, 'already_queued');
  assert.equal(getQueueStatus({ repo: fx.work, stateDir: fx.stateDir }).counts.queued, 1);

  // Drain lands it; subsequent enqueue deduplicates already-landed SHA
  const drainRes = drainQueue({
    repo: fx.work,
    stateDir: fx.stateDir,
    gateCmd: 'true',
  });
  assert.equal(drainRes.landed.length, 1);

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

  // Leave user's checkout on a separate dirty branch to prove drain never mutates it.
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
    res = drainQueue({
      repo: fx.work,
      stateDir: fx.stateDir,
      gateCmd,
    });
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
  assert.equal(res.remaining_queued, 0);

  // Verify linear history on bare origin/main with zero merge commits.
  const bareHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  const merges = git(fx.bare, 'rev-list', '--merges', `${fx.initialMainSha}..${bareHead}`);
  assert.equal(merges, '');
  const count = Number(git(fx.bare, 'rev-list', '--count', `${fx.initialMainSha}..${bareHead}`));
  assert.equal(count, 3);
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/one.md`), '1');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/two.md`), '2');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/three.md`), '3');

  // Verify gate env contract.
  const invocations = fs
    .readFileSync(gateLog, 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line));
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

  // Verify user checkout untouched and temporary worktree cleaned up.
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
    const r = writeReceipt(fx.receiptsDir, name, sha, fx.initialMainSha);
    enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch, receiptPath: r });
  }

  const gateLog = path.join(fx.base, 'core-gate.jsonl');
  const gateCmd = `node -e 'const fs=require("node:fs"); fs.appendFileSync(${JSON.stringify(gateLog)}, JSON.stringify({ batchSize: process.env.ALAN_MQ_BATCH_SIZE, isCore: process.env.ALAN_MQ_IS_CORE }) + "\\n");'`;

  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });
  assert.equal(res.batches.length, 2);
  assert.equal(res.batches[0].batch_size, 1);
  assert.equal(res.batches[0].is_core, true);
  assert.equal(res.batches[0].gate_runs, 1);
  assert.equal(res.batches[1].batch_size, 2);
  assert.equal(res.batches[1].is_core, false);
  assert.equal(res.batches[1].gate_runs, 1);
  assert.equal(res.gate_runs, 2);
  assert.equal(res.landed.length, 3);

  const runs = fs
    .readFileSync(gateLog, 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line));
  assert.deepEqual(runs, [
    { batchSize: '1', isCore: '1' },
    { batchSize: '2', isCore: '0' },
  ]);

  // Also test FIFO isolation when core sits between two non-core items: [nc3, core2, nc4] -> 3 batches.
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
    const r = writeReceipt(fx.receiptsDir, name, sha, mainAfter);
    enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch, receiptPath: r });
  }
  const res2 = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'true' });
  assert.equal(res2.batches.length, 3);
  assert.deepEqual(
    res2.batches.map((b) => [b.batch_size, b.is_core]),
    [
      [1, false],
      [1, true],
      [1, false],
    ],
  );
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
    const r = writeReceipt(fx.receiptsDir, name, sha, fx.initialMainSha);
    enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch, receiptPath: r });
  }

  const gateCmd = `if [ -f POISON.marker ]; then echo "FAIL: poison invariant violated" >&2; exit 1; fi`;
  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });

  assert.equal(res.landed.length, 2);
  assert.deepEqual(
    res.landed.map((i) => i.branch),
    ['feat/clean-a', 'feat/clean-c'],
  );
  assert.equal(res.bounced.length, 1);
  assert.equal(res.bounced[0].branch, 'feat/bad-b');
  assert.equal(res.bounced[0].bounce_reason, 'gate_failed');
  assert.match(res.bounced[0].failure_summary, /poison invariant violated/);
  // O(log N) bisect for [A, B_bad, C]: [A,B,C] fail -> [A] pass -> [B] fail -> [C] pass = 4 runs.
  assert.equal(res.gate_runs, 4);

  // Verify origin/main contains A and C linearly and NEVER received POISON.marker on any push!
  const bareHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx.bare, 'rev-list', '--merges', `${fx.initialMainSha}..${bareHead}`), '');
  assert.equal(git(fx.bare, 'rev-list', '--count', `${fx.initialMainSha}..${bareHead}`), '2');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/a.md`), 'clean A');
  assert.equal(git(fx.bare, 'show', `${bareHead}:docs/c.md`), 'clean C');

  const pushedRevs = fs
    .readFileSync(pushLog, 'utf8')
    .trim()
    .split('\n')
    .map((line) => line.split(' ')[1]);
  assert.equal(pushedRevs.length, 2);
  for (const rev of pushedRevs) {
    const filesInRev = git(fx.bare, 'ls-tree', '-r', '--name-only', rev).split('\n');
    assert.equal(filesInRev.includes('POISON.marker'), false, `pushed rev ${rev} leaked faulty file!`);
  }

  // Also test faulty commit in position 0 of a 3-commit batch: [Bad1, Clean2, Clean3] -> 3 gate runs!
  git(fx.work, 'fetch', '-q', 'origin', 'main');
  const midMain = git(fx.bare, 'rev-parse', 'refs/heads/main');
  const shaBad1 = createBranchCommit(
    fx.work,
    'feat/bad-first',
    { 'POISON.marker': 'first boom\n' },
    'faulty first',
  );
  const shaD = createBranchCommit(fx.work, 'feat/clean-d', { 'docs/d.md': 'clean D\n' }, 'clean D');
  const shaE = createBranchCommit(fx.work, 'feat/clean-e', { 'docs/e.md': 'clean E\n' }, 'clean E');
  for (const [name, branch, sha] of [
    ['bad1', 'feat/bad-first', shaBad1],
    ['d', 'feat/clean-d', shaD],
    ['e', 'feat/clean-e', shaE],
  ]) {
    const r = writeReceipt(fx.receiptsDir, name, sha, midMain);
    enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch, receiptPath: r });
  }
  const res2 = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });
  assert.equal(res2.gate_runs, 3); // [Bad1,D,E] fail -> [Bad1] fail -> [D,E] pass together!
  assert.deepEqual(
    res2.landed.map((i) => i.branch),
    ['feat/clean-d', 'feat/clean-e'],
  );
  assert.deepEqual(
    res2.bounced.map((i) => i.branch),
    ['feat/bad-first'],
  );
});

test('merge conflict bounces only conflicting item and lands clean items (and avoids false conflict bounces)', (t) => {
  const fx = createRepoFixture(t);

  // Create a conflicting branch based on initialMainSha BEFORE advancing origin/main.
  const shaConflict = createBranchCommit(
    fx.work,
    'feat/conflict',
    { 'shared.txt': 'CONFLICTING VERSION\nline 2\nline 3\n' },
    'conflicting edit',
  );
  const shaClean1 = createBranchCommit(fx.work, 'feat/c1', { 'docs/c1.md': 'c1\n' }, 'clean 1');
  const shaClean2 = createBranchCommit(fx.work, 'feat/c2', { 'docs/c2.md': 'c2\n' }, 'clean 2');

  // Advance origin/main on shared.txt so feat/conflict genuinely conflicts with main.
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
    const r = writeReceipt(fx.receiptsDir, name, sha, fx.initialMainSha);
    enqueueItem({
      repo: fx.work,
      stateDir: fx.stateDir,
      branch,
      receiptPath: r,
      baseRef: fx.initialMainSha,
    });
  }

  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd: 'true' });
  assert.deepEqual(
    res.landed.map((i) => i.branch),
    ['feat/c1', 'feat/c2'],
  );
  assert.equal(res.bounced.length, 1);
  assert.equal(res.bounced[0].branch, 'feat/conflict');
  assert.equal(res.bounced[0].bounce_reason, 'merge_conflict');
  assert.match(res.bounced[0].failure_summary, /shared\.txt/);

  // Subtle case: earlier item modifies shared.txt AND fails gate; later item modifies shared.txt cleanly.
  // Because later item is deferred rather than immediately bounced, once earlier item fails gate,
  // later item applies cleanly onto origin/main and lands!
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
    const r = writeReceipt(fx.receiptsDir, name, sha, currentMain);
    enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch, receiptPath: r });
  }
  const res2 = drainQueue({
    repo: fx.work,
    stateDir: fx.stateDir,
    gateCmd: 'test ! -f POISON.marker',
  });
  assert.deepEqual(
    res2.bounced.map((i) => [i.branch, i.bounce_reason]),
    [['feat/faulty-shared', 'gate_failed']],
  );
  assert.deepEqual(
    res2.landed.map((i) => i.branch),
    ['feat/clean-shared'],
  );
  const finalHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  assert.equal(git(fx.bare, 'show', `${finalHead}:shared.txt`).split('\n')[0], 'CLEAN SHARED');
});

test('refresh-dev-cmd runs after real landing and NOT on failure or dry-run', (t) => {
  const fx = createRepoFixture(t);
  const refreshLog = path.join(fx.base, 'refresh.jsonl');
  const refreshCmd = `node -e 'const fs=require("node:fs"); const {execFileSync}=require("node:child_process"); fs.appendFileSync(${JSON.stringify(refreshLog)}, JSON.stringify({ envSha: process.env.ALAN_MQ_LANDED_SHA, headSha: execFileSync("git", ["rev-parse", "HEAD"], {encoding:"utf8"}).trim() }) + "\\n");'`;

  const shaGood = createBranchCommit(fx.work, 'feat/good', { 'docs/good.md': 'good\n' }, 'good');
  const shaBad = createBranchCommit(fx.work, 'feat/bad', { 'docs/bad.md': 'bad\n' }, 'bad');

  // 1. Failing gate -> refresh-dev-cmd MUST NOT run
  const rBad = writeReceipt(fx.receiptsDir, 'bad', shaBad, fx.initialMainSha);
  enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/bad', receiptPath: rBad });
  const failRes = drainQueue({
    repo: fx.work,
    stateDir: fx.stateDir,
    gateCmd: 'exit 1',
    refreshDevCmd: refreshCmd,
  });
  assert.equal(failRes.bounced.length, 1);
  assert.equal(failRes.refresh_dev.invoked, false);
  assert.equal(fs.existsSync(refreshLog), false);

  // 2. Dry-run -> refresh-dev-cmd MUST NOT run, bare origin/main untouched, queue.json still queued
  const rGood = writeReceipt(fx.receiptsDir, 'good', shaGood, fx.initialMainSha);
  enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/good', receiptPath: rGood });
  const dryRes = drainQueue({
    repo: fx.work,
    stateDir: fx.stateDir,
    gateCmd: 'true',
    refreshDevCmd: refreshCmd,
    dryRun: true,
  });
  assert.equal(dryRes.dry_run, true);
  assert.equal(dryRes.landed.length, 1);
  assert.equal(dryRes.refresh_dev.invoked, false);
  assert.equal(fs.existsSync(refreshLog), false);
  assert.equal(git(fx.bare, 'rev-parse', 'refs/heads/main'), fx.initialMainSha);
  assert.equal(getQueueStatus({ repo: fx.work, stateDir: fx.stateDir }).counts.queued, 1);

  // 3. Real drain -> lands and invokes refresh-dev-cmd at the exact landed commit SHA
  const liveRes = drainQueue({
    repo: fx.work,
    stateDir: fx.stateDir,
    gateCmd: 'true',
    refreshDevCmd: refreshCmd,
  });
  assert.equal(liveRes.landed.length, 1);
  assert.equal(liveRes.refresh_dev.invoked, true);
  assert.equal(liveRes.refresh_dev.ok, true);
  const bareHead = git(fx.bare, 'rev-parse', 'refs/heads/main');
  const entries = fs
    .readFileSync(refreshLog, 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line));
  assert.equal(entries.length, 1);
  assert.equal(entries[0].envSha, bareHead);
  assert.equal(entries[0].headSha, bareHead);
});

test('non-fast-forward remote push race re-fetches, re-gates, and lands linearly without force-push', (t) => {
  const fx = createRepoFixture(t);
  const shaFeat = createBranchCommit(fx.work, 'feat/race', { 'docs/race.md': 'race\n' }, 'feat race');
  const rFeat = writeReceipt(fx.receiptsDir, 'race', shaFeat, fx.initialMainSha);
  enqueueItem({ repo: fx.work, stateDir: fx.stateDir, branch: 'feat/race', receiptPath: rFeat });

  // Second clone used by the gate script on run #1 to advance origin/main concurrently.
  const rival = path.join(fx.base, 'rival');
  git(fx.base, 'clone', '-q', fx.bare, rival);
  git(rival, 'config', 'user.name', 'Rival');
  git(rival, 'config', 'user.email', 'rival@alan.local');

  const marker = path.join(fx.base, 'rival-pushed');
  const gateCmd = `node -e 'const fs=require("node:fs"); const {execFileSync}=require("node:child_process"); if (!fs.existsSync(${JSON.stringify(marker)})) { fs.writeFileSync(${JSON.stringify(marker)}, "1"); fs.writeFileSync(${JSON.stringify(path.join(rival, 'RIVAL.txt'))}, "from rival\\n"); execFileSync("git", ["-C", ${JSON.stringify(rival)}, "add", "RIVAL.txt"]); execFileSync("git", ["-C", ${JSON.stringify(rival)}, "-c", "commit.gpgsign=false", "commit", "-qm", "rival commit"]); execFileSync("git", ["-C", ${JSON.stringify(rival)}, "push", "-q", "origin", "main"]); }'`;

  const res = drainQueue({ repo: fx.work, stateDir: fx.stateDir, gateCmd });
  assert.equal(res.landed.length, 1);
  assert.equal(res.gate_runs, 2); // run 1 before race + run 2 after re-fetch & linear replay!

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

  // Hold lock in an active child process and verify CLI enqueue & drain fail closed.
  const holderScript = `
    import { acquireQueueLock } from ${JSON.stringify(fileURLToPath(new URL('./merge-queue.mjs', import.meta.url)))};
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

  // In-process API fails closed with QueueLockError
  assert.throws(() => acquireQueueLock(fx.stateDir, 'contender'), QueueLockError);

  // CLI enqueue fails closed (exit 1)
  const enqCli = runCli([
    'enqueue',
    '--repo',
    fx.work,
    '--state-dir',
    fx.stateDir,
    '--branch',
    'feat/lock',
    '--receipt',
    receiptPath,
  ]);
  assert.notEqual(enqCli.status, 0);
  assert.match(enqCli.stderr, /already held/);

  // Read-only status CLI still works and reports active lock
  const statusCli = runCli(['status', '--repo', fx.work, '--state-dir', fx.stateDir, '--json']);
  assert.equal(statusCli.status, 0, statusCli.stderr);
  const statusJson = JSON.parse(statusCli.stdout);
  assert.equal(statusJson.locked, true);
  assert.equal(statusJson.lock.pid, holder.pid);

  // Release holder cleanly
  holder.kill('SIGTERM');
  await new Promise((resolve) => holder.once('exit', resolve));

  // Simulate crash leaving a stale lockfile with a guaranteed-dead PID
  const deadChild = spawnSync(process.execPath, ['-e', 'process.exit(0)']);
  const deadPid = deadChild.pid;
  fs.mkdirSync(fx.stateDir, { recursive: true });
  fs.writeFileSync(
    path.join(fx.stateDir, 'queue.lock'),
    JSON.stringify({
      pid: deadPid,
      hostname: os.hostname(),
      token: 'stale-token',
      command: 'crashed-drain',
      acquired_at: new Date().toISOString(),
    }) + '\n',
  );

  // Enqueue via CLI recovers stale lock and succeeds cleanly!
  const recoveredEnq = runCli([
    'enqueue',
    '--repo',
    fx.work,
    '--state-dir',
    fx.stateDir,
    '--branch',
    'feat/lock',
    '--receipt',
    receiptPath,
    '--json',
  ]);
  assert.equal(recoveredEnq.status, 0, recoveredEnq.stderr);
  assert.equal(JSON.parse(recoveredEnq.stdout).action, 'enqueued');

  const drainCli = runCli([
    'drain',
    '--repo',
    fx.work,
    '--state-dir',
    fx.stateDir,
    '--gate-cmd',
    'true',
    '--json',
  ]);
  assert.equal(drainCli.status, 0, drainCli.stderr);
  assert.equal(JSON.parse(drainCli.stdout).landed.length, 1);

  const humanStatus = runCli(['status', '--repo', fx.work, '--state-dir', fx.stateDir]);
  assert.equal(humanStatus.status, 0, humanStatus.stderr);
  assert.match(humanStatus.stdout, /1 landed/);
});

test('git hook environment overrides cannot hijack merge-queue CLI operations', (t) => {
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
    [
      'enqueue',
      '--repo',
      fx.work,
      '--state-dir',
      fx.stateDir,
      '--branch',
      'feat/env',
      '--receipt',
      receiptPath,
    ],
    { env: poisonedEnv },
  );
  assert.equal(enq.status, 0, enq.stderr);

  const drn = runCli(
    ['drain', '--repo', fx.work, '--state-dir', fx.stateDir, '--gate-cmd', 'true', '--json'],
    { env: poisonedEnv },
  );
  assert.equal(drn.status, 0, drn.stderr);
  assert.equal(JSON.parse(drn.stdout).landed.length, 1);
});

test('admission rejects merge commits and just merge-queue preserves multiword arguments', (t) => {
  const fx = createRepoFixture(t);

  // Create a candidate branch containing a merge commit; enqueue must reject it fail-closed.
  const sideSha = createBranchCommit(fx.work, 'feat/side', { 'docs/side.md': 'side\n' }, 'side');
  git(fx.work, 'checkout', '-q', '-B', 'feat/with-merge', fx.initialMainSha);
  writeFileRel(fx.work, 'docs/base-side.md', 'base\n');
  git(fx.work, 'add', '.');
  git(fx.work, 'commit', '-qm', 'base commit');
  git(fx.work, 'merge', '--no-ff', '-qm', 'merge side', sideSha);
  const mergeSha = git(fx.work, 'rev-parse', 'HEAD');
  git(fx.work, 'checkout', '-q', 'main');

  const mergeReceipt = writeReceipt(fx.receiptsDir, 'merge', mergeSha, fx.initialMainSha);
  assert.throws(
    () =>
      enqueueItem({
        repo: fx.work,
        stateDir: fx.stateDir,
        branch: 'feat/with-merge',
        receiptPath: mergeReceipt,
      }),
    /merge commit/,
  );

  // Verify `just merge-queue` preserves multiword argument boundaries (e.g. `--gate-cmd`).
  const justCheck = spawnSync('just', ['--version'], { encoding: 'utf8' });
  if (justCheck.error || justCheck.status !== 0) return;

  const cleanSha = createBranchCommit(fx.work, 'feat/just-args', { 'docs/just.md': 'ok\n' }, 'ok');
  const cleanReceipt = writeReceipt(fx.receiptsDir, 'just', cleanSha, fx.initialMainSha);
  const repoRoot = path.dirname(path.dirname(SCRIPT_PATH));
  const enq = spawnSync(
    'just',
    [
      'merge-queue',
      'enqueue',
      '--repo',
      fx.work,
      '--state-dir',
      fx.stateDir,
      '--branch',
      'feat/just-args',
      '--receipt',
      cleanReceipt,
      '--json',
    ],
    { cwd: repoRoot, env: CLEAN_ENV, encoding: 'utf8' },
  );
  assert.equal(enq.status, 0, enq.stdout + enq.stderr);
  assert.equal(JSON.parse(enq.stdout).action, 'enqueued');

  const markerFile = path.join(fx.base, 'just-multiword.txt');
  const drn = spawnSync(
    'just',
    [
      'merge-queue',
      'drain',
      '--repo',
      fx.work,
      '--state-dir',
      fx.stateDir,
      '--gate-cmd',
      `printf '%s' 'multi word arg' > ${JSON.stringify(markerFile)}`,
      '--dry-run',
      '--json',
    ],
    { cwd: repoRoot, env: CLEAN_ENV, encoding: 'utf8' },
  );
  assert.equal(drn.status, 0, drn.stdout + drn.stderr);
  assert.equal(JSON.parse(drn.stdout).landed.length, 1);
  assert.equal(fs.readFileSync(markerFile, 'utf8'), 'multi word arg');
});
