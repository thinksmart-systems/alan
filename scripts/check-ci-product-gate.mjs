#!/usr/bin/env node
// Check whether `ci.yml` on `main` (event=push) has already passed—or is
// currently running—the exact-SHA `product / Desktop E2E and Agent behavior`
// gate so `_release-build.yml` avoids spinning up a duplicate `macos-latest`
// runner on the same commit.
//
// Fail-closed semantics:
//   - Only trusts `ci.yml` runs where `head_sha == targetSha`,
//     `head_branch == "main"`, and `event == "push"`.
//   - If `product / Desktop E2E and Agent behavior` completed with `success`,
//     outputs `reused=true` and exits 0.
//   - If `product / Desktop E2E and Agent behavior` completed with failure /
//     cancelled / timed_out (on the latest matching run, with no passing run),
//     exits non-zero (fail closed — blocks release publish immediately!).
//   - If `product` was skipped, no matching `ci.yml` run appeared within the
//     grace window, ref is not `refs/heads/main`, or GitHub API is unavailable,
//     outputs `reused=false` and exits 0 so `_release-build.yml` falls back to
//     running `_product-gate.yml` directly on `macos-latest`.
//
// Pure Node 24 ESM (node:* built-ins only).
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';

export const PRODUCT_JOB_NAME = 'product / Desktop E2E and Agent behavior';
export const PRODUCT_SKIPPED_JOB_NAME = 'product';

const FAILURE_CONCLUSIONS = new Set([
  'failure',
  'cancelled',
  'timed_out',
  'action_required',
  'startup_failure',
  'stale',
]);

const ACTIVE_STATUSES = new Set([
  'queued',
  'in_progress',
  'waiting',
  'pending',
  'requested',
]);

function normalizeSha(raw) {
  const sha = String(raw ?? '').trim().toLowerCase();
  if (!/^[0-9a-f]{40}$/.test(sha)) {
    throw new Error(`Invalid target SHA (expected 40-char hex): ${raw}`);
  }
  return sha;
}

/**
 * Pure decision function over `ci.yml` workflow runs and per-run job lists.
 *
 * @param {object} params
 * @param {string} params.targetSha - 40-char hex commit SHA
 * @param {string} params.gitRef - Workflow ref (e.g. `refs/heads/main`)
 * @param {Array<object>} params.runs - `workflow_runs` array from GitHub API
 * @param {(runId: number) => Array<object>} params.getJobs - returns `jobs` array for a run ID
 * @returns {{ state: 'reused'|'fallback'|'wait'|'failed', reason: string, ci_run_id: string, ci_job_id: string }}
 */
