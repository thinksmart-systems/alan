#!/usr/bin/env node
// Debounce guard for automated (push / schedule) Release Beta runs.
// Pure Node 24 ESM (node:* built-ins only) so no-op runs skip Cargo compilation,
// macOS product-gate runners, and Apple notarization completely.
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';

export const BETA_DEBOUNCED_EVENTS = new Set(['push', 'schedule']);

export const BETA_COMPILED_PREFIXES = [
  'crates/',
  'apps/alan-gui/',
  '.agents/skills/',
];

export const BETA_IGNORED_PREFIXES = [
  'docs/',
  'openspec/',
  'website/',
  'apps/alan-ios/',
];

export const BETA_IGNORED_EXACT_PATHS = new Set([
  '.github/release-drafter.yml',
  '.github/workflows/website.yml',
  '.github/workflows/release-drafter.yml',
  '.github/workflows/codeql.yml',
  '.github/workflows/pr-labeler.yml',
  '.github/workflows/labeler.yml',
  '.github/workflows/security.yml',
  '.github/workflows/miri.yml',
  '.github/workflows/fuzz-weekly.yml',
  '.github/workflows/mutation-weekly.yml',
]);

const GIT_ENV_OVERRIDES = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_COMMON_DIR',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_PREFIX',
  'GIT_CONFIG_GLOBAL',
];

function cleanGitEnv() {
  const env = { ...process.env };
  for (const key of GIT_ENV_OVERRIDES) delete env[key];
  return env;
}

export function normalizeRepoPath(rawPath) {
  let normalized = String(rawPath ?? '')
    .trim()
    .replaceAll('\\', '/');
  while (normalized.startsWith('./')) normalized = normalized.slice(2);
  while (normalized.startsWith('/')) normalized = normalized.slice(1);
  return normalized;
}

export function isIgnoredBetaPath(filePath) {
  const normalized = normalizeRepoPath(filePath);
  if (!normalized) return true;
  if (BETA_COMPILED_PREFIXES.some((prefix) => normalized.startsWith(prefix))) return false;
  if (normalized.endsWith('.md')) return true;
  if (BETA_IGNORED_EXACT_PATHS.has(normalized)) return true;
  return BETA_IGNORED_PREFIXES.some((prefix) => normalized.startsWith(prefix));
}

export function extractBetaCommitSha(latestManifest) {
  if (!latestManifest || typeof latestManifest !== 'object') return null;
  for (const field of ['target_sha', 'commit_sha', 'commit']) {
    const value = latestManifest[field];
    if (typeof value === 'string') {
      const trimmed = value.trim().toLowerCase();
      if (/^[0-9a-f]{7,40}$/.test(trimmed)) return trimmed;
    }
  }
  return null;
}

export function evaluateBetaDebounce({
  eventName,
  headSha,
  previousBetaLatest = null,
  previousBetaSha = null,
  changedFiles = [],
  isAncestor = true,
}) {
  const normalizedEvent = String(eventName ?? '').trim();
  const normalizedHead = String(headSha ?? '')
    .trim()
    .toLowerCase();
  if (!/^[0-9a-f]{40}$/.test(normalizedHead)) {
    throw new Error(`Invalid headSha (expected 40-char hex): ${headSha}`);
  }

  if (normalizedEvent === 'workflow_dispatch') {
    return {
      should_build: true,
      reason: 'manual_dispatch',
      head_sha: normalizedHead,
      previous_beta_sha: previousBetaSha ?? extractBetaCommitSha(previousBetaLatest),
      changed_count: 0,
      eligible_files: [],
    };
  }

  if (!BETA_DEBOUNCED_EVENTS.has(normalizedEvent)) {
    return {
      should_build: true,
      reason: 'non_debounced_event',
      head_sha: normalizedHead,
      previous_beta_sha: previousBetaSha ?? extractBetaCommitSha(previousBetaLatest),
      changed_count: 0,
      eligible_files: [],
    };
  }

  const prevSha = (previousBetaSha ?? extractBetaCommitSha(previousBetaLatest))?.toLowerCase() ?? null;
  if (!prevSha) {
    return {
      should_build: true,
      reason: 'no_previous_beta',
      head_sha: normalizedHead,
      previous_beta_sha: null,
      changed_count: 0,
      eligible_files: [],
    };
  }

  if (normalizedHead === prevSha || (prevSha.length >= 7 && normalizedHead.startsWith(prevSha))) {
    return {
      should_build: false,
      reason: 'same_sha',
      head_sha: normalizedHead,
      previous_beta_sha: prevSha,
      changed_count: 0,
      eligible_files: [],
    };
  }

  if (!isAncestor) {
    return {
      should_build: true,
      reason: 'previous_beta_not_ancestor',
      head_sha: normalizedHead,
      previous_beta_sha: prevSha,
      changed_count: 0,
      eligible_files: [],
    };
  }

  const normalizedFiles = changedFiles.map(normalizeRepoPath).filter(Boolean);
  const eligibleFiles = normalizedFiles.filter((file) => !isIgnoredBetaPath(file));
  if (eligibleFiles.length === 0) {
    return {
      should_build: false,
      reason: normalizedFiles.length === 0 ? 'no_changed_files' : 'only_ignored_paths',
      head_sha: normalizedHead,
      previous_beta_sha: prevSha,
      changed_count: normalizedFiles.length,
      eligible_files: [],
    };
  }

  return {
    should_build: true,
    reason: 'eligible_changes',
    head_sha: normalizedHead,
    previous_beta_sha: prevSha,
    changed_count: normalizedFiles.length,
    eligible_files: eligibleFiles,
  };
}

