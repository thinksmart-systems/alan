#!/usr/bin/env node
// Local Apple Silicon single-writer Merge Queue for Alan.
// Serializes linear fast-forward landings to main with advisory locking,
// core-path solo isolation, blind-review receipt verification, and O(log N) bisect.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash, randomBytes } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';
import { loadFlagshipAllowlist, verifyBlindReviewReceipt } from './blind-review.mjs';

export const QUEUE_SCHEMA_VERSION = 1;
export const MAX_BATCH_SIZE = 3;
export const DEFAULT_REMOTE = 'origin';
export const DEFAULT_MAIN_BRANCH = 'main';
export const MAX_PUSH_RETRIES = 3;
export const DEFAULT_GATE_CMD =
  'just quality && node scripts/verify-changed.mjs --skip-static --base "$ALAN_MQ_BASE_SHA"';

export const CORE_PATH_PREFIXES = Object.freeze([
  'crates/kernel/',
  'crates/agent-engine/',
  'crates/os-host/',
  'crates/llm/',
  'crates/llmfs/',
  'crates/routefs/',
  '.github/workflows/',
]);

export const CORE_EXACT_FILES = Object.freeze([
  'Cargo.toml',
  'Cargo.lock',
  'scripts/merge-queue.mjs',
  'scripts/blind-review.mjs',
]);

const GIT_ENV_OVERRIDES = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_COMMON_DIR',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_PREFIX',
];

const STALE_CORRUPT_LOCK_AGE_MS = 5000;
const STALE_RECLAIM_LOCK_AGE_MS = 10000;
const MAX_FAILURE_SUMMARY_CHARS = 4000;

export class QueueLockError extends Error {
  constructor(message) {
    super(message);
    this.name = 'QueueLockError';
  }
}

export class AdmissionError extends Error {
  constructor(message) {
    super(message);
    this.name = 'AdmissionError';
  }
}

function cleanGitEnv(baseEnv = process.env) {
  const env = { ...baseEnv };
  for (const key of GIT_ENV_OVERRIDES) delete env[key];
  return env;
}