export function evaluateCiProductGate({ targetSha, gitRef, runs, getJobs }) {
  const sha = normalizeSha(targetSha);
  if (String(gitRef ?? '').trim() !== 'refs/heads/main') {
    return { state: 'fallback', reason: 'non_main_ref', ci_run_id: '', ci_job_id: '' };
  }

  const matching = (runs ?? [])
    .filter(
      (run) =>
        String(run?.head_sha ?? '').trim().toLowerCase() === sha &&
        run?.head_branch === 'main' &&
        run?.event === 'push',
    )
    .sort((a, b) => {
      const ta = Date.parse(a?.created_at ?? '') || 0;
      const tb = Date.parse(b?.created_at ?? '') || 0;
      if (tb !== ta) return tb - ta;
      return Number(b?.id ?? 0) - Number(a?.id ?? 0);
    });

  if (matching.length === 0) {
    return { state: 'wait', reason: 'waiting_for_ci_run', ci_run_id: '', ci_job_id: '' };
  }

  // First check whether ANY matching push/main run on exact targetSha has a completed passing product gate.
  const jobsCache = new Map();
  const loadJobs = (runId) => {
    if (!jobsCache.has(runId)) jobsCache.set(runId, getJobs(runId) ?? []);
    return jobsCache.get(runId);
  };

  for (const run of matching) {
    const jobs = loadJobs(run.id);
    const passed = jobs.find(
      (job) =>
        job?.name === PRODUCT_JOB_NAME &&
        job?.status === 'completed' &&
        job?.conclusion === 'success',
    );
    if (passed) {
      return {
        state: 'reused',
        reason: 'ci_product_gate_passed',
        ci_run_id: String(run.id),
        ci_job_id: String(passed.id ?? ''),
      };
    }
  }

  // Otherwise inspect the newest matching run.
  const latest = matching[0];
  const latestJobs = loadJobs(latest.id);
  const productJob = latestJobs.find((job) => job?.name === PRODUCT_JOB_NAME);

  if (productJob) {
    if (productJob.status === 'completed') {
      if (productJob.conclusion === 'success') {
        return {
          state: 'reused',
          reason: 'ci_product_gate_passed',
          ci_run_id: String(latest.id),
          ci_job_id: String(productJob.id ?? ''),
        };
      }
      if (productJob.conclusion === 'skipped') {
        return {
          state: 'fallback',
          reason: 'ci_product_skipped',
          ci_run_id: String(latest.id),
          ci_job_id: String(productJob.id ?? ''),
        };
      }
      if (FAILURE_CONCLUSIONS.has(productJob.conclusion)) {
        return {
          state: 'failed',
          reason: `ci_product_${productJob.conclusion}`,
          ci_run_id: String(latest.id),
          ci_job_id: String(productJob.id ?? ''),
        };
      }
      return {
        state: 'failed',
        reason: `ci_product_unexpected_${productJob.conclusion ?? 'unknown'}`,
        ci_run_id: String(latest.id),
        ci_job_id: String(productJob.id ?? ''),
      };
    }
    return {
      state: 'wait',
      reason: `ci_product_${productJob.status ?? 'in_progress'}`,
      ci_run_id: String(latest.id),
      ci_job_id: String(productJob.id ?? ''),
    };
  }

  const skippedProduct = latestJobs.find(
    (job) =>
      job?.name === PRODUCT_SKIPPED_JOB_NAME &&
      job?.status === 'completed' &&
      job?.conclusion === 'skipped',
  );
  if (skippedProduct) {
    return {
      state: 'fallback',
      reason: 'ci_product_skipped',
      ci_run_id: String(latest.id),
      ci_job_id: String(skippedProduct.id ?? ''),
    };
  }

  if (latest.status === 'completed') {
    // CI completed without running the product job (e.g. changes skipped product or failed early).
    return {
      state: 'fallback',
      reason: 'ci_completed_without_product',
      ci_run_id: String(latest.id),
      ci_job_id: '',
    };
  }

  if (ACTIVE_STATUSES.has(latest.status)) {
    return {
      state: 'wait',
      reason: 'waiting_for_ci_product_job',
      ci_run_id: String(latest.id),
      ci_job_id: '',
    };
  }

  return {
    state: 'fallback',
    reason: `ci_unexpected_status_${latest.status ?? 'unknown'}`,
    ci_run_id: String(latest.id),
    ci_job_id: '',
  };
}

function ghApiJson(endpoint) {
  const out = execFileSync('gh', ['api', endpoint], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  });
  return JSON.parse(out);
}