function runGit(repoRoot, args, { allowFail = false } = {}) {
  const result = spawnSync('git', ['-C', repoRoot, ...args], {
    env: cleanGitEnv(),
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  if (result.error) throw result.error;
  if (!allowFail && result.status !== 0) {
    throw new Error(`git ${args.join(' ')} failed (${result.status}): ${result.stderr.trim()}`);
  }
  return result;
}

export function inspectRepoBetaDebounce({
  repoRoot = '.',
  eventName,
  headRef = 'HEAD',
  betaLatestPath = null,
  previousBetaLatest = null,
}) {
  const resolvedRoot = path.resolve(repoRoot);
  const headSha = runGit(resolvedRoot, ['rev-parse', '--verify', `${headRef}^{commit}`]).stdout.trim().toLowerCase();

  let manifest = previousBetaLatest;
  if (!manifest && betaLatestPath && fs.existsSync(betaLatestPath)) {
    manifest = JSON.parse(fs.readFileSync(betaLatestPath, 'utf8'));
  }

  const normalizedEvent = String(eventName ?? '').trim();
  const rawPrev = extractBetaCommitSha(manifest);
  if (!rawPrev || !BETA_DEBOUNCED_EVENTS.has(normalizedEvent)) {
    return evaluateBetaDebounce({
      eventName: normalizedEvent,
      headSha,
      previousBetaLatest: manifest,
      previousBetaSha: rawPrev,
    });
  }

  const resolvedPrev = runGit(resolvedRoot, ['rev-parse', '--verify', `${rawPrev}^{commit}`], {
    allowFail: true,
  });
  if (resolvedPrev.status !== 0) {
    return evaluateBetaDebounce({
      eventName,
      headSha,
      previousBetaLatest: manifest,
      previousBetaSha: rawPrev,
      isAncestor: false,
    });
  }

  const prevFullSha = resolvedPrev.stdout.trim().toLowerCase();
  if (prevFullSha === headSha) {
    return evaluateBetaDebounce({
      eventName,
      headSha,
      previousBetaLatest: manifest,
      previousBetaSha: prevFullSha,
      isAncestor: true,
      changedFiles: [],
    });
  }

  const ancestorCheck = runGit(resolvedRoot, ['merge-base', '--is-ancestor', prevFullSha, headSha], {
    allowFail: true,
  });
  if (ancestorCheck.status !== 0) {
    return evaluateBetaDebounce({
      eventName,
      headSha,
      previousBetaLatest: manifest,
      previousBetaSha: prevFullSha,
      isAncestor: false,
    });
  }

  const diffOut = execFileSync(
    'git',
    ['-C', resolvedRoot, 'diff', '--name-only', '--no-renames', '-z', `${prevFullSha}..${headSha}`],
    { env: cleanGitEnv(), encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
  );
  const changedFiles = diffOut.split('\0').filter(Boolean);

  return evaluateBetaDebounce({
    eventName,
    headSha,
    previousBetaLatest: manifest,
    previousBetaSha: prevFullSha,
    isAncestor: true,
    changedFiles,
  });
}

function writeGithubOutput(outputFile, decision) {
  if (!outputFile) return;
  const lines = [
    `should_build=${decision.should_build ? 'true' : 'false'}`,
    `reason=${decision.reason}`,
    `head_sha=${decision.head_sha}`,
    `previous_beta_sha=${decision.previous_beta_sha ?? ''}`,
    `changed_count=${decision.changed_count}`,
    `eligible_count=${decision.eligible_files.length}`,
  ];
  fs.appendFileSync(outputFile, lines.join('\n') + '\n', 'utf8');
}

function main() {
  const { values } = parseArgs({
    options: {
      repo: { type: 'string', default: '.' },
      event: { type: 'string', default: process.env.EVENT_NAME ?? process.env.GITHUB_EVENT_NAME ?? 'push' },
      'head-ref': { type: 'string', default: process.env.GITHUB_SHA || 'HEAD' },
      'beta-latest': { type: 'string' },
      'github-output': { type: 'string', default: process.env.GITHUB_OUTPUT ?? '' },
      help: { type: 'boolean', default: false },
    },
  });

  if (values.help) {
    console.log(
      'Usage: node scripts/check-beta-debounce.mjs [--repo DIR] [--event push|schedule|workflow_dispatch] [--head-ref REF] [--beta-latest PATH] [--github-output PATH]',
    );
    return;
  }

  const decision = inspectRepoBetaDebounce({
    repoRoot: values.repo,
    eventName: values.event,
    headRef: values['head-ref'],
    betaLatestPath: values['beta-latest'] ?? null,
  });

  writeGithubOutput(values['github-output'], decision);
  console.log(JSON.stringify(decision, null, 2));
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  try {
    main();
  } catch (err) {
    console.error('error:', err instanceof Error ? err.message : String(err));
    process.exitCode = 1;
  }
}