function runGit(cwd, args, { allowFail = false, env } = {}) {
  const result = spawnSync('git', ['-C', cwd, ...args], {
    env: cleanGitEnv(env),
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  if (result.error) throw result.error;
  if (result.status !== 0 && !allowFail) {
    const detail = (result.stderr || result.stdout || '').trim();
    throw new Error(`git ${args.join(' ')} failed (exit ${result.status}): ${detail}`);
  }
  return {
    ok: result.status === 0,
    status: result.status ?? 1,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
  };
}

function gitOut(cwd, args) {
  return runGit(cwd, args).stdout.trim();
}

function assertSafeGitName(label, value) {
  if (typeof value !== 'string' || !value.trim() || value.startsWith('-')) {
    throw new Error(`invalid ${label}: ${JSON.stringify(value)}`);
  }
}

export function resolveRepoRoot(repoPath = process.cwd()) {
  const resolved = fs.realpathSync.native(path.resolve(repoPath));
  return fs.realpathSync.native(gitOut(resolved, ['rev-parse', '--show-toplevel']));
}

export function resolveRepoCommonDir(repoRoot) {
  return fs.realpathSync.native(
    gitOut(repoRoot, ['rev-parse', '--path-format=absolute', '--git-common-dir']),
  );
}

export function defaultStateDir(repoRoot) {
  const commonDir = resolveRepoCommonDir(repoRoot);
  const hash = createHash('sha256').update(commonDir).digest('hex').slice(0, 16);
  const xdg = process.env.XDG_STATE_HOME;
  const base = xdg && path.isAbsolute(xdg) ? xdg : path.join(os.homedir(), '.local', 'state');
  return path.join(base, 'alan-merge-queue', hash);
}

export function normalizeRepoPath(rawPath) {
  return rawPath.replaceAll('\\', '/').replace(/^(?:\.\/)+/, '');
}

export function isCorePath(rawPath) {
  const normalized = normalizeRepoPath(rawPath);
  if (CORE_EXACT_FILES.includes(normalized)) return true;
  return CORE_PATH_PREFIXES.some((prefix) => normalized.startsWith(prefix));
}

export function classifyChangedPaths(files) {
  const changedFiles = [...new Set(files.map(normalizeRepoPath).filter(Boolean))].sort();
  const corePaths = changedFiles.filter(isCorePath);
  const isCore = corePaths.length > 0;
  return {
    is_core: isCore,
    batch_limit: isCore ? 1 : MAX_BATCH_SIZE,
    max_batch_size: MAX_BATCH_SIZE,
    core_paths: corePaths,
    changed_files: changedFiles,
  };
}

export function resolveCommit(repoRoot, ref, label = 'ref') {
  assertSafeGitName(label, ref);
  const res = runGit(repoRoot, ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`], {
    allowFail: true,
  });
  if (!res.ok) {
    throw new Error(`${label} '${ref}' does not resolve to a commit`);
  }
  return res.stdout.trim();
}

export function classifyRange(repoRoot, baseRef, headRef) {
  const baseSha = resolveCommit(repoRoot, baseRef, 'base');
  const headSha = resolveCommit(repoRoot, headRef, 'head');
  const mergeBaseRes = runGit(repoRoot, ['merge-base', baseSha, headSha], { allowFail: true });
  if (!mergeBaseRes.ok || !mergeBaseRes.stdout.trim()) {
    throw new Error(`could not determine merge-base between ${baseRef} and ${headRef}`);
  }
  const mergeBase = mergeBaseRes.stdout.trim();
  const diffOut = runGit(repoRoot, [
    'diff',
    '-z',
    '--name-only',
    '--no-renames',
    `${mergeBase}..${headSha}`,
  ]).stdout;
  const files = diffOut.split('\0').filter(Boolean);
  const classification = classifyChangedPaths(files);
  return {
    base_ref: baseRef,
    base_sha: baseSha,
    head_ref: headRef,
    head_sha: headSha,
    merge_base: mergeBase,
    ...classification,
  };
}

export function verifyAdmissionReceipt(receipt, expectedHeadSha, { allowlist } = {}) {
  const result = verifyBlindReviewReceipt(
    receipt,
    expectedHeadSha,
    allowlist !== undefined ? { allowlist } : {},
  );
  if (!result.ok) {
    throw new AdmissionError(`invalid blind-review receipt: ${result.errors.join('; ')}`);
  }
  return result;
}

export function writeJsonAtomic(filePath, data) {
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const tmpPath = path.join(
    dir,
    `.${path.basename(filePath)}.${process.pid}.${randomBytes(6).toString('hex')}.tmp`,
  );
  const content = JSON.stringify(data, null, 2) + '\n';
  const fd = fs.openSync(tmpPath, 'wx', 0o600);
  let closed = false;
  try {
    fs.writeFileSync(fd, content, 'utf8');
    fs.fsyncSync(fd);
    fs.closeSync(fd);
    closed = true;
    fs.renameSync(tmpPath, filePath);
    try {
      const dirFd = fs.openSync(dir, fs.constants.O_RDONLY);
      try {
        fs.fsyncSync(dirFd);
      } finally {
        fs.closeSync(dirFd);
      }
    } catch {
      // Directory fsync is best-effort across filesystems.
    }
  } finally {
    if (!closed) {
      try {
        fs.closeSync(fd);
      } catch {
        // ignore
      }
    }
    if (fs.existsSync(tmpPath)) {
      try {
        fs.unlinkSync(tmpPath);
      } catch {
        // ignore
      }
    }
  }
}

export function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    if (err && err.code === 'ESRCH') return false;
    if (err && err.code === 'EPERM') return true;
    return true; // fail closed on unknown error
  }
}

function readLockFile(lockPath) {
  try {
    const stat = fs.lstatSync(lockPath);
    if (!stat.isFile()) {
      return { exists: true, stat, parsed: null, raw: '', nonFile: true };
    }
    const raw = fs.readFileSync(lockPath, 'utf8');
    try {
      const parsed = JSON.parse(raw);
      return { exists: true, stat, parsed, raw };
    } catch {
      return { exists: true, stat, parsed: null, raw };
    }
  } catch (err) {
    if (err && err.code === 'ENOENT') return { exists: false };
    throw err;
  }
}

function createLockFileExclusive(lockPath, payload) {
  const fd = fs.openSync(lockPath, 'wx', 0o600);
  try {
    fs.writeFileSync(fd, payload, 'utf8');
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
}

function safeUnlinkOwnedLock(lockPath, expectedToken) {
  try {
    const info = readLockFile(lockPath);
    if (info.exists && info.parsed && info.parsed.token === expectedToken) {
      fs.unlinkSync(lockPath);
    }
  } catch {
    // ignore cleanup errors
  }
}

function isLockStale(info, staleAgeMs = STALE_CORRUPT_LOCK_AGE_MS) {
  if (!info.exists || info.nonFile) return false;
  const ageMs = Date.now() - info.stat.mtimeMs;
  if (!info.parsed || typeof info.parsed !== 'object') {
    return ageMs >= staleAgeMs;
  }
  const { pid, hostname } = info.parsed;
  if (hostname && hostname !== os.hostname()) return false;
  if (!Number.isInteger(pid) || pid <= 0) {
    return ageMs >= staleAgeMs;
  }
  return !isPidAlive(pid);
}

export function acquireQueueLock(stateDir, command = 'unknown') {
  fs.mkdirSync(stateDir, { recursive: true, mode: 0o700 });
  const lockPath = path.join(stateDir, 'queue.lock');
  const reclaimPath = path.join(stateDir, 'queue.lock.reclaim');
  const token = randomBytes(16).toString('hex');
  const metadata = {
    pid: process.pid,
    hostname: os.hostname(),
    token,
    command,
    acquired_at: new Date().toISOString(),
  };
  const payload = JSON.stringify(metadata, null, 2) + '\n';

  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      createLockFileExclusive(lockPath, payload);
      return {
        lockPath,
        metadata,
        release() {
          safeUnlinkOwnedLock(lockPath, token);
        },
      };
    } catch (err) {
      if (!err || err.code !== 'EEXIST') throw err;
    }

    const existing = readLockFile(lockPath);
    if (!existing.exists) continue; // race: lock was just released

    if (!isLockStale(existing, STALE_CORRUPT_LOCK_AGE_MS)) {
      const holderPid = existing.parsed?.pid ?? 'unknown';
      const holderCmd = existing.parsed?.command ?? 'unknown';
      throw new QueueLockError(
        `merge queue lock is already held by pid ${holderPid} (${holderCmd}) at ${lockPath}`,
      );
    }

    // Stale-PID recovery serialized through an exclusive reclaim lock to prevent TOCTOU races.
    const reclaimToken = randomBytes(12).toString('hex');
    const reclaimPayload =
      JSON.stringify({
        pid: process.pid,
        hostname: os.hostname(),
        token: reclaimToken,
        acquired_at: new Date().toISOString(),
      }) + '\n';

    let reclaimAcquired = false;
    try {
      createLockFileExclusive(reclaimPath, reclaimPayload);
      reclaimAcquired = true;
    } catch (err) {
      if (err && err.code === 'EEXIST') {
        const reclaimInfo = readLockFile(reclaimPath);
        if (reclaimInfo.exists && isLockStale(reclaimInfo, STALE_RECLAIM_LOCK_AGE_MS)) {
          try {
            fs.unlinkSync(reclaimPath);
          } catch {
            // ignore race
          }
          try {
            createLockFileExclusive(reclaimPath, reclaimPayload);
            reclaimAcquired = true;
          } catch {
            throw new QueueLockError(`merge queue lock contention during stale recovery at ${lockPath}`);
          }
        } else {
          throw new QueueLockError(`merge queue lock contention during stale recovery at ${lockPath}`);
        }
      } else {
        throw err;
      }
    }

    try {
      const current = readLockFile(lockPath);
      if (current.exists) {
        if (!isLockStale(current, STALE_CORRUPT_LOCK_AGE_MS)) {
          const holderPid = current.parsed?.pid ?? 'unknown';
          throw new QueueLockError(
            `merge queue lock is already held by pid ${holderPid} at ${lockPath}`,
          );
        }
        fs.unlinkSync(lockPath);
      }
      createLockFileExclusive(lockPath, payload);
      return {
        lockPath,
        metadata,
        release() {
          safeUnlinkOwnedLock(lockPath, token);
        },
      };
    } catch (err) {
      if (err instanceof QueueLockError) throw err;
      if (err && err.code === 'EEXIST') {
        throw new QueueLockError(`merge queue lock contention at ${lockPath}`);
      }
      throw err;
    } finally {
      if (reclaimAcquired) safeUnlinkOwnedLock(reclaimPath, reclaimToken);
    }
  }

  throw new QueueLockError(`could not acquire merge queue lock at ${lockPath}`);
}

export function withQueueLock(stateDir, command, fn) {
  const lock = acquireQueueLock(stateDir, command);
  try {
    return fn(lock);
  } finally {
    lock.release();
  }
}

export function queueStatePath(stateDir) {
  return path.join(stateDir, 'queue.json');
}

export function createEmptyState(repoCommonDir) {
  return {
    schema_version: QUEUE_SCHEMA_VERSION,
    repo_common_dir: repoCommonDir,
    next_seq: 1,
    updated_at: new Date().toISOString(),
    stats: {
      total_gate_runs: 0,
      total_batches_attempted: 0,
      total_landed: 0,
      total_bounced: 0,
    },
    items: [],
  };
}

export function loadQueueState(stateDir, repoCommonDir) {
  const filePath = queueStatePath(stateDir);
  if (!fs.existsSync(filePath)) {
    return createEmptyState(repoCommonDir);
  }
  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(filePath, 'utf8'));
  } catch (err) {
    throw new Error(`corrupt merge queue state at ${filePath}: ${err.message}`);
  }
  if (
    !parsed ||
    typeof parsed !== 'object' ||
    parsed.schema_version !== QUEUE_SCHEMA_VERSION ||
    !Array.isArray(parsed.items)
  ) {
    throw new Error(`invalid merge queue state schema at ${filePath}`);
  }
  parsed.stats ??= {
    total_gate_runs: 0,
    total_batches_attempted: 0,
    total_landed: 0,
    total_bounced: 0,
  };
  parsed.next_seq ??= parsed.items.length + 1;
  return parsed;
}

export function saveQueueState(stateDir, state) {
  state.updated_at = new Date().toISOString();
  writeJsonAtomic(queueStatePath(stateDir), state);
}

function resolveDefaultBaseRef(repoRoot, remote, mainBranch, receiptBaseSha) {
  const candidates = [
    `refs/remotes/${remote}/${mainBranch}`,
    `refs/heads/${mainBranch}`,
    receiptBaseSha,
  ].filter(Boolean);
  for (const ref of candidates) {
    const res = runGit(repoRoot, ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`], {
      allowFail: true,
    });
    if (res.ok && res.stdout.trim()) return ref;
  }
  throw new Error(
    `could not resolve base ref (tried ${remote}/${mainBranch}, ${mainBranch}); pass --base <ref>`,
  );
}

