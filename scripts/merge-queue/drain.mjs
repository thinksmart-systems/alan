// Single-writer batch execution, linear replay, fail-closed O(log N) bisect,
// strictly linear fast-forward push, and alan-dev refresh.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import {
  DEFAULT_GATE_CMD,
  DEFAULT_MAIN_BRANCH,
  DEFAULT_REMOTE,
  MAX_BATCH_SIZE,
  MAX_PUSH_RETRIES,
  assertSafeGitName,
  classifyChangedPaths,
  cleanGitEnv,
  commitParents,
  fetchRemoteMain,
  gitCommitterArgs,
  gitOut,
  isAncestor,
  listUnmergedFiles,
  resetWorktreeClean,
  resolveMergeBase,
  resolveRepoCommonDir,
  resolveRepoRoot,
  resolveWarmCargoTargetDir,
  runGit,
} from './git.mjs';
import { defaultStateDir, loadQueueState, saveQueueState, withQueueLock } from './state.mjs';

const MAX_FAILURE_SUMMARY_CHARS = 4000;
const BUNDLED_LAYER_B_SCRIPT = fileURLToPath(new URL('./layer_b.mjs', import.meta.url));

export function selectNextBatch(queuedItems) {
  if (!queuedItems.length) return [];
  const first = queuedItems[0];
  if (first.classification?.is_core) return [first];
  const batch = [];
  for (const item of queuedItems) {
    if (item.classification?.is_core) break;
    batch.push(item);
    if (batch.length >= MAX_BATCH_SIZE) break;
  }
  return batch;
}

function resolveNonAncestorCommits(repoRoot, baseSha, item) {
  if (isAncestor(repoRoot, item.sha, baseSha)) return [];
  const revList = runGit(repoRoot, ['rev-list', '--reverse', `${baseSha}..${item.sha}`]);
  return revList.stdout
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
}

function truncateSummary(text, maxChars = MAX_FAILURE_SUMMARY_CHARS) {
  const cleaned = String(text || '').trim();
  if (cleaned.length <= maxChars) return cleaned;
  return `...[truncated]...\n${cleaned.slice(cleaned.length - maxChars)}`;
}

function verifyCommitsCoveredByReceipt(repoRoot, item, commits) {
  if (
    item.receipt?.head_sha !== item.sha ||
    item.receipt?.decision !== 'approve' ||
    typeof item.receipt?.base_sha !== 'string' ||
    !item.receipt.base_sha.trim()
  ) {
    return {
      ok: false,
      reason: 'invalid_receipt_binding',
      summary: `queued item ${item.id} receipt head_sha/base_sha/decision is invalid for ${item.sha}`,
    };
  }
  const reviewedMergeBase =
    item.reviewed_merge_base || resolveMergeBase(repoRoot, item.receipt.base_sha, item.sha);
  if (!reviewedMergeBase) {
    return {
      ok: false,
      reason: 'unreviewed_commits',
      summary: `cannot resolve reviewed merge-base for ${item.id} (${item.receipt.base_sha}..${item.sha})`,
    };
  }
  const reviewedSet = new Set(
    runGit(repoRoot, ['rev-list', `${reviewedMergeBase}..${item.sha}`])
      .stdout.split('\n')
      .map((line) => line.trim())
      .filter(Boolean),
  );
  const unreviewed = commits.filter((sha) => !reviewedSet.has(sha));
  if (unreviewed.length > 0) {
    return {
      ok: false,
      reason: 'unreviewed_commits',
      summary: `queued item ${item.id} would replay commit(s) outside reviewed range ${reviewedMergeBase}..${item.sha}: ${unreviewed.join(', ')}`,
    };
  }
  return { ok: true };
}

