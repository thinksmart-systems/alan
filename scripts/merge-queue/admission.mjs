// Fail-closed blind-review admission, reviewed-range coverage verification,
// queue deduplication, and read-only status reporting.
import fs from 'node:fs';
import path from 'node:path';
import { loadFlagshipAllowlist, verifyBlindReviewReceipt } from '../blind-review.mjs';
import {
  DEFAULT_MAIN_BRANCH,
  DEFAULT_REMOTE,
  assertSafeGitName,
  classifyChangedPaths,
  isAncestor,
  resolveCommit,
  resolveMergeBase,
  resolveRepoCommonDir,
  resolveRepoRoot,
  runGit,
} from './git.mjs';
import {
  defaultStateDir,
  inspectQueueLock,
  loadQueueState,
  saveQueueState,
  withQueueLock,
} from './state.mjs';

export class AdmissionError extends Error {
  constructor(message) {
    super(message);
    this.name = 'AdmissionError';
  }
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

// Verify that the blind-review receipt's reviewed range (merge-base(receipt.base_sha, candidateSha)..candidateSha)
// covers every commit in the landing range (mergeBase..candidateSha).
export function verifyReviewedRangeCoverage(repoRoot, receipt, mergeBase, candidateSha, landingCommits) {
  if (typeof receipt.base_sha !== 'string' || !receipt.base_sha.trim()) {
    throw new AdmissionError(
      'blind-review receipt must include base_sha so full landing-range coverage can be verified',
    );
  }
  let receiptBaseSha;
  try {
    receiptBaseSha = resolveCommit(repoRoot, receipt.base_sha, 'receipt.base_sha');
  } catch (err) {
    throw new AdmissionError(`blind-review receipt base_sha is invalid: ${err.message}`);
  }
  const reviewedMergeBase = resolveMergeBase(repoRoot, receiptBaseSha, candidateSha);
  if (!reviewedMergeBase) {
    throw new AdmissionError(
      `blind-review receipt base_sha ${receiptBaseSha} shares no common ancestor with candidate ${candidateSha}`,
    );
  }
  const reviewedCommits = new Set(
    runGit(repoRoot, ['rev-list', `${reviewedMergeBase}..${candidateSha}`])
      .stdout.split('\n')
      .map((line) => line.trim())
      .filter(Boolean),
  );
  const unreviewed = landingCommits.filter((sha) => !reviewedCommits.has(sha));
  if (!isAncestor(repoRoot, reviewedMergeBase, mergeBase) || unreviewed.length > 0) {
    throw new AdmissionError(
      `blind-review receipt base_sha ${receiptBaseSha} (reviewed merge-base ${reviewedMergeBase}) ` +
        `does not cover the full landing range ${mergeBase}..${candidateSha}; ` +
        `unreviewed commit(s): ${unreviewed.join(', ') || 'base mismatch'}`,
    );
  }
  return { receiptBaseSha, reviewedMergeBase };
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
    throw new AdmissionError(
      `cannot read blind-review receipt at ${resolvedReceiptPath}: ${err.message}`,
    );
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
    if (!isAncestor(repoRoot, candidateSha, branchSha)) {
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
    const mergeBase = resolveMergeBase(repoRoot, baseSha, candidateSha);
    if (!mergeBase) {
      throw new AdmissionError(
        `candidate ${candidateSha} shares no common ancestor with base ${resolvedBaseRef}`,
      );
    }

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

    const { receiptBaseSha, reviewedMergeBase } = verifyReviewedRangeCoverage(
      repoRoot,
      receipt,
      mergeBase,
      candidateSha,
      commitShas,
    );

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
      reviewed_merge_base: reviewedMergeBase,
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
        base_sha: receiptBaseSha,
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

export function getQueueStatus({ repo = process.cwd(), stateDir } = {}) {
  const repoRoot = resolveRepoRoot(repo);
  const repoCommonDir = resolveRepoCommonDir(repoRoot);
  const resolvedStateDir = stateDir ? path.resolve(stateDir) : defaultStateDir(repoRoot);
  const state = loadQueueState(resolvedStateDir, repoCommonDir);
  const { locked, lock } = inspectQueueLock(resolvedStateDir);

  const queued = state.items.filter((i) => i.status === 'queued');
  const landed = state.items.filter((i) => i.status === 'landed');
  const bounced = state.items.filter((i) => i.status === 'bounced');

  return {
    schema_version: state.schema_version,
    state_dir: resolvedStateDir,
    repo_common_dir: state.repo_common_dir,
    updated_at: state.updated_at,
    locked,
    lock,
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