export function enqueueItem({
  repo = process.cwd(),
  stateDir,
  branch,
  sha,
  receiptPath,
  baseRef,
  remote = DEFAULT_REMOTE,
  mainBranch = DEFAULT_MAIN_BRANCH,
  allowlist,
  allowlistPath,
}) {
  if (!branch || !branch.trim()) throw new AdmissionError('--branch is required');
  if (!receiptPath || !receiptPath.trim()) throw new AdmissionError('--receipt is required');
  assertSafeGitName('branch', branch);
  assertSafeGitName('remote', remote);
  assertSafeGitName('main-branch', mainBranch);

  const repoRoot = resolveRepoRoot(repo);
  const repoCommonDir = resolveRepoCommonDir(repoRoot);
  const resolvedStateDir = stateDir ? path.resolve(stateDir) : defaultStateDir(repoRoot);

  const resolvedReceiptPath = path.resolve(receiptPath);
  let receipt;
  try {
    const stat = fs.statSync(resolvedReceiptPath);
    if (!stat.isFile()) throw new Error('not a regular file');
    receipt = JSON.parse(fs.readFileSync(resolvedReceiptPath, 'utf8'));
  } catch (err) {
    throw new AdmissionError(`cannot read blind-review receipt at ${resolvedReceiptPath}: ${err.message}`);
  }

  let branchSha;
  try {
    branchSha = resolveCommit(repoRoot, branch, 'branch');
  } catch (err) {
    throw new AdmissionError(err.message);
  }
  let candidateSha = branchSha;
  if (sha != null && sha !== '') {
    try {
      candidateSha = resolveCommit(repoRoot, sha, 'sha');
    } catch (err) {
      throw new AdmissionError(err.message);
    }
    const ancestorCheck = runGit(repoRoot, ['merge-base', '--is-ancestor', candidateSha, branchSha], {
      allowFail: true,
    });
    if (!ancestorCheck.ok) {
      throw new AdmissionError(
        `candidate sha ${candidateSha} is not reachable from branch '${branch}' (${branchSha})`,
      );
    }
  }

  const effectiveAllowlist =
    allowlist !== undefined
      ? allowlist
      : allowlistPath
        ? loadFlagshipAllowlist({ configPath: allowlistPath })
        : undefined;
  verifyAdmissionReceipt(
    receipt,
    candidateSha,
    effectiveAllowlist !== undefined ? { allowlist: effectiveAllowlist } : {},
  );

  return withQueueLock(resolvedStateDir, 'enqueue', () => {
    const state = loadQueueState(resolvedStateDir, repoCommonDir);

    const existingQueued = state.items.find(
      (item) => item.status === 'queued' && item.sha === candidateSha,
    );
    if (existingQueued) {
      return {
        action: 'duplicate',
        reason: 'already_queued',
        state_dir: resolvedStateDir,
        item: existingQueued,
      };
    }

    const existingLanded = state.items.find(
      (item) =>
        item.status === 'landed' && (item.sha === candidateSha || item.landed_sha === candidateSha),
    );
    if (existingLanded) {
      return {
        action: 'duplicate',
        reason: 'already_landed',
        state_dir: resolvedStateDir,
        item: existingLanded,
      };
    }

    const resolvedBaseRef =
      baseRef || resolveDefaultBaseRef(repoRoot, remote, mainBranch, receipt.base_sha);
    const baseSha = resolveCommit(repoRoot, resolvedBaseRef, 'base');
    const mergeBaseRes = runGit(repoRoot, ['merge-base', baseSha, candidateSha], { allowFail: true });
    if (!mergeBaseRes.ok || !mergeBaseRes.stdout.trim()) {
      throw new AdmissionError(
        `candidate ${candidateSha} shares no common ancestor with base ${resolvedBaseRef}`,
      );
    }
    const mergeBase = mergeBaseRes.stdout.trim();

    const mergesOut = runGit(repoRoot, ['rev-list', '--merges', `${mergeBase}..${candidateSha}`]).stdout.trim();
    if (mergesOut) {
      throw new AdmissionError(
        `candidate ${candidateSha} contains merge commit(s); rebase linearly onto ${mainBranch} before enqueue`,
      );
    }

    const commitShas = runGit(repoRoot, ['rev-list', '--reverse', `${mergeBase}..${candidateSha}`])
      .stdout.split('\n')
      .map((line) => line.trim())
      .filter(Boolean);
    if (commitShas.length === 0) {
      throw new AdmissionError(
        `candidate ${candidateSha} has no commits ahead of base ${resolvedBaseRef} (${mergeBase})`,
      );
    }

    const diffOut = runGit(repoRoot, [
      'diff',
      '-z',
      '--name-only',
      '--no-renames',
      `${mergeBase}..${candidateSha}`,
    ]).stdout;
    const classification = classifyChangedPaths(diffOut.split('\0').filter(Boolean));

    const seq = state.next_seq++;
    const now = new Date().toISOString();
    const item = {
      id: `mq-${seq}-${candidateSha.slice(0, 8)}`,
      branch,
      sha: candidateSha,
      base_sha: mergeBase,
      commit_shas: commitShas,
      classification: {
        is_core: classification.is_core,
        batch_limit: classification.batch_limit,
        core_paths: classification.core_paths,
        changed_files: classification.changed_files,
      },
      receipt: {
        path: resolvedReceiptPath,
        schema_version: receipt.schema_version,
        head_sha: receipt.head_sha,
        base_sha: receipt.base_sha ?? null,
        builder_model: receipt.builder_model ?? null,
        builder_family: receipt.builder_family,
        reviewer_model: receipt.reviewer_model ?? null,
        reviewer_family: receipt.reviewer_family,
        reviewer_flagship: receipt.reviewer_flagship,
        rounds: receipt.rounds,
        decision: receipt.decision,
        isolation: receipt.isolation ?? null,
        created_at: receipt.created_at ?? null,
      },
      status: 'queued',
      enqueued_at: now,
      updated_at: now,
      landed_sha: null,
      bounce_reason: null,
      failure_summary: null,
      gate_runs: 0,
    };

    state.items.push(item);
    saveQueueState(resolvedStateDir, state);

    return {
      action: 'enqueued',
      state_dir: resolvedStateDir,
      item,
    };
  });
}