function applySingleItemLinearly(repoRoot, worktreeDir, remoteBaseSha, currentHead, item) {
  const existsRes = runGit(
    repoRoot,
    ['rev-parse', '--verify', '--end-of-options', `${item.sha}^{commit}`],
    { allowFail: true },
  );
  if (!existsRes.ok) {
    return {
      status: 'conflict',
      reason: 'missing_commit',
      summary: `queued commit ${item.sha} (${item.branch}) is no longer present in the repository`,
    };
  }

  // Replay all non-ancestor commits against the actual current tree rather than dropping
  // historical patch-id matches (which would falsely skip commits whose main-side copy was reverted).
  const nonAncestorRemote = resolveNonAncestorCommits(repoRoot, remoteBaseSha, item);
  if (nonAncestorRemote.length === 0) {
    return { status: 'already_on_main', headSha: remoteBaseSha };
  }

  const coverage = verifyCommitsCoveredByReceipt(repoRoot, item, nonAncestorRemote);
  if (!coverage.ok) {
    return { status: 'conflict', reason: coverage.reason, summary: coverage.summary };
  }

  const commits = resolveNonAncestorCommits(repoRoot, currentHead, item);
  if (commits.length === 0) {
    // Ancestor of an earlier tentative item in this batch (e.g. descendant followed by ancestor).
    // Keep attached to the batch so it is marked landed ONLY after push succeeds.
    return { status: 'subsumed_by_batch', headSha: currentHead };
  }

  let head = currentHead;
  let appliedCount = 0;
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
      runGit(worktreeDir, ['reset', '--hard', commitSha]);
      head = commitSha;
      appliedCount += 1;
      continue;
    }

    const pick = runGit(worktreeDir, [...cfgArgs, 'cherry-pick', '--no-edit', commitSha], {
      allowFail: true,
    });
    if (pick.ok) {
      head = gitOut(worktreeDir, ['rev-parse', 'HEAD']);
      appliedCount += 1;
      continue;
    }

    const unmerged = listUnmergedFiles(worktreeDir);
    const stagedEmpty =
      unmerged.length === 0 &&
      runGit(worktreeDir, ['diff', '--cached', '--quiet'], { allowFail: true }).ok;

    if (
      stagedEmpty &&
      /previous cherry-pick is now empty|nothing to commit/i.test(pick.stdout + pick.stderr)
    ) {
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
    return { status: 'conflict', reason: 'merge_conflict', summary: conflictDetail };
  }

  if (appliedCount === 0) {
    return currentHead === remoteBaseSha
      ? { status: 'already_on_main', headSha: remoteBaseSha }
      : { status: 'subsumed_by_batch', headSha: currentHead };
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
    const outcome = applySingleItemLinearly(repoRoot, worktreeDir, baseSha, headBeforeItem, item);
    if (outcome.status === 'already_on_main') {
      alreadyOnMain.push({ item, headSha: outcome.headSha });
    } else if (outcome.status === 'applied' || outcome.status === 'subsumed_by_batch') {
      headSha = outcome.headSha;
      applied.push({ item, headSha });
    } else if (outcome.reason !== 'merge_conflict' || headBeforeItem === baseSha) {
      bouncedConflicts.push({
        item,
        reason: outcome.reason || 'merge_conflict',
        summary: outcome.summary,
      });
    } else {
      deferredConflicts.push(item);
    }
  }

  return { applied, alreadyOnMain, bouncedConflicts, deferredConflicts, headSha };
}

function buildGateEnv(ctx, baseSha, candidateSha, items) {
  const env = cleanGitEnv(process.env);
  if (!env.CARGO_TARGET_DIR) env.CARGO_TARGET_DIR = ctx.warmCargoTargetDir;
  if (!env.ALAN_QUALITY_TARGET_DIR) {
    env.ALAN_QUALITY_TARGET_DIR = path.join(env.CARGO_TARGET_DIR, 'quality-gate');
  }
  if (!env.ALAN_BUILD_OWNER) env.ALAN_BUILD_OWNER = ctx.repoRoot;
  env.ALAN_MQ_CANDIDATE_SHA = candidateSha;
  env.ALAN_MQ_BASE_SHA = baseSha;
  env.ALAN_MQ_BATCH_SIZE = String(items.length);
  env.ALAN_MQ_ITEM_SHAS = items.map((i) => i.sha).join(',');
  env.ALAN_MQ_IS_CORE = items.some((i) => i.classification?.is_core) ? '1' : '0';
  return env;
}

function classifyItemAgainstBase(repoRoot, baseSha, item) {
  const existsRes = runGit(
    repoRoot,
    ['rev-parse', '--verify', '--end-of-options', `${item.sha}^{commit}`],
    { allowFail: true },
  );
  if (!existsRes.ok) return item.classification;
  const commits = resolveNonAncestorCommits(repoRoot, baseSha, item);
  if (commits.length === 0) return item.classification;
  const files = [];
  for (const commitSha of commits) {
    const out = runGit(
      repoRoot,
      [
        'diff-tree',
        '--no-commit-id',
        '--name-only',
        '-r',
        '-z',
        '--no-renames',
        '--root',
        '-m',
        '--first-parent',
        commitSha,
      ],
      { allowFail: true },
    ).stdout;
    files.push(...out.split('\0').filter(Boolean));
  }
  const classified = classifyChangedPaths(files);
  return {
    is_core: classified.is_core,
    batch_limit: classified.batch_limit,
    core_paths: classified.core_paths,
    changed_files: classified.changed_files,
  };
}