function sleepMs(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export async function pollCiProductGate({
  repo,
  targetSha,
  gitRef,
  eventName = 'push',
  pollIntervalSeconds = 15,
  noRunGraceSeconds = 45,
  maxWaitSeconds = 3000,
  fetchRuns = (r, sha) =>
    ghApiJson(`repos/${r}/actions/workflows/ci.yml/runs?head_sha=${sha}&event=push&branch=main&per_page=10`)
      ?.workflow_runs ?? [],
  fetchJobs = (r, runId) =>
    ghApiJson(`repos/${r}/actions/runs/${runId}/jobs?per_page=100`)?.jobs ?? [],
  sleep = sleepMs,
  now = () => Date.now(),
}) {
  const sha = normalizeSha(targetSha);
  if (String(gitRef ?? '').trim() !== 'refs/heads/main') {
    return { reused: false, failed: false, reason: 'non_main_ref', ci_run_id: '', ci_job_id: '' };
  }

  const startMs = now();
  const graceMs = eventName === 'push' ? noRunGraceSeconds * 1000 : 0;
  const maxWaitMs = maxWaitSeconds * 1000;
  let consecutiveApiErrors = 0;

  while (true) {
    let decision;
    try {
      const runs = await fetchRuns(repo, sha);
      const jobsByRun = new Map();
      for (const run of runs) {
        if (
          String(run?.head_sha ?? '').trim().toLowerCase() === sha &&
          run?.head_branch === 'main' &&
          run?.event === 'push'
        ) {
          jobsByRun.set(run.id, await fetchJobs(repo, run.id));
        }
      }
      consecutiveApiErrors = 0;
      decision = evaluateCiProductGate({
        targetSha: sha,
        gitRef,
        runs,
        getJobs: (id) => jobsByRun.get(id) ?? [],
      });
    } catch (err) {
      consecutiveApiErrors += 1;
      console.error(`warning: GitHub API poll error (${consecutiveApiErrors}/3): ${err.message}`);
      if (consecutiveApiErrors >= 3) {
        return {
          reused: false,
          failed: false,
          reason: 'api_unavailable_fallback',
          ci_run_id: '',
          ci_job_id: '',
        };
      }
      await sleep(Math.min(pollIntervalSeconds, 10) * 1000);
      continue;
    }

    if (decision.state === 'reused') {
      return {
        reused: true,
        failed: false,
        reason: decision.reason,
        ci_run_id: decision.ci_run_id,
        ci_job_id: decision.ci_job_id,
      };
    }
    if (decision.state === 'failed') {
      return {
        reused: false,
        failed: true,
        reason: decision.reason,
        ci_run_id: decision.ci_run_id,
        ci_job_id: decision.ci_job_id,
      };
    }
    if (decision.state === 'fallback') {
      return {
        reused: false,
        failed: false,
        reason: decision.reason,
        ci_run_id: decision.ci_run_id,
        ci_job_id: decision.ci_job_id,
      };
    }

    const elapsedMs = now() - startMs;
    if (decision.reason === 'waiting_for_ci_run' && elapsedMs >= graceMs) {
      return {
        reused: false,
        failed: false,
        reason: 'no_ci_run_fallback',
        ci_run_id: '',
        ci_job_id: '',
      };
    }
    if (elapsedMs >= maxWaitMs) {
      return {
        reused: false,
        failed: false,
        reason: 'wait_timeout_fallback',
        ci_run_id: decision.ci_run_id,
        ci_job_id: decision.ci_job_id,
      };
    }

    console.log(
      `Waiting for exact-SHA CI product gate (${decision.reason}, run=${decision.ci_run_id || 'pending'}, elapsed=${Math.round(elapsedMs / 1000)}s)...`,
    );
    await sleep(pollIntervalSeconds * 1000);
  }
}

function writeGithubOutput(outputPath, result) {
  if (!outputPath) return;
  const lines = [
    `reused=${result.reused ? 'true' : 'false'}`,
    `reason=${result.reason}`,
    `ci_run_id=${result.ci_run_id}`,
    `ci_job_id=${result.ci_job_id}`,
  ];
  fs.appendFileSync(outputPath, lines.join('\n') + '\n', 'utf8');
}

function writeStepSummary(summaryPath, result, targetSha) {
  if (!summaryPath) return;
  const lines = [
    '### Product Gate Reuse Check',
    '',
    `- **Target SHA**: \`${targetSha}\``,
    `- **Reused CI Product Gate**: \`${result.reused}\``,
    `- **Reason**: \`${result.reason}\``,
  ];
  if (result.ci_run_id) {
    lines.push(`- **CI Run ID**: \`${result.ci_run_id}\``);
  }
  fs.appendFileSync(summaryPath, lines.join('\n') + '\n', 'utf8');
}

async function main() {
  const { values } = parseArgs({
    options: {
      repo: { type: 'string', default: process.env.GITHUB_REPOSITORY ?? '' },
      'target-sha': { type: 'string', default: process.env.TARGET_SHA ?? process.env.GITHUB_SHA ?? '' },
      ref: { type: 'string', default: process.env.GITHUB_REF ?? '' },
      event: { type: 'string', default: process.env.EVENT_NAME ?? process.env.GITHUB_EVENT_NAME ?? 'push' },
      'poll-interval': { type: 'string', default: '15' },
      'no-run-grace': { type: 'string', default: '45' },
      'max-wait': { type: 'string', default: '3000' },
      'github-output': { type: 'string', default: process.env.GITHUB_OUTPUT ?? '' },
      'step-summary': { type: 'string', default: process.env.GITHUB_STEP_SUMMARY ?? '' },
      help: { type: 'boolean', default: false },
    },
  });

  if (values.help) {
    console.log(
      'Usage: node scripts/check-ci-product-gate.mjs --repo OWNER/REPO --target-sha SHA --ref REF [--event push|workflow_dispatch] [--github-output PATH]',
    );
    return;
  }

  if (!values.repo) {
    throw new Error('Missing --repo (or GITHUB_REPOSITORY)');
  }

  const result = await pollCiProductGate({
    repo: values.repo,
    targetSha: values['target-sha'],
    gitRef: values.ref,
    eventName: values.event,
    pollIntervalSeconds: Number(values['poll-interval']),
    noRunGraceSeconds: Number(values['no-run-grace']),
    maxWaitSeconds: Number(values['max-wait']),
  });

  writeGithubOutput(values['github-output'], result);
  writeStepSummary(values['step-summary'], result, values['target-sha']);
  console.log(JSON.stringify(result, null, 2));

  if (result.failed) {
    console.error(
      `error: exact-SHA CI product gate failed (${result.reason}, run=${result.ci_run_id}); refusing to publish release`,
    );
    process.exitCode = 1;
  }
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  main().catch((err) => {
    console.error('error:', err instanceof Error ? err.message : String(err));
    process.exitCode = 1;
  });
}