export function selectNextBatch(queuedItems) {
  if (!queuedItems.length) return [];
  const first = queuedItems[0];
  if (first.classification?.is_core) {
    return [first];
  }
  const batch = [];
  for (const item of queuedItems) {
    if (item.classification?.is_core) break;
    batch.push(item);
    if (batch.length >= MAX_BATCH_SIZE) break;
  }
  return batch;
}

function fetchRemoteMain(repoRoot, remote, mainBranch) {
  runGit(repoRoot, [
    'fetch',
    '--no-tags',
    remote,
    `+refs/heads/${mainBranch}:refs/remotes/${remote}/${mainBranch}`,
  ]);
  return resolveCommit(repoRoot, `refs/remotes/${remote}/${mainBranch}`, `${remote}/${mainBranch}`);
}

function resetWorktreeClean(worktreeDir, sha) {
  runGit(worktreeDir, ['cherry-pick', '--abort'], { allowFail: true });
  runGit(worktreeDir, ['reset', '--hard', sha]);
  runGit(worktreeDir, ['clean', '-fdx']);
}

function gitCommitterArgs(worktreeDir) {
  const args = ['-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null'];
  const nameRes = runGit(worktreeDir, ['config', '--get', 'user.name'], { allowFail: true });
  if (!nameRes.ok || !nameRes.stdout.trim()) {
    args.push('-c', 'user.name=alan-merge-queue');
  }
  const emailRes = runGit(worktreeDir, ['config', '--get', 'user.email'], { allowFail: true });
  if (!emailRes.ok || !emailRes.stdout.trim()) {
    args.push('-c', 'user.email=merge-queue@alan.local');
  }
  return args;
}

function resolveUnappliedCommits(repoRoot, baseSha, item) {
  const ancestor = runGit(repoRoot, ['merge-base', '--is-ancestor', item.sha, baseSha], {
    allowFail: true,
  });
  if (ancestor.ok) return [];

  const revList = runGit(repoRoot, [
    'rev-list',
    '--reverse',
    '--cherry-pick',
    '--right-only',
    `${baseSha}...${item.sha}`,
  ]);
  return revList.stdout
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
}

function commitParents(repoRoot, sha) {
  const line = gitOut(repoRoot, ['rev-list', '--parents', '-n', '1', sha]);
  return line.split(/\s+/).slice(1).filter(Boolean);
}

function listUnmergedFiles(worktreeDir) {
  const out = runGit(worktreeDir, ['diff', '--name-only', '--diff-filter=U'], {
    allowFail: true,
  }).stdout;
  return out
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
}

function truncateSummary(text, maxChars = MAX_FAILURE_SUMMARY_CHARS) {
  const cleaned = String(text || '').trim();
  if (cleaned.length <= maxChars) return cleaned;
  return `...[truncated]...\n${cleaned.slice(cleaned.length - maxChars)}`;
}

function applySingleItemLinearly(repoRoot, worktreeDir, currentHead, item) {
  if (item.receipt?.head_sha !== item.sha || item.receipt?.decision !== 'approve') {
    return {
      status: 'conflict',
      reason: 'invalid_receipt_binding',
      summary: `queued item ${item.id} receipt head_sha/decision no longer matches candidate ${item.sha}`,
    };
  }

  const existsRes = runGit(repoRoot, ['rev-parse', '--verify', '--end-of-options', `${item.sha}^{commit}`], {
    allowFail: true,
  });
  if (!existsRes.ok) {
    return {
      status: 'conflict',
      reason: 'missing_commit',
      summary: `queued commit ${item.sha} (${item.branch}) is no longer present in the repository`,
    };
  }

  const commits = resolveUnappliedCommits(repoRoot, currentHead, item);
  if (commits.length === 0) {
    return { status: 'already_on_main', headSha: currentHead };
  }

  let head = currentHead;
  const cfgArgs = gitCommitterArgs(worktreeDir);

  for (const commitSha of commits) {
    const parents = commitParents(repoRoot, commitSha);
    if (parents.length !== 1) {
      resetWorktreeClean(worktreeDir, currentHead);
      return {
        status: 'conflict',
        reason: 'merge_commit_rejected',
        summary: `commit ${commitSha} has ${parents.length} parents; only linear single-parent commits are allowed`,
      };
    }

    if (parents[0] === head) {
      // Exact linear fast-forward onto current HEAD: preserve commit SHA with zero merge commit.
      runGit(worktreeDir, ['reset', '--hard', commitSha]);
      head = commitSha;
      continue;
    }

    const pick = runGit(worktreeDir, [...cfgArgs, 'cherry-pick', '--no-edit', commitSha], {
      allowFail: true,
    });
    if (pick.ok) {
      head = gitOut(worktreeDir, ['rev-parse', 'HEAD']);
      continue;
    }

    const unmerged = listUnmergedFiles(worktreeDir);
    const stagedEmpty =
      unmerged.length === 0 &&
      runGit(worktreeDir, ['diff', '--cached', '--quiet'], { allowFail: true }).ok;

    if (stagedEmpty && /previous cherry-pick is now empty|nothing to commit/i.test(pick.stdout + pick.stderr)) {
      runGit(worktreeDir, [...cfgArgs, 'cherry-pick', '--skip'], { allowFail: true });
      head = gitOut(worktreeDir, ['rev-parse', 'HEAD']);
      continue;
    }

    const conflictDetail = [
      `cherry-pick of ${commitSha} (${item.branch}) conflicted`,
      unmerged.length ? `conflicting files: ${unmerged.join(', ')}` : null,
      truncateSummary(pick.stderr || pick.stdout, 1000),
    ]
      .filter(Boolean)
      .join('\n');

    resetWorktreeClean(worktreeDir, currentHead);
    return {
      status: 'conflict',
      reason: 'merge_conflict',
      summary: conflictDetail,
    };
  }

  return { status: 'applied', headSha: head };
}

