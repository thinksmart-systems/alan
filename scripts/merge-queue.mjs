#!/usr/bin/env node
// Local Apple Silicon single-writer Merge Queue CLI entrypoint and public facade.
// Cohesive modules live under scripts/merge-queue/{git,state,admission,drain}.mjs.
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';
import {
  CORE_EXACT_FILES,
  CORE_PATH_PREFIXES,
  DEFAULT_GATE_CMD,
  DEFAULT_MAIN_BRANCH,
  DEFAULT_REMOTE,
  MAX_BATCH_SIZE,
  MAX_PUSH_RETRIES,
  classifyChangedPaths,
  classifyRange,
  isCorePath,
  normalizeRepoPath,
  resolveCommit,
  resolveRepoCommonDir,
  resolveRepoRoot,
} from './merge-queue/git.mjs';
import {
  QUEUE_SCHEMA_VERSION,
  QueueLockError,
  acquireQueueLock,
  createEmptyState,
  defaultStateDir,
  isPidAlive,
  loadQueueState,
  queueStatePath,
  saveQueueState,
  withQueueLock,
  writeJsonAtomic,
} from './merge-queue/state.mjs';
import {
  AdmissionError,
  enqueueItem,
  getQueueStatus,
  verifyAdmissionReceipt,
  verifyReviewedRangeCoverage,
} from './merge-queue/admission.mjs';
import { drainQueue, selectNextBatch } from './merge-queue/drain.mjs';

export {
  AdmissionError,
  CORE_EXACT_FILES,
  CORE_PATH_PREFIXES,
  DEFAULT_GATE_CMD,
  DEFAULT_MAIN_BRANCH,
  DEFAULT_REMOTE,
  MAX_BATCH_SIZE,
  MAX_PUSH_RETRIES,
  QUEUE_SCHEMA_VERSION,
  QueueLockError,
  acquireQueueLock,
  classifyChangedPaths,
  classifyRange,
  createEmptyState,
  defaultStateDir,
  drainQueue,
  enqueueItem,
  getQueueStatus,
  isCorePath,
  isPidAlive,
  loadQueueState,
  normalizeRepoPath,
  queueStatePath,
  resolveCommit,
  resolveRepoCommonDir,
  resolveRepoRoot,
  saveQueueState,
  selectNextBatch,
  verifyAdmissionReceipt,
  verifyReviewedRangeCoverage,
  withQueueLock,
  writeJsonAtomic,
};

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
    console.log(JSON.stringify(classifyRange(repoRoot, values.base, values.head), null, 2));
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
        throw new Error(
          `--max-batches must be a positive integer, got ${JSON.stringify(values['max-batches'])}`,
        );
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
    console.log(values.json ? JSON.stringify(status, null, 2) : formatHumanStatus(status));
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