function runGateCommand(ctx, baseSha, candidateSha, items) {
  const env = buildGateEnv(ctx, baseSha, candidateSha, items);
  const start = performance.now();
  let result;
  if (ctx.gateCmd === DEFAULT_GATE_CMD) {
    const candidateLayerB = path.join(ctx.worktreeDir, 'scripts', 'merge-queue', 'layer_b.mjs');
    const scriptPath = fs.existsSync(candidateLayerB) ? candidateLayerB : BUNDLED_LAYER_B_SCRIPT;
    result = spawnSync(process.execPath, [scriptPath], {
      cwd: ctx.worktreeDir,
      env,
      encoding: 'utf8',
      maxBuffer: 64 * 1024 ** 2,
    });
  } else {
    result = spawnSync('sh', ['-c', ctx.gateCmd], {
      cwd: ctx.worktreeDir,
      env,
      encoding: 'utf8',
      maxBuffer: 64 * 1024 ** 2,
    });
  }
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
  return { ok, status: result.status ?? 1, signal: result.signal ?? null, durationMs, summary };
}

function verifyLinearFastForwardInvariant(worktreeDir, baseSha, candidateSha) {
  if (!isAncestor(worktreeDir, baseSha, candidateSha)) {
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
  const res = runGit(worktreeDir, ['push', remote, `${candidateSha}:refs/heads/${mainBranch}`], {
    allowFail: true,
  });
  if (res.ok) return { ok: true };
  const combined = `${res.stderr}\n${res.stdout}`;
  const nonFastForward = /non-fast-forward|fetch first|\[rejected\]/i.test(combined);
  return { ok: false, nonFastForward, stderr: combined.trim() };
}

function persistIfReal(ctx) {
  if (!ctx.dryRun) saveQueueState(ctx.stateDir, ctx.state);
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
    return { baseSha, landed: [], bounced: [], deferred: [], pushedCleanly: true };
  }

  const appliedResult = applyItemsToWorktree(ctx.repoRoot, ctx.worktreeDir, baseSha, items);

  if (appliedResult.alreadyOnMain.length > 0) markItemsLanded(ctx, appliedResult.alreadyOnMain);
  if (appliedResult.bouncedConflicts.length > 0) markItemsBounced(ctx, appliedResult.bouncedConflicts);

  const baseLanded = appliedResult.alreadyOnMain.map((e) => e.item);
  const baseBounced = appliedResult.bouncedConflicts.map((e) => e.item);
  const baseDeferred = appliedResult.deferredConflicts;

  if (appliedResult.applied.length === 0) {
    return { baseSha, landed: baseLanded, bounced: baseBounced, deferred: baseDeferred, pushedCleanly: true };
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

  if (skipCombinedCheck && appliedItems.length >= 2) return bisectSlice();

  const candidateSha = appliedResult.headSha;
  const gate = runGateCommand(ctx, baseSha, candidateSha, appliedItems);
  ctx.gateRuns += 1;
  ctx.state.stats.total_gate_runs += 1;
  for (const item of appliedItems) item.gate_runs = (item.gate_runs || 0) + 1;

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
      const retryRes = runBatchWithBisect(appliedItems, freshBaseSha, ctx, { skipCombinedCheck: false });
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

  // Gate failed -> fail closed without pushing.
  if (appliedItems.length === 1) {
    markItemsBounced(ctx, [{ item: appliedItems[0], reason: 'gate_failed', summary: gate.summary }]);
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
  if (!env.CARGO_TARGET_DIR) env.CARGO_TARGET_DIR = ctx.warmCargoTargetDir;
  if (!env.ALAN_BUILD_OWNER) env.ALAN_BUILD_OWNER = ctx.repoRoot;
  env.ALAN_MQ_LANDED_SHA = landedSha;
  env.ALAN_MQ_REPO = ctx.repoRoot;
  env.ALAN_MQ_WORKTREE = ctx.worktreeDir;

  const result = spawnSync('sh', ['-c', ctx.refreshDevCmd], {
    cwd: ctx.worktreeDir,
    env,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 ** 2,
  });
  if (result.error) return { ok: false, status: 1, output: result.error.message };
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
    if (!state.items.some((i) => i.status === 'queued')) {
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
        if (!dryRun) currentBaseSha = fetchRemoteMain(repoRoot, remote, mainBranch);

        // Recompute classification against the exact commits drain will replay onto currentBaseSha
        // so enqueuing with a newer unlanded --base can never bypass core-path solo isolation.
        for (const item of queued) {
          item.classification = classifyItemAgainstBase(repoRoot, currentBaseSha, item);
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
        remaining_queued: state.items.filter((item) => item.status === 'queued').length,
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