function applyItemsToWorktree(repoRoot, worktreeDir, baseSha, items) {
  resetWorktreeClean(worktreeDir, baseSha);
  let headSha = baseSha;
  const applied = [];
  const alreadyOnMain = [];
  const bouncedConflicts = [];
  const deferredConflicts = [];

  for (const item of items) {
    const headBeforeItem = headSha;
    const outcome = applySingleItemLinearly(repoRoot, worktreeDir, headBeforeItem, item);
    if (outcome.status === 'already_on_main') {
      alreadyOnMain.push({ item, headSha });
    } else if (outcome.status === 'applied') {
      headSha = outcome.headSha;
      applied.push({ item, headSha });
    } else {
      // Non-conflict structural rejections (missing commit / merge commit) always bounce immediately.
      // For cherry-pick conflicts: if applying directly onto origin/main failed, this item genuinely
      // conflicts with main. If earlier items in the batch were already applied, defer this item to
      // the next batch so a faulty earlier item never causes a false conflict bounce of a clean item.
      if (outcome.reason !== 'merge_conflict' || headBeforeItem === baseSha) {
        bouncedConflicts.push({
          item,
          reason: outcome.reason || 'merge_conflict',
          summary: outcome.summary,
        });
      } else {
        deferredConflicts.push(item);
      }
    }
  }

  return { applied, alreadyOnMain, bouncedConflicts, deferredConflicts, headSha };
}

function resolveWarmCargoTargetDir(repoRoot, env) {
  if (env.CARGO_TARGET_DIR) return env.CARGO_TARGET_DIR;
  const manifest = path.join(repoRoot, 'Cargo.toml');
  if (fs.existsSync(manifest)) {
    const res = spawnSync(
      'cargo',
      ['metadata', '--manifest-path', manifest, '--no-deps', '--locked', '--offline', '--format-version', '1'],
      { cwd: repoRoot, env, encoding: 'utf8', maxBuffer: 16 * 1024 ** 2 },
    );
    if (!res.error && res.status === 0) {
      try {
        const meta = JSON.parse(res.stdout);
        if (typeof meta?.target_directory === 'string' && path.isAbsolute(meta.target_directory)) {
          return meta.target_directory;
        }
      } catch {
        // Fall back to <repoRoot>/target if cargo metadata output is malformed.
      }
    }
  }
  return path.join(repoRoot, 'target');
}

function buildGateEnv(ctx, baseSha, candidateSha, items) {
  const env = cleanGitEnv(process.env);
  if (!env.CARGO_TARGET_DIR) {
    env.CARGO_TARGET_DIR = ctx.warmCargoTargetDir;
  }
  if (!env.ALAN_QUALITY_TARGET_DIR) {
    env.ALAN_QUALITY_TARGET_DIR = path.join(env.CARGO_TARGET_DIR, 'quality-gate');
  }
  if (!env.ALAN_BUILD_OWNER) {
    env.ALAN_BUILD_OWNER = ctx.repoRoot;
  }
  env.ALAN_MQ_CANDIDATE_SHA = candidateSha;
  env.ALAN_MQ_BASE_SHA = baseSha;
  env.ALAN_MQ_BATCH_SIZE = String(items.length);
  env.ALAN_MQ_ITEM_SHAS = items.map((i) => i.sha).join(',');
  env.ALAN_MQ_IS_CORE = items.some((i) => i.classification?.is_core) ? '1' : '0';
  return env;
}

function runGateCommand(ctx, baseSha, candidateSha, items) {
  const env = buildGateEnv(ctx, baseSha, candidateSha, items);
  const start = performance.now();
  const result = spawnSync('sh', ['-c', ctx.gateCmd], {
    cwd: ctx.worktreeDir,
    env,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  const durationMs = Math.round(performance.now() - start);
  if (result.error) {
    return {
      ok: false,
      status: 1,
      durationMs,
      summary: `gate command spawn error: ${result.error.message}`,
    };
  }
  const combined = [result.stdout, result.stderr].filter(Boolean).join('\n').trim();
  const ok = result.status === 0 && !result.signal;
  const summary = ok
    ? ''
    : truncateSummary(
        `gate exited with ${result.signal ? `signal ${result.signal}` : `code ${result.status}`}` +
          (combined ? `\n${combined}` : ''),
      );
  return {
    ok,
    status: result.status ?? 1,
    signal: result.signal ?? null,
    durationMs,
    summary,
  };
}

function verifyLinearFastForwardInvariant(worktreeDir, baseSha, candidateSha) {
  const ancestor = runGit(worktreeDir, ['merge-base', '--is-ancestor', baseSha, candidateSha], {
    allowFail: true,
  });
  if (!ancestor.ok) {
    throw new Error(
      `refusing non-fast-forward push: base ${baseSha} is not an ancestor of ${candidateSha}`,
    );
  }
  const merges = runGit(worktreeDir, ['rev-list', '--merges', `${baseSha}..${candidateSha}`]).stdout.trim();
  if (merges) {
    throw new Error(
      `refusing push containing merge commit(s) between ${baseSha} and ${candidateSha}: ${merges}`,
    );
  }
}

function pushLinearFastForward(worktreeDir, remote, mainBranch, candidateSha) {
  // Strictly fast-forward push: NEVER --force, NEVER --force-with-lease, NEVER '+' refspec.
  const res = runGit(
    worktreeDir,
    ['push', remote, `${candidateSha}:refs/heads/${mainBranch}`],
    { allowFail: true },
  );
  if (res.ok) return { ok: true };
  const combined = `${res.stderr}\n${res.stdout}`;
  const nonFastForward = /non-fast-forward|fetch first|\[rejected\]/i.test(combined);
  return {
    ok: false,
    nonFastForward,
    stderr: combined.trim(),
  };
}

function persistIfReal(ctx) {
  if (!ctx.dryRun) {
    saveQueueState(ctx.stateDir, ctx.state);
  }
}

function markItemsBounced(ctx, entries) {
  const now = new Date().toISOString();
  for (const { item, reason, summary } of entries) {
    item.status = 'bounced';
    item.bounce_reason = reason;
    item.failure_summary = summary;
    item.updated_at = now;
    ctx.state.stats.total_bounced += 1;
  }
  if (entries.length > 0) persistIfReal(ctx);
}

function markItemsLanded(ctx, entries) {
  const now = new Date().toISOString();
  for (const { item, headSha } of entries) {
    item.status = 'landed';
    item.landed_sha = headSha;
    item.bounce_reason = null;
    item.failure_summary = null;
    item.updated_at = now;
    ctx.state.stats.total_landed += 1;
  }
  if (entries.length > 0) persistIfReal(ctx);
}

function runBatchWithBisect(items, baseSha, ctx, { skipCombinedCheck = false } = {}) {
  if (items.length === 0) {
    return {
      baseSha,
      landed: [],
      bounced: [],
      deferred: [],
      pushedCleanly: true,
    };
  }

  const appliedResult = applyItemsToWorktree(ctx.repoRoot, ctx.worktreeDir, baseSha, items);

  if (appliedResult.alreadyOnMain.length > 0) {
    markItemsLanded(ctx, appliedResult.alreadyOnMain);
  }
  if (appliedResult.bouncedConflicts.length > 0) {
    markItemsBounced(ctx, appliedResult.bouncedConflicts);
  }

  const baseLanded = appliedResult.alreadyOnMain.map((e) => e.item);
  const baseBounced = appliedResult.bouncedConflicts.map((e) => e.item);
  const baseDeferred = appliedResult.deferredConflicts;

  if (appliedResult.applied.length === 0) {
    return {
      baseSha,
      landed: baseLanded,
      bounced: baseBounced,
      deferred: baseDeferred,
      pushedCleanly: true,
    };
  }

  const appliedItems = appliedResult.applied.map((e) => e.item);

  const bisectSlice = () => {
    const mid = Math.floor(appliedItems.length / 2);
    const leftItems = appliedItems.slice(0, mid);
    const rightItems = appliedItems.slice(mid);

    const externalRacesBeforeLeft = ctx.externalBaseRaces;
    const leftRes = runBatchWithBisect(leftItems, baseSha, ctx, { skipCombinedCheck: false });
    const leftFullyLandedSameTree =
      leftRes.pushedCleanly &&
      leftRes.bounced.length === 0 &&
      leftRes.deferred.length === 0 &&
      leftRes.landed.length === leftItems.length &&
      ctx.externalBaseRaces === externalRacesBeforeLeft;

    // If left landed with the exact same tree as in the failed combined batch and right has >= 2 items,
    // right on top of left is already known to fail -> split right immediately to maintain O(log N) runs
    // while still testing every candidate solo before bouncing it.
    const skipRightCombined = leftFullyLandedSameTree && rightItems.length >= 2;
    const rightRes = runBatchWithBisect(rightItems, leftRes.baseSha, ctx, {
      skipCombinedCheck: skipRightCombined,
    });

    return {
      baseSha: rightRes.baseSha,
      landed: [...baseLanded, ...leftRes.landed, ...rightRes.landed],
      bounced: [...baseBounced, ...leftRes.bounced, ...rightRes.bounced],
      deferred: [...baseDeferred, ...leftRes.deferred, ...rightRes.deferred],
      pushedCleanly: leftRes.pushedCleanly && rightRes.pushedCleanly,
    };
  };

  if (skipCombinedCheck && appliedItems.length >= 2) {
    return bisectSlice();
  }

  const candidateSha = appliedResult.headSha;
  const gate = runGateCommand(ctx, baseSha, candidateSha, appliedItems);
  ctx.gateRuns += 1;
  ctx.state.stats.total_gate_runs += 1;
  for (const item of appliedItems) {
    item.gate_runs = (item.gate_runs || 0) + 1;
  }

  if (gate.ok) {
    verifyLinearFastForwardInvariant(ctx.worktreeDir, baseSha, candidateSha);

    if (ctx.dryRun) {
      markItemsLanded(ctx, appliedResult.applied);
      ctx.lastLandedSha = candidateSha;
      return {
        baseSha: candidateSha,
        landed: [...baseLanded, ...appliedItems],
        bounced: baseBounced,
        deferred: baseDeferred,
        pushedCleanly: true,
      };
    }

    const push = pushLinearFastForward(ctx.worktreeDir, ctx.remote, ctx.mainBranch, candidateSha);
    if (push.ok) {
      markItemsLanded(ctx, appliedResult.applied);
      ctx.lastLandedSha = candidateSha;
      return {
        baseSha: candidateSha,
        landed: [...baseLanded, ...appliedItems],
        bounced: baseBounced,
        deferred: baseDeferred,
        pushedCleanly: true,
      };
    }

    if (push.nonFastForward) {
      if (ctx.pushRetriesRemaining <= 0) {
        throw new Error(
          `fast-forward push rejected after ${MAX_PUSH_RETRIES} retries due to concurrent updates on ${ctx.remote}/${ctx.mainBranch}`,
        );
      }
      ctx.pushRetriesRemaining -= 1;
      ctx.externalBaseRaces += 1;
      const freshBaseSha = fetchRemoteMain(ctx.repoRoot, ctx.remote, ctx.mainBranch);
      const retryRes = runBatchWithBisect(appliedItems, freshBaseSha, ctx, {
        skipCombinedCheck: false,
      });
      return {
        baseSha: retryRes.baseSha,
        landed: [...baseLanded, ...retryRes.landed],
        bounced: [...baseBounced, ...retryRes.bounced],
        deferred: [...baseDeferred, ...retryRes.deferred],
        pushedCleanly: retryRes.pushedCleanly,
      };
    }

    throw new Error(`fast-forward push to ${ctx.remote}/${ctx.mainBranch} failed: ${push.stderr}`);
  }

  // Gate failed -> FAIL CLOSED (never push!).
  if (appliedItems.length === 1) {
    markItemsBounced(ctx, [
      {
        item: appliedItems[0],
        reason: 'gate_failed',
        summary: gate.summary,
      },
    ]);
    return {
      baseSha,
      landed: baseLanded,
      bounced: [...baseBounced, appliedItems[0]],
      deferred: baseDeferred,
      pushedCleanly: false,
    };
  }

  return bisectSlice();
}

function runRefreshDevCommand(ctx, landedSha) {
  resetWorktreeClean(ctx.worktreeDir, landedSha);
  const env = cleanGitEnv(process.env);
  if (!env.CARGO_TARGET_DIR) {
    env.CARGO_TARGET_DIR = ctx.warmCargoTargetDir;
  }
  if (!env.ALAN_BUILD_OWNER) {
    env.ALAN_BUILD_OWNER = ctx.repoRoot;
  }
  env.ALAN_MQ_LANDED_SHA = landedSha;
  env.ALAN_MQ_REPO = ctx.repoRoot;
  env.ALAN_MQ_WORKTREE = ctx.worktreeDir;

  const result = spawnSync('sh', ['-c', ctx.refreshDevCmd], {
    cwd: ctx.worktreeDir,
    env,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  if (result.error) {
    return { ok: false, status: 1, output: result.error.message };
  }
  const output = [result.stdout, result.stderr].filter(Boolean).join('\n').trim();
  return {
    ok: result.status === 0 && !result.signal,
    status: result.status ?? 1,
    output: truncateSummary(output, 2000),
  };
}

export function drainQueue({
  repo = process.cwd(),
  stateDir,
  remote = DEFAULT_REMOTE,
  mainBranch = DEFAULT_MAIN_BRANCH,
  gateCmd = DEFAULT_GATE_CMD,
  refreshDevCmd = null,
  dryRun = false,
  maxBatches = Infinity,
}) {
  assertSafeGitName('remote', remote);
  assertSafeGitName('main-branch', mainBranch);
  if (maxBatches !== Infinity && (!Number.isInteger(maxBatches) || maxBatches < 1)) {
    throw new Error(`--max-batches must be a positive integer, got ${maxBatches}`);
  }

  const repoRoot = resolveRepoRoot(repo);
  const repoCommonDir = resolveRepoCommonDir(repoRoot);
  const resolvedStateDir = stateDir ? path.resolve(stateDir) : defaultStateDir(repoRoot);

  return withQueueLock(resolvedStateDir, dryRun ? 'drain --dry-run' : 'drain', () => {
    const state = loadQueueState(resolvedStateDir, repoCommonDir);
    const initialQueued = state.items.filter((i) => i.status === 'queued');
    if (initialQueued.length === 0) {
      return {
        state_dir: resolvedStateDir,
        dry_run: dryRun,
        batches: [],
        landed: [],
        bounced: [],
        remaining_queued: 0,
        gate_runs: 0,
        refresh_dev: { invoked: false, ok: null },
      };
    }

    const tmpParent = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-mq-wt-'));
    const worktreeDir = path.join(tmpParent, 'worktree');
    let worktreeCreated = false;

    try {
      let currentBaseSha = fetchRemoteMain(repoRoot, remote, mainBranch);
      runGit(repoRoot, ['worktree', 'add', '--detach', worktreeDir, currentBaseSha]);
      worktreeCreated = true;

      const ctx = {
        repoRoot,
        stateDir: resolvedStateDir,
        state,
        remote,
        mainBranch,
        gateCmd,
        refreshDevCmd,
        dryRun,
        worktreeDir,
        warmCargoTargetDir: resolveWarmCargoTargetDir(repoRoot, cleanGitEnv(process.env)),
        gateRuns: 0,
        lastLandedSha: null,
        pushRetriesRemaining: MAX_PUSH_RETRIES,
        externalBaseRaces: 0,
      };

      const batchSummaries = [];
      const allLanded = [];
      const allBounced = [];

      while (batchSummaries.length < maxBatches) {
        const queued = state.items.filter((item) => item.status === 'queued');
        if (queued.length === 0) break;

        if (!dryRun) {
          currentBaseSha = fetchRemoteMain(repoRoot, remote, mainBranch);
        }

        const batch = selectNextBatch(queued);
        const batchStartGateRuns = ctx.gateRuns;
        state.stats.total_batches_attempted += 1;
        ctx.pushRetriesRemaining = MAX_PUSH_RETRIES;

        const result = runBatchWithBisect(batch, currentBaseSha, ctx, { skipCombinedCheck: false });
        currentBaseSha = result.baseSha;

        allLanded.push(...result.landed);
        allBounced.push(...result.bounced);
        batchSummaries.push({
          batch_size: batch.length,
          is_core: Boolean(batch[0]?.classification?.is_core),
          item_ids: batch.map((i) => i.id),
          item_shas: batch.map((i) => i.sha),
          gate_runs: ctx.gateRuns - batchStartGateRuns,
          landed_ids: result.landed.map((i) => i.id),
          bounced_ids: result.bounced.map((i) => i.id),
          deferred_ids: result.deferred.map((i) => i.id),
        });
      }

      let refreshDev = { invoked: false, ok: null };
      if (!dryRun && ctx.lastLandedSha && refreshDevCmd) {
        const refreshResult = runRefreshDevCommand(ctx, ctx.lastLandedSha);
        refreshDev = {
          invoked: true,
          landed_sha: ctx.lastLandedSha,
          ok: refreshResult.ok,
          status: refreshResult.status,
          output: refreshResult.output,
        };
      }

      const remainingQueued = state.items.filter((item) => item.status === 'queued').length;
      return {
        state_dir: resolvedStateDir,
        dry_run: dryRun,
        remote,
        main_branch: mainBranch,
        final_head_sha: currentBaseSha,
        batches: batchSummaries,
        landed: allLanded.map((i) => ({ id: i.id, branch: i.branch, sha: i.sha, landed_sha: i.landed_sha })),
        bounced: allBounced.map((i) => ({
          id: i.id,
          branch: i.branch,
          sha: i.sha,
          bounce_reason: i.bounce_reason,
          failure_summary: i.failure_summary,
        })),
        remaining_queued: remainingQueued,
        gate_runs: ctx.gateRuns,
        refresh_dev: refreshDev,
      };
    } finally {
      if (worktreeCreated) {
        runGit(repoRoot, ['worktree', 'remove', '--force', worktreeDir], { allowFail: true });
      }
      fs.rmSync(tmpParent, { recursive: true, force: true });
      runGit(repoRoot, ['worktree', 'prune'], { allowFail: true });
    }
  });
}

export function getQueueStatus({ repo = process.cwd(), stateDir } = {}) {
  const repoRoot = resolveRepoRoot(repo);
  const repoCommonDir = resolveRepoCommonDir(repoRoot);
  const resolvedStateDir = stateDir ? path.resolve(stateDir) : defaultStateDir(repoRoot);
  const state = loadQueueState(resolvedStateDir, repoCommonDir);

  const lockInfo = readLockFile(path.join(resolvedStateDir, 'queue.lock'));
  const locked = lockInfo.exists && !isLockStale(lockInfo, STALE_CORRUPT_LOCK_AGE_MS);
  const queued = state.items.filter((i) => i.status === 'queued');
  const landed = state.items.filter((i) => i.status === 'landed');
  const bounced = state.items.filter((i) => i.status === 'bounced');

  return {
    schema_version: state.schema_version,
    state_dir: resolvedStateDir,
    repo_common_dir: state.repo_common_dir,
    updated_at: state.updated_at,
    locked,
    lock: locked ? lockInfo.parsed : null,
    counts: {
      queued: queued.length,
      landed: landed.length,
      bounced: bounced.length,
      total: state.items.length,
    },
    stats: state.stats,
    queued,
    landed,
    bounced,
    items: state.items,
  };
}

function formatHumanStatus(status) {
  const lines = [
    `Alan Merge Queue (${status.state_dir})`,
    `Lock: ${status.locked ? `ACTIVE (pid ${status.lock?.pid}, ${status.lock?.command})` : 'idle'}`,
    `Counts: ${status.counts.queued} queued, ${status.counts.landed} landed, ${status.counts.bounced} bounced (${status.stats.total_gate_runs} total gate runs)`,
  ];
  for (const [label, list] of [
    ['Queued', status.queued],
    ['Landed', status.landed],
    ['Bounced', status.bounced],
  ]) {
    if (list.length === 0) continue;
    lines.push(`\n${label}:`);
    for (const item of list) {
      const mode = item.classification?.is_core ? 'core/solo' : 'normal';
      const detail =
        item.status === 'landed'
          ? ` -> ${item.landed_sha?.slice(0, 12)}`
          : item.status === 'bounced'
            ? ` [${item.bounce_reason}] ${(item.failure_summary || '').split('\n')[0]}`
            : '';
      lines.push(`  - ${item.id} ${item.branch} (${item.sha.slice(0, 12)}, ${mode})${detail}`);
    }
  }
  return lines.join('\n');
}

function printUsage() {
  console.log(
    [
      'Usage: node scripts/merge-queue.mjs <command> [options]',
      '',
      'Commands:',
      '  classify --base <ref> --head <ref> [--repo <path>]',
      '  enqueue  --branch <branch> [--sha <sha>] --receipt <path> [--base <ref>] [--remote origin] [--main-branch main] [--allowlist <path>] [--state-dir <dir>] [--repo <path>] [--json]',
      '  drain    [--state-dir <dir>] [--repo <path>] [--remote origin] [--main-branch main] [--gate-cmd <cmd>] [--refresh-dev-cmd <cmd>] [--max-batches <n>] [--dry-run] [--json]',
      '  status   [--state-dir <dir>] [--repo <path>] [--json]',
    ].join('\n'),
  );
}

export function main(argv = process.argv.slice(2)) {
  if (argv.length === 0 || argv[0] === '--help' || argv[0] === '-h' || argv[0] === 'help') {
    printUsage();
    return 0;
  }

  const [command, ...rest] = argv;
  if (command === 'classify') {
    const { values } = parseArgs({
      args: rest,
      options: {
        base: { type: 'string', default: 'origin/main' },
        head: { type: 'string', default: 'HEAD' },
        repo: { type: 'string' },
        json: { type: 'boolean', default: true },
        help: { type: 'boolean', short: 'h', default: false },
      },
    });
    if (values.help) {
      printUsage();
      return 0;
    }
    const repoRoot = resolveRepoRoot(values.repo ?? process.cwd());
    const result = classifyRange(repoRoot, values.base, values.head);
    console.log(JSON.stringify(result, null, 2));
    return 0;
  }

  if (command === 'enqueue') {
    const { values } = parseArgs({
      args: rest,
      options: {
        branch: { type: 'string' },
        sha: { type: 'string' },
        receipt: { type: 'string' },
        base: { type: 'string' },
        remote: { type: 'string', default: DEFAULT_REMOTE },
        'main-branch': { type: 'string', default: DEFAULT_MAIN_BRANCH },
        allowlist: { type: 'string' },
        'state-dir': { type: 'string' },
        repo: { type: 'string' },
        json: { type: 'boolean', default: false },
        help: { type: 'boolean', short: 'h', default: false },
      },
    });
    if (values.help) {
      printUsage();
      return 0;
    }
    const result = enqueueItem({
      repo: values.repo ?? process.cwd(),
      stateDir: values['state-dir'],
      branch: values.branch,
      sha: values.sha,
      receiptPath: values.receipt,
      baseRef: values.base,
      remote: values.remote,
      mainBranch: values['main-branch'],
      allowlistPath: values.allowlist,
    });
    if (values.json) {
      console.log(JSON.stringify(result, null, 2));
    } else if (result.action === 'duplicate') {
      console.log(
        `Deduplicated (${result.reason}): ${result.item.id} ${result.item.branch} (${result.item.sha.slice(0, 12)})`,
      );
    } else {
      const mode = result.item.classification.is_core ? 'core/solo' : `batch<=${MAX_BATCH_SIZE}`;
      console.log(
        `Enqueued ${result.item.id}: ${result.item.branch} (${result.item.sha.slice(0, 12)}, ${mode})`,
      );
    }
    return 0;
  }

  if (command === 'drain') {
    const { values } = parseArgs({
      args: rest,
      options: {
        'state-dir': { type: 'string' },
        repo: { type: 'string' },
        remote: { type: 'string', default: DEFAULT_REMOTE },
        'main-branch': { type: 'string', default: DEFAULT_MAIN_BRANCH },
        'gate-cmd': { type: 'string', default: DEFAULT_GATE_CMD },
        'refresh-dev-cmd': { type: 'string' },
        'max-batches': { type: 'string' },
        'dry-run': { type: 'boolean', default: false },
        json: { type: 'boolean', default: false },
        help: { type: 'boolean', short: 'h', default: false },
      },
    });
    if (values.help) {
      printUsage();
      return 0;
    }
    let maxBatches = Infinity;
    if (values['max-batches'] !== undefined) {
      if (!/^\d+$/.test(values['max-batches'].trim())) {
        throw new Error(`--max-batches must be a positive integer, got ${JSON.stringify(values['max-batches'])}`);
      }
      maxBatches = Number.parseInt(values['max-batches'].trim(), 10);
    }
    const result = drainQueue({
      repo: values.repo ?? process.cwd(),
      stateDir: values['state-dir'],
      remote: values.remote,
      mainBranch: values['main-branch'],
      gateCmd: values['gate-cmd'],
      refreshDevCmd: values['refresh-dev-cmd'] ?? null,
      dryRun: values['dry-run'],
      maxBatches,
    });
    if (values.json) {
      console.log(JSON.stringify(result, null, 2));
    } else {
      console.log(
        `Drain complete${result.dry_run ? ' (dry-run)' : ''}: ` +
          `${result.landed.length} landed, ${result.bounced.length} bounced, ` +
          `${result.remaining_queued} queued, ${result.gate_runs} gate run(s)`,
      );
    }
    if (result.refresh_dev.invoked && !result.refresh_dev.ok) {
      console.error(`error: refresh-dev-cmd failed: ${result.refresh_dev.output}`);
      return 1;
    }
    return 0;
  }

  if (command === 'status') {
    const { values } = parseArgs({
      args: rest,
      options: {
        'state-dir': { type: 'string' },
        repo: { type: 'string' },
        json: { type: 'boolean', default: false },
        help: { type: 'boolean', short: 'h', default: false },
      },
    });
    if (values.help) {
      printUsage();
      return 0;
    }
    const status = getQueueStatus({
      repo: values.repo ?? process.cwd(),
      stateDir: values['state-dir'],
    });
    if (values.json) {
      console.log(JSON.stringify(status, null, 2));
    } else {
      console.log(formatHumanStatus(status));
    }
    return 0;
  }

  throw new Error(`unknown command: ${command}`);
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    process.exitCode = main();
  } catch (err) {
    console.error('error:', err.message);
    process.exitCode = 1;
  }
}
